//! Source: ft8rs 7271a73 neural/reference/mod.rs via B13 detail.
//! Same-cell scheduling and the post-search frequency window.
use super::*;
use crate::flow::Kernel;
use pass::Seed;

impl Frame<'_> {
    fn shift(&self) -> f64 {
        let mut d: Vec<_> = self
            .hits
            .iter()
            .chain(&self.prior)
            .map(|h| h.p.dt)
            .collect();
        if d.len() < 6 {
            return 0.;
        }
        d.sort_by(f64::total_cmp);
        let x = ((d[(d.len() - 1) / 2] + d[d.len() / 2]) * 0.5).clamp(-2.5, 2.5);
        if x.abs() < 0.8 {
            0.
        } else {
            (x * 25.).round_ties_even() / 25.
        }
    }

    pub(super) fn select(&mut self, pass: usize, post: &[f64]) -> Vec<Seed> {
        let shift = self.shift();
        let ports = &self.net.recipe.ports;
        let local = || {
            let rows = self.net.dsp.install(|| {
                (self.net.recipe.front.scan)(self.samples(), self.lo, self.hi, shift, self.deadline)
            });
            // Offer only genuine Reference observations. Mixed gathers
            // can contain coordinates produced by several other kernels.
            if pass == 0 && ports.exchange.is_some() {
                ports.offer(Kernel::Reference, rows.iter().copied());
            }
            rows
        };
        // Borrowing a first-pass observation may wait. Keep this off the
        // Rayon pool so the other search can still run its own FFT work.
        let coarse = if ports.flow.native_only(Kernel::Reference) {
            local()
        } else {
            let _span = ports.span("reference.gather");
            // Publish the local source before requesting foreign ones,
            // independently of the requested rank-interleaving order.
            let rows = ports
                .flow
                .spec
                .search
                .items()
                .contains(&Kernel::Reference)
                .then(local);
            ports.gather(pass, self.input(), || {
                rows.expect("declared Reference search")
            })
        };
        let mut seeds = vec![];
        for p in coarse {
            let lag = (p.dt * 25.).round() as i32;
            let key = (
                (p.f / 3.125).round() as i32,
                lag,
                lag - ((shift * 25.).round() as i32) < -38,
            );
            if post.is_empty() {
                if let Some(&last) = self.tried.get(&key) {
                    if !self
                        .hits
                        .iter()
                        .any(|h| h.pass >= last && (h.p.f - p.f).abs() < 62.5)
                    {
                        continue;
                    }
                }
                self.tried.insert(key, pass);
            } else if !post.iter().any(|f| (f - p.f).abs() < 62.5) {
                continue;
            }
            if !key.2 {
                self.fail.remove(&(key, 0));
                self.fail.remove(&(key, 1));
            }
            seeds.push((key, p))
        }

        seeds
    }
}
