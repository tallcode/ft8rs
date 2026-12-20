//! Weak supplemental window and drift checks. Work in the time
//! reference of the supplied audio, after reversing any window shift.
use crate::decode::ft4::Hit;
use rustfft::num_complex::Complex32 as C;
use std::time::Instant;

pub(crate) enum Trial {
    Shifted,
    Linear,
    Quadratic,
}

impl Trial {
    pub(crate) fn supported(
        self,
        audio: &[f32],
        hit: &Hit,
        native: &[Hit],
        deadline: Option<Instant>,
    ) -> bool {
        let r = &hit.row.decode;
        let text =
            matches!(self, Self::Shifted) && r.sync < 2. && hit.code[71..77] == [0, 0, 0, 1, 0, 1];
        let phase = match self {
            // A nearby native signal can dominate a four-tone check.
            Self::Shifted => {
                r.sync < 3.
                    && !native
                        .iter()
                        .any(|a| (a.row.decode.freq - r.freq).abs() < 4. * 12000. / 576.)
            }
            _ => r.sync < 2.,
        };
        if !(phase || text) || deadline.is_some_and(|d| Instant::now() >= d) {
            return true;
        }
        let t = ((r.dt + 0.5) * 12000.).round() as isize;
        if t < 0 {
            return true;
        }
        let count = (audio.len().saturating_sub(t as usize) / 576).min(103);
        if count < 90 {
            return true;
        }
        let mut evidence = [[0.; 2]; 2];
        let mut selected = [C::default(); 103];
        let mut norm = 0.;
        let mut data_norm = 0.;
        for (i, &k) in super::tones(&hit.code).iter().take(count).enumerate() {
            let pilot = i % 33 < 4;
            let mut z = [C::default(); 4];
            for n in 0..576 {
                let j = t as usize + i * 576 + n;
                let a =
                    (-std::f64::consts::TAU * r.freq * j as f64 / 12000.) % std::f64::consts::TAU;
                let mut v = C::from_polar(1., a as f32) * audio[j];
                let step = C::from_polar(1., -std::f32::consts::TAU * n as f32 / 576.);
                for x in &mut z {
                    *x += v;
                    v *= step;
                }
            }
            let avg = z.iter().copied().sum::<C>() / 4.;
            selected[i] = z[k] - avg;
            let energy = z.iter().map(|x| (*x - avg).norm_sqr()).sum::<f32>();
            norm += energy;
            if !pilot {
                data_norm += energy;
            }
            for (j, x) in z.iter().enumerate() {
                evidence[pilot as usize][usize::from(j == k)] += x.norm_sqr()
            }
        }
        // An unconstrained text retry has no standard field to corroborate
        // it. Check the pilots and payload separately on complete frames.
        if text
            && count == 103
            && !evidence.iter().any(|g| 3. * g[1] >= 2. * g[0])
            && !(-20..=20).any(|bin| {
                let z = selected
                    .iter()
                    .enumerate()
                    .map(|(i, x)| {
                        *x * C::from_polar(
                            1.,
                            std::f32::consts::TAU * 0.048 * i as f32 * bin as f32 / 10.,
                        )
                    })
                    .sum::<C>();
                z.norm_sqr() * 8. >= 49. * norm
            })
        {
            return false;
        }
        if !phase {
            return true;
        }
        if norm <= f32::MIN_POSITIVE {
            return false;
        }
        // Correlate the received data tones with a continuous residual
        // carrier after removing the trial slope. This is a consistency
        // check only. The fitted offset never changes the output.
        let mut best = 0f32;
        let mut track = (0f32, C::default());
        for slope in -20..=20 {
            if deadline.is_some_and(|d| Instant::now() >= d) {
                return true;
            }
            let df = slope as f32 * 0.10;
            let mut local = selected;
            for (i, v) in local[..count].iter_mut().enumerate() {
                let s = (i as f32 + 0.5 - count as f32 / 2.) * 0.048;
                *v *= C::from_polar(1., -std::f32::consts::PI * df * s * s);
            }
            for bin in -40..=40 {
                let step = C::from_polar(1., -std::f32::consts::TAU * 0.048 * bin as f32 / 10.);
                let sum = local[..count]
                    .iter()
                    .fold(C::default(), |v, &x| v * step + x);
                let power = sum.norm_sqr();
                if power > best {
                    best = power;
                    track = (df, step);
                }
            }
        }
        let peak = (8. * best / norm).sqrt();

        // Evidence from all symbols, without letting a small pilot group
        // alone decide whether the trial is credible.
        let desired = evidence[0][1] + evidence[1][1];
        let other = evidence[0][0] + evidence[1][0];

        let threshold = if matches!(self, Self::Linear) {
            6.
        } else {
            7.5
        };
        if desired >= other || peak >= 7.5 {
            return true;
        }
        if peak < threshold || !peak.is_finite() {
            return false;
        }
        // Only a weak linear trial can reach this point. Check payload
        // coherence at the *same* residual slope and frequency. Keep the
        // phase advance across sync blocks but remove their contribution.
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return true;
        }
        let mut data = C::default();
        for (i, x) in selected[..count].iter().enumerate() {
            data *= track.1;
            if i % 33 >= 4 {
                let s = (i as f32 + 0.5 - count as f32 / 2.) * 0.048;
                data += *x * C::from_polar(1., -std::f32::consts::PI * track.0 * s * s);
            }
        }
        data_norm > f32::MIN_POSITIVE && 8. * data.norm_sqr() >= threshold * threshold * data_norm
    }
}
