//! Terminal DSP uses only the sealed baseline. It may compute during SIC,
//! but its FIFO is consumed only after the existing workers have published.
use super::*;
use crate::decode::experiment::{self, ExperimentInput, PolarApContext};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Pass {
    Impulse,
    Drift,
    Polar,
}
impl Pass {
    #[cfg(feature = "receiver-lab")]
    #[expect(dead_code, reason = "adapter for archived receiver comparisons")]
    pub(super) fn duplicate(self, old: &StreamDecodedMessage, row: &StreamDecodedMessage) -> bool {
        same_signal(old, row)
            || (matches!(self, Self::Polar)
                && old.itone == row.itone
                && (old.dt - row.dt).abs() < 0.3
                && (old.freq - row.freq).abs() < 12.5)
    }
}

pub(super) struct Job<'a> {
    pub samples: &'a [f32],
    pub baseline: Vec<StreamDecodedMessage>,
    pub config: &'a StreamDecodeConfig,
    pub deadline: Instant,
    pub cache: &'a Cache,
    pub previous: ExperimentDiagnostics,
}

impl Job<'_> {
    pub(super) fn run(
        self,
        mut emit: impl FnMut(Pass, &StreamDecodedMessage) -> bool,
    ) -> Result<Option<ExperimentDiagnostics>, String> {
        let Self {
            samples,
            baseline,
            config,
            deadline,
            cache,
            previous,
        } = self;
        let input = || ExperimentInput {
            samples,
            baseline: &baseline,
            low: config.nfa,
            high: config.nfb,
            deadline,
        };
        let context = PolarApContext {
            enabled: config.lft8apon,
            mycall: config.mycall.as_deref(),
            hiscall: config.hiscall.as_deref(),
            tails: matches!(config.nQSOProgress, 3 | 4),
            frequency: config.nfqso,
            width: config.napwid,
        };
        let mut latest = None;
        for pass in [Pass::Impulse, Pass::Drift, Pass::Polar] {
            let mut live = true;
            let mut forward = |row: &StreamDecodedMessage| {
                // A failed callback suppresses subsequent passes, but the
                // current pass still contributes passive observations.
                live &= emit(pass, row);
            };
            let prev = latest.as_ref().unwrap_or(&previous);
            let next = guard_worker(|| {
                Ok(match pass {
                    Pass::Impulse => experiment::recover_impulses(
                        samples,
                        config.nfa,
                        config.nfb,
                        deadline,
                        prev,
                        &mut forward,
                    ),
                    Pass::Drift => experiment::recover_drift(input(), prev, &mut forward),
                    Pass::Polar => {
                        experiment::recover_polar(cache, input(), context, prev, &mut forward)
                    }
                })
            })?;
            if let Some(report) = next {
                latest = Some(report);
            }
            if !live {
                break;
            }
        }
        Ok(latest)
    }
}
