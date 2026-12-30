//! Slot-local hypothesis tests. All hypotheses compete on the same samples.
//! The only downstream link publishes candidates or empty-text traces.
use super::*;
use crate::decode::{
    decode174_91::{decode174_91, DecodeResult},
    genft8::get_ft8_tones_from_codeword,
    osd174_91::osd_decode174_91,
    packjt77::{unpack77, HashCallBook},
};
use std::time::Duration;

#[derive(Clone)]
struct Proposal {
    word: Word,
    metric: f32,
    method: String,
    free: f32,
    known: f32,
    nn: f32,
}
fn evidence(l: &[f32; 174], cw: &[u8; 174], m: Option<&Mask>, test: bool) -> f32 {
    let mut a = 0.;
    let mut b = 0.;
    for (i, (&x, &y)) in l.iter().zip(cw).enumerate() {
        if m.is_some_and(|m| (i < 77 && m.bits[i] >= 0) != test) {
            continue;
        }
        a += x * (2. * y as f32 - 1.);
        b += x * x;
    }
    a / (b + 1e-9).sqrt()
}
fn support(l: &[f32; 174], m: &Mask) -> f32 {
    let mut a = 0.;
    let mut b = 0.;
    for (&x, &y) in l.iter().zip(&m.bits) {
        if y >= 0 {
            a += x * (2. * y as f32 - 1.);
            b += x * x;
        }
    }
    a / (b + 1e-9).sqrt()
}
fn candidate(result: DecodeResult, m: &Mask, plan: &Plan, book: &HashCallBook) -> Option<Word> {
    let b = &result.message91[..77];
    if !m.fits(b) || encode174_91(b) != result.cw {
        return None;
    }
    let text = unpack77(b, Some(book))?;
    if parties(&text).0 != plan.x || text.contains("<...>") {
        return None;
    }
    Some(Word::new(text, get_ft8_tones_from_codeword(&result.cw)))
}
fn decode(l: &[f32; 174], mask: &Mask, depth: usize) -> Option<DecodeResult> {
    let mut a = *l;
    let mut ap = [0i8; 174];
    let rms = (l.iter().map(|x| x * x).sum::<f32>() / 174.)
        .sqrt()
        .max(1e-8);
    for x in &mut a {
        *x = (*x * 2.8 / rms).clamp(-10., 10.);
    }
    for (i, &x) in mask.bits.iter().enumerate() {
        if x >= 0 {
            ap[i] = 1;
            a[i] = (2. * x as f32 - 1.) * 24.;
        }
    }
    match depth {
        0 => decode174_91(&a.map(f64::from), &ap, -1),
        1 => decode174_91(&a.map(f64::from), &ap, 3),
        2 => osd_decode174_91(&a, &ap, 4),
        3 | 4 => {
            let mut rank: Vec<_> = (0..174).filter(|&i| ap[i] == 0).collect();
            rank.sort_by(|&i, &j| a[i].abs().total_cmp(&a[j].abs()));
            if depth == 3 {
                for &i in &rank[..12] {
                    a[i] = 0.;
                }
            } else {
                for &i in &rank[1..5] {
                    a[i] = -a[i].signum() * 1.3;
                }
            }
            decode174_91(&a.map(f64::from), &ap, 2)
        }
        _ => None,
    }
}
struct Slot {
    notify: Sender<Value>,
    assessed: usize,
    seeds: Vec<(Peak, [i32; 79])>,
    strong: Vec<f64>,
    group: Vec<(Peak, [i32; 79])>,
    shadows: Vec<Peak>,
    seen: Vec<(Peak, String)>,
}
impl Slot {
    fn emit(&self, row: Value) {
        // The live callback may already have stopped.
        let _ = self.notify.send(row);
    }

    fn trace(&self, clock: &Clock, p: &Peak, method: &str) {
        self.emit(json!({
            "at": clock.at(), "kind": "trace", "method": method, "source": "exp",
            "text": "", "sender": "", "identity": "unknown", "recipients": [],
            "freq": p.f, "dt": p.dt, "snr": Value::Null, "tones": "", "score": p.score,
            "metrics": {"sync": p.pilot, "known": p.known, "drift": p.drift}
        }));
    }
}
struct Clock {
    start: Instant,
    lag: f64,
    deadline: Instant,
}
impl Clock {
    fn new(start: Instant, lag: f64, deadline: Option<Instant>) -> Self {
        let lag = lag.max(0.);
        let cap = start + Duration::from_secs_f64((2.89 - lag).max(0.));
        Self {
            start,
            lag,
            deadline: deadline.map_or(cap, |d| d.min(cap)),
        }
    }
    fn at(&self) -> f64 {
        self.start.elapsed().as_secs_f64() + self.lag
    }
    fn late(&self) -> bool {
        Instant::now() >= self.deadline
    }
}

