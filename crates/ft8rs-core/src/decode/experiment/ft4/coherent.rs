//! Phase-coherent acquisition of stable FT4 signals. Each tone is an
//! integer number of cycles per symbol above the carrier. Thus a long FFT
//! has four narrow lines with a common phase and a linear phase slope
//! encoding the start time modulo one symbol.
use crate::decode::{chkcrc14a::check_crc14, decode174_91::decode174_91, packjt77};
use crate::{HashCallBook, StreamDecodeConfig, StreamDecodedMessage};
use rustfft::{num_complex::Complex32 as C, FftPlanner};
use std::{
    f32::consts::{LN_2, TAU},
    time::Instant,
};

const SYMBOL: usize = 576;
const FS: f32 = 12000.;
const STEP: usize = 512;
const BEGIN: usize = 2400;
const END: usize = BEGIN + 106 * SYMBOL;
const MIN_SYNC: f32 = 3.4;
const FFT: usize = SYMBOL * STEP;
pub(super) const SYNC: [[usize; 4]; 4] = [[0, 1, 3, 2], [1, 0, 2, 3], [2, 3, 1, 0], [3, 2, 0, 1]];
pub(super) const WHITE: &[u8; 77] =
    b"01001010010111101000100110110100101100001000101001111001010101011011111000101";

#[derive(Clone, Copy)]
struct Carrier {
    freq: f32,
    score: f32,
    primary: bool,
    phase: f32,
    offset: f32,
    sigma: f32,
}

fn carriers(audio: &[f32], cfg: &StreamDecodeConfig) -> Vec<Carrier> {
    let mut spectrum = vec![C::default(); FFT];
    for (v, &x) in spectrum[BEGIN..END].iter_mut().zip(&audio[BEGIN..END]) {
        v.re = x;
    }
    FftPlanner::new()
        .plan_fft_forward(FFT)
        .process(&mut spectrum);
    let power: Vec<_> = spectrum[..FFT / 2].iter().map(C::norm_sqr).collect();
    // Estimate the noise power in each ~167 Hz neighborhood. Avoid
    // letting the strongest station set the scale for the entire band.
    let floor: Vec<_> = power
        .chunks(8 * STEP)
        .map(|s| {
            let mut p = s.to_vec();
            *p.select_nth_unstable_by(s.len() / 2, f32::total_cmp).1 / LN_2
        })
        .collect();
    let df = FS / FFT as f32;
    let lo = ((cfg.nfa as f32 / df).ceil() as usize).max(1);
    let hi = (cfg.nfb.min(5000.) as f32 / df) as usize;
    let sum = |i: usize| power[i] + power[i + STEP] + power[i + 2 * STEP] + power[i + 3 * STEP];
    let mut out = vec![];
    for i in lo..hi {
        let noise = floor[(i + STEP * 3 / 2) / (8 * STEP)];
        let total = sum(i);
        if !total.is_finite()
            || noise <= f32::MIN_POSITIVE
            || total < noise * 9.
            || total <= sum(i - 1)
            || total < sum(i + 1)
        {
            continue;
        }
        let bins: [C; 4] = std::array::from_fn(|k| spectrum[i + k * STEP]);
        let adj: C = bins.windows(2).map(|pair| pair[0] * pair[1].conj()).sum();
        let theta = adj.arg();
        let z: C = bins
            .iter()
            .enumerate()
            .map(|(k, v)| *v * C::from_polar(1., k as f32 * theta))
            .sum();
        let strength = z.norm_sqr() / 4.;
        if strength < 0.5 * total || strength < 6.5 * noise {
            continue;
        }
        let a = sum(i - 1);
        let c = sum(i + 1);
        let fraction = 0.5 * (a - c) / ((a - total) + (c - total));
        let freq = (i as f32 + fraction) * df;
        out.push(Carrier {
            freq,
            score: strength / noise,
            primary: total >= 12. * noise && strength >= 0.68 * total && strength >= 11. * noise,
            phase: z.arg() - TAU * fraction * (BEGIN + END) as f32 / (2. * FFT as f32),
            offset: theta * SYMBOL as f32 / TAU,
            sigma: (noise * SYMBOL as f32 / (2. * (END - BEGIN) as f32)).sqrt(),
        });
    }
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    out
}

