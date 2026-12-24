//! B7.3. Memoize only pure, zero-prior FEC calls from graph/fec.rs.
//! Plus consumes f64 and uses the input sign for its final hard errors.
//! graph/jtdx.rs casts to f32 before BP/OSD. The index is a hint; all
//! 174 inputs must compare bit for bit at the decoder's actual precision.
//! Never cache protocol, waveform, coordinate or delivery decisions here.
use super::{profile, Decoder, Soft};
use std::cell::RefCell;

const CAPACITY: usize = 4096; // per decoder, at most one slot
type Word = Option<Vec<u8>>;
type Line<T> = Option<Box<([T; 174], Word)>>;
// B10 P3. Keep the B7 first probe. A collision can retain three more
// lines, newest first. Every hit still compares the entire FEC input.
// Secondary hits count only computations the single-way cache would miss.
struct Table<T> {
    first: Vec<Line<T>>,
    spill: Option<Vec<[Line<T>; 3]>>,
    recovered: usize,
}
impl<T: Eq> Table<T> {
    fn new(extend: bool) -> Self {
        Self {
            first: (0..CAPACITY).map(|_| None).collect(),
            spill: extend.then(|| (0..CAPACITY).map(|_| [None, None, None]).collect()),
            recovered: 0,
        }
    }
    fn get(&mut self, key: u64, bits: [T; 174], run: impl FnOnce() -> Word) -> Word {
        let index = key.wrapping_mul(0x9e3779b97f4a7c15) >> (64 - CAPACITY.ilog2());
        let line = &mut self.first[index as usize];
        if let Some(saved) = line.as_deref() {
            if saved.0 == bits {
                profile::hit(profile::Fec);
                return saved.1.clone();
            }
        }
        if line.is_some() {
            if let Some(spill) = self.spill.as_mut() {
                let extra = &mut spill[index as usize];
                if let Some(i) = extra
                    .iter()
                    .position(|x| x.as_deref().is_some_and(|v| v.0 == bits))
                {
                    extra[..=i].rotate_right(1);
                    std::mem::swap(line, &mut extra[0]);
                    self.recovered += 1;
                    profile::hit(profile::Fec);
                    return line.as_deref().unwrap().1.clone();
                }
                extra.rotate_right(1);
                std::mem::swap(line, &mut extra[0]);
            }
        }
        let result = run();
        let entry = (bits, result.clone());
        // Reuse the allocation on a collision.
        if let Some(saved) = line.as_deref_mut() {
            *saved = entry;
        } else {
            *line = Some(Box::new(entry));
        }
        result
    }
}
struct Cache {
    plus: Table<u64>,
    jtdx: Table<u32>,
}
thread_local! {
    static SLOT: RefCell<Option<Cache>>=const {RefCell::new(None)};
}

struct Restore(Option<Cache>);
impl Drop for Restore {
    fn drop(&mut self) {
        SLOT.with(|p| {
            p.replace(self.0.take());
        });
    }
}
pub(super) fn scoped<T>(enable: bool, extend: bool, f: impl FnOnce() -> T) -> T {
    let next = enable.then(|| Cache {
        plus: Table::new(extend),
        jtdx: Table::new(extend),
    });
    let _previous = Restore(SLOT.with(|p| p.replace(next)));
    f()
}

#[cfg(any(test, feature = "receiver-lab"))]
pub(in super::super) fn recovered() -> [usize; 2] {
    SLOT.with(|p| {
        p.borrow()
            .as_ref()
            .map_or([0, 0], |c| [c.plus.recovered, c.jtdx.recovered])
    })
}

#[inline]
pub(super) fn lookup(d: Decoder, input: &Soft, run: impl FnOnce() -> Word) -> Word {
    SLOT.with(|p| {
        let mut slot = p.borrow_mut();
        let Some(cache) = slot.as_mut() else {
            return run();
        };
        match d {
            Decoder::Plus => cache
                .plus
                .get(input.id, input.values.map(f64::to_bits), run),
            Decoder::Jtdx => {
                let bits = input.values.map(|v| (v as f32).to_bits());
                // Mix a few positions for indexing. Even all-zero samples
                // converging on one bin cannot produce a false hit.
                let key = [0, 23, 49, 81, 102, 146, 173]
                    .into_iter()
                    .fold(0u64, |k, i| k.rotate_left(11) ^ u64::from(bits[i]));
                cache.jtdx.get(key, bits, run)
            }
            // These two memo tables are specific to the original decoders.
            _ => run(),
        }
    })
}

