//! B25. One append-only directory, independently sealed observation batches.
//! Slot-local dense indices are addresses, not cache keys. Observation keys
//! stay stable if unrelated producers finish earlier or later. Reports carry
//! explicit B13 agenda -> directory references, never an assumed prefix.
use super::{group, Catalog, Node};
#[cfg(test)]
use crate::{flow::Exchange, plan::Plan};
use crate::{
    flow::{Kernel, Point},
    native::{Outcome, Scan, Stage},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
#[cfg(test)]
use std::time::Instant;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub(crate) enum Detector {
    #[default]
    Unknown,
    Raw,
    Compensated,
    Cleaned,
    Neural {
        kernel: Kernel,
        aligned: bool,
    },
    Native {
        phase: Stage,
        pass: usize,
        band: usize,
        requested_agc: Option<bool>,
        agc_bail: Option<bool>,
        effective_agc: Option<bool>,
    },
    Residual {
        route: usize,
        pass: u8,
    },
}
impl Detector {
    fn graph(view: u8) -> Self {
        match view {
            0 => Self::Raw,
            1 => Self::Compensated,
            2 => Self::Cleaned,
            _ => Self::Unknown,
        }
    }
    fn native(scan: &Scan) -> Self {
        Self::Native {
            phase: scan.phase,
            pass: scan.pass,
            band: scan.band,
            requested_agc: scan.agc.map(|x| x.0),
            agc_bail: scan.agc.map(|x| x.1),
            effective_agc: scan.agc.map(|(requested, bailed)| requested && !bailed),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Entry {
    pub id: usize,
    pub source: &'static str,
    pub index: usize,
    pub view: u8,
    pub scan: u16,
    pub point: Point,
    pub detector: Detector,
}
type Key = (&'static str, u16, usize, u8);

#[derive(Default)]
pub(crate) struct Directory {
    entries: Vec<Entry>,
    groups: Vec<Vec<usize>>,
    linked: BTreeMap<Key, usize>,
    raw: BTreeMap<&'static str, usize>,
    sealed: BTreeMap<(&'static str, u16), Result<(), &'static str>>,
    missed: BTreeMap<(&'static str, u16), Result<BTreeSet<usize>, &'static str>>,
    catalog: Vec<usize>,
    joins: Vec<Value>,
}

impl Directory {
    #[cfg(test)]
    pub(crate) fn from_nodes(nodes: &[Node]) -> Self {
        let mut d = Self::default();
        d.nodes(nodes);
        d
    }

    fn insert(&mut self, key: Key, point: Point, detector: Detector) -> usize {
        let (source, scan, index, view) = key;
        let id = self.entries.len();
        assert!(
            self.linked.insert(key, id).is_none(),
            "duplicate observation identity"
        );
        self.entries.push(Entry {
            id,
            source,
            index,
            scan,
            view,
            point,
            detector,
        });
        id
    }

    /// Associate newly available hits immediately. Never alter a previously
    /// selected Graph or v5 queue, which owns its original anchor policy.
    fn commit(&mut self, begin: usize) {
        let rows = &self.entries;
        group::append(
            &mut self.groups,
            begin..rows.len(),
            |i| (rows[i].index, rows[i].source, rows[i].scan),
            |i| (rows[i].point.f, rows[i].point.dt),
        );
    }

    pub(super) fn nodes(&mut self, nodes: &[Node]) {
        let begin = self.entries.len();
        for n in nodes.iter().filter(|n| n.valid()) {
            let detector = match n.src {
                super::Source::Graph(_) => Detector::graph(n.view),
                _ => Detector::Neural {
                    kernel: Kernel::Gate,
                    aligned: true,
                },
            };
            self.insert(
                (n.src.name(), 0, n.index, n.view),
                Point::new(n.f, n.dt, n.score),
                detector,
            );
        }
        self.commit(begin);
    }

    pub(super) fn link(&mut self, catalog: &Catalog) -> Result<(), String> {
        self.catalog = catalog
            .nodes
            .iter()
            .map(|node| {
                let key = (node.src.name(), 0, node.index, node.view);
                let id = *self
                    .linked
                    .get(&key)
                    .ok_or_else(|| format!("unpublished agenda observation {key:?}"))?;
                let p = self.entries[id].point;
                if [p.f, p.dt, p.score].map(f64::to_bits)
                    != [node.f, node.dt, node.score].map(f64::to_bits)
                {
                    return Err(format!("observation changed since acquisition {key:?}"));
                }
                Ok(id)
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(())
    }

    pub(super) fn agenda_ids(&self, jobs: &[usize]) -> Vec<usize> {
        jobs.iter().map(|&i| self.catalog[i]).collect()
    }

    pub(crate) fn seal(
        &mut self,
        source: &'static str,
        scan: u16,
        status: Result<(), &'static str>,
    ) {
        assert!(
            self.sealed.insert((source, scan), status).is_none(),
            "batch already published"
        );
        let count = self
            .entries
            .iter()
            .filter(|e| e.source == source && e.scan == scan)
            .count();
        let row = json!({"source":source,"scan":scan,"size":count,"status":status.err().unwrap_or("ready")});
        #[cfg(any(test, feature = "receiver-lab"))]
        if crate::capture::enabled() {
            crate::capture::record("candidate_batch", row.clone());
        }
        self.joins.push(row);
    }

    pub(crate) fn state(
        &self,
        source: &'static str,
        scan: u16,
    ) -> Option<Result<(), &'static str>> {
        self.sealed.get(&(source, scan)).copied()
    }

    /// A separate seal for native completion keeps scan-only subscribers
    /// independent. Never infer a miss from absent output or a skipped rank.
    pub(crate) fn seal_misses(
        &mut self,
        source: &'static str,
        scan: u16,
        outcomes: Result<&[Outcome], &'static str>,
    ) {
        let ranks = outcomes.map(|rows| {
            rows.iter()
                .enumerate()
                .filter_map(|(i, row)| (*row == Outcome::Miss).then_some(i))
                .collect::<BTreeSet<_>>()
        });
        #[cfg(any(test, feature = "receiver-lab"))]
        if crate::capture::enabled() {
            crate::capture::record(
                "candidate_misses",
                json!({
                    "source":source,"scan":scan,"ranks":ranks.as_ref().ok(),
                    "status":outcomes.err().unwrap_or("ready")
                }),
            );
        }
        assert!(self.missed.insert((source, scan), ranks).is_none());
    }

    pub(crate) fn misses_ready(
        &self,
        source: &'static str,
        scan: u16,
    ) -> Option<Result<(), &'static str>> {
        self.missed
            .get(&(source, scan))
            .map(|result| result.as_ref().map(|_| ()).map_err(|&e| e))
    }

    pub(crate) fn missed(&self, source: &'static str, scan: u16, rank: usize) -> bool {
        self.missed
            .get(&(source, scan))
            .and_then(|result| result.as_ref().ok())
            .is_some_and(|ranks| ranks.contains(&rank))
    }

    /// FT8-ML input belongs to a separate native ordering, registered once.
    pub(crate) fn append(&mut self, source: &'static str, index: usize, point: Point) -> usize {
        let id = self.insert((source, 0, index, 0), point, Detector::Raw);
        self.commit(id);
        id
    }

    pub(super) fn append_native(&mut self, source: &'static str, scan: u16, batch: &Scan) -> usize {
        let start = self.entries.len();
        let detector = Detector::native(batch);
        for (rank, &point) in batch.points.iter().enumerate() {
            if !point.score.is_finite()
                || point.score <= 0.
                || !point.f.is_finite()
                || !point.dt.is_finite()
            {
                continue;
            }
            let view = u8::from(
                batch
                    .agc
                    .is_some_and(|(requested, bailed)| requested && !bailed),
            );
            self.insert((source, scan, rank, view), point, detector);
        }
        self.commit(start);
        self.seal(source, scan, Ok(()));
        self.entries.len() - start
    }

    pub(super) fn append_raw(&mut self, k: Kernel, points: &[Point]) {
        let source = match k {
            Kernel::Gate => "gate",
            Kernel::Reference => "reference",
            _ => unreachable!(),
        };
        let begin = self.entries.len();
        self.raw.insert(source, points.len());
        for (index, &point) in points.iter().enumerate() {
            self.insert(
                (source, 0, index, 0),
                point,
                Detector::Neural {
                    kernel: k,
                    aligned: false,
                },
            );
        }
        self.commit(begin);
        self.seal(source, 0, Ok(()));
    }

    pub(crate) fn source(&self, name: &'static str) -> impl Iterator<Item = Entry> + '_ {
        self.entries
            .iter()
            .copied()
            .filter(move |row| row.source == name)
    }
    #[cfg(test)]
    pub(super) fn collect(
        catalog: &Catalog,
        plan: Plan,
        exchange: Option<&Exchange>,
        _deadline: Instant,
    ) -> Result<Self, String> {
        let mut directory = Self::from_nodes(&catalog.nodes);
        directory.link(catalog)?;
        if plan.neural.is_some() {
            for k in plan.runtime.stack.raw_sources() {
                let ex = exchange.ok_or("missing raw neural exchange")?;
                directory.append_raw(k, ex.published(k).ok_or("missing batch")?);
            }
        }
        Ok(directory)
    }
    pub(super) fn summary(&self) -> Value {
        let mut counts = BTreeMap::new();
        for e in &self.entries {
            *counts.entry(e.source).or_insert(0usize) += 1;
        }
        let mut result = json!({"observations":self.entries.len(), "groups":self.groups.len(),
            "catalog_len":self.catalog.len(),"sources":counts,"neural_raw":self.raw,"batches":self.joins});
        #[cfg(any(test, feature = "receiver-lab"))]
        if crate::capture::enabled() {
            let entries:Vec<_>=self.entries.iter().map(|row|{
                let p=row.point;
                json!({"id":row.id,"source":row.source,"index":row.index,"view":row.view,"scan":row.scan,
                    "detector":row.detector,"origin_bits":p.origin.to_bits(),"f_bits":p.f.to_bits(),
                    "dt_bits":p.dt.to_bits(),"score_bits":p.score.to_bits()})
            }).collect();
            #[cfg(any(test, feature = "receiver-lab"))]
            crate::capture::record(
                "candidate_directory",
                json!({"entries":entries,"groups":self.groups,
                "catalog_len":self.catalog.len(),"catalog_ids":self.catalog,"neural_raw":self.raw,"batches":self.joins}),
            );
        }
        // Compact map from dense callback IDs to source, scan, rank and view.
        // Source and scan equal in a run, sparse detector ranks remain exact.
        let mut runs = vec![];
        let mut first = 0;
        while let Some(head) = self.entries.get(first) {
            let mut end = first + 1;
            while let Some(row) = self.entries.get(end) {
                if (row.source, row.scan, row.index, row.view)
                    != (head.source, head.scan, head.index + end - first, head.view)
                {
                    break;
                }
                end += 1;
            }
            runs.push(json!([
                first,
                end,
                head.source,
                head.scan,
                head.index,
                head.view
            ]));
            first = end;
        }
        result["id_runs"] = json!(runs);
        result
    }

    #[cfg(test)]
    pub(super) fn report(&self, _catalog: &Catalog) -> Value {
        self.summary()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::{Front, SyncOrigin};

    #[test]
    fn b23_frozen_prefix_keeps_ids_views_and_soft_jobs_when_both_raw_sources_join() {
        let mut p = json!(Plan::default());
        p["neural"] = json!("v5");
        p["runtime"]["pool"] = json!(true);
        let plan = Plan::parse(&p.to_string()).unwrap();
        let front = Front::prepare(
            vec![Node::graph(SyncOrigin::Agc, 1, 7, 500., 0., 1.)],
            &[vec![0]],
            1,
        );
        let mut aligned = Node::graph(SyncOrigin::B, 0, 3, 501., 0., 1.);
        aligned.src = crate::pool::Source::Single;
        aligned.value = Some(Box::new([1.; 174]));
        let (catalog, occupied, agenda) =
            Catalog::extend(front, vec![aligned], crate::plan::Routing::Unified);
        let before = catalog.schedule(12, &occupied);
        let ex = Exchange::default();
        let point = Point {
            origin: 2.25,
            ..Point::new(502., 0., 2.)
        };
        ex.offer(Kernel::Reference, [point].into_iter());
        ex.offer(Kernel::Gate, [point].into_iter());
        let d = Directory::collect(&catalog, plan, Some(&ex), Instant::now()).unwrap();
        assert_eq!(d.source("agc").next().unwrap().view, 1);
        assert_eq!(d.source("single").next().unwrap().id, 1);
        assert_eq!(d.source("gate").next().unwrap().id, 2);
        let raw = d.source("reference").next().unwrap();
        assert_eq!((raw.id, raw.index, raw.point), (3, 0, point));
        assert_eq!(d.report(&catalog)["groups"], 1);
        assert_eq!(catalog.groups, [vec![0, 1]]);
        assert_eq!(before.jobs, catalog.schedule(12, &occupied).jobs);
        assert_eq!(agenda.primary[0].observation, 0);
    }

    #[test]
    fn b23_reference_only_and_imported_search_never_wait_for_absent_port() {
        let catalog = Catalog::merge(vec![]);
        let mut v = json!(Plan::default());
        v["neural"] = json!("v5");
        v["runtime"]["pool"] = json!(true);
        v["runtime"]["stack"] = json!({"lanes":"reference"});
        let plan = Plan::parse(&v.to_string()).unwrap();
        let ex = Exchange::default();
        ex.offer(Kernel::Reference, std::iter::empty());
        let directory = Directory::collect(&catalog, plan, Some(&ex), Instant::now()).unwrap();
        assert_eq!(
            directory.report(&catalog)["neural_raw"],
            json!({"reference":0})
        );
        let mut flow = json!(crate::flow::Spec::preset(Kernel::Reference));
        flow["search"] = json!(["plus"]);
        flow["borrow"] = json!(["plus"]);
        v["runtime"]["stack"]["reference"] = json!({"flow":flow});
        v["branches"]["graph"] = json!(false);
        v["branches"]["residual"] = json!(false);
        let plan = Plan::parse(&v.to_string()).unwrap();
        let directory = Directory::collect(&catalog, plan, None, Instant::now()).unwrap();
        assert!(directory.raw.is_empty());
        v["sync"] = json!(["jtdx"]);
        assert!(Plan::parse(&v.to_string()).is_err());
    }
}