// Coherent projections have unit real noise variance. Removing the tone
// mean prevents a single continuous carrier from looking like a sync word.
fn projections(audio: &[f32], c: &Carrier, offset: i32, fade: bool) -> Vec<[f32; 4]> {
    let (rows, levels) = measure(audio, c, offset);
    if fade {
        weighted(rows, &levels)
    } else {
        rows
    }
}
type Points = Vec<[f32; 4]>;
fn measure(audio: &[f32], c: &Carrier, offset: i32) -> (Points, Vec<f32>) {
    let start = offset.rem_euclid(SYMBOL as i32) as usize;
    let step = TAU * c.freq / FS;
    correlate(audio, c, start, step, &filters(step, c.sigma))
}
fn filters(step: f32, sigma: f32) -> Vec<[C; 4]> {
    (0..SYMBOL)
        .map(|n| {
            std::array::from_fn(|k| {
                C::from_polar(
                    1. / sigma,
                    (step + TAU * k as f32 / SYMBOL as f32) * n as f32,
                )
            })
        })
        .collect()
}
fn correlate(
    audio: &[f32],
    c: &Carrier,
    start: usize,
    step: f32,
    taps: &[[C; 4]],
) -> (Points, Vec<f32>) {
    let mut levels = Vec::with_capacity(audio.len() / SYMBOL);
    let points: Vec<_> = audio[start..]
        .as_chunks::<SYMBOL>()
        .0
        .iter()
        .enumerate()
        .map(|(i, chunk)| {
            let phase = (c.phase as f64 + step as f64 * (start + SYMBOL * i) as f64)
                % std::f64::consts::TAU;
            let rot = C::from_polar(1., phase as f32);
            let mut z = [C::default(); 4];
            for (&a, weights) in chunk.iter().zip(taps) {
                for k in 0..4 {
                    z[k] += weights[k] * a;
                }
            }
            let v = z.map(|x| (rot * x).re);
            let mean = v.iter().sum::<f32>() * 0.25;
            levels.push(mean);
            v.map(|x| x - mean)
        })
        .collect();
    (points, levels)
}
fn weighted(mut points: Points, levels: &[f32]) -> Points {
    {
        // The common component, discarded by the symbol likelihoods,
        // estimates slowly varying amplitude independently of tone choice.
        let mut weights = Vec::with_capacity(levels.len());
        for i in 0..levels.len() {
            let slice = &levels[i.saturating_sub(3)..(i + 4).min(levels.len())];
            weights.push((slice.iter().sum::<f32>() / slice.len() as f32).max(0.05));
        }
        let norm = (weights.iter().map(|a| a * a).sum::<f32>() / weights.len() as f32).sqrt();
        for (row, w) in points.iter_mut().zip(weights) {
            for x in row {
                *x *= (w / norm).clamp(0.2, 2.2);
            }
        }
    }
    points
}

// Each projection has three degrees of freedom after removing the
// mean. Use the received energy as a second scale in crowded bands,
// where the spectral median can underestimate a strong interferer.
pub(super) fn rms(s: &[[f32; 4]]) -> f32 {
    (s.iter().flatten().map(|x| x * x).sum::<f32>() / (3 * s.len()) as f32).sqrt()
}

fn sync(s: &[[f32; 4]]) -> f32 {
    let mut sum = 0.;
    for (block, word) in SYNC.iter().enumerate() {
        for (i, &tone) in word.iter().enumerate() {
            sum += s[33 * block + i][tone];
        }
    }
    sum / (16.0_f32 * 0.75).sqrt()
}

fn data(s: &[[f32; 4]]) -> [[f32; 4]; 87] {
    std::array::from_fn(|i| s[i + 4 * (1 + i / 29)])
}

fn likelihood(d: &[[f32; 4]; 87], gain: f32) -> [f64; 174] {
    let mut out = [0.; 174];
    let add = |x: f32, y: f32| x.max(y) + (-(x - y).abs()).exp().ln_1p();
    for (i, v) in d.iter().enumerate() {
        let [a, b, c, d] = v.map(|x| x * gain);
        out[2 * i] = (add(c, d) - add(a, b)) as f64;
        out[2 * i + 1] = (add(b, c) - add(a, d)) as f64;
    }
    out
}

