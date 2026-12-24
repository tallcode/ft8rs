//! Batch 21. A selectable bank of independent IF producers, soft mappers and
//! unassisted decoders. Complete JTDX candidate processing is a separate path,
//! never counted as a blind vector. No external results affect the task list.
use super::{
    demod::{Fix, Target},
    fec::{Check, Outcome, ResultRow},
    front::Front,
    native::{self, Native},
    peaks::Pool,
    schedule::Journal,
};
use crate::Event;
use serde::Serialize;
use std::{sync::mpsc::Sender, time::Instant};

#[derive(Serialize, Clone)]
pub(super) struct Trial {
    group: usize,
    obs: usize,
    front: Front,
    map: &'static str,
    decoder: &'static str,
    f: f64,
    dt: f64,
    vector: Option<u64>,
    status: Outcome,
    support: Option<[f64; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    native: Option<(String, i32, String, String)>,
}
#[derive(Serialize, Default)]
pub(super) struct Trace {
    pub(super) trials: Vec<Trial>,
    #[serde(skip)]
    pub(super) rejected: Vec<(usize, usize, Fix, [i32; 79], String)>,
    paired: usize,
    independent_books: bool,
    selected: usize,
    bands: usize,
    skipped: usize,
    duplicate_fits: usize,
    timeout: bool,
}
impl Trace {
    pub(super) fn handled(&self) -> impl Iterator<Item = usize> + '_ {
        self.trials
            .iter()
            .filter(|t| t.status == Outcome::Accepted)
            .map(|t| t.group)
    }
    fn record(&mut self, tx: &Sender<Event>, mut item: Trial, r: Option<ResultRow>) {
        if let Some(row) = r {
            item.status = row.status;
            item.support = row.support;
            if let Some(m) = row.message {
                let via = format!("g/x/{:?}/{}/{}", item.front, item.map, item.decoder);
                tx.send(Event {
                    m,
                    at: 0.,
                    via,
                    ci: Some(item.group),
                    hi: Some(self.trials.len()),
                    native_source: None,
                    duplicate: false,
                })
                .unwrap();
            }
        }
        self.trials.push(item);
    }
}
fn native_word(
    check: &mut Check,
    r: &crate::decode::lib_jtdx::ft8b::Ft8bDecodeResult,
    x: Fix,
    group: usize,
    journal: &Journal,
) -> ResultRow {
    let cw = native::codeword(&r.itone).expect("native tone");
    // No changes to the native candidate call, book or input order.
    // A duplicate only suppresses redundant validation for this group.
    let mut row = if check.port.plan.runtime.reduce && r.msg37_2.trim().is_empty() {
        check.verify_word_unseen(&cw, x, |word| journal.covers(group, x, word))
    } else {
        check.verify_word(&cw, x)
    };
    if let Some(m) = &row.message {
        assert_eq!(m.itone, r.itone);
        // Do not turn a JTDX-specific interpretation or a two-message frame
        // into a generic reception. Original sessions handle those variants.
        if m.msg.trim() != r.msg37.trim() || !r.msg37_2.trim().is_empty() {
            row.status = Outcome::Protocol;
            row.message = None;
        }
    }
    row
}
pub(super) fn run(
    enabled: bool,
    even: bool,
    pool: &Pool,
    journal: &Journal,
    t: &mut Target,
    check: &mut Check,
    tx: &Sender<Event>,
) -> Trace {
    let mut log = Trace::default();
    if !enabled {
        return log;
    }
    let mut native = Native::new(even, Some(t.pcm));
    for (rank, &(group, obs)) in journal.leads.iter().enumerate() {
        if Instant::now() >= check.deadline {
            log.timeout = true;
            return log;
        }
        let p = pool.all[obs];
        let r = super::profile::measure(super::profile::Native, || native.scheduled(p, rank));

        let f = r.as_ref().map_or(p.f, |v| v.freq as f64);
        let dt = r.as_ref().map_or(p.dt, |v| v.dt as f64);
        let x = Fix {
            f,
            dt,
            start: ((dt + 0.5) * 200.).round() as isize,
            band: p.candidate().band,
        };
        let row = r.as_ref().map(|v| native_word(check, v, x, group, journal));
        if matches!(
            row.as_ref().map(|q| q.status),
            Some(Outcome::AlreadyDisplayed)
        ) {
            log.duplicate_fits += 1;
        }
        if matches!(row.as_ref().map(|q| q.status), Some(Outcome::Unsupported)) {
            let v = r.as_ref().unwrap();
            if v.msg37_2.trim().is_empty() {
                log.rejected.push((group, obs, x, v.itone, v.msg37.clone()));
            }
        }
        let meta = r.map(|v| {
            (
                format!("{:?}", v.source),
                v.iaptype,
                v.msg37,
                crate::digits(&v.itone),
            )
        });
        log.record(
            tx,
            Trial {
                group,
                obs,
                front: Front::Jtdx,
                map: "Native",
                decoder: "Native",
                f,
                dt,
                vector: None,
                status: Outcome::NoWord,
                support: None,
                native: meta,
            },
            row,
        );
    }
    log
}
