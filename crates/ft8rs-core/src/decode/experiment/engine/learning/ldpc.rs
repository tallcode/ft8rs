// Route identifiers reserved for offline providers, rejected by the live plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Algorithm {
    Fms,
    Pb,
    Wu,
    Stack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Omit {
    Fms,
    PbOsd,
    Wu2007,
    All,
}
impl Omit {
    pub(crate) fn skips(self, k: Algorithm) -> bool {
        matches!(
            (self, k),
            (Self::All, _)
                | (Self::Fms, Algorithm::Fms)
                | (Self::PbOsd, Algorithm::Pb)
                | (Self::Wu2007, Algorithm::Wu)
        )
    }
}
