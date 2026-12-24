//! B11 diagram 02. One coordinate, one raw observation, several mappings.
//! No delivery channel, prior, callsign book, history, or residual output.
//! Adapters call the same ft8rs 7271a73 Plus and JTDX implementations as
//! graph::{front,native,fec}. The NN channel adapter is injected by hints.rs.
use super::{
    super::AudioView,
    demod::{Fix, Soft, Target},
    fec::{self, Check, Decoder},
    front::Front,
    native::Native,
};
use crate::plan::Plan;
use serde_json::{json, Value};
use std::time::Instant;

type Bits = [u8; 174];
type Blind = fn(&[f32; 174]) -> Option<Bits>;

pub(crate) struct Observation {
    pub hint: usize,
    pub seed_f: Option<f64>,
    pub seed_dt: Option<f64>,
    pub f: f64,
    pub dt: f64,
    pub score: f32,
    pub llr: [f32; 174],
}

// These identifiers bind each row to one input precision and sign convention.
// Both native maps perform their final scaling in f32 before widening to f64.
// A new f64 producer may retain all its bits for Plus. Narrow only at the
// consumer boundary. No clipping, normalization, permutation or AP mask.
#[derive(Clone, Copy)]
enum Origin {
    V5,
    PlusA,
    JtdxCsA,
}
impl Origin {
    fn name(self) -> &'static str {
        match self {
            Self::V5 => "nn_v5",
            Self::PlusA => "plus_a",
            Self::JtdxCsA => "jtdx_cs_a",
        }
    }
}
#[derive(Clone, Copy)]
enum Kernel {
    Graph(Decoder),
    Neural(Blind),
}
impl Kernel {
    fn decode(self, input: &Soft) -> Option<Bits> {
        match self {
            Self::Graph(decoder) => decoder.decode(input)?.try_into().ok(),
            Self::Neural(blind) => {
                let narrowed = input.values.map(|v| v as f32);
                if !narrowed.iter().all(|v| v.is_finite()) {
                    return None;
                }
                blind(&narrowed)
            }
        }
    }
}

fn assess(check: &mut Check<'_>, fix: Fix, word: Option<Bits>) -> Value {
    let Some(word) = word else {
        return json!({"status":"NoWord"});
    };
    let Some(row) = check.parse(&word, fix) else {
        return json!({"status":"Protocol"});
    };
    let tones: String = row
        .tones
        .unwrap()
        .iter()
        .map(|&n| char::from(b'0' + n as u8))
        .collect();
    // Require the original raw-wave check even on repeated codewords. A
    // successful fit remains one observation regardless of fan-out.
    let result = check.verify_word(&word, fix);
    json!({"status":result.status, "tones":tones, "text":row.msg, "support":result.support})
}

pub(crate) struct Waveform<'a> {
    raw: AudioView,
    pcm: &'a [f32],
}

impl<'a> Waveform<'a> {
    pub(crate) fn new(pcm: &'a [f32]) -> Self {
        Self {
            raw: AudioView::original(pcm),
            pcm,
        }
    }
    pub(crate) fn comparator(
        &self,
        nn: Blind,
        deadline: Instant,
        plan: Plan,
    ) -> impl FnMut(Observation) -> Option<Value> + '_ {
        let mut target = Target::new(0, self.pcm, &[], false);
        // Cold fixed-coordinate metrics have no slot-parity assisted passes.
        let native = Native::new(false, None);
        let mut check = Check::configured(&self.raw, deadline, plan.cache, plan);
        check.use_registered();
        let kernels = [
            ("plus", Kernel::Graph(Decoder::Plus)),
            ("jtdx", Kernel::Graph(Decoder::Jtdx)),
            ("nn", Kernel::Neural(nn)),
        ];
        move |p| {
            fec::with_cache(false, false, || {
                if Instant::now() >= deadline {
                    return None;
                }
                let fix = Fix {
                    f: p.f,
                    dt: p.dt,
                    band: 0,
                    start: ((p.dt + 0.5) * 200.).round() as isize,
                };
                let plus = target.receive(fix, Front::Plus).for_plus(&mut target.plus);
                let jtdx = native.unassisted_cs_a(&target.receive(fix, Front::Jtdx));
                let mut inputs = json!({});
                for (origin, values) in [
                    (Origin::V5, Some(p.llr.map(f64::from))),
                    (Origin::PlusA, plus.map(|v| v[0])),
                    (Origin::JtdxCsA, Some(jtdx)),
                ] {
                    let Some(input) = values.and_then(Soft::new) else {
                        inputs[origin.name()] = json!({"status":"NoMetric","outputs":{}});
                        continue;
                    };
                    let mut outputs = json!({});
                    for (name, kernel) in kernels {
                        outputs[name] = assess(&mut check, fix, kernel.decode(&input));
                        // Drop a partial matrix. Never credit the first kernels only.
                        if Instant::now() >= deadline {
                            return None;
                        }
                    }
                    inputs[origin.name()] = json!({"id":format!("{:016x}", input.id),
                    "precision":"f32", "confidence":input.conf, "outputs":outputs});
                }
                Some(
                    json!({"hint":p.hint,"seed_f":p.seed_f,"seed_dt":p.seed_dt,"f":p.f,"dt":p.dt,
                "score":p.score,"start200":fix.start,"view":"raw","version":0,"inputs":inputs}),
                )
            })
        }
    }
}

#[cfg(test)]
mod b11_soft {
    use super::*;
    use crate::decode::{encode174_91::encode174_91, packjt77::pack77};

    #[test]
    fn b11_both_graph_decoders_keep_nn_sign_and_order() {
        let expected = encode174_91(&pack77("CQ K1ABC FN42"));
        let y: [f32; 174] = std::array::from_fn(|i| if expected[i] == 1 { 8. } else { -8. });
        let s = Soft::new(y.map(f64::from)).unwrap();
        for decoder in [Decoder::Plus, Decoder::Jtdx] {
            assert_eq!(
                Kernel::Graph(decoder).decode(&s).unwrap().as_slice(),
                expected.as_slice()
            );
        }
    }

    #[test]
    fn b11_f32_adapter_checks_overflow_and_preserves_source() {
        let mut values = [1.; 174];
        values[0] = f64::from_bits(1f64.to_bits() + 1);
        let original = Soft::new(values).unwrap();
        let probe = Kernel::Neural(|v| {
            assert_eq!(v, &[1f32; 174]);
            Some([1; 174])
        });
        assert!(probe.decode(&original).is_some());
        assert_eq!(original.values[0].to_bits(), values[0].to_bits());
        values[0] = f64::MAX;
        assert!(probe.decode(&Soft::new(values).unwrap()).is_none());
        values[0] = f64::NAN;
        assert!(Soft::new(values).is_none());
    }
}

mod dispatch;
pub(crate) use dispatch::dispatch;
