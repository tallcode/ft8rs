//! Compile native pass blocks to one ordered command stream. Sources:
//! JTDX lib/ft8_decode.f90, ft8rs lib_jtdx/{ft8_decode,sync8,mod}.rs.
//! Logical sections share this owner's residual but keep separate FFT and
//! signal banks. A block boundary applies one time shift for *all* sections.

use super::*;
use ft8_decode::{JtdxPass, SubtractPolicy};
use sync8::{Sync8Config, SyncCandidate};

pub(super) struct Plan {
    steps: Vec<Step>,
    total: usize,
}

enum Step {
    Shift(usize),
    Visit(Box<Window>),
}

pub(super) struct Window {
    pub(super) config: StreamDecodeConfig,
    pub(super) pass: JtdxPass,
    pub(super) total: usize,
    pub(super) section: JtdxDecodeBand,
}

impl Plan {
    pub(super) fn compile(owner: &mut Owner) -> Self {
        let schedule = ft8_decode::decode_passes(&owner._config, owner._state.avexdt);
        let total = schedule.len();
        let bands = jtdx_decode_bands(&owner._config);
        owner.ensure_ft8b_workspaces(bands.len());
        owner
            .ft8b_workspaces
            .iter_mut()
            .for_each(ft8b::Ft8bWorkspace::begin_slot);

        let mut steps = Vec::new();
        for block in jtdx_pass_blocks(&schedule) {
            steps.push(Step::Shift(block[0].ipass));
            for &section in &bands {
                steps.extend(block.iter().map(|&pass| {
                    let config = StreamDecodeConfig {
                        nfa: f64::from(section.nfa),
                        nfb: f64::from(section.nfb),
                        ..owner._config.clone()
                    };
                    Step::Visit(Box::new(Window {
                        config,
                        section,
                        pass,
                        total,
                    }))
                }));
            }
        }
        Self { steps, total }
    }

    pub(super) fn execute(
        self,
        frame: &mut Frame<'_>,
        time: &SlotTimestamp,
        first: usize,
    ) -> Result<(), String> {
        #[cfg(not(any(test, feature = "receiver-lab")))]
        let _ = (&time,);
        let lane = frame.program;
        // Pass 7 restores its own half-sample shift of the pre-4 residual.
        // No shifted samples or cancellation state escape the slot.
        let mut alternate = None;
        if !matches!(first, 1 | 4) || first > self.total {
            return Err("unavailable JTDX block start".into());
        }
        let cursor = self
            .steps
            .iter()
            .position(|s| matches!(s,Step::Shift(k) if *k==first))
            .ok_or("missing JTDX round cursor")?;
        for step in self.steps.into_iter().skip(cursor) {
            match step {
                Step::Shift(ipass) => lane.run(Stage::Shift, || {
                    if ipass == 4 && first == 1 {
                        #[cfg(any(test, feature = "receiver-lab"))]
                        super::round::save(frame, time);
                    }
                    apply_pass_sample_shift(
                        &mut frame.owner._state.dd8,
                        &mut alternate,
                        ipass,
                        self.total,
                    );
                }),
                Step::Visit(window) => {
                    lane.visit(window.pass.ipass, window.section.index, || {
                        window.visit(frame)
                    })?;
                }
            }
        }
        Ok(())
    }
}

impl Window {
    pub(super) fn subtract(&self) -> bool {
        self.pass.subtract == SubtractPolicy::Enabled
    }

    pub(super) fn high_sensitivity(&self, score: f32) -> bool {
        // Inline condition in lib_jtdx/mod.rs, decode_pass_band. Native
        // comparisons are strict; this only selects the downsampling mode.
        score < 1.9 || (matches!(self.pass.ipass, 2 | 4 | 6) && score < 3.15)
    }

    fn settings(&self, state: &ft8_mod1::Ft8Mod1) -> Sync8Config {
        Sync8Config {
            nfa: self.section.nfa,
            nfb: self.section.nfb,
            nfawide: state.nfawide,
            nfbwide: state.nfbwide,
            lqsothread: (self.config.nfa..=self.config.nfb).contains(&self.config.nfqso),
            lagcc: state.lagcc,
            lagccbail: state.lagccbail,
            ..self.pass.sync8
        }
    }

