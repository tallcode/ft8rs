//! B24 JTDX candidate program for the ordinary and AGC lanes.
//!
//! Source map: JTDX 2a0e2be lib/ft8b.f90 via ft8rs 7271a73
//! lib_jtdx/ft8b/{mod,qso,state}.rs.
//! Only the orchestration lives here. DSP, synchronization, feedback, thresholds
//! and the sequence of blind/AP trials belong to the unmodified native kernels.
//! The experiment mounts this module under ft8b to borrow its private types.
//! A single candidate owns no session, shared history or audio of its own.

use crate::decode::lib_jtdx::ft8b::qso::{jtdx_qso_plan, qso_attempts, QsoPlan};
use crate::decode::lib_jtdx::ft8b::{
    extract_symbol_metrics, jtdx_config_calls_standard, jtdx_sync_gate, refine_qso_sync, tonesd,
    Ft8ApSet, Ft8bCandidateContext, Ft8bDecodeResult, Ft8bWorkspace, HashCallBook,
    QsoRefinementState, SignalMemory, StreamDecodeConfig, SymbolMetrics, Sync8dContext,
    SyncCandidate, Tone8Tables,
};
use crate::decode::lib_jtdx::{self as native, ft8_downsample::ComplexC, ft8_mod1, sync8, tone8};
use crate::native::{Lane, Stage};
#[cfg(any(test, feature = "receiver-lab"))]
use serde_json::json;

#[cfg(any(test, feature = "receiver-lab"))]
mod attempt;
mod cancel;
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) use cancel::replay_cancel;
mod deep;
use deep::{ft8mf1, ft8mfcq, ft8s, ft8sd, ft8sd1};
mod ft8apset;
mod ft8v2;
pub(crate) mod ports;
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) use ft8v2::replay_fec;

/// Fixed inputs of one native peak. Mutable state is deliberately passed only
/// at the operation which consumes it.
struct Candidate<'a> {
    lane: Lane,
    cfg: &'a StreamDecodeConfig,
    book: &'a HashCallBook,
    tables: &'a Tone8Tables,
    masks: &'a Ft8ApSet,
    seed: SyncCandidate,
    ctx: Ft8bCandidateContext,
    plan: QsoPlan,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn decode(
    program: &Lane,
    (band, rank): (usize, usize),
    workspace: &mut Ft8bWorkspace,
    config: &StreamDecodeConfig,
    book: &HashCallBook,
    tone8_tables: &Tone8Tables,
    ft8apset: &Ft8ApSet,
    dd8: &mut [f32],
    bank: &mut crate::foundation::JBank,
    newdat1: bool,
    candidate: SyncCandidate,
    context: Ft8bCandidateContext,
) -> Option<Ft8bDecodeResult> {
    #[cfg(not(any(test, feature = "receiver-lab")))]
    let _ = (&band, &rank);
    let lane = *program;
    let plan = lane.run(Stage::Context, || jtdx_qso_plan(config, candidate, context));
    let peak = Candidate {
        lane,
        cfg: config,
        book,
        tables: tone8_tables,
        masks: ft8apset,
        seed: candidate,
        ctx: context,
        plan,
    };
    lane.run(Stage::Down, || peak.down(workspace, dd8, bank, newdat1));
    let attempts = lane.run(Stage::Context, || qso_attempts(plan, config.nft8rxfsens));
    #[cfg(any(test, feature = "receiver-lab"))]
    if crate::capture::enabled() {
        lane.note(
            Stage::Down,
            json!({
                "pass":context.ipass,"band":band,"rank":rank,"freq":candidate.freq,
                "dt":candidate.dt,"nqso":plan.nqso,"attempts":attempts,"newdat1":newdat1,
                "virtual2":plan.lvirtual2,"virtual3":plan.lvirtual3,
            }),
        );
    }
    // Keep the native ordered guard (in particular, do not change its NaN behaviour).
    if plan.xdt0 < -4.9 || plan.xdt0 > 4.9 {
        lane.decision(Stage::Context, None, "dt_outside_window");
        return None;
    }
    let mut prior = None;
    for iqso in attempts {
        let samples = peak.samples(workspace, iqso);
        let Some(aligned) = lane.run(Stage::Align, || peak.align(samples, iqso, prior.as_ref()))
        else {
            lane.decision(Stage::Align, None, "no_refinement");
            continue;
        };
        #[cfg(any(test, feature = "receiver-lab"))]
        if crate::capture::enabled() {
            lane.note(
                Stage::Align,
                json!({
                    "pass":context.ipass,"band":band,"rank":rank,"iqso":iqso,
                    "freq":aligned.refined_freq,"dt":aligned.refined_dt,"ibest":aligned.ibest,
                }),
            );
        }
        let symbols = lane.run(Stage::Soft, || {
            extract_symbol_metrics(&aligned.cd0, aligned.ibest, config, context)
        });
        if let Some(decoded) = peak.resolve(iqso, &aligned, &symbols, &mut workspace.signal_memory)
        {
            if context.lsubtract {
                lane.run(Stage::Cancel, || {
                    peak.cancel(workspace, dd8, iqso, aligned.ibest, &decoded)
                });
            }
            lane.decision(Stage::Admit, None, "candidate_accepted");
            return Some(decoded);
        }
        prior = Some(aligned);
    }
    lane.decision(Stage::Candidate, None, "attempts_exhausted");
    None
}

