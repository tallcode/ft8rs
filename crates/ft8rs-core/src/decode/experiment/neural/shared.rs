//! Reusable operations. Mutable state and signal samples are never shared
//! between independent receivers or different cancellation residuals.
use rayon::prelude::*;
use std::sync::{Arc, Mutex};
type Entry<T> = Mutex<Option<(usize, Arc<Vec<T>>)>>;
pub(super) struct Band<T>(Vec<Entry<T>>);
impl<T> Band<T> {
    pub(super) fn new() -> Self {
        Self((0..256).map(|_| Mutex::new(None)).collect())
    }
    pub(super) fn get(&self, bin: usize, make: impl FnOnce() -> Vec<T>) -> Arc<Vec<T>> {
        // Direct mapped; hash collisions replace entries but cannot alias bins.
        let slot = ((bin as u32).wrapping_mul(0x9e3779b9) >> 24) as usize;
        let mut cell = self.0[slot].lock().unwrap();
        if let Some((k, v)) = &*cell {
            if *k == bin {
                return v.clone();
            }
        }
        let v = Arc::new(make());
        *cell = Some((bin, v.clone()));
        v
    }
}
// Compare-exchange over eight non-negative power values. Removing one
// element moves the median of the remaining seven to rank 4 or 5.
macro_rules! ranks {
    ($name:ident,$t:ty) => {
        pub(super) fn $name(spec: &[&[$t]], width: usize) -> Vec<Vec<[$t; 2]>> {
            spec.par_iter()
                .map(|bins| {
                    (0..width)
                        .map(|i| {
                            let mut a: [$t; 8] = std::array::from_fn(|j| bins[i + 2 * j]);
                            for (x, y) in [
                                (0, 1),
                                (2, 3),
                                (4, 5),
                                (6, 7),
                                (0, 2),
                                (1, 3),
                                (4, 6),
                                (5, 7),
                                (1, 2),
                                (5, 6),
                                (0, 4),
                                (3, 7),
                                (1, 5),
                                (2, 6),
                                (1, 4),
                                (3, 6),
                                (2, 4),
                                (3, 5),
                                (3, 4),
                            ] {
                                let (l, h) = (a[x], a[y]);
                                a[x] = l.min(h);
                                a[y] = l.max(h)
                            }
                            [a[3], a[4]]
                        })
                        .collect()
                })
                .collect()
        }
    };
}
ranks!(ranks32, f32);
ranks!(ranks64, f64);
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_rank_and_tie() {
        let mut p = Vec::new();
        for bits in 0..256 {
            p.push(
                (0..16)
                    .map(|i| ((bits >> (i / 2)) & 1) as f32)
                    .collect::<Vec<_>>(),
            );
        }
        let mut state = 13u32;
        for _ in 0..256 {
            p.push(
                (0..16)
                    .map(|_| {
                        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                        (state % 37) as f32
                    })
                    .collect(),
            );
        }
        let m = ranks32(&p.iter().map(|x| &x[..]).collect::<Vec<_>>(), 2);
        let p64 = p
            .iter()
            .map(|x| x.iter().copied().map(f64::from).collect::<Vec<_>>())
            .collect::<Vec<_>>();
        let q = ranks64(&p64.iter().map(|x| &x[..]).collect::<Vec<_>>(), 2);
        for (r, x) in p.iter().enumerate() {
            for i in 0..2 {
                assert_eq!(m[r][i].map(f64::from), q[r][i]);
                for t in 0..8 {
                    let mut a: Vec<_> = (0..8).filter(|j| *j != t).map(|j| x[i + 2 * j]).collect();
                    a.sort_by(f32::total_cmp);
                    let [lo, hi] = m[r][i];
                    assert_eq!(a[3], if x[i + 2 * t] <= lo { hi } else { lo });
                }
            }
        }
    }
    #[test]
    fn private_and_bounded() {
        let a = Band::new();
        let b = Band::new();
        let keep = a.get(291, || vec![1]);
        assert_eq!(b.get(291, || vec![2])[0], 2);
        assert!(Arc::ptr_eq(&keep, &a.get(291, || panic!())));
        for k in 292..10000 {
            assert_eq!(a.get(k, || vec![k])[0], k)
        }
        assert_eq!(*keep, vec![1])
    }
}
