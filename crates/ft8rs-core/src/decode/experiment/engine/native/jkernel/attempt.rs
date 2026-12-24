//! Observation-only cursor for the immutable JTDX subpass controller
//! (ft8rs 7271a73 lib_jtdx/ft8b/regular.rs). Each regular trial has its own
//! cursor, even in cold Graph. Nothing here controls the original loop.
//! Use the executed metric ordinal where isubp1 is private to the kernel.
use crate::decode::lib_jtdx::{ft8apset::ApMaskPlan, ft8v2::bpdecode174_91::N};
use crate::{
    capture,
    native::{current, Stage},
};
use serde_json::{json, Value};
use std::cell::RefCell;

#[derive(Default)]
struct Cursor {
    next: usize,
    next_metric: usize,
    source: &'static str,
    isubp1: Option<usize>,
    isubp2: usize,
    iaptype: i32,
    symbols: Option<ApMaskPlan>,
}
thread_local! {static ACTIVE:RefCell<Cursor>=RefCell::default();}

pub(super) fn begin() {
    if capture::enabled() || crate::intervention::active() {
        ACTIVE.with(|t| *t.borrow_mut() = Cursor::default());
    }
}
pub(super) fn metric(source: &'static str) {
    if !capture::enabled() && !crate::intervention::active() {
        return;
    }
    ACTIVE.with(|t| {
        let mut t = t.borrow_mut();
        t.next_metric += 1;
        t.source = source;
        t.isubp1 = None;
    });
}
pub(super) fn selected(plan: &Option<ApMaskPlan>) {
    #[cfg(any(test, feature = "receiver-lab"))]
    if capture::enabled() {
        ACTIVE.with(|t| t.borrow_mut().symbols = plan.clone());
        if plan.is_none() {
            current().decision(Stage::Ap, None, "no_mask");
        }
    }
}
pub(super) fn mark(isubp1: Option<usize>, isubp2: usize, iaptype: i32) {
    if !capture::enabled() && !crate::intervention::active() {
        return;
    }
    ACTIVE.with(|t| {
        let mut t = t.borrow_mut();
        t.next += 1;
        if isubp1.is_some() {
            t.isubp1 = isubp1;
        }
        t.isubp2 = isubp2;
        t.iaptype = iaptype;
    });
}
/// A fork normally has observation disabled. Track the same ordinal and
/// AP parameters during targeted recomputation without retaining answers.
pub(super) fn target() -> Option<(usize, crate::intervention::Detail)> {
    if !crate::intervention::active() {
        return None;
    }
    ACTIVE.with(|t| {
        let t = t.borrow();
        Some((
            t.next.checked_sub(1)?,
            crate::intervention::Detail::Jtdx {
                metric_id: t.next_metric.checked_sub(1)?,
                isubp1: t.isubp1,
                isubp2: t.isubp2,
                iaptype: t.iaptype,
            },
        ))
    })
}
pub(super) fn describe(meta: &mut Value) {
    let lane = current();
    let (pass, band, rank) = lane.position();
    meta["lane"] = json!(lane.label());
    meta["phase"] = json!(lane.phase());
    meta["pass"] = json!(pass);
    meta["band"] = json!(band);
    meta["rank"] = json!(rank);
    meta["fec"] = json!(lane.jtdx_fec());
    ACTIVE.with(|t| {
        let t = t.borrow();
        meta["metric_id"] = json!(t.next_metric.checked_sub(1));
        meta["metric_source"] = json!(t.source);
        meta["trial_id"] = json!(t.next.checked_sub(1));
        meta["isubp1"] = json!(t.isubp1);
        meta["isubp2"] = json!(t.isubp2);
        meta["iaptype"] = json!(t.iaptype);
    });
}

/// Save the selected **unmasked** channel before regular.rs applies AP.
/// apmag is computed from metric A, which need not be the selected source.
/// Its exact value is an input to the frozen trial replay, independent of
/// the observed masked LLR and of whether BP/OSD succeeds.
pub(super) fn bare(llr: &[f32; N], a: &[f32; N], b: &[f32; N], c: &[f32; N]) {
    if !capture::enabled() {
        return;
    }
    let symbols = ACTIVE.with(|t| t.borrow_mut().symbols.take());
    let Some(plan) = symbols else {
        current().decision(Stage::Ap, None, "pre_ap_state_unavailable");
        return;
    };
    let symbols: Vec<_> = plan
        .apmask
        .iter()
        .zip(plan.apsym)
        .enumerate()
        .filter_map(|(i, (&flag, sym))| (flag == 1).then_some((i, sym)))
        .collect();
    let mut mag = 0.0_f32;
    for &v in a {
        let abs = (2.83_f32 * v).abs();
        if abs > mag {
            mag = abs;
        }
    }
    mag *= 1.01_f32;
    let values = llr.map(|v| 2.83_f32 * v);
    let origin = if std::ptr::eq(llr, a) {
        "a"
    } else if std::ptr::eq(llr, b) {
        "b"
    } else if std::ptr::eq(llr, c) {
        "c"
    } else {
        "unknown"
    };
    let mut meta = json!({"symbols":symbols,"apmag_bits":mag.to_bits(),"selected":origin});
    describe(&mut meta);
    #[cfg(any(test, feature = "receiver-lab"))]
    capture::pcm("native_jtdx_bare", &values, meta);
}
pub(super) fn decision(reason: &'static str) {
    #[cfg(any(test, feature = "receiver-lab"))]
    if capture::enabled() {
        let trial_id = ACTIVE.with(|t| t.borrow().next.checked_sub(1));
        current().decision(Stage::Admit, trial_id, reason);
    }
}