#[cfg(test)]
mod b7_fec_cache {
    use super::*;
    #[test]
    fn b11_cache_policy_is_local_and_restored() {
        let extended = || {
            SLOT.with(|p| {
                p.borrow()
                    .as_ref()
                    .map(|c| (c.plus.spill.is_some(), c.jtdx.spill.is_some()))
            })
        };
        scoped(true, true, || {
            assert_eq!(extended(), Some((true, true)));
            scoped(true, false, || assert_eq!(extended(), Some((false, false))));
            scoped(false, true, || assert_eq!(extended(), None));
            assert_eq!(extended(), Some((true, true)));
        });
        assert_eq!(extended(), None);
    }
    fn vector(v: f64) -> Soft {
        let mut a = [1.; 174];
        a[77] = v;
        Soft::new(a).unwrap()
    }
    #[test]
    fn b10_four_way_checks_every_bit_and_evicts_the_oldest() {
        let mut t = Table::<u64>::new(true);
        let bits = |x| {
            let mut a = [0; 174];
            a[173] = x;
            a
        };
        for n in 1..=4 {
            assert_eq!(
                t.get(1, bits(n), || Some(vec![n as u8])),
                Some(vec![n as u8])
            );
        }
        assert_eq!(t.get(1, bits(1), || panic!()), Some(vec![1]));
        assert_eq!(t.get(1, bits(5), || None), None);
        assert_eq!(t.get(1, bits(3), || panic!()), Some(vec![3]));
        assert_eq!(t.get(1, bits(5), || panic!()), None);
        assert_eq!(t.get(1, bits(2), || Some(vec![8])), Some(vec![8]));
        assert_eq!(t.recovered, 3);
        let mut cold = Table::<u64>::new(false);
        cold.get(1, bits(1), || None);
        cold.get(1, bits(2), || None);
        assert_eq!(cold.get(1, bits(1), || Some(vec![1])), Some(vec![1]));
        assert_eq!(cold.recovered, 0);
    }

    #[test]
    fn full_bits_check_and_per_decoder_precision() {
        scoped(true, false, || {
            let a = vector(1.);
            let mut b = vector(f64::from_bits(1f64.to_bits() + 1));
            // Forced diagnostic ID collision, same f32 input, distinct f64.
            b.id = a.id;
            let c = vector(2.);
            let plus = Decoder::Plus;
            let jtdx = Decoder::Jtdx;
            assert_eq!(lookup(plus, &a, || Some(vec![1])), Some(vec![1]));
            assert_eq!(lookup(plus, &a, || panic!()), Some(vec![1]));
            assert_eq!(lookup(jtdx, &a, || None), None);
            assert_eq!(lookup(jtdx, &b, || panic!()), None);
            assert_eq!(lookup(plus, &b, || None), None);
            // Elements sampled for the table index stay the same.
            assert_eq!(lookup(jtdx, &c, || Some(vec![0])), Some(vec![0]));
            assert_eq!(lookup(jtdx, &a, || None), None);
            assert_eq!(lookup(plus, &b, || panic!()), None);
        });
    }
    #[test]
    fn cold_slots_disabled_scope_and_historical_state_are_isolated() {
        let a = vector(3.);
        let d = Decoder::Plus;
        scoped(true, false, || {
            assert_eq!(lookup(d, &a, || None), None);
            scoped(false, false, || {
                assert_eq!(lookup(d, &a, || Some(vec![1])), Some(vec![1]));
                assert_eq!(lookup(d, &a, || None), None);
            });
            assert_eq!(lookup(d, &a, || panic!()), None);
        });
        scoped(true, false, || {
            assert_eq!(lookup(d, &a, || Some(vec![1])), Some(vec![1]))
        });
    }
    #[test]
    fn cached_decodes_match_direct_zero_prior_implementations() {
        let x = vector(0.2);
        for decoder in [Decoder::Plus, Decoder::Jtdx] {
            let reference = scoped(false, false, || decoder.decode(&x));
            profile::reset();
            scoped(true, false, || {
                assert_eq!(decoder.decode(&x), reference);
                assert_eq!(decoder.decode(&x), reference);
            });
            let snapshot = profile::finish();
            assert_eq!(snapshot["main"]["fec"]["calls"], 1);
            assert_eq!(snapshot["main"]["fec"]["hits"], 1);
        }
    }
}
