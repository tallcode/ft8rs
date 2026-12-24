//! Anchor rule retained from B11 receiver/graph/peaks.rs::Pool::associate.
//! A group is a scheduling choice. Never merge the underlying measurements.
use super::*;

pub(crate) fn associate<T: Ord>(
    count: usize,
    key: impl Fn(usize) -> T,
    position: impl Fn(usize) -> (f64, f64),
) -> Vec<Vec<usize>> {
    let mut groups = Vec::new();
    append(&mut groups, 0..count, key, position);
    groups
}

pub(super) fn append<T: Ord>(
    groups: &mut Vec<Vec<usize>>,
    indices: std::ops::Range<usize>,
    key: impl Fn(usize) -> T,
    position: impl Fn(usize) -> (f64, f64),
) {
    let mut order: Vec<_> = indices.collect();
    order.sort_by_key(|&i| key(i));

    for i in order {
        let (f, dt) = position(i);
        let best = groups
            .iter()
            .enumerate()
            .filter_map(|(g, a)| {
                let (q, t) = position(a[0]);
                let df = (f - q).abs();
                let delay = (dt - t).abs();
                (df < 4. && delay < 0.105).then_some((g, df / 4. + delay / 0.105))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((g, _)) = best {
            groups[g].push(i)
        } else {
            groups.push(vec![i])
        }
    }
}

pub(super) struct Catalog {
    pub nodes: Vec<Node>,
    pub(super) groups: Vec<Vec<usize>>,
    pub(super) omitted: usize,
}
impl Catalog {
    pub fn merge(mut nodes: Vec<Node>) -> Self {
        let total = nodes.len();
        nodes.retain(Node::valid);
        let omitted = total - nodes.len();
        let groups = associate(
            nodes.len(),
            |i| (nodes[i].index, nodes[i].src),
            |i| (nodes[i].f, nodes[i].dt),
        );
        Self {
            nodes,
            groups,
            omitted,
        }
    }
    #[cfg(test)]
    fn select(&self, limit: usize) -> Vec<usize> {
        self.schedule(limit, &[])
            .jobs
            .into_iter()
            .map(|w| w.observation)
            .collect()
    }
    pub fn stats(&self, work: &[usize]) -> Value {
        let mut sources = BTreeMap::new();
        let mut views = [0usize; 3];
        for n in &self.nodes {
            *sources.entry(n.src.name()).or_insert(0) += 1;
            views[n.view as usize] += 1;
        }
        let mut scheduled = BTreeMap::new();
        let mut ids = vec![];
        for &i in work {
            let n = &self.nodes[i];
            *scheduled.entry(n.src.name()).or_insert(0) += 1;
            ids.push((n.src.name(), n.view, n.index, n.f, n.dt));
        }
        let mixed = self
            .groups
            .iter()
            .filter(|g| {
                g.iter()
                    .any(|&i| matches!(self.nodes[i].src, Source::Graph(_)))
                    && g.iter()
                        .any(|&i| !matches!(self.nodes[i].src, Source::Graph(_)))
            })
            .count();
        json!({"sources":sources,"views":views,"eligible":self.nodes.len(),"out_of_range":self.omitted,
            "groups":self.groups.len(),"mixed":mixed,"attached":self.nodes.iter().filter(|x|x.value.is_some()).count(),
            "scheduled":scheduled,"jobs":ids})
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn node(f: f64, i: usize) -> Node {
        Node::graph(SyncOrigin::Plus, 0, i, f, 0., 1.)
    }
    #[test]
    fn b12_preserve_raw_versions_and_no_chain_merges() {
        let mut bad = node(400., 3);
        bad.view = 3;
        let mut gate = node(1003., 1);
        gate.src = Source::Single;
        gate.value = Some(Box::new([1.; 174]));
        let c = Catalog::merge(vec![node(1000., 0), gate, node(1006., 2), bad]);
        assert_eq!(c.groups, vec![vec![0, 1], vec![2]]);
        assert_eq!(c.select(3), [1, 2]);
        assert!(c.nodes[0].value.is_none());
        assert_eq!(c.stats(&[1, 2])["mixed"], 1);
    }
    #[test]
    fn b12_boundary_and_independent_raw_only_inputs() {
        let mut agc = node(1000., 0);
        agc.view = 1;
        agc.src = Source::Graph(SyncOrigin::Agc);
        let c = Catalog::merge(vec![node(1000., 0), agc, node(1004., 1), node(f64::NAN, 2)]);
        assert_eq!(c.groups.len(), 2);
        assert_eq!(c.select(2), [0, 2]);
        assert_eq!(c.nodes[1].view, 1);
    }
}