    fn scan(&self, frame: &mut Frame<'_>) -> Vec<SyncCandidate> {
        let lane = frame.program;
        let state = &frame.owner._state;
        let settings = self.settings(state);
        lane.scan_agc(settings.lagcc, settings.lagccbail);
        #[cfg(any(test, feature = "receiver-lab"))]
        lane.audio(&state.dd8);
        // Native zero-sync QSO probes keep their absolute rank here.
        let peaks = lane.scan(
            || crate::foundation::scan_jtdx(&state.dd8, settings),
            |p| (f64::from(p.freq), f64::from(p.dt), f64::from(p.sync)),
        );
        #[cfg(any(test, feature = "receiver-lab"))]
        if crate::capture::enabled() {
            lane.note(
                Stage::Pass,
                json!({
                    "ipass": self.pass.ipass, "npass": self.total,
                    "nfa": settings.nfa, "nfb": settings.nfb,
                    "syncmin": settings.syncmin, "subtract": lane.enabled(Stage::Cancel) && self.subtract(),
                    "agc_requested": settings.lagcc, "agc_bail": settings.lagccbail,
                    "avexdt": state.avexdt, "n": peaks.len(),
                    "cq": peaks.iter().map(|p| p.lcq()).collect::<Vec<_>>(),
                    "sort_metric": peaks.iter().map(|p| p.sort_metric).collect::<Vec<_>>(),
                }),
            );
        }
        peaks
    }

    fn visit(&self, frame: &mut Frame<'_>) -> Result<(), String> {
        let lane = frame.program;
        let band = self.section.index;
        frame.owner.ft8b_workspaces[band].new_pass();
        let peaks = self.scan(frame);
        let mut bank = crate::foundation::JBank::default();
        for (rank, peak) in peaks.into_iter().enumerate() {
            lane.index(rank);
            let context = lane.run(Stage::Context, || frame.context(self, peak));
            let owner = &mut *frame.owner;
            let result = lane.candidate(rank, || {
                super::super::kernel::decode(
                    &lane,
                    (band, rank),
                    &mut owner.ft8b_workspaces[band],
                    &self.config,
                    &owner.book,
                    &owner.tone8_tables,
                    &owner.ft8apset,
                    &mut owner._state.dd8,
                    &mut bank,
                    rank == 0,
                    peak,
                    context,
                )
            });
            if let Some(hit) = result {
                frame.dispatch(self, peak, context, hit)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn b24_jtdx_plan_preserves_section_order_shift_and_subtraction() {
        for cycles in 1..=3 {
            let cfg = StreamDecodeConfig {
                jtdx_threads: 4,
                ..Default::default()
            };
            let mut owner = build(cfg, &Lane::jtdx(false));
            owner._config.nft8cycles = cycles;
            owner._config.nft8swlcycles = cycles;
            let sections = jtdx_decode_bands(&owner._config);
            let plan = Plan::compile(&mut owner);
            assert_eq!(plan.total, 3 * cycles);
            let mut cursor = plan.steps.into_iter();
            for start in (1..=plan.total).step_by(3) {
                assert!(matches!(cursor.next(), Some(Step::Shift(pass)) if pass == start));
                for band in &sections {
                    for i in start..start + 3 {
                        let Some(Step::Visit(window)) = cursor.next() else {
                            panic!("missing pass")
                        };
                        assert_eq!((window.section.index, window.pass.ipass), (band.index, i));
                        assert_eq!(window.config.nfa, f64::from(band.nfa));
                        assert_eq!(window.config.nfb, f64::from(band.nfb));
                        assert_eq!(
                            window.subtract(),
                            ft8_decode::subtract_policy(&owner._config, i, plan.total)
                                == SubtractPolicy::Enabled
                        );
                        assert!(window.high_sensitivity(1.89));
                        assert_eq!(window.high_sensitivity(1.9), matches!(i, 2 | 4 | 6));
                        assert!(!window.high_sensitivity(3.15));
                    }
                }
            }
            assert!(cursor.next().is_none());
        }
    }
}
