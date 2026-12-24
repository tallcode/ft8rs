//! Source: ft8rs 7271a73 decode/experiment/neural/reference/mod.rs via B13 detail.
use super::pass::{Indexed, Pair, Seed};
use super::*;

pub(super) type Batch = fn(&mut Frame<'_>, usize, &[Seed], Vec<Pair>, Vec<Indexed>);
pub(super) type Publisher = fn(&mut [Hit], &mut display::Display, &mut Publish<'_>, bool);

#[derive(Clone)]
pub(super) struct Hit {
    pub(super) site: crate::lineage::Site,
    pub(super) p: Peak,
    pub(super) bits: Word,
    pub(super) row: StreamDecodedMessage,
    pub(super) method: &'static str,
    pub(super) pass: usize,
    pub(super) sent: bool,
}
impl Hit {
    pub(super) fn ctx(&self) -> bool {
        self.method.ends_with("_CTX")
    }
    pub(super) fn prone(&self) -> bool {
        matches!(self.method, "OSD_BP" | "OSD_ERASE")
    }
    pub(super) fn close(&self, p: Peak) -> bool {
        (self.p.f - p.f).abs() < 3. && (self.p.dt - p.dt).abs() < 0.05
    }
    pub(super) fn make(
        p: Peak,
        x: &Features,
        d: fec::Decision,
        pass: usize,
        stage: &'static str,
        sic_calls: usize,
    ) -> Self {
        let (bits, method) = d;
        let itone = get_ft8_tones_from_codeword(&bits);
        let msg = unpack77(&bits[..77], None).expect("validated message");
        let row = StreamDecodedMessage {
            msg,
            itone,
            snr: x.snr(&itone),
            freq: p.f,
            dt: p.dt,
            sync: p.score,
        };
        Self {
            p,
            bits,
            row,
            method,
            pass,
            sent: false,
            site: crate::lineage::Site::reference(stage, method, pass, sic_calls),
        }
    }
}
pub(super) fn retain_context(hits: &mut Vec<Hit>, from: usize) {
    let keep: Vec<_> = hits
        .iter()
        .enumerate()
        .map(|(i, h)| {
            i < from
                || !h.ctx()
                || !hits.iter().enumerate().any(|(j, k)| {
                    i != j && (!k.ctx() || (j >= from && j < i)) && repeat::same(&h.bits, &k.bits)
                })
        })
        .collect();
    let mut it = keep.into_iter();
    hits.retain(|_| it.next().unwrap());
}

// Selectively delay context-dependent hits through the post-search round.
pub(super) fn publish(
    hits: &mut [Hit],
    display: &mut display::Display,
    emit: &mut Publish<'_>,
    pending_context: bool,
) {
    for h in hits {
        if h.sent || (pending_context && h.ctx()) {
            continue;
        }
        let mut output = h.row.clone();
        output.msg = display.text(&h.bits, &output.msg);
        emit(output, h.site);
        h.sent = true;
    }
}

pub(super) type Rejection = fn(&StreamDecodedMessage, &StreamDecodedMessage) -> bool;
pub(super) fn clean(hits: &mut Vec<Hit>, from: usize, reject: Rejection) {
    let mut good = vec![];
    for h in &hits[from..] {
        if h.prone()
            && hits
                .iter()
                .enumerate()
                .any(|(i, k)| (i < from || !k.prone()) && reject(&h.row, &k.row))
        {
            continue;
        }
        good.push(h.clone())
    }
    hits.truncate(from);
    hits.extend(good);
    retain_context(hits, from);
}

impl Frame<'_> {
    pub(super) fn unseen(&self, b: &Word) -> bool {
        self.hits.len() < 512 && !self.hits.iter().any(|h| h.bits == *b)
    }
    pub(super) fn add(&mut self, h: Hit) -> bool {
        if !self.unseen(&h.bits)
            || self
                .hits
                .iter()
                .any(|k| (self.net.recipe.reject)(&h.row, &k.row))
        {
            return false;
        }
        self.hits.push(h);
        true
    }
}

pub(super) fn accept(
    frame: &mut Frame<'_>,
    pass: usize,
    seeds: &[Seed],
    primary: Vec<Pair>,
    other: Vec<Indexed>,
) {
    let mut secondary = other.into_iter().peekable();
    let from = frame.hits.len();
    for (i, (t, d)) in primary.into_iter().enumerate() {
        let alt = secondary.next_if(|(j, _)| *j == i).map(|(_, v)| v);
        let key = seeds[i].0;
        for (q, (t, d)) in std::iter::once((t, d)).chain(alt).enumerate() {
            if frame.hits[from..].iter().any(|h| h.close(t.p)) {
                break;
            }
            if let Some((ans, features)) = d {
                if frame.unseen(&ans.0) {
                    let stage = match (pass == 5, q == 0) {
                        (false, true) => "primary",
                        (false, false) => "alternate",
                        (true, true) => "post_primary",
                        (true, false) => "post_alternate",
                    };
                    frame
                        .hits
                        .push(Hit::make(t.p, &features, ans, pass, stage, frame.sic_calls));
                }
                break;
            }
            if !key.2 && t.ee < 68. {
                frame.fail.insert(
                    (key, q),
                    Weak {
                        sic_calls: frame.sic_calls,
                        key: (key, q),
                        p: t.p,
                        ee: t.ee,
                        soft: t.soft,
                    },
                );
            }
        }
    }

    clean(&mut frame.hits, from, frame.net.recipe.reject);
}