pub(super) fn code_score(d: &[[f32; 4]], code: &[u8]) -> f32 {
    d.iter()
        .enumerate()
        .map(|(i, row)| {
            let b = (2 * code[2 * i] + code[2 * i + 1]) as usize;
            row[b ^ (b >> 1)]
        })
        .sum::<f32>()
        / (d.len() as f32 * 0.75).sqrt()
}

mod verify;
struct Decoded {
    msg: String,
    score: f32,
    unassisted: Option<[u8; 174]>,
}

fn decode(
    d: &[[f32; 4]; 87],
    gain: f32,
    book: &HashCallBook,
    quality: f32,
    cfg: &StreamDecodeConfig,
) -> Option<Decoded> {
    let raw = likelihood(d, gain);
    // Only protocol fields are constrained. Never guess a station or grid.
    // Unconstrained, standard CQ, then RR73, RRR and 73.
    for suffix in [0, 1, 32403, 32402, 32404] {
        if suffix != 0 && (!cfg.lft8apon || cfg.ndepth == 1 || cfg.ncontest >= 6) {
            return None;
        }
        if suffix > 1 && cfg.lapcqonly {
            break;
        }
        let mut llr = raw;
        let mut mask = [0i8; 174];
        let mut set = |i: usize, b: u8| {
            mask[i] = 1;
            llr[i] = if b == (WHITE[i] - b'0') { -12. } else { 12. };
        };
        if suffix == 1 {
            for i in 0..29 {
                set(i, u8::from(i == 26));
            }
            for i in [57, 58, 74, 75, 76] {
                set(i, u8::from(i == 76));
            }
        } else if suffix > 1 {
            for i in 58..77 {
                set(i, (((suffix << 3 | 1) >> (76 - i)) & 1) as u8);
            }
        }
        let Some(r) = decode174_91(&llr, &mask, 2) else {
            continue;
        };
        if !check_crc14(&r.cw[..91]) || r.cw[..77].iter().all(|&b| b == 0) {
            continue;
        }
        let bits: [u8; 77] = std::array::from_fn(|i| r.cw[i] ^ (WHITE[i] - b'0'));
        let score = code_score(d, &r.cw);
        if !score.is_finite() || score < 9. || score < 9.0 * rms(d) {
            continue;
        }
        if let Some(msg) = packjt77::unpack77(&bits, Some(&book.clone_book())) {
            return Some(Decoded {
                msg,
                score,
                unassisted: if suffix == 0 {
                    r.cw.as_slice().try_into().ok()
                } else {
                    None
                },
            });
        }
    }
    super::cq::search(d, &raw, quality).map(|(msg, score)| Decoded {
        msg,
        score,
        unassisted: None,
    })
}

// Refine the timing by 1/36 symbol and the carrier by 1/40 Hz on
// either side. Preserve the phase at the center of the acquisition
// window and at the mean tone index while moving the grid.
const OFFSETS: [(i32, f32, bool); 9] = [
    (0, 0., false),
    (0, 0.025, false),
    (0, -0.025, false),
    (16, 0., false),
    (-16, 0., false),
    (16, 0.025, false),
    (-16, -0.025, false),
    (16, -0.025, false),
    (-16, 0.025, false),
];

