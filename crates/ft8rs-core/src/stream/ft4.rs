//! FT4 profile selection. Each original retains its own hash book and DT.
use super::session::{configured_hash_calls, StreamDecodedWithProvenance as Row};
use crate::decode::{
    ft4::{receive, Hit, Wsjtx},
    hybrid,
    jtdx4::Jtdx,
    lib_wsjtx_plus,
};
use crate::{DecodeProfile, StreamDecodeConfig};
use std::{collections::HashSet, time::Instant};

pub struct Ft4Session {
    config: StreamDecodeConfig,
    wsjtx: Wsjtx,
    jtdx: Jtdx,
    agc: Option<Jtdx>,
}

impl Ft4Session {
    pub(super) fn new(config: StreamDecodeConfig) -> Self {
        let wsjtx = Wsjtx::default();
        let jtdx = Jtdx::default();
        for call in configured_hash_calls(&config) {
            wsjtx.0.save(&call);
            jtdx.book.save(&call);
        }
        let agc = (config.profile == DecodeProfile::Hybrid).then(|| Jtdx {
            book: jtdx.book.clone_book(),
            avexdt: 0.,
        });
        Self {
            config,
            wsjtx,
            jtdx,
            agc,
        }
    }

    pub(super) fn unsupported(&self) -> bool {
        !self.config.mode.supports(self.config.profile)
    }

    pub(super) fn decode(
        &mut self,
        samples: &[f32],
        deadline: Option<Instant>,
        mut emit: impl FnMut(&Row) -> Result<(), String>,
    ) -> Result<usize, String> {
        if self.unsupported() {
            return Err("DX is only available for FT8".into());
        }
        let cfg = &self.config;
        let hybrid = cfg.profile == DecodeProfile::Hybrid;
        let plus = hybrid || cfg.profile == DecodeProfile::WsjtxPlus;
        let book = plus.then(|| self.wsjtx.0.clone_book());
        let isolated = hybrid.then(|| Jtdx {
            book: self.jtdx.book.clone_book(),
            avexdt: self.jtdx.avexdt,
        });
        let mut seen = HashSet::new();
        let mut publish = |row: &Row, code: Option<&Hit>| {
            if seen.insert(row.decode.msg.clone()) {
                // Decode provenance and the untouched native codeword remain
                // available for cancellation. Only the reported copy can
                // carry an experimental frequency measurement.
                let correction = code
                    .filter(|_| {
                        hybrid
                            && cfg.hybrid_experiment
                            && !deadline.is_some_and(|t| Instant::now() >= t)
                    })
                    .and_then(|hit| crate::decode::experiment::ft4::track(hit, samples))
                    .filter(|hz| (cfg.nfa..=cfg.nfb).contains(hz));
                if let Some(freq) = correction {
                    let mut tracked = row.clone();
                    tracked.decode.freq = freq;
                    tracked.provenance = super::session::StreamDecodeProvenance::Experiment;
                    emit(&tracked)?;
                } else {
                    emit(row)?;
                }
            }
            Ok(())
        };
        let mut native = vec![];
        let mut original = |hit: Hit| {
            publish(&hit.row, Some(&hit))?;
            if hybrid {
                native.push(hit);
            }
            Ok(())
        };
        if cfg.profile != DecodeProfile::Jtdx {
            receive(&mut self.wsjtx, cfg, samples, &mut original)?;
        }
        if let Some(agc) = &mut self.agc {
            let [plain, compensated] =
                crate::decode::cooperative::observation::jtdx_branch_configs(cfg);
            receive(&mut self.jtdx, &plain, samples, &mut original)?;
            receive(agc, &compensated, samples, original)?;
        } else if cfg.profile == DecodeProfile::Jtdx {
            receive(&mut self.jtdx, cfg, samples, original)?;
        }
        if let Some(book) = book {
            if cfg.wsjtx_plus_candidate_retry && !deadline.is_some_and(|t| Instant::now() >= t) {
                lib_wsjtx_plus::ft4::retry(cfg, &book, samples, |hit| publish(&hit.row, None))?;
            }
            if let Some(jtdx) = isolated {
                hybrid::ft4::recover(cfg, &book, jtdx, samples, &native, deadline, |row| {
                    publish(row, None)
                })?;
            }
        }
        Ok(seen.len())
    }
}
