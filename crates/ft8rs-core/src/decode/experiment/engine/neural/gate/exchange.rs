//! B15. Route a main pass to a configured soft demodulator. Gate receives
//! coordinates and signed LLR only, never a caller's history or waveform
//! buffers. Diagnostic SNR still uses this residual's measured tone bins.
use super::*;
use crate::flow::{self, Fec, Input, Kernel};

/// A foreign IQ provider changes the feature representation even when the
/// selected soft operator is Gate. Never reuse raw Gate vectors in that case.
pub(super) fn local(ports: &Ports) -> bool {
    ports.flow.soft == Kernel::Gate && ports.flow.spec.down.unwrap_or(Kernel::Gate) == Kernel::Gate
}

/// One exact residual, shared read-only across a sequence of operations.
#[derive(Clone, Copy)]
pub(super) struct Bank<'a> {
    pub input: Input<'a>,
    pub search: &'a Search,
}
impl Bank<'_> {
    /// Historical hypothesis and recovery trials are evaluated with the
    /// configured soft provider on the very same residual as the SNR bins.
    pub fn soft(
        self,
        net: &Receiver,
        peaks: impl Iterator<Item = Peak>,
        xs: &[f32],
    ) -> Result<Vec<Option<[f32; 174]>>, String> {
        if local(&net.recipe.ports) {
            let ys = net.evaluate(
                net.model.as_deref().ok_or("Gate inference disabled")?,
                xs,
                174,
            )?;
            return Ok(ys.as_chunks::<174>().0.iter().map(|v| Some(*v)).collect());
        }
        let points: Vec<_> = peaks.map(bridge::point).collect();
        self.import(net, &points)
    }
    fn import(
        self,
        net: &Receiver,
        points: &[flow::Point],
    ) -> Result<Vec<Option<[f32; 174]>>, String> {
        let _span = net.recipe.ports.span("gate.foreign_soft");
        let rows = net.recipe.ports.map_soft(
            self.input,
            points,
            net.model.as_deref().ok_or("Gate inference disabled")?,
            &net.options,
        )?;
        if rows.len() != points.len() {
            return Err("Gate soft port returned a mismatched candidate count".into());
        }
        if !rows.iter().flatten().flatten().all(|x| x.is_finite()) {
            return Err("Gate soft port returned non-finite LLR".into());
        }
        Ok(rows)
    }
}
impl Slot<'_> {
    pub(super) fn input<'a>(&self, pcm: &'a [f32]) -> Input<'a> {
        Input {
            pcm,
            lo: self.config.nfa,
            hi: self.config.nfb,
            deadline: self.deadline,
        }
    }
    pub(super) fn map_batch(
        &mut self,
        bank: Bank<'_>,
        peaks: Vec<Peak>,
        stage: &'static str,
        filter: bool,
    ) -> Result<(), String> {
        let Bank { input, search: s } = bank;
        let net = self.net;
        let recipe = &net.recipe;
        if local(&recipe.ports) {
            return self.process(s, peaks, stage, filter);
        }
        // Foreign LLR vectors must never enter the raw Gate-v5 reuse bank.
        // The only downstream user is this slot's ordered acceptance chain.
        let mut winners = peak::Winners::default();
        const BATCH: usize = 128;
        for (block, chunk) in peaks.chunks(BATCH).enumerate() {
            if !self.active() {
                break;
            }
            let picked: Vec<_> = chunk
                .iter()
                .copied()
                .enumerate()
                .filter(|(_, p)| (input.lo..=input.hi).contains(&f64::from(p.f)))
                .collect();
            if picked.is_empty() {
                continue;
            }
            let points: Vec<_> = picked.iter().map(|&(_, p)| bridge::point(p)).collect();
            let rows = bank.import(net, &points)?;
            // A rejected coordinate has no soft vector. Preserve the
            // original probe index through compaction, including skipped
            // and out-of-band positions.
            let mut valid = Vec::new();
            let mut ys = Vec::new();
            let mut ids = Vec::new();
            for ((index, p), row) in picked.into_iter().zip(rows) {
                let Some(y) = row else { continue };
                valid.push(p);
                ys.extend_from_slice(&y);
                ids.push(block * BATCH + index);
            }
            if valid.is_empty() || !self.active() {
                continue;
            }
            let xs: Vec<_> = net.dsp.install(|| {
                valid
                    .par_iter()
                    .map(|&p| {
                        let mut x = Vec::with_capacity(FEATURES);
                        (recipe.front.extract)(s, p, &mut x, stage != "single");
                        x
                    })
                    .collect::<Vec<_>>()
            });
            let xs: Vec<_> = xs.into_iter().flatten().collect();
            self.consume(&valid, &xs, stage, &ys, &ids, &mut winners)?;
        }
        Ok(())
    }
}

/// A foreign primary FEC replaces the entire main decision. Do not run
/// Gate-specific priors as a fallback or attribute a BP result to OSD.
pub(super) fn decode(fec: Fec, llr: &[f32], stage: &str) -> Option<correction::Decision> {
    let single = stage == "single";
    let ee = super::fec::errors(llr);
    if (single && ee > 45.) || ee >= 69. {
        return None;
    }
    if fec == Fec::Gate {
        return None;
    }
    let (word, method) = flow::decision(fec, llr.try_into().ok()?)?;
    // A low-confidence valid codeword remains insufficient for SIC.
    if llr
        .iter()
        .zip(word)
        .filter(|(x, b)| (**x > 0.) != (*b == 1))
        .count()
        > if single { 37 } else { 40 }
    {
        return None;
    }
    if single && !soft::supported(llr, &word, 0) {
        return None;
    }
    let (text, tones) = flow::message(&word)?;
    Some((text, tones, method, stage != "single"))
}
