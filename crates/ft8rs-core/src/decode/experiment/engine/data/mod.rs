//! Shared identifiers for named algorithm bindings. No batch numbers.
use serde::Serialize;
#[derive(serde::Deserialize, Clone, Copy, Debug, Hash, PartialEq, Eq, Serialize)]
pub(crate) enum Map {
    Amp,
    Block,
    Phase,
    MaxLog,
    PlusA,
    PlusB,
    PlusC,
    PlusD,
    PlusE,
    CsA,
    CsB,
    CsC,
    CsD,
    CsrA,
    CsrB,
    CsrC,
    CsrD,
    #[serde(rename = "phase40")]
    Phase40,
    #[serde(rename = "phase16")]
    Phase16,
    #[serde(rename = "phase90")]
    Phase90,
    Double,
    Triple,
    Robust,
    Blend,
}
#[derive(serde::Deserialize, Clone, Copy, Debug, Hash, PartialEq, Eq, Serialize)]
pub(crate) enum Align {
    Local,
    Plus,
}
#[derive(serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) enum Decoder {
    Plus,
    Jtdx,
    Ft8Ldpc,
    Fms,
    PbOsd,
    Wu2007,
}
impl Decoder {
    pub const COUNT: usize = Self::Wu2007 as usize + 1;
    pub fn external(self) -> Option<crate::flow::Fec> {
        use crate::flow::Fec;
        match self {
            Self::Plus | Self::Jtdx => None,
            Self::Ft8Ldpc => Some(Fec::Ft8Ldpc),
            Self::Fms => Some(Fec::Fms),
            Self::PbOsd => Some(Fec::PbOsd),
            Self::Wu2007 => Some(Fec::Wu2007),
        }
    }
}
#[derive(serde::Deserialize, Debug, Copy, Clone, Serialize, Eq, PartialEq, Hash)]
pub(crate) enum Front {
    Local,
    Plus,
    Jtdx,
}
#[derive(serde::Deserialize, Clone, Copy, Debug, PartialEq, Serialize)]
pub(crate) enum Refine {
    Field,
    Local,
    Plus,
}

// B11 shared wire guard. Input has passed the codeword length check.
pub(crate) fn conflicting_type4(cw: &[u8]) -> bool {
    // ft8rs 7271a73 lib_wsjtx/77bit/packjt77.rs::try_pack_type4 and
    // decode_rpt. Type 4 CQ has no third token. The permissive unpacker
    // hides a nonzero report (RRR, RR73 or 73) when icq is set. Reject
    // that contradiction before the graph records a word or a position.
    // Do not infer call validity, constrain the 12-bit hash or re-pack it.
    cw[74..77] == [1, 0, 0] && cw[73] == 1 && cw[71..73] != [0, 0]
}