#[test]
fn realtime_budget_only_shortens_the_slot_tail() {
    let start = Instant::now();
    let early = start + Duration::from_millis(900);
    let late = start + Duration::from_secs(10);
    assert_eq!(Clock::new(start, 0., Some(early)).deadline, early);
    assert_eq!(
        Clock::new(start, 0.5, Some(late)).deadline,
        start + Duration::from_millis(2390)
    );
    assert_eq!(Clock::new(start, 3., None).deadline, start);
}
struct TrialInput<'a> {
    audio: &'a [f32],
    iq: &'a IQ,
    clock: &'a Clock,
    book: &'a HashCallBook,
}
struct Soft {
    p: Peak,
    v: Box<[f32; 174]>,
    name: &'static str,
    residual: usize,
    priority: bool,
    score: f32,
}
impl Plan {
    fn collect(&self, item: Input, d: &mut Slot, soft: &mut Vec<Soft>) {
        match item {
            Input::Row(e) => {
                let (Some(p), Some(t)) = (pos(&e), tones(&e)) else {
                    return;
                };
                if e["snr"].as_f64().unwrap_or(-30.) > -16. {
                    d.strong.push(p.f);
                }
                if native(&e, &t) {
                    if field(&e, "sender") == self.x {
                        d.group.push((p, t));
                    } else {
                        d.seeds.push((p, t));
                    }
                }
            }
            Input::Soft(name, priority, residual, f, dt, v) => {
                let best = self
                    .masks
                    .iter()
                    .map(|m| support(&v, m))
                    .fold(-10., f32::max);
                let nearby = self
                    .search
                    .peaks
                    .iter()
                    .find(|x| (x.f - f).abs() < 3.2 && (x.dt - dt).abs() < 0.16);
                let val = best
                    + if priority { 0.4 } else { 0. }
                    + nearby.map_or(0., |p| (p.score - 4.).clamp(0., 4.) * 0.48);
                if priority || val >= 1.85 || nearby.is_some() {
                    let p = Peak {
                        f,
                        dt,
                        score: val,
                        pilot: nearby.map_or(0., |a| a.pilot),
                        known: best,
                        drift: nearby.map_or(0., |a| a.drift),
                        lock: nearby.is_some_and(|a| a.lock),
                        tag: name,
                        ..Default::default()
                    };
                    soft.push(Soft {
                        p,
                        v,
                        name,
                        residual,
                        priority,
                        score: val,
                    });
                }
            }
        }
    }
    fn attempt(
        &self,
        src: &TrialInput<'_>,
        p: &Peak,
        nn: Option<&Soft>,
        tag: &str,
        level: u8,
        d: &mut Slot,
    ) {
        let c = src.clock;
        if c.late() {
            return;
        }
        if d.seen.iter().any(|(q, t)| q.near(p) && t == tag) {
            return;
        }
        if tag != "sic" && d.strong.iter().any(|x| (x - p.f).abs() < 49.) {
            return;
        }
        let aligned = if p.tag == "sparse" || matches!(tag, "fine" | "sic" | "fox-gap") {
            let key = self
                .masks
                .iter()
                .find(|m| m.name == p.tag)
                .unwrap_or(&self.masks[0]);
            Some(src.iq.align(p, key))
        } else {
            None
        };
        let phase = aligned
            .as_ref()
            .filter(|x| x.snr > 16. && x.sender > 1. && x.residual < 1.8);
        let p = phase.map_or(p, |a| &a.p);
        let (power, raw, alt) = metrics(&src.iq.sample(p));
        let llr = nn.map_or(phase.map_or(&raw, |a| &a.soft), |a| &*a.v);
        // Retain prior evidence for ranking *only* on stable sender bits.
        // Unknown partner, report, CRC and parity are always measured now.
        let mut stable = *llr;
        let historic = self
            .tracks
            .iter()
            .filter(|t| t.p.near(p) && (t.age + 1) % 2 == 0)
            .take(4);
        for t in historic {
            if let Some(m) = self
                .masks
                .iter()
                .find(|m| (m.name == "sender" || m.name == "literal") && m.fits(&t.word.cw))
            {
                for (i, bit) in m.bits.iter().enumerate() {
                    if *bit >= 0 {
                        stable[i] += 0.12 * t.soft[i].clamp(-4., 4.);
                    }
                }
            }
        }
        let mut proposals = vec![];
        let mut ranked: Vec<_> = self
            .masks
            .iter()
            .filter(|m| self.fox || !m.name.starts_with("fox") || m.name == "fox")
            .map(|m| (support(&stable, m), m))
            .collect();
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut offer = |w: &Word, method: &str| {
            if proposals.iter().any(|a: &Proposal| a.word.t == w.t) {
                return;
            }
            let Some(m) = self
                .masks
                .iter()
                .filter(|m| m.fits(&w.cw))
                .min_by_key(|m| m.pilot.len())
            else {
                return;
            };
            let x = energy(&power, &w.t);
            let y = evidence(&raw, &w.cw, Some(m), false);
            let z = evidence(&raw, &w.cw, Some(m), true);
            let n = if nn.is_some() {
                evidence(llr, &w.cw, None, false)
            } else {
                0.
            };
            let metric = x + 0.32 * y + 0.15 * z + 0.18 * n;
            proposals.push(Proposal {
                word: w.clone(),
                metric,
                method: method.to_string(),
                known: z,
                free: y,
                nn: n,
            });
        };
        // Rank exact-message hypotheses before trying constrained FEC.
        let mut top = Vec::new();
        for (i, w) in self.words.iter().enumerate() {
            let mut v = energy(&power, &w.t);
            if nn.is_some() {
                v += 0.45 * evidence(llr, &w.cw, None, false);
            }
            let mut same = [0.; 174];
            let mut n = 0;
            for t in &self.tracks {
                if t.word.t == w.t && t.p.near(p) && (t.age + 1) % 2 == 0 {
                    n += 1;
                    for (s, x) in same.iter_mut().zip(&t.soft) {
                        *s += *x;
                    }
                }
            }
            if n > 0 {
                let combined = std::array::from_fn(|i| raw[i] + 0.18 * same[i] / (n as f32).sqrt());
                let boost = (evidence(&combined, &w.cw, None, false)
                    - evidence(&raw, &w.cw, None, false))
                .clamp(0., 1.5);
                v += boost;
            }
            top.push((v, i));
        }
        top.sort_by(|a, b| b.0.total_cmp(&a.0));
        for &(_, i) in top.iter().take(4) {
            let w = &self.words[i];
            let same = self.tracks.iter().any(|t| t.p.near(p) && t.word.t == w.t);
            offer(
                w,
                if same {
                    "repeat"
                } else if w.text.contains("RR73;") {
                    "fox-pair"
                } else {
                    "template"
                },
            );
        }
        let nmask = if level == 0 { 2 } else { 4 };
        for (i, &(s, m)) in ranked.iter().enumerate() {
            if i >= nmask && m.name != "sender" && m.name != p.tag {
                continue;
            }
            if s < 0.1 && level == 0 && i > 0 {
                continue;
            }
            let depth = if p.tag == "sparse" && m.name == "sender" {
                5
            } else if level == 0 {
                1
            } else if level == 1 {
                2
            } else {
                5
            };
            for phase in 0..depth {
                if c.late() {
                    break;
                }
                let channel = if nn.is_none() && phase == 3 {
                    &raw
                } else if nn.is_none() && phase == 1 && (aligned.is_none() || tag == "sic") {
                    &alt
                } else {
                    llr
                };
                if let Some(w) =
                    decode(channel, m, phase).and_then(|r| candidate(r, m, self, src.book))
                {
                    let method = format!(
                        "{}-{}-{}",
                        tag,
                        m.name,
                        ["bp", "osd", "deep", "erase", "chase"][phase]
                    );
                    offer(&w, &method);
                    break;
                }
            }
        }
        proposals.sort_by(|a, b| b.metric.total_cmp(&a.metric));
        let Some(a) = proposals.first() else { return };
        let margin = a.metric - proposals.get(1).map_or(0., |q| q.metric);
        let top = energy(&power, &a.word.t);
        let repeat = a.method == "repeat";
        if top < 3.0 && a.nn < 3.2 && !repeat {
            return;
        }
        let is_template = matches!(a.method.as_str(), "template" | "repeat" | "fox-pair");
        let mut wave_score = 0.;
        let mut rival = 0.;
        let mut fit = wave::Fit::default();
        let mut refined = p.clone();
        let use_wave = !c.late() && d.assessed < 56;
        d.assessed += 1;
        if use_wave {
            let eval = |w: &Word| {
                let ft = wave::fit(src.audio, &w.t, p.f, p.dt, p.drift);
                let mut v = ft.coherent.max(ft.segmented - 12.);
                v = v.max(ft.fade - 5.).max(ft.echo - 4.).max(ft.nonlinear - 4.);
                (ft, v)
            };
            (fit, wave_score) = eval(&a.word);
            if margin < 3.0 {
                if let Some(b) = proposals.get(1) {
                    rival = eval(&b.word).1;
                }
            }
            if wave_score >= 18. {
                refined.f = fit.f;
                refined.dt = fit.dt;
                refined.drift = fit.drift;
            }
        }
        let score =
            a.metric as f64 + 0.045 * wave_score.min(150.) + 0.1 * margin.clamp(0., 4.) as f64;
        let verified = encode174_91(&a.word.cw[..77]) == a.word.cw;
        let consistent = (a.free > 0.4 && a.known > -0.8 && top >= 2.75)
            || (!is_template && a.free > 4.5 && top >= 6.);
        let supported = (!is_template && (top > 4.45 || a.nn > 5.0) && a.free > 2.8)
            || (!use_wave && top >= 7. && margin > 2.4 && a.free > 3. && a.known > 1.);
        let fitted = use_wave
            && wave_score >= 29.
            && wave_score - rival > 5.
            && fit.parity >= 3.7
            && (fit.coherent > 28. || a.free > 2.8);
        let short = a.word.cw[74..77] == [0, 0, 0] || a.word.cw[74..77] == [1, 0, 0];
        let accept = verified
            && consistent
            && (supported || fitted)
            && (!short || fitted || (top > 8.5 && a.known > 1.2));
        if !accept {
            return;
        }
        let (sender, recipients, id) = parties(&a.word.text);
        if sender != self.x {
            return;
        }
        d.seen.push((p.clone(), tag.to_string()));
        let metrics = json!({
            "score_family": "pursuit", "sync": p.pilot, "drift": refined.drift,
            "nn_residual": nn.map(|n| n.residual), "nn_priority": nn.map(|n| n.priority),
            "branch": tag
        });
        d.emit(json!({
            "at": c.at(), "kind": "weak", "method": a.method, "source": "exp",
            "text": a.word.text, "sender": sender, "identity": id, "recipients": recipients,
            "freq": refined.f, "dt": refined.dt, "snr": Value::Null,
            "tones": a.word.t.iter().map(ToString::to_string).collect::<String>(),
            "score": score, "metrics": metrics
        }));
    }

