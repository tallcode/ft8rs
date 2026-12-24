//! B23. Lossless candidate boundary for the B13 agenda and v5 selector.
//! IDs address one table only. Source/view/index remain stable across the
//! first-pass and extended tables, including detached regrouping. No strings
//! from a decoded message, CallDB entry or AP state are used by replay.
use super::{
    agenda::{Selection, Ticket},
    *,
};
use crate::plan::Routing;
use serde::Deserialize;

#[derive(Serialize, Deserialize)]
struct Row {
    id: usize,
    source: String,
    view: u8,
    index: usize,
    f_bits: u64,
    dt_bits: u64,
    score_bits: u64,
    group: usize,
    selected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    soft_bits: Option<Vec<u32>>,
}

impl Row {
    fn node(self) -> Result<Node, String> {
        let src = match self.source.as_str() {
            "b" => Source::Graph(SyncOrigin::B),
            "plus" => Source::Graph(SyncOrigin::Plus),
            "jtdx" => Source::Graph(SyncOrigin::Jtdx),
            "agc" => Source::Graph(SyncOrigin::Agc),
            "exp" => Source::Graph(SyncOrigin::Exp),
            "single" => Source::Single,
            "wide" => Source::Wide,
            _ => return Err("unknown observation source".into()),
        };
        let value = match self.soft_bits {
            Some(bits) => {
                let bits: [u32; 174] = bits.try_into().map_err(|_| "expected 174 soft bits")?;
                Some(Box::new(bits.map(f32::from_bits)))
            }
            None => None,
        };
        let node = Node {
            src,
            view: self.view,
            index: self.index,
            f: f64::from_bits(self.f_bits),
            dt: f64::from_bits(self.dt_bits),
            score: f64::from_bits(self.score_bits),
            value,
        };
        if !node.valid() {
            return Err("invalid candidate coordinates or view".into());
        }
        Ok(node)
    }
}

fn rows(nodes: &[Node], groups: &[Vec<usize>], jobs: &[Ticket]) -> Vec<Row> {
    let mut members = vec![0; nodes.len()];
    let mut selected = vec![false; nodes.len()];
    for (group, ids) in groups.iter().enumerate() {
        for &id in ids {
            members[id] = group;
        }
    }
    for ticket in jobs {
        selected[ticket.observation] = true;
    }
    nodes
        .iter()
        .enumerate()
        .map(|(id, n)| Row {
            id,
            source: n.src.name().into(),
            view: n.view,
            index: n.index,
            f_bits: n.f.to_bits(),
            dt_bits: n.dt.to_bits(),
            score_bits: n.score.to_bits(),
            group: members[id],
            selected: selected[id],
            soft_bits: n
                .value
                .as_ref()
                .map(|bits| bits.iter().map(|v| v.to_bits()).collect()),
        })
        .collect()
}

impl Front {
    fn snapshot(&self, limit: usize, rank_bits_and_cq: &[(u64, bool)]) -> Value {
        json!({
            "nodes": rows(&self.nodes, &self.groups, &self.agenda.primary),
            "groups": self.groups, "rank_bits_and_cq": rank_bits_and_cq,
            "primary": self.agenda.primary, "weak": self.agenda.weak, "limit": limit,
        })
    }

    pub(crate) fn capture(&self, limit: usize, rank_bits_and_cq: &[(u64, bool)]) {
        #[cfg(any(test, feature = "receiver-lab"))]
        crate::capture::record("candidate_front", self.snapshot(limit, rank_bits_and_cq));
    }
}

/// Rebuild the first-pass groups and B13 primary agenda before any FEC or
/// later subscribers. Equality of the frozen partition catches accidental
/// changes to the anchor or source order independently of the job limit.
pub(crate) fn replay_front(value: &Value, limit: usize) -> Result<Value, String> {
    if limit > 4096 {
        return Err("invalid primary replay limit".into());
    }
    let rows: Vec<Row> =
        serde_json::from_value(value["nodes"].clone()).map_err(|e| e.to_string())?;
    let groups: Vec<Vec<usize>> =
        serde_json::from_value(value["groups"].clone()).map_err(|e| e.to_string())?;
    let nodes = restore(rows, &groups)?;
    if nodes
        .iter()
        .any(|n| !matches!(n.src, Source::Graph(_)) || n.value.is_some())
    {
        return Err("non-primary node in first-pass table".into());
    }
    let partition = associate(
        nodes.len(),
        |i| (nodes[i].index, nodes[i].src),
        |i| (nodes[i].f, nodes[i].dt),
    );
    if partition != groups {
        return Err("first-pass grouping mismatch".into());
    }
    let agenda = Agenda::compile(&nodes, &partition, limit);
    Ok(json!({"primary":agenda.primary,"weak":agenda.weak,"groups": partition}))
}

