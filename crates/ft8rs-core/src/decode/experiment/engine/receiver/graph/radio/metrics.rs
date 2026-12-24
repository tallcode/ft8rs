//! B15. The B14 Downconvert contract tracks each IQ producer's native
//! gain and support. Only Signal converts between those units. No mapper
//! has a search provider, residual, previous decode or alignment callback.
use super::super::{
    demod::{self, Map},
    front::Signal,
    native::Native,
};
use super::{iq, plus, ready, Input, Kernel, Point};

// A mapper receives fixed coordinates. The selected first blind metric is
// B14 Amp, PlusA or JTDX CsA. The native threshold on PlusA is preserved.
// A fresh workspace is created only for the selected consumer.
pub(super) enum Meter {
    Amplitude(Map),
    Plus(Box<plus::View>, usize),
    Jtdx(Box<Native>, usize, usize),
}

impl Meter {
    pub(super) fn new(k: Kernel) -> Option<Self> {
        Self::named(k, None)
    }
    pub(super) fn named(k: Kernel, m: Option<Map>) -> Option<Self> {
        use Map::*;
        let m = crate::flow::public::metric(k, m).ok()??;
        match k {
            Kernel::Own => Some(Self::Amplitude(m)),
            Kernel::Plus => Some(Self::Plus(
                Box::new(plus::View::mapper()),
                [PlusA, PlusB, PlusC, PlusD, PlusE]
                    .iter()
                    .position(|i| *i == m)?,
            )),
            Kernel::Jtdx => {
                let i = [CsA, CsB, CsC, CsD, CsrA, CsrB, CsrC, CsrD]
                    .iter()
                    .position(|v| *v == m)?;
                Some(Self::Jtdx(Box::new(Native::new(false, None)), i / 4, i % 4))
            }
            _ => None,
        }
    }
    pub(super) fn measure(&mut self, band: &Signal) -> Option<[f32; 174]> {
        let values = match self {
            Self::Amplitude(m) => demod::local(band, *m)?.values,
            Self::Plus(view, i) => band.for_plus(view)?[*i],
            Self::Jtdx(native, family, i) => native.blind(band)[*family][*i],
        };
        // All adapters arrive in the native 2.83 convention. Positive = 1.
        // Validate *after* narrowing f64 to the common scalar type.
        narrow(values)
    }
}
pub(super) fn narrow(values: [f64; 174]) -> Option<[f32; 174]> {
    let out = values.map(|x| x as f32);
    (out.iter().all(|x| x.is_finite()) && out.iter().any(|x| *x != 0.)).then_some(out)
}

pub(crate) fn soft_with(
    front: Kernel,
    mapper: Kernel,
    input: Input<'_>,
    peaks: &[Point],
) -> Vec<Option<[f32; 174]>> {
    let empty = || vec![None; peaks.len()];
    if peaks.is_empty() || !ready(input) {
        return empty();
    }
    let Some(mut meter) = Meter::new(mapper) else {
        return empty();
    };
    iq::measure(front, input, peaks, |signal| meter.measure(signal))
}

pub(crate) fn soft(k: Kernel, input: Input<'_>, peaks: &[Point]) -> Vec<Option<[f32; 174]>> {
    soft_with(k, k, input, peaks)
}
