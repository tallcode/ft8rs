//! Read-only target observations inside the isolated Hybrid branch.
mod protocol;
mod scan;
mod templates;
#[cfg(test)]
mod tests;
mod trial;
mod wave;
use crate::decode::{cooperative::message::is_call, encode174_91::encode174_91};
use crate::stream::validation::{normalize_rx_frequency, validate_frequency_range};
use protocol::*;
use scan::*;
use serde_json::{json, Value};
use std::{
    sync::{
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    time::Instant,
};

/// One frozen search and one mailbox per slot. Only the N50 job and the
/// caller delivering native rows own senders. Neither NN history keeps one.
#[derive(Clone)]
pub(crate) struct Tap {
    pub(super) points: Arc<[(f64, f64)]>,
    pub(super) tx: Sender<Input>,
}
impl Tap {
    pub(crate) fn observe(&self, e: Value) {
        let _ = self.tx.send(Input::Row(e));
    }
}

pub(crate) enum Input {
    Soft(&'static str, bool, usize, f64, f64, Box<[f32; 174]>),
    Row(Value),
}
#[derive(Clone)]
struct Track {
    p: Peak,
    velocity: f64,
    age: u32,
    word: Word,
    soft: [f32; 174],
}
#[derive(Clone, Default)]
pub(crate) struct History {
    target: String,
    operator: String,
    peers: templates::Partners,
    tracks: Vec<Track>,
    grid: String,
    fox: u32,
    shadows: Vec<Peak>,
    hint: Option<(f64, u32)>,
}
fn field<'a>(r: &'a Value, k: &str) -> &'a str {
    r[k].as_str().unwrap_or("")
}

// Reject malformed input before constructing any AP word. In particular,
// a truncated 37-character message must never represent a different call.
fn call<'a>(r: &'a Value, key: &str) -> &'a str {
    let value = field(r, key);
    if is_call(value) && !value.starts_with('/') && !value.ends_with('/') && !value.contains("//") {
        value
    } else {
        ""
    }
}

pub(crate) fn parties(text: &str) -> (String, Vec<String>, String) {
    let words: Vec<_> = text.split_whitespace().collect();
    let clean = |s: &str| s.trim_matches(&['<', '>', ',', ';'][..]).to_string();
    let mut recipients = vec![];
    let mut sender = "";
    if words.first() == Some(&"CQ") || words.first() == Some(&"QRZ") || words.first() == Some(&"DE")
    {
        if let Some(w) = words.iter().skip(1).find(|w| {
            w.contains('<')
                || w.contains('/')
                || (w.len() >= 3
                    && w.chars().any(|c| c.is_ascii_alphabetic())
                    && w.chars().any(|c| c.is_ascii_digit()))
        }) {
            sender = w
        }
    } else if words.len() == 5 && words[1] == "RR73;" {
        sender = words[3];
        recipients = vec![clean(words[0]), clean(words[2])];
    } else if (2..=3).contains(&words.len()) || (words.len() == 4 && words[2] == "R") {
        sender = words[1];
        recipients.push(clean(words[0]));
    }
    let identity = if sender.is_empty() || sender == "<...>" {
        "unknown"
    } else if sender.starts_with('<') {
        "hash"
    } else {
        "direct"
    };
    (clean(sender), recipients, identity.to_string())
}

pub(crate) fn tones(e: &Value) -> Option<[i32; 79]> {
    let bytes: [u8; 79] = field(e, "tones").as_bytes().try_into().ok()?;
    let t = bytes.map(|x| i32::from(x) - i32::from(b'0'));
    if !t.iter().all(|&n| (0..8).contains(&n))
        || !([0, 36, 72]
            .into_iter()
            .all(|i| t[i..i + 7] == [3, 1, 4, 0, 6, 5, 2]))
    {
        return None;
    }
    Some(t)
}
fn native(e: &Value, tones: &[i32; 79]) -> bool {
    matches!(field(e, "method"), "Regular")
        && field(e, "kind") == "formal"
        && field(e, "identity") == "direct"
        && sender_hash(&extract(tones)).is_none()
}
fn pos(e: &Value) -> Option<Peak> {
    let f = e["freq"].as_f64()?;
    let dt = e["dt"].as_f64()?;
    ((0.0..=5950.).contains(&f) && (-15.0..=15.).contains(&dt)).then_some(Peak {
        f,
        dt,
        ..Default::default()
    })
}
fn grid4(text: &str) -> Option<&str> {
    let g = text.split_whitespace().last()?;
    crate::decode::cooperative::is_grid4(g).then_some(g)
}
fn requested_grid(request: &Value) -> Option<&str> {
    let g = field(request, "grid").get(..4)?;
    crate::decode::cooperative::is_grid4(g).then_some(g)
}
fn layout(a: &Peak, b: &Peak) -> bool {
    let d = (a.f - b.f).abs();
    (55.0..=245.).contains(&d)
        && (d - 60. * (d / 60.).round()).abs() <= 5.
        && (a.dt - b.dt).abs() <= 0.13
}
/// Check the wire representation before a callback or history update.
/// A native formatter may give a hash the appearance of a literal callsign.
pub(crate) fn annotate(request: &Value, e: &mut Value) {
    let target = call(request, "target");
    if target.is_empty() || !e.is_object() {
        return;
    }
    if !e["metrics"].is_object() {
        e["metrics"] = json!({});
    }
    let from_target = field(e, "sender") == target;
    if from_target
        && requested_grid(request)
            .zip(grid4(field(e, "text")))
            .is_some_and(|(expected, actual)| actual != expected)
    {
        e["metrics"]["grid_conflict"] = json!(true);
        return;
    }
    let Some(t) = tones(e) else { return };
    let bits = extract(&t);
    if let Some(k) = sender_hash(&bits) {
        e["metrics"]["sender_hash_bits"] = json!(k);
        if field(e, "identity") == "direct" {
            e["identity"] = json!("hash");
        }
    }
    if from_target {
        let valid = masks(target, call(request, "my"), true)
            .iter()
            .any(|m| m.fits(&bits))
            && encode174_91(&bits[..77]) == bits;
        e["metrics"]["sender_codeword"] = json!(valid);
        if !valid {
            e["metrics"]["role_conflict"] = json!(true);
        }
    }
}
impl History {
    pub(crate) fn learned_grid(&self) -> Option<String> {
        (!self.grid.is_empty()).then(|| self.grid.clone())
    }