fn search(
    c: Carrier,
    audio: &[f32],
    cfg: &StreamDecodeConfig,
    book: &HashCallBook,
    deadline: Option<Instant>,
    deep: bool,
    linear: &[f32],
) -> Option<StreamDecodedMessage> {
    let offset = (c.offset.round() as i32).rem_euclid(SYMBOL as i32);
    let (rows, levels) = measure(audio, &c, offset);
    let mut fading_view = None;
    let mut times: Vec<_> = rows
        .windows(103)
        .enumerate()
        .map(|(i, s)| (sync(s), i))
        .filter(|&(q, _)| q >= if deep && c.score > 9. { 2.4 } else { MIN_SYNC })
        .collect();
    times.sort_by(|a, b| b.0.total_cmp(&a.0));
    let gain = (8. * c.score / 103.).sqrt().clamp(1.3, 3.);
    // A deep fade can suppress a Costas group enough that the correct
    // timing never reaches the regular search. Include the two strongest
    // amplitude-weighted timings in addition to the original pair.
    if deep && c.score > 9. {
        let fading = fading_view.insert(weighted(rows.clone(), &levels));
        let mut extra: Vec<_> = fading
            .windows(103)
            .enumerate()
            .map(|(i, s)| (sync(s), i))
            .filter(|(q, _)| *q >= 3.1)
            .collect();
        extra.sort_by(|a, b| b.0.total_cmp(&a.0));
        times.truncate(2);
        for v in extra.into_iter().take(2) {
            if !times.iter().any(|t| t.1 == v.1) {
                times.push(v);
            }
        }
    }
    let mut banks: Vec<(f32, Vec<[C; 4]>)> = vec![];
    type FitCacheEntry = (i32, f32, Points, Vec<f32>, Option<Points>);
    let mut cache: Vec<FitCacheEntry> = Vec::new();
    for &(_, i) in times.iter().take(if deep { 4 } else { 2 }) {
        let mut peaks = super::subcode::Stability::default();
        for (dtick, df, fade) in if deep {
            &[
                (0, 0., false),
                (0, 0., true),
                (-24, 0., false),
                (24, 0., false),
                (0, 0.025, false),
                (0, -0.025, false),
                (-24, 0., true),
                (24, 0., true),
                (-24, 0.025, false),
                (24, -0.025, false),
                (-24, -0.025, false),
                (24, 0.025, false),
                (-48, 0., false),
                (48, 0., false),
                (48, 0.025, false),
                (-48, 0.025, false),
                (-48, -0.025, false),
                (48, -0.025, false),
                (0, -0.025, true),
                (0, 0.025, true),
                (48, 0., true),
                (-48, 0., true),
            ][..]
        } else {
            &OFFSETS[..]
        } {
            let (dtick, df, fade) = (*dtick, *df, *fade);
            if deadline.is_some_and(|t| Instant::now() >= t) {
                return None;
            }
            let t0 = offset + (SYMBOL * i) as i32 + dtick;
            let freq = c.freq + df;
            if t0 < 0 || !(cfg.nfa..=cfg.nfb).contains(&f64::from(freq)) {
                continue;
            }

            let symbols: &Points = if df == 0. && dtick == 0 {
                if fade {
                    fading_view.get_or_insert_with(|| weighted(rows.clone(), &levels))
                } else {
                    &rows
                }
            } else {
                let center = (BEGIN + END) as f32 / (2. * FS);
                let phase = c.phase - TAU * df * center + TAU * 1.5 * dtick as f32 / SYMBOL as f32;
                let j = cache
                    .iter()
                    .position(|v| v.0 == dtick && v.1 == df)
                    .unwrap_or_else(|| {
                        let step = TAU * freq / FS;
                        let h = banks.iter().position(|x| x.0 == df).unwrap_or_else(|| {
                            banks.push((df, filters(step, c.sigma)));
                            banks.len() - 1
                        });
                        let (raw, strength) = correlate(
                            audio,
                            &Carrier { phase, freq, ..c },
                            t0.rem_euclid(SYMBOL as i32) as usize,
                            step,
                            &banks[h].1,
                        );
                        cache.push((dtick, df, raw, strength, None));
                        cache.len() - 1
                    });
                let (_, _, raw, strength, fading) = &mut cache[j];
                if fade {
                    fading.get_or_insert_with(|| weighted(raw.clone(), strength))
                } else {
                    raw
                }
            };
            let start = t0 as usize / SYMBOL;
            let Some(frame) = symbols.get(start..start + 103) else {
                continue;
            };
            let quality = sync(frame);
            let energy = rms(frame);
            let regular_sync = quality >= MIN_SYNC && quality >= 2.5 * energy;
            let weak_sync = deep
                && quality >= if c.score >= 9. { 2.55 } else { MIN_SYNC }
                && quality >= 2.25 * energy;
            if !quality.is_finite() || !(regular_sync || weak_sync) {
                continue;
            }
            // Truncated adjacent-slot transmissions can dominate one
            // end of a trial frame and spuriously match a fixed suffix.
            let head = rms(&frame[..33]);
            let tail = rms(&frame[70..]);
            if head.min(tail) < 0.4 * head.max(tail) {
                continue;
            }
            let d = data(frame);
            let observation = verify::Observation {
                audio,
                t: t0,
                hz: freq,
                sigma: c.sigma,
                deadline,
            };
            let regular = if !deep || regular_sync && (fade || !c.primary) {
                decode(&d, gain, book, quality, cfg)
            } else {
                None
            };
            let result = if let Some(hit) = regular {
                if let Some(word) = &hit.unassisted {
                    if observation.ambiguous_fec(word, &hit.msg, hit.score < 10. * energy) {
                        return None;
                    }
                }
                Some((hit.msg, hit.score))
            } else if deep && cfg.lft8apon && cfg.ndepth >= 3 && cfg.ncontest < 6 {
                if let Some(hit) = super::subcode::search(&d, quality, cfg.lapcqonly, &mut peaks) {
                    // Stop this carrier on a conflict. Another projection
                    // of the same samples cannot resolve the ambiguity.
                    if observation.ambiguous_subcode(&hit) {
                        return None;
                    }
                    Some((hit.msg, hit.score))
                } else {
                    None
                }
            } else {
                None
            };
            if let Some((msg, score)) = result {
                // Per-symbol real projection SNR is twice Es/N0. Report
                // power in the conventional 2500 Hz reference bandwidth.
                let amplitude = score / (87.0_f32 * 0.75).sqrt();
                let snr = 10. * (amplitude * amplitude / (2. * 2500. * SYMBOL as f32 / FS)).log10();
                return Some(StreamDecodedMessage {
                    msg,
                    dt: f64::from(t0) / 12000. - 0.5,
                    freq: freq.into(),
                    snr: snr.round().into(),
                    sync: quality.into(),
                    itone: [0; 79],
                });
            }
        }
    }
    // Strong drifting signals can also look like stationary carriers.
    // Veto the extra trial within one channel of a linear recovery.
    if deep
        && linear
            .iter()
            .all(|f| (f - c.freq).abs() >= 4. * FS / SYMBOL as f32)
        && c.score >= 9.
        && cfg.lft8apon
        && cfg.ndepth >= 3
        && cfg.ncontest < 6
    {
        if let Some(&(q, i)) = times.first() {
            let t = offset + (SYMBOL * i) as i32;
            if q >= 3.0 {
                if let Some((msg, score)) =
                    verify::edges::attempt(audio, t, &c, q, cfg.lapcqonly, deadline)
                {
                    let power = score.powi(2) / (87. * 0.75);
                    return Some(StreamDecodedMessage {
                        msg,
                        dt: t as f64 / 12000. - 0.5,
                        freq: c.freq.into(),
                        snr: (10. * (power / (2. * 2500. * 0.048)).log10())
                            .round()
                            .into(),
                        sync: q.into(),
                        itone: [0; 79],
                    });
                }
            }
        }
    }
    None
}

