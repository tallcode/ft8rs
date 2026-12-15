//! Bounded retry on immutable phase likelihoods from blind reception.
//! No channel fitting, candidate discovery, subtraction, or persistent state.
//! Every arm sees the same slots in the queue, including unsuccessful trials.

use super::field::{data_index, demap, feedback, score, supported, transition, Channel, Peak};
use super::{polar, valid_tones, PolarApContext, Spectrum, StreamDecodedMessage};
use std::time::Instant;

const PHASE_LIMIT: usize = 12;
const TRACK_LIMIT: usize = 4;
const TASK_LIMIT: usize = 16;
const ROUNDS: usize = 3;
const FRAME_MIN: f64 = 91.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Terminal,
    #[cfg(test)]
    Control,
}

#[derive(Default, Debug, serde::Serialize)]
pub(super) struct Stats {
    pub(super) calls: usize,
    pub(super) accepted: usize,
    pub(super) rejected: usize,
    /// Includes explicit and past sender hypotheses, excludes generic CQ.
    pub(super) call_hint_calls: usize,
    pub(super) call_hint_accepted: usize,
    pub(super) track_calls: usize,
}

struct Track {
    fitted: Channel,
    // The v8/v9 multipath acceptance tests use the original symbol spectrum.
    original: Box<Spectrum>,
}

struct Frozen {
    p: Peak,
    width: f64,
    ordinary: Channel,
    track: Option<Track>,
}

#[derive(Default)]
pub(super) struct Bank {
    phase: Vec<Frozen>,
    tracks: Vec<Frozen>,
}

fn nearby(p: Peak, f: f64, dt: f64) -> bool {
    (p.f - f).abs() < 1.4 && (p.dt - dt).abs() < 0.06
}

fn allowed(h: &polar::Hint) -> bool {
    matches!(h.name, "cq" | "target" | "cq-target" | "calls")
        && h.mask
            .iter()
            .enumerate()
            .all(|(i, &v)| v == 0 || (v == 1 && (i < 58 || (74..77).contains(&i))))
}

fn plain_call(sender: &str) -> bool {
    sender.bytes().all(|b| b.is_ascii_alphanumeric())
        && sender.ends_with(|c: char| c.is_ascii_alphabetic())
        && crate::decode::packjt77::is_stdcall(sender)
}

/// The caller owns the time cutoff and supplies only corroborated *past*
/// senders, newest first. An explicit receiver setting takes precedence.
/// History never supplies a target pair, a direction reversal or a tail.
fn for_candidate<'a>(
    context: PolarApContext<'a>,
    history: &'a [(String, f64)],
    frequency: f64,
) -> PolarApContext<'a> {
    if !context.enabled || context.hiscall.is_some_and(|s| !s.trim().is_empty()) {
        return context;
    }
    let mut nearby = history
        .iter()
        .filter(|(sender, f)| (frequency - f).abs() <= 5. && plain_call(sender));
    let Some((sender, f)) = nearby.next() else {
        return context;
    };
    // Two callers on top of each other do not identify a unique sender.
    if nearby.any(|(other, _)| other != sender) {
        return context;
    }
    PolarApContext {
        enabled: true,
        mycall: None,
        hiscall: Some(sender),
        frequency: *f,
        width: 5.,
        tails: false,
    }
}

impl Bank {
    /// A later blind success can free space previously assigned to failed
    /// hypotheses of the same signal. It never supplies content for a retry.
    pub(super) fn retire(&mut self, f: f64, dt: f64) {
        self.phase.retain(|s| !nearby(s.p, f, dt));
        self.tracks.retain(|s| !nearby(s.p, f, dt));
    }

