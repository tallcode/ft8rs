//! Numerical adapters for terminal Hybrid routes. Keep original f64 soft
//! values intact. Native f32 solvers receive a separate, explicit conversion.
use super::*;
use crate::decode::{
    encode174_91::encode174_91,
    experiment::ft4::pool::{AudioView, Point},
};

#[derive(Clone, Copy)]
pub(crate) struct Fit(pub(super) Carrier);
pub(crate) fn cached(pool: &super::super::pool::Pool, input: super::super::pool::Input) -> &[Fit] {
    pool.coherent
        .iter()
        .find(|(i, _)| *i == input)
        .map_or(&[], |(_, v)| v)
}
pub(crate) fn peaks(audio: &[f32], cfg: &StreamDecodeConfig) -> Vec<Fit> {
    carriers(&spectrum(audio), cfg)
        .into_iter()
        .map(Fit)
        .collect()
}
impl Fit {
    pub fn coord(&self) -> (f32, f32) {
        (self.0.freq, self.0.score)
    }
    pub fn align(&self, pcm: &[f32]) -> Option<Lock> {
        let c = self.0;
        let offset = (c.offset.round() as i32).rem_euclid(SYMBOL as i32);
        let (rows, levels) = measure(pcm, &c, offset);
        let fading = weighted(rows.clone(), &levels);
        let (i, q) = rows
            .windows(103)
            .zip(fading.windows(103))
            .enumerate()
            .map(|(i, (a, b))| (i, (sync(a) / rms(a).max(1.)).max(sync(b) / rms(b).max(1.))))
            .max_by(|a, b| a.1.total_cmp(&b.1))?;
        let t = offset + (i * SYMBOL) as i32;
        if q < 2.85 || !q.is_finite() || t < 336 || t as usize + 104 * SYMBOL > pcm.len() {
            return None;
        }
        let flat = data(&rows[i..i + 103]);
        let fade = data(&fading[i..i + 103]);
        Some(Lock {
            t,
            q,
            c,
            flat,
            fade,
        })
    }
    pub fn deep(
        &self,
        view: AudioView<'_>,
        point: Point,
        cfg: &StreamDecodeConfig,
        limit: Option<Instant>,
    ) -> Option<StreamDecodedMessage> {
        let obs = PeakObservation::new(point, view, self.0);
        search(&obs, cfg, &HashCallBook::default(), limit, true, &[]).map(|r| r.decode)
    }
}

pub(crate) struct Lock {
    pub t: i32,
    pub q: f32,
    c: Carrier,
    flat: [[f32; 4]; 87],
    fade: [[f32; 4]; 87],
}
impl Lock {
    pub fn alignment(&self) -> Alignment {
        Alignment {
            t: self.t,
            hz: self.hz(),
            sigma: self.sigma(),
            q: self.q,
        }
    }
    pub fn hz(&self) -> f32 {
        self.c.freq
    }
    pub fn sigma(&self) -> f32 {
        self.c.sigma
    }
    pub fn direct(&self) -> [[f32; 174]; 2] {
        let gain = (8. * self.c.score / 103.).sqrt().clamp(1.3, 3.);
        [&self.flat, &self.fade].map(|d| likelihood(d, gain).values.map(|x| x as f32))
    }
    pub fn edge(&self, audio: &[f32], lim: Instant) -> Option<[f32; 174]> {
        let bank = verify::edges::mixed_llr(audio, &self.c, self.t, Some(lim))?;
        Some(likelihood(bank.last()?, 1.).values.map(|x| x as f32))
    }
}
// Same scrambled on-air bit order for both native solvers.
pub(crate) fn word(msg: &str) -> Option<[u8; 174]> {
    spelling(msg, false)
}
// Match the two existing FT4 wire representations supported by subcode.
// Rebuild all check bits and parity. A displayed string never substitutes
// for the received codeword or a complete waveform check.
pub(crate) fn spelling(msg: &str, legacy: bool) -> Option<[u8; 174]> {
    if !super::super::standard_message(msg) {
        return None;
    }
    let mut bits = packjt77::pack77_strict(msg)?;
    if legacy {
        if !msg.ends_with(" RR73") || msg.starts_with("CQ ") {
            return None;
        }
        for (i, b) in bits[59..74].iter_mut().enumerate() {
            *b = ((32373u16 >> (14 - i)) & 1) as u8;
        }
        if packjt77::unpack77(&bits, None)?.as_str() != msg {
            return None;
        }
    }
    let scrambled: [u8; 77] = std::array::from_fn(|i| bits[i] ^ (WHITE[i] - b'0'));
    encode174_91(&scrambled).try_into().ok()
}
pub(crate) fn message(w: &[u8; 174]) -> Option<String> {
    if !check_crc14(&w[..91]) {
        return None;
    }
    let bits: [u8; 77] = std::array::from_fn(|i| w[i] ^ (WHITE[i] - b'0'));
    let msg = packjt77::unpack77(&bits, None)?;
    (word(&msg)? == *w || spelling(&msg, true) == Some(*w)).then_some(msg)
}