#[expect(
    clippy::too_many_arguments,
    reason = "keep the calibrated DSP inputs explicit"
)]
pub(crate) fn recover(
    cfg: &StreamDecodeConfig,
    book: &HashCallBook,
    audio: &[f32],
    occupied: &[f32],
    linear: &[f32],
    residual: Option<&[f32]>,
    deadline: Option<Instant>,
    mut emit: impl FnMut(StreamDecodedMessage) -> Result<(), String>,
) -> Result<(), String> {
    let audio = &audio[..audio.len().min(cfg.mode.samples_12k())];
    if audio.len() < END || audio.iter().any(|x| !x.is_finite()) || audio.iter().all(|&x| x == 0.) {
        return Ok(());
    }
    let mut done: Vec<f32> = vec![];
    // Only attempt isolated signals. Do not interpret another part
    // of an occupied four-tone channel as an independent carrier.
    let clear = |c: &Carrier| {
        occupied
            .iter()
            .all(|&f| (f - c.freq).abs() > 4. * FS / SYMBOL as f32)
    };
    let candidates = carriers(audio, cfg);

    let primary: Vec<_> = candidates
        .iter()
        .copied()
        .filter(|c| c.primary && clear(c))
        .take(48)
        .collect();
    ordered_search(
        &primary,
        audio,
        cfg,
        book,
        deadline,
        linear,
        false,
        &mut |c, row| {
            if let Some(row) = row.filter(|_| {
                !done
                    .iter()
                    .any(|&f| (f - c.freq).abs() < 4. * FS / SYMBOL as f32)
            }) {
                done.push(c.freq);
                emit(row)?;
            }
            Ok(())
        },
    )?;
    if let Some(residual) = residual.filter(|_| !deadline.is_some_and(|t| Instant::now() >= t)) {
        let nearby = |c: &Carrier| {
            c.primary && !clear(c) && occupied.iter().all(|&f| (f - c.freq).abs() > 10.)
        };
        let work: Vec<_> = carriers(residual, cfg)
            .into_iter()
            .filter(nearby)
            .take(24)
            .collect();
        ordered_search(
            &work,
            residual,
            cfg,
            book,
            deadline,
            linear,
            false,
            &mut |c, row| {
                if let Some(row) = row.filter(|r| {
                    !done.iter().any(|&f| (f - c.freq).abs() < 10.)
                        && super::standard_message(&r.msg)
                }) {
                    done.push(c.freq);
                    emit(row)?;
                }
                Ok(())
            },
        )?;
    }
    // The costly information-set searches have no dependencies between
    // carriers. Speculation must not change priority or turn a speculative
    // decode into evidence. Only the caller can accept and publish rows.
    let separated = |f: f32, seen: &[f32]| {
        seen.iter()
            .all(|x| (f - x).abs() >= 4. * FS / SYMBOL as f32)
    };
    let work: Vec<_> = candidates
        .into_iter()
        .filter(clear)
        .take(96)
        .filter(|c| separated(c.freq, &done))
        .collect();
    let mut accept = |c: Carrier, row: Option<StreamDecodedMessage>| -> Result<(), String> {
        if let Some(row) =
            row.filter(|row| separated(c.freq, &done) && super::standard_message(&row.msg))
        {
            done.push(c.freq);
            emit(row)?;
        }
        Ok(())
    };
    ordered_search(&work, audio, cfg, book, deadline, linear, true, &mut accept)
}