    /// Keep the most convincing public pilots, regardless of AP context.
    /// Separate quotas prevent the phase path from crowding out two-ray fits.
    pub(super) fn push(
        &mut self,
        p: Peak,
        ch: &Channel,
        width: f64,
        track: Option<(&Channel, &Spectrum)>,
    ) {
        if !p.f.is_finite()
            || !(-0.5..=1.86).contains(&p.dt)
            || !ch.pilot.is_finite()
            || ch.pilot < 31.
            || !ch.pilot_blocks.iter().all(|&b| b >= 3.)
        {
            return;
        }
        let (pool, limit) = if track.is_some() {
            (&mut self.tracks, TRACK_LIMIT)
        } else {
            (&mut self.phase, PHASE_LIMIT)
        };
        let replace = pool
            .iter()
            .position(|s| nearby(p, s.p.f, s.p.dt))
            .or_else(|| (pool.len() == limit).then_some(limit - 1));
        if let Some(i) = replace {
            if pool[i].ordinary.pilot >= ch.pilot {
                return;
            }
            pool.remove(i);
        }
        let track = track.map(|(fitted, s)| Track {
            fitted: fitted.clone(),
            original: Box::new(Spectrum {
                values: s.values,
                observed: s.observed,
            }),
        });
        let i = pool.partition_point(|s| s.ordinary.pilot >= ch.pilot);
        pool.insert(
            i,
            Frozen {
                p,
                width,
                ordinary: ch.clone(),
                track,
            },
        );
    }