    /// The previous native, directly addressed operator transmission is
    /// evidence for trying a split-frequency reply, never for confirming one.
    pub(crate) fn previous_operator_frequency(&self) -> Option<f64> {
        self.hint.filter(|(_, age)| *age == 3).map(|(f, _)| f)
    }

    pub(crate) fn update(
        &mut self,
        r: &Value,
        rows: &mut [Value],
        pcm: &[f32],
        shadows: Vec<Peak>,
    ) {
        let target = call(r, "target");
        let my = call(r, "my");
        if target.is_empty() || !pcm.iter().take(180_000).all(|v| v.is_finite()) {
            *self = Self::default();
            return;
        }
        let mut approved = vec![];
        if target != self.target || my != self.operator {
            *self = Self {
                target: target.to_owned(),
                operator: my.to_owned(),
                ..Self::default()
            };
        }
        let mut direct: Vec<Track> = vec![];
        let mut iq = None;
        for t in &mut self.tracks {
            t.age += 1;
        }
        self.tracks.retain(|t| t.age <= 8);
        self.fox = self.fox.saturating_sub(1);
        self.hint = self
            .hint
            .and_then(|(f, n)| (n > 0).then_some((f, n.saturating_sub(1))));
        for e in rows {
            annotate(r, e);
            let Some(t) = tones(e) else { continue };
            if e["metrics"]["grid_conflict"] == true
                || e["metrics"]["role_conflict"] == true
                || !native(e, &t)
            {
                continue;
            }
            let text = field(e, "text").to_owned();
            let bits = extract(&t);
            if encode174_91(&bits[..77]) != bits {
                continue;
            }
            let Some(p) = pos(e) else { continue };
            if !my.is_empty() && field(e, "sender") == my && e["recipients"][0] == target {
                self.hint = Some((p.f, 3));
            }
            if field(e, "sender") != target && e["recipients"][0] != target {
                continue;
            }
            approved.push((text.clone(), p.f, p.dt));
            if field(e, "sender") != target || direct.iter().any(|x| x.p.near(&p)) {
                continue;
            }
            if let Some(g) = grid4(&text) {
                self.grid = g.to_string();
            }
            let velocity = self
                .tracks
                .iter()
                .find(|a| (a.p.f - p.f).abs() < 4.)
                .map_or(0., |a| {
                    ((p.f - a.p.f) / (a.age.max(1) as f64)).clamp(-0.7, 0.7)
                });
            let soft = metrics(&iq.get_or_insert_with(|| IQ::new(pcm)).sample(&p)).1;
            direct.push(Track {
                p,
                velocity,
                age: 0,
                word: Word::new(text, t),
                soft,
            });
        }
        if direct.iter().any(|a| {
            direct
                .iter()
                .any(|b| layout(&a.p, &b.p) && a.word.t != b.word.t)
        }) {
            self.fox = 6;
        }
        self.peers.advance(target, my, &approved);
        self.tracks.retain(|t| {
            !direct
                .iter()
                .any(|x| x.p.near(&t.p) && x.word.t != t.word.t)
        });
        direct.append(&mut self.tracks);
        direct.truncate(32);
        self.tracks = direct;
        self.shadows = shadows;
    }
}
#[derive(Default)]
pub(crate) struct Plan {
    x: String,
    my: String,
    pub(crate) grid: String,
    pub(crate) foci: Vec<f64>,
    locks: Vec<(f64, f64, f64)>,
    masks: Vec<Mask>,
    words: Vec<Word>,
    search: Search,
    tracks: Vec<Track>,
    fox: bool,
}
impl Plan {
    pub(crate) fn has_operator(&self) -> bool {
        !self.my.is_empty()
    }

