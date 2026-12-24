//! B4.1. One immutable bank per slot, sample version and DSP layout.
//! ft8rs 7271a73 exp::{clean_lines,discover_spectrum,slot_fft}; raw B sync
//! is batch 15/19, reused directly by the protected receiver. No state pool
//! spanning slots. The AGC flag denotes actual compensation, not user intent.
use super::{
    super::{sync, Band, Candidate, Peaks},
    jtdx,
};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, OnceLock,
};
#[path = "../../admission/mod.rs"]
pub(super) mod admission;
use admission::Admission;

pub(crate) struct RawBank {
    pub(super) admission: Arc<Admission>,
    pub(in super::super) view: crate::flow::public::SpectrumView,
    search: OnceLock<RawSearch>,
}
pub(crate) struct RawSearch {
    pub(in super::super) main: Vec<Candidate>,
    pub(in super::super) bands: Vec<Band>,
    pub(in super::super) aux: Peaks,
    extra: OnceLock<[Vec<Candidate>; 2]>,
}
impl RawBank {
    pub(in super::super) fn extra(&self) -> &[Vec<Candidate>; 2] {
        self.extra
            .get_or_init(|| self.aux.queues(&self.main, [320, 48]))
    }
    #[cfg(test)]
    pub(crate) fn from_pcm(samples: &[f32]) -> Self {
        Self::with_slot(samples, Arc::default())
    }
    fn with_slot(samples: &[f32], admission: Arc<Admission>) -> Self {
        let view = crate::flow::public::SpectrumView::original(samples);
        Self {
            admission,
            view,
            search: OnceLock::new(),
        }
    }
    pub(super) fn scan(&self) -> &RawSearch {
        self.search.get_or_init(|| {
            let mut aux = Peaks::default();
            let (bands, main) = sync::scan(
                7,
                &mut aux,
                &self.view.spectrum,
                self.view.observed,
                200.,
                3000.,
            );
            RawSearch {
                bands,
                main,
                aux,
                extra: OnceLock::new(),
            }
        })
    }
}
impl std::ops::Deref for RawBank {
    type Target = RawSearch;
    fn deref(&self) -> &RawSearch {
        self.scan()
    }
}
pub(crate) struct CleanBank {
    pub(in crate::decode::experiment::receiver) audio: Vec<f64>,
    pub(in crate::decode::experiment::receiver) bands: Vec<Band>,
    pub(in crate::decode::experiment::receiver) peaks: Vec<Candidate>,
}
pub(crate) struct Frame<'a> {
    pub(crate) exchange: Option<Arc<crate::flow::Exchange>>,
    pub(crate) candidate_feed: Option<crate::pool::GraphPort>,
    pub(crate) admission: Arc<Admission>,
    pub(crate) pcm: &'a [f32],
    raw: OnceLock<RawBank>,
    clean: OnceLock<CleanBank>,
    conditioned: OnceLock<Vec<f64>>,
    clean_pcm: OnceLock<Vec<f32>>,
    agc: OnceLock<(Vec<f32>, bool)>,
    reads: [AtomicUsize; 3],
}
impl<'a> Frame<'a> {
    pub(crate) fn new(pcm: &'a [f32]) -> Self {
        assert_eq!(pcm.len(), 180000);
        Self {
            exchange: None,
            candidate_feed: None,
            admission: Arc::default(),
            pcm,
            raw: OnceLock::new(),
            clean: OnceLock::new(),
            conditioned: OnceLock::new(),
            clean_pcm: OnceLock::new(),
            agc: OnceLock::new(),
            reads: Default::default(),
        }
    }
    pub(crate) fn raw(&self) -> &RawBank {
        self.reads[0].fetch_add(1, Ordering::Relaxed);
        self.raw
            .get_or_init(|| RawBank::with_slot(self.pcm, Arc::clone(&self.admission)))
    }
    fn conditioned(&self) -> &Vec<f64> {
        self.conditioned.get_or_init(|| {
            super::super::CLEAN.run(self.pcm.iter().copied().map(f64::from).collect())
        })
    }
    pub(crate) fn clean(&self) -> &CleanBank {
        self.reads[1].fetch_add(1, Ordering::Relaxed);
        self.clean.get_or_init(|| {
            let audio = self.conditioned().clone();
            let (bands, peaks) = super::super::DISCOVER.run((
                super::super::transform(&audio),
                audio.len(),
                200.,
                3000.,
            ));
            CleanBank {
                audio,
                bands,
                peaks,
            }
        })
    }
    // B25. The mixed route ABI is normalized f32 PCM. Preserve the original
    // f64 bank for Graph, narrowing exactly once for all clean subscribers.
    pub(crate) fn clean_pcm(&self) -> &[f32] {
        self.clean_pcm
            .get_or_init(|| self.conditioned().iter().map(|&x| x as f32).collect())
    }
    pub(crate) fn agc(&self) -> (&[f32], bool) {
        self.reads[2].fetch_add(1, Ordering::Relaxed);
        let (x, on) = self.agc.get_or_init(|| jtdx::agc(self.pcm));
        (x, *on)
    }
    #[cfg(any(test, feature = "receiver-lab"))]
    pub(crate) fn usage(&self) -> [usize; 3] {
        self.reads.each_ref().map(|n| n.load(Ordering::Relaxed))
    }
}

// B4.8. An exp worker may repeatedly fit messages on an identical ranking
// signal. Band::new in 7271a73 previously recomputed the full forward FFT.
// Avoid pointer/digest comparisons. Exact sample bits and length only. Each
// worker gets its own cache which is discarded even on early return or panic.
use super::super::C;
use std::cell::RefCell;
#[derive(Default)]
struct Last {
    audio: Vec<f64>,
    fft: Vec<C>,
    hits: usize,
    builds: usize,
}
thread_local! {static LAST:RefCell<Option<Last>>=const{RefCell::new(None)};}
struct Clear;
impl Drop for Clear {
    fn drop(&mut self) {
        LAST.with(|x| {
            x.take();
        })
    }
}
pub(crate) fn with_fit_cache<T>(on: bool, work: impl FnOnce() -> T) -> (T, [usize; 2]) {
    if !on {
        return (work(), [0; 2]);
    }
    LAST.with(|x| assert!(x.replace(Some(Last::default())).is_none()));
    let _guard = Clear;
    let result = work();
    let stats = LAST.with(|x| {
        let a = x.borrow();
        let c = a.as_ref().unwrap();
        [c.builds, c.hits]
    });
    (result, stats)
}
pub(in crate::decode::experiment::receiver) fn cached_band(
    audio: &[f64],
    center: f64,
) -> Option<Band> {
    LAST.with(|x| {
        let mut current = x.borrow_mut();
        let last = current.as_mut()?;
        if !last.fft.is_empty()
            && last.audio.len() == audio.len()
            && last
                .audio
                .iter()
                .zip(audio)
                .all(|(a, b)| a.to_bits() == b.to_bits())
        {
            last.hits += 1;
        } else {
            last.audio.clear();
            last.audio.extend_from_slice(audio);
            last.fft = super::super::transform(audio);
            last.builds += 1;
        }
        Some(Band::from_fft(&last.fft, center, audio.len()))
    })
}

#[test]
fn b27_spectrum_does_not_search() {
    let pcm = vec![0.; 180000];
    let raw = RawBank::from_pcm(&pcm);
    assert_eq!(raw.view.observed, pcm.len());
    assert!(raw.search.get().is_none());
    let _ = raw.scan();
    assert!(raw.search.get().is_some());
}
