//! B24 JTDX recipe. Mounted as a child of the experiment's lib_jtdx.
//!
//! Source contracts: ft8rs 7271a73 lib_jtdx/{mod,history,ft8_decode}.rs,
//! JTDX 2a0e2bea lib/{decoder,ft8_decode,ft8b}.f90. A session supplies
//! storage and unchanged leaf functions. No receiver entry point is used.
//! Raw, AGC and a disposable SIC view share this program, never the storage.

use super::*;
use crate::native::{Lane, Stage};
#[cfg(any(test, feature = "receiver-lab"))]
use serde_json::{json, Value};

mod admission;
#[cfg(any(test, feature = "receiver-lab"))]
mod checkpoint;
mod memory;
mod passes;
#[cfg(any(test, feature = "receiver-lab"))]
mod round;
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) use round::resume;

#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) use checkpoint::{restore, snapshot};

type Owner = JtdxStreamDecodeSession;
type Row = StreamDecodedWithProvenance;

/// Bind the configured inputs after the high-sensitivity initializer (which
/// otherwise forces 3 cycles and regular AP on). Defaults reproduce it exactly.
pub(crate) fn build(mut cfg: StreamDecodeConfig, program: &Lane) -> Owner {
    cfg.nagcc = program.agc();
    let mut owner = crate::stream::session::seeded_jtdx_session(cfg);
    owner._config.lft8apon = program.ap();
    owner._config.nft8cycles = program.cycles();
    owner._config.nft8swlcycles = program.cycles();
    owner._state.nft8cycles = program.cycles();
    owner._state.nft8swlcycles = program.cycles();
    owner
}

/// The candidate transaction borrows its owner exclusively until delivery.
/// Time averaging needs every accepted native row, including any row the
/// downstream Hybrid delivery policy elects to suppress.
struct Frame<'a> {
    owner: &'a mut Owner,
    program: Lane,
    interval: IntervalKind,
    decoded: Vec<StreamDecodedMessage>,
    emit: &'a mut dyn FnMut(&Row) -> Result<(), String>,
}

pub(crate) fn receive(
    owner: &mut Owner,
    program: &Lane,
    time: &SlotTimestamp,
    audio: &[f32],
    mut emit: impl FnMut(&Row) -> Result<(), String>,
) -> Result<Vec<Row>, String> {
    if !(1..=3).contains(&program.cycles())
        || owner._config.nagcc != program.agc()
        || owner._config.lft8apon != program.ap()
        || owner._config.nft8cycles != program.cycles()
        || owner._config.nft8swlcycles != program.cycles()
    {
        return Err("incompatible JTDX session and program".into());
    }
    // Cold history is a lifetime choice. Scratch state remains live for all
    // passes. A disposable SIC owner may already contain caller-provided seeds.
    if !program.enabled(Stage::History) && !program.sic() {
        *owner = build(owner._config.clone(), program);
    }
    let mut frame = Frame {
        owner,
        program: *program,
        interval: IntervalKind::from_timestamp(time),
        decoded: Vec::new(),
        emit: &mut emit,
    };
    frame.prepare(audio);
    let plan = program.run(Stage::Passes, || passes::Plan::compile(frame.owner));
    plan.execute(&mut frame, time, 1)?;
    #[cfg(any(test, feature = "receiver-lab"))]
    round::done(&frame);
    program.run(Stage::Finish, || frame.finish());
    Ok(std::mem::take(&mut frame.owner.last_provenance))
}

#[cfg(test)]
mod tests;
