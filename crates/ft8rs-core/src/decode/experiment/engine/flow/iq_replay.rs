//! B23. Read the live envelope format defined in flow/iq.rs, in its actual
//! units and at its measured oscillator center. Never search or mix PCM.
use super::*;
#[cfg(any(test, feature = "receiver-lab"))]
use serde_json::Value;
#[cfg(any(test, feature = "receiver-lab"))]
fn scalar(meta: &Value, key: &str) -> Result<f64, String> {
    let v = f64::from_bits(
        meta[key]
            .as_u64()
            .ok_or_else(|| format!("missing {key}, resume from audio for calibrated IQ"))?,
    );
    if v.is_finite() && v > 0. {
        Ok(v)
    } else {
        Err(format!("invalid {key}"))
    }
}

impl Envelope {
    #[cfg(any(test, feature = "receiver-lab"))]
    pub(crate) fn thaw(meta: &Value, samples: &[f64]) -> Result<(Self, f64, f64), String> {
        use crate::decode::lib_jtdx::ft8_downsample::C_LEN;
        if meta["iq_contract"] != "iq200/1" || meta["sample_rate_hz"] != 200 {
            return Err("incompatible IQ contract, restart at downconversion".into());
        }
        let bits: [u64; 4] =
            serde_json::from_value(meta["peak_bits"].clone()).map_err(|e| e.to_string())?;
        let [origin, f, dt, score] = bits.map(f64::from_bits);
        if !(200.0..=3000.).contains(&f)
            || !(-3.0..=3.5).contains(&dt)
            || !(0.0..=6000.).contains(&origin)
            || !score.is_finite()
            || !samples.iter().all(|v| v.is_finite())
            || meta["planes"] != serde_json::json!(["re", "im"])
        {
            return Err("invalid IQ block or position".into());
        }
        let peak = Point {
            origin,
            f,
            dt,
            score,
        };
        let front: Kernel =
            serde_json::from_value(meta["front"].clone()).map_err(|e| e.to_string())?;
        let end = meta["end"].as_u64().ok_or("missing IQ end")? as usize;
        let data = match meta["format"].as_str() {
            Some("native_padded")
                if !front.neural() && samples.len() == 2 * C_LEN && end <= 3200 =>
            {
                let source = match front {
                    Kernel::Own => Front::Local,
                    Kernel::Plus => Front::Plus,
                    Kernel::Jtdx => Front::Jtdx,
                    _ => unreachable!(),
                };
                let mut iq = ComplexC::zeroed();
                iq.re.copy_from_slice(&samples[..C_LEN]);
                iq.im.copy_from_slice(&samples[C_LEN..]);
                Data::Native(Box::new(Signal {
                    iq,
                    source,
                    version: 0,
                    fix: fix(peak),
                    end,
                }))
            }
            Some(kind @ ("unit" | "reference_native"))
                if front.neural() && end == 3200 && samples.len() == 6400 =>
            {
                let v = (0..end)
                    .map(|j| Complex64::new(samples[j], samples[j + end]))
                    .collect();
                if kind == "unit" {
                    Data::Neural(v)
                } else if front == Kernel::Reference {
                    Data::Reference(v)
                } else {
                    return Err("non-Reference envelope in native Reference units".into());
                }
            }
            _ => return Err("wrong IQ format or length".into()),
        };
        let band = Self {
            front,
            peak,
            data,
            groups: Default::default(),
        };
        if meta["mix"] != band.descriptor() {
            return Err("IQ mix parameters changed, restart at downconversion".into());
        }
        if band.point().origin.to_bits() != scalar(meta, "center_bits")?.to_bits() {
            return Err("inconsistent IQ center".into());
        }
        Ok((
            band,
            scalar(meta, "scale_bits")?,
            scalar(meta, "norm_bits")?,
        ))
    }

    pub(crate) fn read_metric(
        &self,
        k: Kernel,
        m: Option<crate::data::Map>,
        scale: f64,
    ) -> Option<[f32; 174]> {
        measure(&mut Meter::named(k, m)?, self, Some(scale))
    }

    pub(crate) fn replay_features(&self, k: Kernel, scale: f64, norm: f64) -> Vec<f32> {
        let p = self.point();
        let row = match (&self.data, k) {
            (Data::Reference(v), Kernel::Reference) => v.clone(),
            (Data::Reference(_), _) => self.samples(Some(scale)).unwrap_or_default(),
            (_, Kernel::Reference) => self
                .normalized()
                .into_iter()
                .map(|v| v * (192000. / scale))
                .collect(),
            _ => self.normalized(),
        };
        if k == Kernel::Reference {
            reference::frozen_features(p, row, norm)
        } else {
            let fft = FftPlanner::<f32>::new().plan_fft_forward(64);
            iq::gate_features(p, &row, &*fft)
        }
    }
}