    pub(crate) fn prepare(h: &History, r: &Value, partial: &[f32]) -> Self {
        let x = call(r, "target").to_owned();
        let my = call(r, "my").to_owned();
        let lo = r.get("nfa").map_or(Some(200.), Value::as_f64);
        let hi = r.get("nfb").map_or(Some(3000.), Value::as_f64);
        let (Some(lo), Some(hi)) = (lo, hi) else {
            return Self::default();
        };
        let partial = &partial[..partial.len().min(180_000)];
        if x.is_empty()
            || validate_frequency_range(lo, hi).is_err()
            || !partial.iter().all(|s| s.is_finite())
        {
            return Self::default();
        }
        let empty;
        let h = if h.target == x && h.operator == my {
            h
        } else {
            empty = History::default();
            &empty
        };
        let fox = r["fox"] == true || h.fox > 0;
        let grid = requested_grid(r).unwrap_or(&h.grid).to_owned();
        let mut locks = vec![];
        let rx = normalize_rx_frequency(r["rx"].as_f64().unwrap_or_default(), lo, hi)
            .unwrap_or_default();
        if rx > 0. {
            locks.push((rx, f64::NAN, 26.));
        }
        let mut tracks = vec![];
        for t in &h.tracks {
            let age = t.age + 1;
            let f = t.p.f + t.velocity * age as f64;
            let d = if age <= 4 { t.p.dt } else { f64::NAN };
            if age % 2 == 0 || age >= 5 {
                locks.push((f, d, 4. + age as f64 * 2.));
            }
            tracks.push(t.clone());
        }

        if h.fox > 0 {
            for a in h.tracks.iter().take(5).filter(|t| t.age <= 4) {
                for k in [-1, 1, -2, 2] {
                    let f = a.p.f + k as f64 * 60.;
                    if (200.0..=3000.).contains(&f) && !locks.iter().any(|v| (v.0 - f).abs() < 5.) {
                        locks.push((f, a.p.dt, 6.));
                    }
                }
            }
        }

        let mut foci = vec![];
        for &(f, _, _) in &locks {
            if !foci.iter().any(|v: &f64| (*v - f).abs() <= 5.) {
                foci.push(f);
            }
        }
        if foci.is_empty() {
            if let Some((f, _)) = h.hint {
                foci.push(f);
            }
        }
        // Peak-only positions are never offered to an original session.
        for p in &h.shadows {
            locks.push((p.f, p.dt, 4.));
        }
        let mut masks = masks(&x, &my, fox);
        let mut words = vec![];
        for a in &tracks {
            if !words.iter().any(|w: &Word| w.t == a.word.t) {
                words.push(a.word.clone());
            }
        }
        for (text, b) in h.peers.bank(&x, &my, &grid, fox) {
            words.push(Word::new(text, fast(&b)));
        }
        let mut partners = 0;
        for w in &words {
            let mask = if w.text.contains("RR73;") {
                Mask::build("pair", &w.cw, &[(0, 66), (71, 77)])
            } else if !w.text.starts_with("CQ") && w.cw[74] == 0 {
                Mask::build("peer", &w.cw, &[(0, 58), (74, 77)])
            } else {
                continue;
            };
            if !masks.iter().any(|m| m.bits == mask.bits) {
                masks.push(mask);
                partners += 1;
                if partners >= 8 {
                    break;
                }
            }
        }
        let full: Vec<_> = words
            .iter()
            .filter(|w| {
                w.text.starts_with("CQ ")
                    || w.text.ends_with(" RR73")
                    || tracks.iter().any(|a| a.word.t == w.t)
            })
            .collect();
        let partial = condition(partial.to_vec());
        let mut search = search(&partial, &masks, &full, &locks, fox, false);
        search.peaks.retain(|p| p.f >= lo && p.f <= hi);
        if !masks.is_empty() && !search.peaks.is_empty() {
            let iq = IQ::new(&partial);
            for p in &mut search.peaks {
                iq.refine(p, &search.anchors[p.anchor]);
            }
            if !locks.is_empty() {
                search.peaks.extend(iq.coherent(&locks, &full));
            }
            if let Some(m) = masks
                .iter()
                .find(|m| m.name == "sender" || m.name == "literal")
            {
                search.peaks.extend(iq.blind(m, lo, hi));
            }
            search.peaks.retain(|p| p.f >= lo && p.f <= hi);
            search.peaks.sort_by(|a, b| {
                (b.score + if b.lock { 1. } else { 0. })
                    .total_cmp(&(a.score + if a.lock { 1. } else { 0. }))
            });
        }
        Self {
            x,
            my,
            grid,
            foci,
            locks,
            masks,
            words,
            search,
            tracks,
            fox,
        }
    }

    pub(crate) fn register(&self) -> (Tap, Receiver<Input>) {
        let (tx, rx) = mpsc::channel();
        let points = self
            .search
            .peaks
            .iter()
            .take(32)
            .map(|p| (p.f, p.dt))
            .collect();
        (Tap { points, tx }, rx)
    }
}
#[derive(Default)]
pub(crate) struct Outcome {
    pub(crate) shadows: Vec<Peak>,
}
