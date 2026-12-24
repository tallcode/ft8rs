//! Source: ft8rs 7271a73 decode/experiment/neural/reference/mod.rs via B13 detail.
use super::*;
pub(super) const BATCH: usize = 64;
pub(super) struct Trial {
    pub(super) screened: bool,
    pub(super) p: Peak,
    pub(super) features: Features,
    pub(super) soft: Vec<f32>,
    pub(super) ee: f64,
}
impl Engine {
    pub(super) fn infer(
        &self,
        model: &rten::Model,
        input: &[f32],
        width: usize,
    ) -> Result<Vec<f32>, String> {
        let _inference = self.recipe.ports.span(if width == 1 {
            "reference.screen"
        } else {
            "reference.soft"
        });
        let result = (self.recipe.ports.infer)(model, &self.options, input, width)?;
        if result.len() != input.len() / FEATURES * width || !result.iter().all(|z| z.is_finite()) {
            return Err("invalid reference inference result".into());
        }
        Ok(result)
    }
    pub(super) fn evaluate(
        &self,
        s: &Search,
        peaks: &[Peak],
        screen: bool,
    ) -> Result<Vec<Trial>, String> {
        let mut result = Vec::with_capacity(peaks.len());
        for part in peaks.chunks(BATCH) {
            let _features = self.recipe.ports.span("reference.features");
            let xs: Vec<_> = self.dsp.install(|| {
                part.par_iter()
                    .map(|&p| (self.recipe.front.extract)(s, p))
                    .collect()
            });
            #[cfg(any(test, feature = "receiver-lab"))]
            drop(_features);
            if xs.iter().any(|x| x.input.len() != FEATURES) {
                return Err("invalid reference feature count".into());
            }
            let e = if screen && self.recipe.ports.enabled("reference.screener") {
                let all: Vec<_> = xs.iter().flat_map(|x| x.input.iter().copied()).collect();
                self.infer(
                    self.screen.as_deref().ok_or("Reference screen disabled")?,
                    &all,
                    1,
                )?
            } else {
                vec![0.; xs.len()]
            };
            let kept: Vec<_> = xs
                .iter()
                .zip(&e)
                .filter(|(_, v)| **v < 69.)
                .flat_map(|(x, _)| x.input.iter().copied())
                .collect();
            let mut soft = vec![];
            for batch in kept.chunks(16 * FEATURES) {
                soft.extend(self.infer(
                    self.model.as_deref().ok_or("Reference model disabled")?,
                    batch,
                    174,
                )?)
            }
            let mut values = soft.as_chunks::<174>().0.iter();
            for ((&p, features), err) in part.iter().zip(xs).zip(e) {
                let y = if err < 69. {
                    values.next().unwrap().to_vec()
                } else {
                    vec![0.; 174]
                };
                result.push(Trial {
                    screened: err >= 69.,
                    p,
                    ee: fec::errors(&y),
                    soft: y,
                    features,
                });
            }
        }
        Ok(result)
    }
}

// B15. One aligned coordinate owns one result slot. A missing traditional
// observation remains an inert slot so neighbors, alternate indices and
// station competitions cannot shift. Native f64 features are still required
// for SNR and, where configured, Reference's coherent FEC fallback.
impl Frame<'_> {
    pub(super) fn evaluate(
        &self,
        s: &Search,
        peaks: &[Peak],
        screen: bool,
    ) -> Result<Vec<Trial>, String> {
        let ports = &self.net.recipe.ports;
        let kernel = ports.flow.soft;
        if kernel == crate::flow::Kernel::Reference
            && ports.flow.spec.down.is_none_or(|k| k == kernel)
        {
            return self.net.evaluate(s, peaks, screen);
        }
        if peaks.is_empty() {
            return Ok(vec![]);
        }
        let _span = ports.span("reference.foreign_soft");
        let values = ports.map_soft(
            self.input(),
            peaks,
            self.net
                .model
                .as_deref()
                .ok_or("Reference model disabled")?,
            &self.net.options,
        )?;
        if values.len() != peaks.len() {
            return Err("Reference soft provider changed row count".into());
        }
        self.net.dsp.install(|| {
            peaks
                .par_iter()
                .zip(values.into_par_iter())
                .map(|(&p, y)| {
                    let soft = y.map_or_else(Vec::new, Vec::from);
                    if !soft.iter().all(|v| v.is_finite()) {
                        return Err("non-finite external soft observation".to_string());
                    }
                    Ok(Trial {
                        screened: soft.is_empty(),
                        p,
                        features: (self.net.recipe.front.extract)(s, p),
                        ee: if soft.is_empty() {
                            f64::INFINITY
                        } else {
                            fec::errors(&soft)
                        },
                        soft,
                    })
                })
                .collect()
        })
    }
}
