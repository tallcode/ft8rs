//! Source: ft8rs 7271a73 decode/experiment/neural/reference/post.rs via B13 detail.
//! Each post stage has its own read-only readiness query and the same runner.
//! Recipe owns residual invalidation and cancellation for every stage.
mod chase;
mod cochannel;
mod competition;
mod refine;
use super::*;
use crate::flow::Step;

#[derive(Clone, Copy)]
pub(super) struct Stage {
    pub(super) step: Step,
    pub(super) name: &'static str,
    pub(super) ready: fn(&Frame<'_>) -> bool,
    pub(super) run: fn(&mut Frame<'_>, &Search) -> Result<(), String>,
}

pub(super) fn stages(ports: &Ports) -> Vec<Stage> {
    let registry = [
        Stage {
            step: Step::Cochannel,
            name: "reference.cochannel",
            ready: |f| !f.hits.is_empty(),
            run: cochannel::run,
        },
        Stage {
            step: Step::Refine,
            name: "reference.refine",
            ready: |f| !f.fail.is_empty(),
            run: refine::run,
        },
        Stage {
            step: Step::Chase,
            name: "reference.chase",
            ready: |f| !f.fail.is_empty() && !f.previous.is_empty(),
            run: chase::run,
        },
        Stage {
            step: Step::Repeat,
            name: "reference.repeat",
            ready: |f| !f.prior.is_empty(),
            run: competition::run,
        },
    ];
    // The registry describes one implementation of each operation. Order
    // and inclusion belong to the user's validated flow, not the registry.
    ports
        .flow
        .steps()
        .iter()
        .filter_map(|step| {
            registry
                .iter()
                .copied()
                .find(|s| s.step == *step && ports.enabled(s.name))
        })
        .collect()
}
pub(super) fn neighbors(p: Peak) -> [Peak; 8] {
    let dt = (p.dt * 200.).round_ties_even() / 200.;
    [
        (-1, -1),
        (-1, 0),
        (-1, 1),
        (0, -1),
        (0, 1),
        (1, -1),
        (1, 0),
        (1, 1),
    ]
    .map(|(x, y)| Peak {
        f: p.f + x as f64 * 0.4,
        dt: dt + y as f64 / 200.,
        ..p
    })
}
fn prior77(b: &Word) -> [u8; 77] {
    b[..77].try_into().unwrap()
}
#[cfg(test)]
mod tests {
    use super::*;
    fn weak(f: f64, dt: f64) -> Weak {
        Weak {
            p: Peak {
                f,
                dt,
                origin: 0.,
                score: 1.,
            },
            sic_calls: 0,
            ee: 31.,
            key: ((0, 0, false), 0),
            soft: vec![],
        }
    }
    #[test]
    fn nearest_is_joint_in_frequency_and_time() {
        let target = weak(1500., 0.);
        let earlier = [weak(1503., 0.), weak(1500., 0.1), weak(1501., 0.01)];
        assert_eq!(chase::nearest(&earlier, target.p).unwrap().p.f, 1501.);
        assert!(chase::nearest(&earlier[..1], target.p).is_none());
    }
    #[test]
    fn no_center_in_refinement() {
        let p = weak(1500., 0.).p;
        let v = neighbors(p);
        assert_eq!(v.len(), 8);
        assert!(v.iter().all(|q| q.dt != 0. || q.f != 1500.));
    }
}