#[derive(Serialize, Deserialize)]
struct Frozen {
    nodes: Vec<Row>,
    groups: Vec<Vec<usize>>,
    primary: Vec<Ticket>,
    policy: Routing,
    occupied_bits: Vec<Vec<(u64, u64)>>,
    weak: usize,
    jobs: Vec<Ticket>,
    limit: usize,
}

impl Catalog {
    pub(super) fn snapshot(
        &self,
        policy: Routing,
        occupied: &[Vec<(f64, f64)>],
        agenda: &Agenda,
        selection: &Selection,
        limit: usize,
    ) -> Value {
        json!(Frozen {
            nodes: rows(&self.nodes, &self.groups, &selection.jobs),
            groups: self.groups.clone(),
            primary: agenda.primary.clone(),
            policy,
            occupied_bits: occupied
                .iter()
                .map(|lane| lane
                    .iter()
                    .map(|&(f, dt)| (f.to_bits(), dt.to_bits()))
                    .collect())
                .collect(),
            weak: agenda.weak,
            jobs: selection.jobs.clone(),
            limit,
        })
    }
}

fn restore(nodes: Vec<Row>, groups: &[Vec<usize>]) -> Result<Vec<Node>, String> {
    let mut seen = vec![false; nodes.len()];
    for (group, ids) in groups.iter().enumerate() {
        if ids.is_empty() {
            return Err("empty group".into());
        }
        for &id in ids {
            let row = nodes.get(id).ok_or("unknown observation")?;
            if row.id != id || row.group != group || seen[id] {
                return Err("invalid candidate membership".into());
            }
            seen[id] = true;
        }
    }
    if seen.contains(&false) {
        return Err("incomplete candidate partition".into());
    }
    nodes.into_iter().map(Row::node).collect()
}

/// Replay selection only. This never invokes the model or loads any audio.
/// A zero limit denotes a disabled v5 subscriber.
pub(crate) fn replay_selection(value: &Value, limit: usize) -> Result<Value, String> {
    if limit > 1024 {
        return Err("invalid replay limit".into());
    }
    let data: Frozen = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
    if data.occupied_bits.len() > data.groups.len() {
        return Err("out-of-range occupied group".into());
    }
    let catalog = Catalog {
        nodes: restore(data.nodes, &data.groups)?,
        groups: data.groups,
        omitted: 0,
    };
    let agenda = Agenda {
        primary: data.primary,
        weak: data.weak,
    };
    let occupied: Vec<Vec<_>> = data
        .occupied_bits
        .iter()
        .map(|lane| {
            lane.iter()
                .map(|&(f, dt)| (f64::from_bits(f), f64::from_bits(dt)))
                .collect()
        })
        .collect();
    let selection = if limit == 0 {
        Selection::default()
    } else {
        catalog.schedule(limit, &occupied)
    };
    Ok(selection.stats(&agenda, data.policy, &occupied))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn b23_primary_replay_rebuilds_ranks_and_respects_zero_limit() {
        let rows = (0..7)
            .map(|i| Node::graph(SyncOrigin::B, 0, i, 500. + 12. * i as f64, 0., 1.))
            .collect();
        let groups: Vec<_> = (0..7).map(|i| vec![i]).collect();
        let front = Front::prepare(rows, &groups, 4);
        let frozen = front.snapshot(4, &[(1f64.to_bits(), false); 7]);
        let out = replay_front(&frozen, 4).unwrap();
        assert_eq!(out["primary"], frozen["primary"]);
        assert_eq!(out["weak"], frozen["weak"]);
        assert_eq!(out["groups"], frozen["groups"]);
        assert_eq!(replay_front(&frozen, 0).unwrap()["primary"], json!([]));
    }

    #[test]
    fn b23_selection_replay_preserves_membership_occupancy_and_soft_bits() {
        let node = Node::graph(SyncOrigin::Plus, 0, 2, 501., -0., 1.);
        let mut late = Node::graph(SyncOrigin::B, 0, 0, 503., 0., 1.);
        late.src = Source::Wide;
        late.value = Some(Box::new([f32::from_bits(0x80000000); 174]));
        let mut front = Front::prepare(vec![node], &[vec![0]], 1);
        front.occupied[0].push((501., 0.));
        let policy = Routing::OnDemand;
        let (catalog, occupied, agenda) = Catalog::extend(front, vec![late], policy);
        let selection = catalog.schedule(5, &occupied);
        let mut frozen = catalog.snapshot(policy, &occupied, &agenda, &selection, 5);
        assert_eq!(frozen["nodes"][0]["selected"], false);
        assert_eq!(frozen["nodes"][1]["selected"], true);
        assert_eq!(frozen["nodes"][1]["soft_bits"][0], 0x80000000u32);
        assert_eq!(
            replay_selection(&frozen, 5).unwrap(),
            selection.stats(&agenda, policy, &occupied)
        );
        assert_eq!(replay_selection(&frozen, 0).unwrap()["jobs"], json!([]));
        frozen["groups"][0][0] = json!(1);
        assert!(replay_selection(&frozen, 5).is_err());
    }
}
