//! B13. A slot compiles a wave of immutable task IDs before any execution.
//! B12 scheduler::order, dispatch and Pool::associate supply the graph policy.
//! Both executors address the same observation and group numbers. A residual
//! gets an independent plan and never exports its observations to the NN.
use super::{Catalog, GraphPort, Node, Source};
use crate::plan::Routing;
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Ticket {
    pub group: usize,
    pub observation: usize,
}
#[derive(Default)]
pub(crate) struct Agenda {
    pub primary: Vec<Ticket>,
    pub weak: usize,
}
impl Agenda {
    pub fn compile(nodes: &[Node], groups: &[Vec<usize>], limit: usize) -> Self {
        if limit == 0 {
            return Self::default();
        }
        let mut ranks: Vec<_> = (0..groups.len()).collect();
        ranks.sort_by_key(|&g| {
            let members = &groups[g];
            let a = &nodes[members[0]];
            let diverse = members.iter().any(|&i| nodes[i].src != a.src);
            (
                a.index.saturating_add(if diverse { 0 } else { 14 }),
                a.index,
            )
        });
        let regular = (limit * 4 / 5).min(ranks.len());
        let rest = ranks.split_off(regular);
        let weak = (limit - regular).min(rest.len());
        ranks.extend((0..weak).map(|i| rest[i * rest.len() / weak]));
        let mut used = std::collections::BTreeMap::new();
        let primary = ranks
            .into_iter()
            .map(|group| {
                let observation = *groups[group]
                    .iter()
                    .min_by_key(|&&id| {
                        let n = &nodes[id];
                        (used.get(&n.src).copied().unwrap_or(0usize), n.index)
                    })
                    .expect("nonempty group");
                *used.entry(nodes[observation].src).or_default() += 1;
                Ticket { group, observation }
            })
            .collect();
        Self { primary, weak }
    }
}

/// One-way handoff. No decoder answers, cancellation seeds or AP state.
pub(crate) struct Front {
    pub nodes: Vec<Node>,
    pub groups: Vec<Vec<usize>>,
    pub agenda: Arc<Agenda>,
    pub occupied: Vec<Vec<(f64, f64)>>,
}
impl Front {
    pub fn prepare(nodes: Vec<Node>, groups: &[Vec<usize>], limit: usize) -> Self {
        let agenda = Arc::new(Agenda::compile(&nodes, groups, limit));
        Self {
            nodes,
            groups: groups.to_vec(),
            agenda,
            occupied: vec![vec![]; groups.len()],
        }
    }
    pub fn submit(mut self, port: &GraphPort, verified: &[(usize, f64, f64)]) {
        for &(g, f, dt) in verified {
            self.occupied[g].push((f, dt));
        }
        let _ = port.submit(self);
    }
}
#[derive(Default)]
pub(super) struct Selection {
    pub jobs: Vec<Ticket>,
    pub deferred: usize,
}
type Occupied = Vec<Vec<(f64, f64)>>;
impl Catalog {
    /// Freeze primary anchors. Extending the graph admits NN-only groups but
    /// cannot alter a running graph task, consume priors or rewrite a peak.
    pub(super) fn extend(
        front: Front,
        mut extra: Vec<Node>,
        policy: Routing,
    ) -> (Self, Occupied, Arc<Agenda>) {
        let Front {
            mut nodes,
            mut groups,
            agenda,
            occupied,
        } = front;
        if policy == Routing::Detached {
            nodes.append(&mut extra);
            return (Self::merge(nodes), vec![], agenda);
        }
        let received = extra.len();
        extra.retain(Node::valid);
        let omitted = received - extra.len();
        let begin = nodes.len();
        nodes.append(&mut extra);
        super::group::append(
            &mut groups,
            begin..nodes.len(),
            |i| (nodes[i].index, nodes[i].src),
            |i| (nodes[i].f, nodes[i].dt),
        );
        (
            Self {
                nodes,
                groups,
                omitted,
            },
            occupied,
            agenda,
        )
    }

    /// B12 independent queue policy with one new eligibility predicate.
    /// A solved point suppresses only its own small neighbourhood in *this*
    /// group. A second peak at >=1.5 Hz or >=55 ms remains a valid proposal,
    /// exactly the separation used by the graph's alternate recipe.
    pub(super) fn schedule(&self, limit: usize, occupied: &[Vec<(f64, f64)>]) -> Selection {
        let mut ready = Vec::new();
        let mut fresh = Vec::new();
        let mut out = Selection::default();
        for (group, ids) in self.groups.iter().enumerate() {
            let mut head = None;
            for &observation in ids {
                let n = &self.nodes[observation];
                let mapped = n.value.is_some();
                if !mapped && !matches!(n.src, Source::Graph(_)) {
                    continue;
                }
                if occupied.get(group).is_some_and(|positions| {
                    positions
                        .iter()
                        .any(|&(f, dt)| (f - n.f).abs() < 1.5 && (dt - n.dt).abs() < 0.055)
                }) {
                    out.deferred += 1;
                    continue;
                }
                let ticket = Ticket { group, observation };
                if mapped {
                    head = Some((ticket, true));
                    break;
                }
                head.get_or_insert((ticket, false));
            }
            if let Some((ticket, reuse)) = head {
                if reuse {
                    ready.push(ticket)
                } else {
                    fresh.push(ticket)
                }
            }
        }
        for lane in [&mut ready, &mut fresh] {
            lane.sort_by_key(|q| {
                let n = &self.nodes[q.observation];
                (n.index, n.src)
            });
        }
        let (mut a, mut b) = (ready.into_iter(), fresh.into_iter());
        while a.len() + b.len() > 0 && out.jobs.len() < limit {
            out.jobs.extend(a.next());
            if out.jobs.len() < limit {
                out.jobs.extend(b.next())
            }
        }
        out
    }
}
impl Selection {
    pub fn stats(&self, agenda: &Agenda, policy: Routing, occupied: &[Vec<(f64, f64)>]) -> Value {
        use std::collections::BTreeSet;
        let primary: BTreeSet<_> = agenda.primary.iter().map(|w| w.group).collect();
        json!({"policy":policy,"eligible_primary":agenda.primary.len(),
        "shared_primary":(policy!=Routing::Detached).then(||self.jobs.iter().filter(|w|primary.contains(&w.group)).count()),
        "covered_observations":self.deferred,"solved_groups":occupied.iter().filter(|g|!g.is_empty()).count(),
        "jobs":self.jobs})
    }
}
