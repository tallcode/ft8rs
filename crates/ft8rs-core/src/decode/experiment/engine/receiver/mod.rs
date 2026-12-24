//! Shared candidate DSP for the B8 FT8 experiment.
//! The private graph owns candidate execution and the offline component tests.
//! Whole-receiver callbacks and lifecycle belong to the hybrid coordinator.
//! See RETIRED.md for the old standalone receiver and source mapping.
mod candidates;
mod demod;
pub(crate) mod graph;
mod input;
mod schedule {
    // Ranking is shared by early work and recovery. The graph selects tasks.
    pub(super) mod quality;
}
mod sync;
mod verify;

use super::{Band, Candidate, Row, StreamDecodedMessage, C};
// The lab mounts plus/align.rs (including scan.rs) and plus/demap.rs on the
// unchanged ft8rs 7271a73 Plus entry points. See the adapters for sources.
use crate::decode::lib_wsjtx_plus::ft8_decode::lab as plus;
use candidates::Peaks;
use input::AudioView;
pub(crate) use input::SpectrumView;

use crate::foundation::{Port, Registry};
crate::foundation::wire::fields!(C, re, im);
crate::foundation::wire::fields!(Band, samples, center, observed_end);
crate::foundation::wire::fields!(Candidate, f, dt, score, band);
crate::foundation::wire::fields!(Peaks, original, other);
const FFT: Port<Vec<f64>, Vec<C>> = Port::new("spectrum.graph");
const CLEAN: Port<Vec<f64>, Vec<f64>> = Port::new("audio.clean");
type ScanOutput = (Vec<Band>, Vec<Candidate>, Peaks);
const SCAN: Port<(u8, Vec<C>, usize, f64, f64), ScanOutput> = Port::new("search.graph");
type DiscoveryInput = (Vec<C>, usize, f64, f64);
const DISCOVER: Port<DiscoveryInput, (Vec<Band>, Vec<Candidate>)> = Port::new("search.clean");
pub(crate) fn register(r: &mut Registry) {
    r.add(&ALIGN, "graph.refine.v1", |(b, c)| super::refine(b, c));
    r.add(&FFT, "graph.rustfft.v1", |audio| super::slot_fft(audio));
    r.add(&CLEAN, "graph.clean_lines.v1", |audio| {
        super::clean_lines(audio)
    });
    r.add(&SCAN, "graph.costas.v1", |(level, x, n, a, b)| {
        let mut aux = Peaks::default();
        let (bands, peaks) = sync::kernel(*level, &mut aux, x, *n, *a, *b);
        (bands, peaks, aux)
    });
    r.add(&DISCOVER, "graph.discover.v1", |(x, n, a, b)| {
        super::discover_spectrum(x, *n, *a, *b)
    });
    verify::register(r);
    graph::register(r);
}
fn transform(audio: &[f64]) -> Vec<C> {
    FFT.run_shared(audio.to_vec(), 4)
}

const ALIGN: Port<(Band, Candidate), Vec<Candidate>> = Port::new("align.graph");
fn refined(b: &Band, c: &Candidate) -> Vec<Candidate> {
    ALIGN.run((
        Band {
            samples: b.samples.clone(),
            center: b.center,
            observed_end: b.observed_end,
        },
        c.clone(),
    ))
}