impl Candidate<'_> {
    fn down(
        &self,
        ws: &mut Ft8bWorkspace,
        raw: &[f32],
        bank: &mut crate::foundation::JBank,
        fresh: bool,
    ) {
        ws.downsample_out = bank.down(
            raw,
            fresh,
            self.seed.freq,
            self.plan.nqso,
            self.ctx.lhighsens,
            &mut ws.lsubtracted,
            &mut ws.npos,
            &ws.freqsub,
        );
    }

    fn samples<'b>(&self, ws: &'b Ft8bWorkspace, iqso: usize) -> &'b ComplexC {
        let channels = &ws.downsample_out;
        match iqso {
            2 | 3 if self.plan.lvirtual3 => &channels.c3,
            2 | 3 => &channels.c2,
            _ => &channels.c0,
        }
    }

    fn deep_sync(&self) -> bool {
        self.cfg.lft8lowth || self.cfg.lft8subpass || self.cfg.swl
    }

    /// For native trial 3 only the sample cursor advances. Trial 4 can use
    /// the last refinement verbatim. Both refer to a failed earlier trial.
    fn align(
        &self,
        samples: &ComplexC,
        iqso: usize,
        prior: Option<&QsoRefinementState>,
    ) -> Option<QsoRefinementState> {
        match (iqso, prior) {
            (4, _) if !self.deep_sync() => return prior.cloned(),
            (3, Some(previous)) => {
                let mut next = previous.clone();
                next.ibest += 1;
                return Some(next);
            }
            _ => {}
        }
        let ctx = self.ctx;
        let templates = if iqso == 4 {
            ctx.sd_msg
                .as_ref()
                .and_then(|msg| tonesd(msg.as_str(), ctx.sd_lcq))
        } else {
            None
        };
        let sync = Sync8dContext {
            ipass: ctx.ipass,
            lastsync: false,
            iqso,
            lcq: iqso == 4 && ctx.sd_lcq,
            lcallsstd: jtdx_config_calls_standard(self.cfg),
            lcqcand: ctx.lcqcand,
            tonesd: templates.as_ref(),
            csynce: if matches!(iqso, 2 | 3) {
                self.tables.csynce.as_ref()
            } else {
                None
            },
        };
        Some(aligned(samples, self.seed, iqso, self.plan.xdt0, sync))
    }

    fn resolve(
        &self,
        iqso: usize,
        aligned: &QsoRefinementState,
        symbols: &SymbolMetrics,
        memory: &mut SignalMemory,
    ) -> Option<Ft8bDecodeResult> {
        let f = aligned.refined_freq;
        let dt = aligned.refined_dt;
        match iqso {
            2..=4 => {
                let hit = ports::hint_trial(self, symbols, aligned, iqso);
                if hit.is_none() {
                    self.lane.decision(Stage::Deep, None, "hint_no_hit");
                }
                hit
            }
            _ => {
                let Some(gate) = self.lane.run(Stage::Admit, || {
                    jtdx_sync_gate(symbols, self.cfg, self.ctx, f, dt)
                }) else {
                    self.lane.decision(Stage::Admit, None, "sync_gate_rejected");
                    return None;
                };
                #[cfg(any(test, feature = "receiver-lab"))]
                attempt::begin();
                ports::regular_trial(self, symbols, aligned, gate, memory)
            }
        }
    }
}

use crate::foundation::{Port, Registry};
use native::{tone8::CsyncE, tonesd::TonesdTemplates};
crate::foundation::wire::fields!(QsoRefinementState, cd0, ibest, refined_freq, refined_dt);
crate::foundation::wire::fields!(CsyncE, re, im);
crate::foundation::wire::fields!(
    TonesdTemplates,
    csyncsd_re,
    csyncsd_im,
    csyncsdcq_re,
    csyncsdcq_im
);
type SyncInput = (
    ComplexC,
    SyncCandidate,
    usize,
    f32,
    (usize, bool, usize, bool, bool, bool),
    Option<TonesdTemplates>,
    Option<CsyncE>,
);
const ALIGN: Port<SyncInput, QsoRefinementState> = Port::new("align.jtdx");
pub(crate) fn register(r: &mut Registry) {
    r.add(&ALIGN, "jtdx.refine.v1", |(iq, seed, n, dt, ctx, sd, e)| {
        let (ipass, lastsync, iqso, lcq, lcallsstd, lcqcand) = *ctx;
        refine_qso_sync(
            iq,
            *seed,
            *n,
            *dt,
            Sync8dContext {
                ipass,
                lastsync,
                iqso,
                lcq,
                lcallsstd,
                lcqcand,
                tonesd: sd.as_ref(),
                csynce: e.as_ref(),
            },
        )
    });
}
pub(in crate::decode::lib_jtdx::ft8b) fn aligned(
    iq: &ComplexC,
    seed: SyncCandidate,
    n: usize,
    dt: f32,
    c: Sync8dContext,
) -> QsoRefinementState {
    ALIGN.run((
        iq.clone(),
        seed,
        n,
        dt,
        (c.ipass, c.lastsync, c.iqso, c.lcq, c.lcallsstd, c.lcqcand),
        c.tonesd.cloned(),
        c.csynce.cloned(),
    ))
}