    // CQ is always available with AP. Reserve some attempts for explicit
    // in-window calls, without allowing guesses of grid, report or closing.
    fn tasks(
        &self,
        context: PolarApContext<'_>,
        history: &[(String, f64)],
        low: f64,
        high: f64,
        existing: &[StreamDecodedMessage],
    ) -> Vec<(&Frozen, polar::Hint)> {
        let mut cq = Vec::new();
        let mut calls = Vec::new();
        for source in self.tracks.iter().chain(&self.phase) {
            let p = source.p;
            if !(low..=high).contains(&p.f) || existing.iter().any(|r| nearby(p, r.freq, r.dt)) {
                continue;
            }
            let context = for_candidate(context, history, p.f);
            for h in polar::hints(
                PolarApContext {
                    tails: false,
                    mycall: context.mycall.filter(|s| plain_call(s.trim())),
                    hiscall: context.hiscall.filter(|s| plain_call(s.trim())),
                    ..context
                },
                p.f,
            )
            .into_iter()
            .filter(allowed)
            {
                if h.name == "cq" {
                    cq.push((source, h));
                } else {
                    calls.push((source, h));
                }
            }
        }
        calls.sort_by_key(|(_, h)| match h.name {
            "calls" => 0,
            "target" => 1,
            _ => 2,
        });
        let n = calls.len().min((TASK_LIMIT - cq.len()).max(4));
        cq.truncate(TASK_LIMIT - n);
        cq.extend(calls.into_iter().take(n));
        cq
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn run(
        &self,
        context: PolarApContext<'_>,
        mode: Mode,
        low: f64,
        high: f64,
        deadline: Instant,
        existing: &[StreamDecodedMessage],
        emit: &mut dyn FnMut(&StreamDecodedMessage),
    ) -> Stats {
        self.run_with_history(context, &[], mode, low, high, deadline, existing, emit)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_with_history(
        &self,
        context: PolarApContext<'_>,
        history: &[(String, f64)],
        mode: Mode,
        low: f64,
        high: f64,
        deadline: Instant,
        existing: &[StreamDecodedMessage],
        emit: &mut dyn FnMut(&StreamDecodedMessage),
    ) -> Stats {
        let mut stats = Stats::default();
        if !context.enabled || Instant::now() >= deadline {
            return stats;
        }
        let mut rows: Vec<StreamDecodedMessage> = Vec::new();
        for (source, hint) in self.tasks(context, history, low, high, existing) {
            if Instant::now() >= deadline {
                break;
            }
            let (width, ap) = match mode {
                Mode::Terminal => (source.width, Some(&hint)),
                // Spend the same number of FEC calls on unmasked retries.
                #[cfg(test)]
                Mode::Control => {
                    let factor = match hint.name {
                        "cq" => 0.75,
                        "target" => 1.35,
                        "calls" => 0.55,
                        _ => 1.75,
                    };
                    (source.width * factor, None)
                }
            };
            let ch = source.model();
            let tr = transition(width);
            let mut prior = [0.; 174];
            let (mut llr, free) = demap(ch, &tr, &prior);
            for round in 0..ROUNDS {
                if Instant::now() >= deadline {
                    return stats;
                }
                if round > 0 {
                    // Only blind code evidence can enter the demapper.
                    // The call hint is applied separately at the FEC step.
                    feedback(&mut prior, &llr);
                    llr = demap(ch, &tr, &prior).0;
                }
                if Instant::now() >= deadline {
                    return stats;
                }
                let uses_call = ap.is_some_and(|h| h.name != "cq");
                stats.calls += 1;
                stats.call_hint_calls += usize::from(uses_call);
                stats.track_calls += usize::from(source.track.is_some());
                let Some((msg, tones)) = polar::decode_hint(&llr, ap) else {
                    continue;
                };
                let p = source.p;
                if existing
                    .iter()
                    .chain(&rows)
                    .any(|r| r.itone == tones || r.msg == msg || nearby(p, r.freq, r.dt))
                {
                    continue;
                }
                let Some(bits) = source.accept(&tones, width, free, &hint) else {
                    stats.rejected += 1;
                    continue;
                };
                if Instant::now() >= deadline {
                    return stats;
                }
                let row = StreamDecodedMessage {
                    freq: p.f,
                    dt: p.dt,
                    msg,
                    itone: tones,
                    sync: bits,
                    snr: 10. * (source.ordinary.rho * 6.25 / 2500.).log10(),
                };
                emit(&row);
                rows.push(row);
                stats.accepted += 1;
                stats.call_hint_accepted += usize::from(uses_call);
            }
        }
        stats
    }
}

impl Frozen {
    fn model(&self) -> &Channel {
        self.track.as_ref().map_or(&self.ordinary, |t| &t.fitted)
    }

    fn accept(&self, tones: &[i32; 79], width: f64, free: f64, hint: &polar::Hint) -> Option<f64> {
        if !valid_tones(tones) {
            return None;
        }
        let tr = transition(width);
        // 'free' is frozen before the first feedback or AP step.
        let ch = self.model();
        let (bits, mut halves, mut wins) = score(ch, tones, &tr, free);
        if !bits.is_finite() || bits < FRAME_MIN {
            return None;
        }
        if let Some(track) = &self.track {
            let raw = score(&self.ordinary, tones, &transition(0.4), 0.);
            halves = raw.1;
            wins = raw.2;
            if !supported(&track.original, tones) {
                return None;
            }
        }
        if wins < 18 || !halves.iter().all(|v| *v > 1.) {
            return None;
        }
        // Marginalize every data symbol touching even one hinted bit.
        // Replacing all eight tone likelihoods by their uniform mean leaves
        // the unrestricted evidence unchanged. Those symbols contribute no
        // tone labels to this second score, including partially masked ones.
        // This check reuses the same audio and is not independent evidence.
        let mut unforced = ch.clone();
        let mut count = 0;
        for (k, bank) in unforced.obs.iter_mut().enumerate() {
            if let Some(i) = data_index(k) {
                if hint.mask[i..i + 3].iter().all(|&v| v == 0) {
                    count += 1;
                } else {
                    let mean = std::array::from_fn(|j| bank.iter().map(|r| r[j]).sum::<f64>() / 8.);
                    *bank = [mean; 8];
                }
            }
        }
        let evidence = score(&unforced, tones, &tr, free).0;
        (evidence >= FRAME_MIN * f64::from(count) / 58.).then_some(bits)
    }
}

#[cfg(test)]
#[path = "../../../tests/decoder/random.rs"]
#[allow(clippy::duplicate_mod)]
mod trial_random;

#[cfg(test)]
mod tests {
    use super::super::{
        field::{channel, refine_peak},
        Band, FS,
    };
    use super::*;
    use serde_json::json;
    use std::io::Write;
    use std::time::Duration;

    const KNOWN: PolarApContext<'static> = PolarApContext {
        enabled: true,
        mycall: Some("K1ABC"),
        hiscall: Some("W9XYZ"),
        frequency: 1150.,
        width: 50.,
        tails: true,
    };

    fn encode(s: &str) -> [i32; 79] {
        crate::decode::genft8::get_ft8_tones_from_77bits(
            &crate::decode::packjt77::pack77_strict(s).unwrap(),
        )
    }

    // A narrowband laboratory fixture. Both receivers start from the same
    // nominal coarse cell, with independent time/frequency/phase jitter in
    // the weak frame and the strong preceding observation. This deliberately
    // measures the retry in isolation, not full-band discovery probability.
    fn observe(seed: u64, tx: Option<(&str, f64)>) -> (Peak, Channel) {
        let mut rng = trial_random::Noise::new(seed);
        let mut audio: Vec<_> = (0..180000).map(|_| rng.gaussian()).collect();
        if let Some((text, snr)) = tx {
            let f = 1150. + 0.2 * rng.gaussian().clamp(-2., 2.);
            let start = (FS * (0.6 + 0.01 * rng.gaussian().clamp(-2., 2.))).round() as usize;
            let (sin, cos) = rng.gaussian().sin_cos();
            let (re, im) = crate::decode::gen_ft8wave::gen_ft8wave(&encode(text), f);
            let signal: Vec<_> = re.iter().zip(im).map(|(a, b)| cos * a - sin * b).collect();
            let power = signal.iter().map(|v| v * v).sum::<f64>() / signal.len() as f64;
            let scale = (2500. / 6000. * 10f64.powf(snr / 10.) / power).sqrt();
            for (x, y) in audio[start..].iter_mut().zip(signal) {
                *x += scale * y;
            }
        }
        audio.iter_mut().for_each(|x| *x = f64::from(*x as f32));
        let band = Band::new(&audio, 1150.);
        let p = refine_peak(
            &band,
            Peak {
                f: 1150.,
                dt: 0.1,
                score: 0.,
                band: 0,
            },
        );
        let ch = channel(&band.spectra(p.f, p.dt, 0.), false);
        (p, ch)
    }

    #[test]
    fn contexts_stay_bounded_and_frozen() {
        let (p, ch) = observe(202612150201, Some(("K1ABC W9XYZ R-14", -12.)));
        let mut bank = Bank::default();
        for i in 0..25 {
            bank.push(
                Peak {
                    f: p.f + 3. * f64::from(i),
                    ..p
                },
                &ch,
                0.4,
                None,
            );
        }
        assert_eq!(bank.phase.len(), PHASE_LIMIT);
        let tasks = bank.tasks(KNOWN, &[], 200., 3000., &[]);
        assert_eq!(tasks.len(), TASK_LIMIT);
        assert!(tasks.iter().any(|(_, h)| h.name == "calls"));
        assert!(tasks
            .iter()
            .all(|(_, h)| h.mask[58..74].iter().chain(&h.mask[77..]).all(|&v| v == 0)));
        assert!(bank
            .tasks(
                PolarApContext {
                    frequency: 2000.,
                    ..KNOWN
                },
                &[],
                200.,
                3000.,
                &[]
            )
            .iter()
            .all(|(_, h)| h.name == "cq"));
        assert!(bank.tasks(KNOWN, &[], 200., 1000., &[]).is_empty());
        let old = bank.phase[0].ordinary.obs.clone();
        for (ctx, deadline) in [
            (KNOWN, Instant::now()),
            (
                PolarApContext::default(),
                Instant::now() + Duration::from_secs(2),
            ),
        ] {
            let stats = bank.run(ctx, Mode::Terminal, 200., 3000., deadline, &[], &mut |_| {
                panic!("unexpected decode")
            });
            assert_eq!(stats.calls, 0);
        }
        let mut rows = Vec::new();
        let stats = bank.run(
            KNOWN,
            Mode::Terminal,
            200.,
            3000.,
            Instant::now() + Duration::from_secs(5),
            &[],
            &mut |r| rows.push(r.clone()),
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(stats.calls, TASK_LIMIT * ROUNDS);
        assert_eq!(stats.call_hint_calls, 4 * ROUNDS);
        assert_eq!(stats.call_hint_accepted, 1);
        assert_eq!(stats.track_calls, 0);
        assert_eq!(rows[0].itone, encode("K1ABC W9XYZ R-14"));
        assert_eq!(bank.phase[0].ordinary.obs, old);
        assert!(bank
            .tasks(KNOWN, &[], 200., 3000., &rows)
            .iter()
            .all(|(s, _)| !nearby(p, s.p.f, s.p.dt)));
        bank.retire(p.f, p.dt);
        assert_eq!(bank.phase.len(), PHASE_LIMIT - 1);
    }

    #[test]
    fn history_uses_only_one_nearby_sender_without_implicit_pair() {
        let context = PolarApContext {
            hiscall: None,
            ..KNOWN
        };
        let history = vec![
            ("N0ABC".to_string(), f64::NAN),
            ("W1ABC".to_string(), 1155.01),
            ("<...>".to_string(), 1150.),
            ("<N1XYZ>".to_string(), 1150.),
            ("K2XYZ".to_string(), 1155.),
            ("N3XYZ".to_string(), 1150.),
        ];
        assert_eq!(for_candidate(context, &history, 1150.).hiscall, None);
        let chosen = for_candidate(context, &history[..5], 1150.);
        assert_eq!(chosen.hiscall, Some("K2XYZ"));
        assert_eq!(chosen.mycall, None);
        assert!(!chosen.tails);
        assert_eq!(chosen.width, 5.);
        assert_eq!(for_candidate(context, &history, 1200.).hiscall, None);
        assert_eq!(for_candidate(KNOWN, &history, 1150.).hiscall, KNOWN.hiscall);
        assert_eq!(
            for_candidate(PolarApContext::default(), &history, 1150.).hiscall,
            None
        );
        let tasks = polar::hints(chosen, 1150.);
        assert!(tasks.iter().all(|h| allowed(h) && h.name != "calls"));
        assert!(tasks.iter().any(|h| h.name == "target"));
    }

    #[test]
    fn hinted_symbols_cannot_supply_the_unforced_frame_threshold() {
        let (p, mut ch) = observe(202612150202, Some(("K1ABC W9XYZ R-14", -12.)));
        let tones = encode("K1ABC W9XYZ R-14");
        let h = polar::hints(KNOWN, p.f)
            .into_iter()
            .find(|h| h.name == "calls")
            .unwrap();
        // A strong first 33 data tones can pass the ordinary 91-bit test,
        // yet many of those symbols belong to the hypothesized calls.
        for (k, bank) in ch.obs.iter_mut().enumerate() {
            for phase in bank.iter_mut() {
                phase.fill(1.);
            }
            if data_index(k).is_some_and(|i| i < 3 * 33) {
                bank[tones[k] as usize].fill(1e5);
            }
        }
        let tr = transition(0.4);
        let free = demap(&ch, &tr, &[0.; 174]).1;
        let (bits, halves, wins) = score(&ch, &tones, &tr, free);
        assert!(bits >= FRAME_MIN && wins >= 18 && halves.iter().all(|v| *v > 1.));
        let frozen = Frozen {
            p,
            width: 0.4,
            ordinary: ch,
            track: None,
        };
        assert!(frozen.accept(&tones, 0.4, free, &h).is_none());
    }

    fn blind(ch: &Channel) -> Option<(String, [i32; 79])> {
        if ch.pilot < 31. {
            return None;
        }
        let tr = transition(0.4);
        let mut prior = [0.; 174];
        let (mut llr, free) = demap(ch, &tr, &prior);
        for i in 0..ROUNDS {
            if i > 0 {
                feedback(&mut prior, &llr);
                llr = demap(ch, &tr, &prior).0;
            }
            if let Some((text, t)) = polar::decode_hint(&llr, None) {
                let (bits, halves, wins) = score(ch, &t, &tr, free);
                if bits >= FRAME_MIN && halves.iter().all(|v| *v > 1.) && wins >= 18 {
                    return Some((text, t));
                }
            }
        }
        None
    }

    #[test]
    #[ignore = "Serial paired narrowband retry control, requires FT8RS_FIELD_AP_TRIAL"]
    fn paired_trial() {
        let Some(path) = std::env::var_os("FT8RS_FIELD_AP_TRIAL") else {
            return;
        };
        if cfg!(debug_assertions) {
            panic!("run with --profile fast or --release");
        }
        let mut out = std::io::BufWriter::new(std::fs::File::create_new(path).unwrap());
        let count = |name: &str, default: usize| {
            std::env::var(name)
                .ok()
                .map(|v| v.parse().unwrap())
                .unwrap_or(default)
        };
        let signals = count("FT8RS_FIELD_AP_SIGNALS", 128);
        let noises = count("FT8RS_FIELD_AP_NOISE", 256);
        const MODES: [Mode; 2] = [Mode::Control, Mode::Terminal];
        const COUNTERS: usize = 1 + 3 * MODES.len();
        let mut totals = [0; COUNTERS];
        let mut wrong = [0; COUNTERS];
        for i in 0..signals + noises {
            let seed = 2026121591900001 + i as u64 * 11173;
            let first = format!("K{}A{}C", i % 10, (b'A' + ((i / 10) % 26) as u8) as char);
            let second = format!(
                "W{}X{}Z",
                (i + 1) % 10,
                (b'A' + ((i * 7) % 26) as u8) as char
            );
            let lead = format!("{first} {second} AA00");
            let (p0, c0) = observe(seed ^ 0x937548bc, Some((&lead, -12.)));
            let heard = blind(&c0).map(|r| r.0);
            let names: Vec<_> = heard.as_deref().unwrap_or("").split_whitespace().collect();
            let (kind, tx) = if i >= signals {
                ("noise", None)
            } else {
                let snr = if i % 2 == 0 { -23. } else { -22.5 };
                let report = format!("R-{:02}", 1 + (i * 7) % 24);
                let (case, txt) = match (i / 2) % 4 {
                    0 => ("cq", format!("CQ {second} FN{:02}", (i * 13) % 100)),
                    1 => ("changed-caller", format!("N0ABC {second} {report}")),
                    2 => ("calls", format!("{first} {second} {report}")),
                    _ => ("grid", format!("{first} {second} JO{:02}", (i * 13) % 100)),
                };
                (case, Some((txt, snr)))
            };
            let truth = tx.as_ref().map(|(text, _)| encode(text));
            let (p, ch) = observe(seed, tx.as_ref().map(|(s, x)| (s.as_str(), *x)));
            let base = blind(&ch);
            if let Some((_, tones)) = &base {
                if Some(*tones) == truth {
                    totals[0] += 1;
                } else {
                    wrong[0] += 1;
                }
            }
            let mut bank = Bank::default();
            if base.is_none() {
                bank.push(p, &ch, 0.4, None);
            }
            let ctx = PolarApContext {
                enabled: true,
                mycall: names.first().copied(),
                hiscall: names.get(1).copied(),
                frequency: p0.f,
                width: 50.,
                tails: false,
            };
            // The second call is the actual earlier sender. Deliberately
            // substituting the earlier addressee tests stale/wrong AP.
            let history = |i: usize| {
                names
                    .get(i)
                    .map(|s| (s.to_string(), p0.f))
                    .into_iter()
                    .collect::<Vec<_>>()
            };
            let generic = PolarApContext {
                enabled: true,
                ..PolarApContext::default()
            };
            let mut trial = |ctx: PolarApContext<'_>, past: &[(String, f64)], offset: usize| {
                let mut arms = Vec::new();
                let mut fec = None;
                for (j, mode) in MODES.into_iter().enumerate() {
                    let mut rows = Vec::new();
                    let stats = bank.run_with_history(
                        ctx,
                        past,
                        mode,
                        200.,
                        3000.,
                        Instant::now() + Duration::from_secs(5),
                        &[],
                        &mut |r| rows.push(r.clone()),
                    );
                    assert_eq!(*fec.get_or_insert(stats.calls), stats.calls);
                    let correct = rows.iter().filter(|r| Some(r.itone) == truth).count();
                    let errors = rows.len() - correct;
                    totals[j + offset] += correct;
                    wrong[j + offset] += errors;
                    arms.push(json!({"mode":format!("{mode:?}"),"stats":stats,"correct":correct,"wrong":errors,"rows":rows}));
                }
                arms
            };
            let arms = trial(ctx, &[], 1);
            let historical = trial(generic, &history(1), 1 + MODES.len());
            let wrong_history = trial(generic, &history(0), 1 + 2 * MODES.len());
            let primary =
                base.map(|(s, t)| json!({"text":s,"correct":Some(t)==truth,"tones":t.to_vec()}));
            writeln!(
                out,
                "{}",
                json!({"seed":seed,"case":kind,"lead":lead,"heard":heard,"target":tx,
                "truth":truth.map(|v|v.to_vec()),"blind":primary,"arms":arms,
                "history":historical,"wrong_history":wrong_history})
            )
            .unwrap();
        }
        out.flush().unwrap();
        eprintln!("one phase candidate [blind, explicit control/E, history control/E, wrong history control/E] correct {totals:?}, wrong {wrong:?}");
        assert_eq!(&wrong[1..], &[0; COUNTERS - 1]);
    }
}