#[expect(
    clippy::too_many_arguments,
    reason = "keep the calibrated DSP inputs explicit"
)]
fn ordered_search(
    work: &[Carrier],
    audio: &[f32],
    cfg: &StreamDecodeConfig,
    book: &HashCallBook,
    deadline: Option<Instant>,
    linear: &[f32],
    deep: bool,
    accept: &mut impl FnMut(Carrier, Option<StreamDecodedMessage>) -> Result<(), String>,
) -> Result<(), String> {
    use std::{
        collections::BTreeMap,
        sync::{
            atomic::{AtomicUsize, Ordering},
            mpsc,
        },
        thread,
    };
    let workers = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(4)
        .min(work.len());
    let expired = || deadline.is_some_and(|t| Instant::now() >= t);
    if work.is_empty() || expired() {
        return Ok(());
    }
    let next = AtomicUsize::new(0);
    thread::scope(|scope| {
        let (tx, rx) = mpsc::channel();
        let mut started = false;
        for _ in 0..workers {
            if workers == 1 {
                break;
            }
            let tx = tx.clone();
            let next = &next;
            let private = book.clone_book();
            let worker = thread::Builder::new().spawn_scoped(scope, move || {
                while !expired() {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&c) = work.get(i) else {
                        break;
                    };
                    let row = search(c, audio, cfg, &private, deadline, deep, linear);
                    if tx.send((i, row)).is_err() {
                        break;
                    }
                }
            });
            if worker.is_err() {
                break;
            }
            started = true;
        }
        drop(tx);
        if !started {
            for &c in work {
                if expired() {
                    break;
                }
                accept(c, search(c, audio, cfg, book, deadline, deep, linear))?;
            }
            return Ok(());
        }
        let mut pending = BTreeMap::new();
        let mut cursor = 0;
        // Stream the available prefix immediately without joining workers.
        for (index, row) in rx {
            pending.insert(index, row);
            while let Some(result) = pending.remove(&cursor) {
                if let Err(err) = accept(work[cursor], result) {
                    next.store(work.len(), Ordering::Relaxed);
                    return Err(err);
                }
                cursor += 1;
            }
        }
        Ok(())
    })
}
