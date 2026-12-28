//! The FT4 adapter has one entry at N50. Only Hybrid owns three persistent lanes.
use super::session::{configured_hash_calls, StreamDecodedWithProvenance as Row};
use crate::decode::{
    ft4::{receive, Hit, Wsjtx},
    hybrid::ft4::Receiver,
    jtdx4::Jtdx,
    lib_wsjtx_plus,
};
use crate::{DecodeProfile, StreamDecodeConfig};
use std::{collections::HashSet, time::Instant};

enum Path {
    Wsjtx(Wsjtx),
    Jtdx(Jtdx),
    Hybrid(Box<Receiver>),
}

pub struct Ft4Session {
    config: StreamDecodeConfig,
    path: Path,
}

impl Ft4Session {
    pub(super) fn new(config: StreamDecodeConfig) -> Self {
        let wsjtx = Wsjtx::default();
        let jtdx = Jtdx::default();
        for call in configured_hash_calls(&config) {
            wsjtx.0.save(&call);
            jtdx.book.save(&call);
        }
        let path = match config.profile {
            DecodeProfile::Hybrid => Path::Hybrid(Box::new(Receiver::new(wsjtx, jtdx, &config))),
            DecodeProfile::Jtdx => Path::Jtdx(jtdx),
            _ => Path::Wsjtx(wsjtx),
        };
        Self { config, path }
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
        let mut seen = HashSet::new();
        let mut publish = |hit: Hit| {
            if seen.insert(hit.row.decode.msg.clone()) {
                emit(&hit.row)?;
            }
            Ok(())
        };
        match &mut self.path {
            Path::Hybrid(rx) => return rx.run(cfg, samples, deadline, emit),
            Path::Jtdx(rx) => receive(rx, cfg, samples, publish)?,
            Path::Wsjtx(rx) => {
                let book = (cfg.profile == DecodeProfile::WsjtxPlus
                    && cfg.wsjtx_plus_candidate_retry)
                    .then(|| rx.0.clone_book());
                receive(rx, cfg, samples, &mut publish)?;
                if let Some(book) = book.filter(|_| !deadline.is_some_and(|t| Instant::now() >= t))
                {
                    lib_wsjtx_plus::ft4::retry(cfg, &book, samples, publish)?;
                }
            }
        }
        Ok(seen.len())
    }
}