    pub(crate) fn run(
        self,
        audio: Vec<f32>,
        rx: Receiver<Input>,
        start: Instant,
        lag: f64,
        callback: Sender<Value>,
        deadline: Option<Instant>,
    ) -> Outcome {
        let c = Clock::new(start, lag, deadline);
        if c.late()
            || self.masks.is_empty()
            || audio.len() < 1920
            || !audio.iter().take(180_000).all(|v| v.is_finite())
        {
            return Outcome::default();
        }
        let audio = condition(audio);
        let mut d = Slot {
            notify: callback,
            assessed: 0,
            seeds: vec![],
            strong: vec![],
            group: vec![],
            shadows: vec![],
            seen: vec![],
        };
        let mut soft = vec![];
        let book = HashCallBook::new();
        book.save(&self.x);
        if !self.my.is_empty() {
            book.save(&self.my);
        }
        let iq = IQ::new(&audio);
        let src = TrialInput {
            iq: &iq,
            audio: &audio,
            clock: &c,
            book: &book,
        };
        let drain = |d: &mut Slot, soft: &mut Vec<Soft>| {
            for x in rx.try_iter() {
                self.collect(x, d, soft);
            }
        };
        drain(&mut d, &mut soft);
        let mut seen = vec![];
        for p in &self.search.peaks {
            if c.late() {
                continue;
            }
            if seen.iter().any(|q| p.near(q)) {
                continue;
            }
            seen.push(p.clone());
            let trace = (p.tag != "sparse" || p.score > 6.85)
                && p.pilot >= 3.2
                && p.known >= 2.7
                && (p.score >= if p.lock { 6.2 } else { 6.88 })
                && !d.strong.iter().any(|f| (f - p.f).abs() < 49.);
            if trace {
                if p.tag != "predicted" && p.tag != "sparse" && p.pilot > 3.5 && !p.lock {
                    d.shadows.push(p.clone());
                }
                d.trace(&c, p, p.tag);
            }
            self.attempt(&src, p, None, "raw", 0, &mut d);
        }
        drain(&mut d, &mut soft);
        let mut neural_used = 0;
        let consume = |d: &mut Slot, soft: &mut Vec<Soft>, max: usize, n: &mut usize| {
            soft.sort_by(|a, b| b.score.total_cmp(&a.score));
            for s in soft.drain(..max.min(soft.len())) {
                if *n >= 50 {
                    continue;
                }
                if c.late() {
                    continue;
                }
                if !s.priority && s.score < 2.5 {
                    continue;
                }
                self.attempt(
                    &src,
                    &s.p,
                    Some(&s),
                    s.name,
                    if s.score > 3.5 { 2 } else { 1 },
                    d,
                );
                *n += 1;
            }
        };
        consume(&mut d, &mut soft, 16, &mut neural_used);
        for (i, p) in self.search.peaks.iter().enumerate().take(16) {
            if c.late() {
                continue;
            }
            if i % 4 == 0 {
                drain(&mut d, &mut soft);
                consume(&mut d, &mut soft, 6, &mut neural_used);
            }
            self.attempt(
                &src,
                p,
                None,
                "fine",
                if i < 6 || p.lock { 2 } else { 1 },
                &mut d,
            );
        }
        let mut sic_done = false;
        let mut predicted = false;
        loop {
            drain(&mut d, &mut soft);
            if !c.late() && !predicted {
                let mut extra = vec![];
                for (a, t) in d.group.iter().take(6) {
                    for (b, u) in d.group.iter().take(6) {
                        if t != u && layout(a, b) {
                            for step in [-1, 1, -2, 2] {
                                let f = a.f + step as f64 * 60.;
                                let q = Peak {
                                    f,
                                    dt: 0.5 * (a.dt + b.dt),
                                    tag: "missing",
                                    lock: true,
                                    ..Default::default()
                                };
                                if (200.0..=3000.).contains(&f)
                                    && !d.group.iter().any(|(r, _)| r.near(&q))
                                    && !extra.iter().any(|r| q.near(r))
                                {
                                    extra.push(q);
                                }
                            }
                        }
                    }
                }
                for mut q in extra.into_iter().take(6) {
                    if c.late() {
                        break;
                    }
                    iq.refine(&mut q, &self.masks[0].pilot);
                    predicted = true;
                    self.attempt(&src, &q, None, "fox-gap", 2, &mut d);
                }
            }
            if !sic_done && !d.seeds.is_empty() && !c.late() {
                let mut residual = audio.clone();
                let mut sub: Vec<Peak> = vec![];
                for (q, t) in &d.seeds {
                    if sub.iter().any(|p| q.near(p)) {
                        continue;
                    }
                    if !self.locks.iter().any(|t| (t.0 - q.f).abs() < 100.)
                        && !self
                            .search
                            .peaks
                            .iter()
                            .take(12)
                            .any(|p| (p.f - q.f).abs() < 70.)
                    {
                        continue;
                    }
                    let bits = extract(t);
                    if encode174_91(&bits[..77]) != bits {
                        continue;
                    }
                    wave::subtract(&mut residual, t, q.f, q.dt);
                    sub.push(q.clone());
                    if sub.len() >= 6 {
                        break;
                    }
                }
                if !sub.is_empty() {
                    let anchors: Vec<_> = self
                        .words
                        .iter()
                        .filter(|w| w.text.starts_with("CQ ") || w.text.ends_with(" RR73"))
                        .take(3)
                        .collect();
                    let search = search(
                        &residual,
                        &self.masks,
                        &anchors,
                        &self.locks,
                        self.fox,
                        true,
                    );
                    let clean = IQ::new(&residual);
                    let after = TrialInput {
                        audio: &residual,
                        iq: &clean,
                        ..src
                    };
                    for mut p in search
                        .peaks
                        .into_iter()
                        .filter(|p| sub.iter().any(|s| (s.f - p.f).abs() < 110.))
                        .take(8)
                    {
                        if c.late() {
                            break;
                        }
                        let idx = p.anchor;
                        clean.refine(&mut p, &search.anchors[idx]);
                        if p.pilot >= 3. && p.known >= 2.8 && p.score >= 6.4 {
                            d.trace(&c, &p, "sic");
                        }
                        self.attempt(&after, &p, None, "sic", 2, &mut d);
                        if !c.late() && p.score > 4.0 {
                            for df in [-0.6, 0.6] {
                                let q = Peak {
                                    f: p.f + df,
                                    ..p.clone()
                                };
                                self.attempt(&after, &q, None, "sic", 2, &mut d);
                            }
                        }
                    }
                }
                sic_done = true;
            }
            consume(&mut d, &mut soft, 32, &mut neural_used);
            if c.late() {
                break;
            }
            if !soft.is_empty() {
                continue;
            }
            match rx.recv_timeout(c.deadline.saturating_duration_since(Instant::now())) {
                Ok(x) => self.collect(x, &mut d, &mut soft),
                Err(_) => break,
            }
        }
        Outcome { shadows: d.shadows }
    }
}