/// Time, frequency, noise scale and sync from one coherent hypothesis.
#[derive(Clone, Copy)]
pub(crate) struct Alignment {
    pub t: i32,
    pub hz: f32,
    pub sigma: f32,
    pub q: f32,
}

pub(crate) fn verify(
    audio: &[f32],
    alignment: Alignment,
    w: &[u8; 174],
    msg: String,
    lim: Option<Instant>,
) -> Option<StreamDecodedMessage> {
    let Alignment { t, hz, sigma, q } = alignment;
    let (power, info, start, freq) = verify::edges::mixed_fit(audio, t, hz, sigma, w, lim)?;
    if !info.is_finite()
        || !power.is_finite()
        || info < 80.
        || power < 105.
        || lim.is_some_and(|l| Instant::now() >= l)
    {
        return None;
    }
    let snr = 10. * (power / (103. * 2500. * 0.048)).log10();
    Some(StreamDecodedMessage {
        msg,
        dt: start as f64 / 12000. - 0.5,
        freq: freq.into(),
        snr: snr.round().into(),
        sync: q.into(),
        itone: [0; 79],
    })
}

// Apply protocol field priors to private soft values. No calls are guessed or learned.
pub(crate) fn fields(cfg: &StreamDecodeConfig, llr: [f32; 174]) -> Vec<([f32; 174], [i8; 174])> {
    let mut out = vec![(llr, [0; 174])];
    if !cfg.lft8apon || cfg.ndepth == 1 || cfg.ncontest >= 6 {
        return out;
    }
    for suffix in [1u32, 32403, 32402, 32404] {
        if suffix != 1 && cfg.lapcqonly {
            break;
        }
        let mut x = llr;
        let mut mask = [0; 174];
        let mut set = |i: usize, b: u8| {
            mask[i] = 1;
            x[i] = if b == WHITE[i] - b'0' { -12. } else { 12. };
        };
        if suffix == 1 {
            for i in 0..29 {
                set(i, u8::from(i == 26))
            }
            for i in [57, 58, 74, 75, 76] {
                set(i, u8::from(i == 76))
            }
        } else {
            for i in 58..77 {
                set(i, (((suffix << 3 | 1) >> (76 - i)) & 1) as u8)
            }
        }
        out.push((x, mask))
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_words_require_exact_roundtrip_and_full_parity() {
        let msg = "CQ K1ABC FN42";
        let w = word(msg).unwrap();
        assert_eq!(message(&w).as_deref(), Some(msg));
        for j in [2, 79, 145] {
            let mut bad = w;
            bad[j] ^= 1;
            assert!(message(&bad).is_none());
        }
        assert!(word("<...> <...> RR73").is_none());
    }
    #[test]
    fn both_rr73_spellings_must_validate_every_code_bit() {
        let text = "G4ABC K1ABC RR73";
        let canonical = word(text).unwrap();
        let grid = spelling(text, true).unwrap();
        assert_ne!(grid, canonical);
        for w in [canonical, grid] {
            assert_eq!(message(&w).as_deref(), Some(text));
            let mut corrupt = w;
            corrupt[160] ^= 1;
            assert!(message(&corrupt).is_none());
        }
        assert!(spelling("G4ABC K1ABC RRR", true).is_none());
    }

    #[test]
    fn mixed_priors_never_touch_the_source() {
        let mut cfg = StreamDecodeConfig {
            lft8apon: true,
            ndepth: 3,
            lapcqonly: false,
            ncontest: 0,
            ..Default::default()
        };
        let source = [0.125; 174];
        let bank = fields(&cfg, source);
        assert_eq!(bank.len(), 5);
        assert_eq!(bank[0], (source, [0; 174]));
        assert_eq!(bank[1].1.iter().sum::<i8>(), 34);
        assert_eq!(bank[2].1.iter().sum::<i8>(), 19);
        cfg.lapcqonly = true;
        assert_eq!(fields(&cfg, source).len(), 2);
        cfg.lft8apon = false;
        assert_eq!(fields(&cfg, source), vec![(source, [0; 174])]);
    }
    #[test]
    fn no_waveform_no_mixed_delivery() {
        let msg = "CQ K1ABC FN42";
        let w = word(msg).unwrap();
        let x = vec![0.; 90000];
        for (t, deadline) in [(6000, None), (60100, None), (6000, Some(Instant::now()))] {
            let alignment = Alignment {
                t,
                hz: 950.,
                sigma: 1.,
                q: 9.,
            };
            assert!(verify(&x, alignment, &w, msg.to_owned(), deadline).is_none());
        }
    }
}

// Original audio only. This stage neither moves candidates across time
// slots nor imports decoded callsigns. The fixed carrier comes from the
// original acquisition. Occupancy can suppress work but cannot confirm it.
#[derive(Default)]
pub(crate) struct Pending(Vec<(f32, verify::edges::SteadyTrial)>);
impl Pending {
    pub(crate) fn finish(
        self,
        cfg: &StreamDecodeConfig,
        occupied: &[f32],
        limit: Instant,
        mut emit: impl FnMut(StreamDecodedMessage) -> Result<(), String>,
    ) -> Result<usize, String> {
        let mut tasks = self.0;
        tasks.sort_by(|a, b| b.1.ev.total_cmp(&a.1.ev));
        let mut n = 0;
        let mut done = occupied.to_vec();
        for (q, job) in tasks {
            if n == 3 || Instant::now() + std::time::Duration::from_millis(6) >= limit {
                break;
            }
            if done.iter().any(|&f| (job.hz - f).abs() < 74.) {
                continue;
            }
            n += 1;
            let Some((w, power, start, hz)) = job.run(cfg.lapcqonly, limit) else {
                continue;
            };
            let Some(msg) = message(&w) else { continue };
            if Instant::now() >= limit || !(cfg.nfa..=cfg.nfb).contains(&(hz as f64)) {
                continue;
            }
            let snr = 10. * (power / (103. * 2500. * 0.048)).log10();
            let decode = StreamDecodedMessage {
                msg,
                dt: start as f64 / 12000. - 0.5,
                freq: hz.into(),
                snr: snr.round().into(),
                sync: q.into(),
                itone: [0; 79],
            };
            emit(decode)?;
            done.push(hz);
        }
        Ok(n)
    }
}

pub(crate) fn steady(
    pending: &mut Pending,
    audio: &[f32],
    original: &[Fit],
    occupied: &[f32],
    cfg: &StreamDecodeConfig,
    limit: Instant,
    mut emit: impl FnMut(StreamDecodedMessage) -> Result<(), String>,
) -> Result<usize, String> {
    let mut trials = vec![];
    for fit in original.iter().take(64) {
        let c = fit.0;
        if Instant::now() >= limit || c.score < 7.8 {
            break;
        }
        if c.score > 66. || occupied.iter().any(|&hz| (c.freq - hz).abs() < 74.) {
            continue;
        }
        let offset = (c.offset.round() as i32).rem_euclid(SYMBOL as i32);
        let (rows, _) = measure(audio, &c, offset);
        let mut times = vec![];
        for (i, frame) in rows.windows(103).enumerate() {
            let t = offset + (i * SYMBOL) as i32;
            if t < 336 || t as usize + 104 * SYMBOL > audio.len() {
                continue;
            }
            let q = sync(frame);
            if q < 2.2 {
                continue;
            }
            let r = rms(frame);
            if !(0.82..=1.66).contains(&r) || q < 2.05 * r {
                continue;
            }
            times.push((q / r, t));
        }
        times.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (q, t) in times.into_iter().take(2) {
            trials.push((q * q + c.score.min(40.) * 0.55, t, c, q));
        }
    }
    trials.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut count = 0;
    let mut done = vec![];
    for (_, t, c, q) in trials.into_iter().take(16) {
        if Instant::now() >= limit {
            break;
        }
        if done.iter().any(|&f: &f32| (c.freq - f).abs() < 74.) {
            continue;
        }
        count += 1;
        let mut job = None;
        let Some((w, power, start, hz)) =
            verify::edges::steady(audio, t, &c, cfg.lapcqonly, limit, &mut job)
        else {
            if let Some(job) = job {
                pending.0.push((q, job))
            }
            continue;
        };
        let Some(msg) = message(&w) else { continue };
        if Instant::now() >= limit || !(cfg.nfa..=cfg.nfb).contains(&(hz as f64)) {
            continue;
        }
        let snr = 10. * (power / (103. * 2500. * 0.048)).log10();
        let d = StreamDecodedMessage {
            msg,
            dt: start as f64 / 12000. - 0.5,
            freq: hz.into(),
            snr: snr.round().into(),
            sync: q.into(),
            itone: [0; 79],
        };
        emit(d)?;
        done.push(hz);
    }
    Ok(count)
}

#[cfg(test)]
mod steady_tests {
    use super::*;
    #[test]
    fn no_recovery_after_deadline_or_on_occupied_audio() {
        let samples = vec![0.; 90000];
        let peaks = [Fit(Carrier {
            freq: 1300.,
            score: 20.,
            phase: 0.,
            primary: true,
            offset: 0.,
            sigma: 1.,
        })];
        for (deadline, occupied) in [
            (Instant::now(), vec![]),
            (
                Instant::now() + std::time::Duration::from_secs(1),
                vec![1310.],
            ),
        ] {
            let n = steady(
                &mut Pending::default(),
                &samples,
                &peaks,
                &occupied,
                &StreamDecodeConfig::default(),
                deadline,
                |_| panic!(),
            )
            .unwrap();
            assert_eq!(n, 0);
        }
    }
}
