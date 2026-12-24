//! B25. Regular FT8 solver ports shared by native controllers and the replay
//! workbench. Adapters only, all numerical work is delegated to ft8rs 7271a73
//! lib_wsjtx_plus/ft8/{bpdecode174_91,decode174_91}.rs and
//! lib_jtdx/ft8v2/{bpdecode174_91,osd174_91,chkcrc14a}.rs.
//!
//! Cache the result of one complete, immutable solver invocation. Never share
//! caller-specific attempt order, gates, priors, evidence or commit rights.
use crate::decode::{
    decode174_91::DecodeResult,
    lib_jtdx::ft8v2::{
        self,
        bpdecode174_91::{BpDecodeResult, N},
    },
    lib_wsjtx_plus::{decode174_91::decode174_91, ft8_decode::b24 as plus},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PlusFec {
    #[default]
    Plus,
    Jtdx,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum JtdxFec {
    #[default]
    Jtdx,
    /// The independent Plus BP port has the same hard-decision ABI at
    /// dmin=0. Only JTDX OSD supplies the signed errors and dmin required
    /// by the native acceptance tests, so OSD stays a separate port.
    PlusBp,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Solver {
    Bp,
    Osd,
}

pub(crate) fn binding<T: serde::de::DeserializeOwned + Default>(meta: &Value) -> Result<T, String> {
    match meta.get("fec") {
        Some(v) => serde_json::from_value(v.clone()).map_err(|e| e.to_string()),
        None => Ok(T::default()), // legacy B24 numerical input
    }
}

fn plus_from_jtdx(hit: BpDecodeResult) -> Option<DecodeResult> {
    // OSD represents a failed CRC using a negative count. Even with zero
    // hard errors the sign is ambiguous. Always check the underlying bits.
    if hit.nharderror < 0 || !ft8v2::chkcrc14a::chkcrc14a(&hit.cw[..91]) {
        return None;
    }
    Some(DecodeResult {
        message91: hit.cw[..91].to_vec(),
        cw: hit.cw.to_vec(),
        nharderrors: hit.nharderror as usize,
    })
}
fn jtdx_from_plus_bp(hit: DecodeResult) -> BpDecodeResult {
    BpDecodeResult {
        message77: hit.message91[..77].try_into().expect("77 payload bits"),
        cw: hit.cw.try_into().expect("174 code bits"),
        nharderror: hit.nharderrors as isize,
        dmin: 0.0, // BP invariant, see lib_jtdx/ft8v2/bpdecode174_91.rs
    }
}

impl JtdxFec {
    pub(crate) fn solve(
        self,
        solver: Solver,
        llr: &[f32; N],
        mask: &[i8; N],
        parameter: usize,
    ) -> Option<BpDecodeResult> {
        match (solver, self) {
            (Solver::Bp, Self::PlusBp) => {
                plus::plus_bp(&llr.map(f64::from), mask, parameter).map(jtdx_from_plus_bp)
            }
            (Solver::Bp, Self::Jtdx) => ft8v2::bpdecode174_91::bpdecode174_91(llr, mask, parameter),
            (Solver::Osd, _) if crate::live::skip_osd() => None,
            (Solver::Osd, _) => ft8v2::osd174_91::osd174_91(llr, mask, parameter),
        }
    }

    pub(crate) fn implementation(self, solver: Solver) -> &'static str {
        match (solver, self) {
            (Solver::Bp, Self::PlusBp) => "plus.bp.f32.v1",
            (Solver::Bp, Self::Jtdx) => "jtdx.bp.f32.v1",
            (Solver::Osd, _) => "jtdx.osd.f32.v1",
        }
    }

    pub(crate) fn live(
        self,
        solver: Solver,
        llr: &[f32; N],
        mask: &[i8; N],
        parameter: usize,
    ) -> (Option<BpDecodeResult>, bool) {
        if crate::foundation::failed() {
            return (None, false);
        }
        // B33: leave BP and the Plus/NN OSD providers untouched.
        if solver == Solver::Osd && crate::live::skip_osd() {
            return (None, false);
        }
        let p = solver.port();
        checked(
            p.checked((*llr, *mask, parameter), Some(self.implementation(solver))),
            FecResult::jtdx,
        )
    }
    pub(crate) fn selected(self, solver: Solver) -> &'static str {
        solver.port().selected(self.implementation(solver))
    }
    #[cfg(any(test, feature = "receiver-lab"))]
    pub(crate) fn frozen(
        self,
        meta: &Value,
        solver: Solver,
        llr: &[f32; N],
        mask: &[i8; N],
        n: usize,
    ) -> Result<Option<BpDecodeResult>, String> {
        let id = meta["implementation"]
            .as_str()
            .unwrap_or(self.implementation(solver));
        solver
            .port()
            .frozen(id, (*llr, *mask, n))?
            .map(FecResult::jtdx)
            .transpose()
    }
}

impl PlusFec {
    pub(crate) fn solve(
        self,
        llr: &[f64; N],
        mask: &[i8; N],
        maxosd: isize,
    ) -> Option<DecodeResult> {
        match self {
            Self::Plus => decode174_91(llr, mask, maxosd),
            Self::Jtdx => {
                // This binding explicitly selects the JTDX channel decoder.
                // A Plus OSD allowance enables one unassisted JTDX depth-3
                // fallback on the same channel. No invented BP posteriors.
                let input = llr.map(|v| v as f32);
                if !input.iter().all(|v| v.is_finite()) {
                    return None;
                }
                JtdxFec::Jtdx
                    .solve(Solver::Bp, &input, mask, 30)
                    .or_else(|| {
                        if maxosd < 0 {
                            None
                        } else {
                            JtdxFec::Jtdx.solve(Solver::Osd, &input, mask, 3)
                        }
                    })
                    .and_then(plus_from_jtdx)
            }
        }
    }

    pub(crate) fn implementation(self) -> &'static str {
        match self {
            Self::Plus => "plus.bp_osd.f64.v1",
            Self::Jtdx => "jtdx.channel.f64_to_f32.v1",
        }
    }

    pub(crate) fn live(
        self,
        llr: &[f64; N],
        mask: &[i8; N],
        maxosd: isize,
    ) -> (Option<DecodeResult>, bool) {
        if crate::foundation::failed() {
            return (None, false);
        }
        checked(
            PLUS.checked(
                (*llr, *mask, maxosd, plus::plus_reference_mode()),
                Some(self.implementation()),
            ),
            FecResult::plus,
        )
    }
    pub(crate) fn selected(self) -> &'static str {
        PLUS.selected(self.implementation())
    }
    #[cfg(any(test, feature = "receiver-lab"))]
    pub(crate) fn frozen(
        self,
        meta: &Value,
        llr: &[f64; N],
        mask: &[i8; N],
        n: isize,
    ) -> Result<Option<DecodeResult>, String> {
        let id = meta["implementation"]
            .as_str()
            .unwrap_or(self.implementation());
        PLUS.frozen(id, (*llr, *mask, n, plus::plus_reference_mode()))?
            .map(FecResult::plus)
            .transpose()
    }
}
impl Solver {
    fn port(self) -> &'static Port<JInput, Option<crate::flow::public::FecResult>> {
        match self {
            Self::Bp => &BP,
            Self::Osd => &OSD,
        }
    }
}
/// Only the fixed word and observed diagnostics cross the solver boundary.
/// Negative hard errors are an explicit native rejection. None is a real miss.
#[derive(Clone, Debug)]
pub(crate) struct FecResult {
    pub cw: [u8; N],
    pub hard: isize,
    pub distance: Option<f32>,
}
crate::foundation::wire::fields!(FecResult, cw, hard, distance);
impl FecResult {
    fn validate(&self) -> Result<(), String> {
        if self.hard.unsigned_abs() > N
            || self.cw.iter().any(|&x| x > 1)
            || self.distance.is_some_and(|x| !x.is_finite())
        {
            return Err("invalid hard decision or distance".into());
        }
        Ok(())
    }
    fn from_jtdx(v: BpDecodeResult) -> Self {
        Self {
            cw: v.cw,
            hard: if v.message77 == v.cw[..77] {
                v.nharderror
            } else {
                isize::MIN
            },
            distance: Some(v.dmin),
        }
    }
    fn from_plus(v: DecodeResult) -> Self {
        let valid = v.cw.len() == N && v.message91 == v.cw[..91] && v.nharderrors <= N;
        Self {
            cw: v.cw.try_into().unwrap_or([2; N]),
            hard: if valid {
                v.nharderrors as isize
            } else {
                isize::MIN
            },
            distance: None,
        }
    }
    fn jtdx(self) -> Result<BpDecodeResult, String> {
        self.validate()?;
        Ok(BpDecodeResult {
            cw: self.cw,
            message77: std::array::from_fn(|i| self.cw[i]),
            nharderror: self.hard,
            dmin: self.distance.ok_or("missing JTDX diagnostic")?,
        })
    }
    fn plus(self) -> Result<DecodeResult, String> {
        self.validate()?;
        Ok(DecodeResult {
            message91: self.cw[..91].to_vec(),
            cw: self.cw.to_vec(),
            nharderrors: self
                .hard
                .try_into()
                .map_err(|_| "signed rejection on Plus port")?,
        })
    }
}
fn checked<T>(
    v: Result<(Option<FecResult>, bool), String>,
    decode: fn(FecResult) -> Result<T, String>,
) -> (Option<T>, bool) {
    match v.and_then(|(x, h)| Ok((x.map(decode).transpose()?, h))) {
        Ok(pair) => pair,
        Err(e) => {
            crate::foundation::invalid("fec", &e);
            (None, false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn b25_ports_preserve_cw_and_both_input_domains() {
        let message = crate::decode::packjt77::pack77("CQ K1ABC FN20");
        let word = crate::decode::encode174_91::encode174_91(&message);
        let input: [f32; N] = std::array::from_fn(|i| if word[i] == 1 { 7.0 } else { -7.0 });
        for backend in [PlusFec::Plus, PlusFec::Jtdx] {
            let actual = backend.live(&input.map(f64::from), &[0; N], 2).0.unwrap();
            assert_eq!(actual.cw, word);
            assert_eq!(actual.message91, word[..91]);
        }
        for backend in [JtdxFec::Jtdx, JtdxFec::PlusBp] {
            let actual = backend.live(Solver::Bp, &input, &[0; N], 30).0.unwrap();
            assert_eq!(actual.cw.as_slice(), word.as_slice());
            assert_eq!(actual.dmin.to_bits(), 0);
        }
        assert_ne!(
            JtdxFec::PlusBp.implementation(Solver::Bp),
            JtdxFec::Jtdx.implementation(Solver::Bp)
        );
        assert_eq!(
            JtdxFec::PlusBp.implementation(Solver::Osd),
            JtdxFec::Jtdx.implementation(Solver::Osd)
        );
    }
    #[test]
    fn b25_solver_cache_preserves_signed_rejection_and_distance() {
        let hit = BpDecodeResult {
            cw: [0; N],
            message77: [0; 77],
            nharderror: -16,
            dmin: -0.0,
        };
        use crate::foundation::wire::Wire;
        let bytes = FecResult::from_jtdx(hit).bytes();
        let decoded = FecResult::decode(&bytes).unwrap().jtdx().unwrap();
        assert_eq!(decoded.nharderror, -16);
        assert_eq!(decoded.dmin.to_bits(), (-0.0f32).to_bits());
        assert!(plus_from_jtdx(decoded).is_none());
        assert!(FecResult::decode(&bytes[..N]).is_none());
        assert!(FecResult::decode(&bytes).unwrap().plus().is_err());
        assert!(FecResult {
            cw: [2; N],
            hard: 0,
            distance: None
        }
        .plus()
        .is_err());
    }
}

use crate::foundation::{Port, Registry};
type JInput = ([f32; N], [i8; N], usize);
const BP: Port<JInput, Option<crate::flow::public::FecResult>> = Port::new("fec.bp");
const OSD: Port<JInput, Option<crate::flow::public::FecResult>> = Port::new("fec.osd");
type PlusInput = ([f64; N], [i8; N], isize, bool);
const PLUS: Port<PlusInput, Option<FecResult>> = Port::new("fec.channel");
pub(crate) fn register(r: &mut Registry) {
    use JtdxFec::*;
    r.add(&NN_BP, "nn.bp.v1", |(y, h)| {
        let mut history = *h;
        let word = channel::bp(y, history.as_mut());
        (word, history)
    });
    r.add(&NN_OSD, "nn.osd.v1", |(y, n)| channel::osd(y, *n));
    r.add(&CLASSIC_OSD, "wsjt.osd.v1", |(y, m, n)| {
        crate::decode::osd174_91::osd_decode174_91(y, m, *n).map(FecResult::from_plus)
    });
    r.add(&BP, Jtdx.implementation(Solver::Bp), |(x, m, n)| {
        Jtdx.solve(Solver::Bp, x, m, *n).map(FecResult::from_jtdx)
    });
    r.variant(&BP, PlusBp.implementation(Solver::Bp), |(x, m, n)| {
        PlusBp.solve(Solver::Bp, x, m, *n).map(FecResult::from_jtdx)
    });
    r.add(&OSD, Jtdx.implementation(Solver::Osd), |(x, m, n)| {
        Jtdx.solve(Solver::Osd, x, m, *n).map(FecResult::from_jtdx)
    });
    r.add(&PLUS, PlusFec::Plus.implementation(), |(x, m, n, _)| {
        PlusFec::Plus.solve(x, m, *n).map(FecResult::from_plus)
    });
    r.variant(&PLUS, "wsjt.channel.v1", |(y, m, n, _)| {
        crate::decode::decode174_91::decode174_91(y, m, *n).map(FecResult::from_plus)
    });
    r.variant(&PLUS, PlusFec::Jtdx.implementation(), |(x, m, n, _)| {
        PlusFec::Jtdx.solve(x, m, *n).map(FecResult::from_plus)
    });
}

use crate::decode::experiment::neural::channel::{self, Word};
type History = [[f32; 174]; 2];
type BpOutput = (Option<Word>, Option<History>);
const NN_BP: Port<(Vec<f32>, Option<History>), BpOutput> = Port::new("fec.nn.bp");
type ScoredWord = (Word, f64);
const NN_OSD: Port<(Vec<f32>, usize), Option<ScoredWord>> = Port::new("fec.nn.osd");
const CLASSIC_OSD: Port<(Vec<f32>, Vec<i8>, usize), Option<FecResult>> = Port::new("fec.wsjt.osd");
pub(crate) fn classic(y: &[f64], m: &[i8], n: isize) -> Option<DecodeResult> {
    let out = PLUS.checked(
        (
            y.try_into().ok()?,
            m.try_into().ok()?,
            n,
            plus::plus_reference_mode(),
        ),
        Some("wsjt.channel.v1"),
    );
    checked(out, FecResult::plus).0
}
pub(crate) fn classic_osd(y: &[f32], m: &[i8], n: usize) -> Option<DecodeResult> {
    checked(
        CLASSIC_OSD.checked((y.to_vec(), m.to_vec(), n), None),
        FecResult::plus,
    )
    .0
}
pub(crate) fn nn_bp(y: &[f32], h: Option<&mut History>) -> Option<Word> {
    let (word, saved) = NN_BP.run((y.to_vec(), h.as_deref().copied()));
    if let (Some(dst), Some(value)) = (h, saved) {
        *dst = value
    }
    word
}
pub(crate) fn nn_osd(y: &[f32], n: usize) -> Option<(Word, f64)> {
    NN_OSD.run((y.to_vec(), n))
}

#[test]
fn b27_invalid_output_marks_comparison_and_does_not_fall_back() {
    let (hit, used) = checked(Err("truncated".into()), FecResult::plus);
    assert!(hit.is_none() && !used);
    assert!(crate::foundation::check().is_err());
    assert!(crate::foundation::check().is_ok());
    let (hit, used) = checked(Ok((None, true)), FecResult::plus);
    assert!(hit.is_none() && used);
    assert!(crate::foundation::check().is_ok());
}
