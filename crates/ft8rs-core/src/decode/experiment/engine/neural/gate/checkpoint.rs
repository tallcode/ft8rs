//! B25, frozen gate::memory::Memory. Source fields from B14 memory.rs and
//! ft8rs 7271a73 decode/experiment/neural/gate/mod.rs. No scratch DSP state.
use super::*;
use serde::{Deserialize, Serialize};

type Position = [f32; 4];
fn position(p: Peak) -> Position {
    [p.origin, p.f, p.dt, p.score]
}
fn peak([origin, f, dt, score]: Position) -> Peak {
    Peak {
        origin,
        f,
        dt,
        score,
    }
}

#[derive(Serialize, Deserialize)]
struct Seed(
    Position,
    #[serde(with = "crate::stream::fixed_array")] [u8; 174],
);
impl Seed {
    fn new(x: &Prior) -> Self {
        Self(position(x.p), x.bits)
    }
    fn load(self) -> Result<Prior, String> {
        if self.1.iter().any(|&x| x > 1) {
            return Err("invalid Gate prior".into());
        }
        Ok(Prior {
            p: peak(self.0),
            bits: self.1,
        })
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Frozen {
    time: String,
    prior: Vec<Seed>,
    cq: Vec<Seed>,
    weak: Vec<(usize, Position, Vec<f32>, f32)>,
}
impl super::super::Receiver {
    pub(in crate::decode::experiment::neural) fn checkpoint(&self) -> Result<String, String> {
        if self.capture.is_some() {
            return Err("Gate still holds an unfinished audit".into());
        }
        let frames: Vec<_> = self
            .memory
            .0
            .iter()
            .map(|x| Frozen {
                time: x.time.format(),
                prior: x.prior.iter().map(Seed::new).collect(),
                cq: x.cq.iter().map(Seed::new).collect(),
                weak: x
                    .weak
                    .iter()
                    .map(|w| (w.sic_calls, position(w.p), w.soft.clone(), w.ee))
                    .collect(),
            })
            .collect();
        serde_json::to_string(&frames).map_err(|e| e.to_string())
    }

    pub(in crate::decode::experiment::neural) fn restore(
        &mut self,
        data: &str,
    ) -> Result<(), String> {
        let frames: Vec<Frozen> = serde_json::from_str(data).map_err(|e| e.to_string())?;
        if frames.len() > 12 {
            return Err("excess Gate history".into());
        }
        let mut out = Vec::with_capacity(frames.len());
        for x in frames {
            if x.weak.len() > 256 || x.weak.iter().any(|w| w.2.len() != 174) {
                return Err("invalid Gate soft frame".into());
            }
            out.push(Frame {
                time: SlotTimestamp::parse(&x.time)?,
                prior: x
                    .prior
                    .into_iter()
                    .map(Seed::load)
                    .collect::<Result<_, _>>()?,
                cq: x.cq.into_iter().map(Seed::load).collect::<Result<_, _>>()?,
                weak: x
                    .weak
                    .into_iter()
                    .map(|(sic_calls, p, soft, ee)| Weak {
                        sic_calls,
                        p: peak(p),
                        soft,
                        ee,
                    })
                    .collect(),
            });
        }
        self.memory = Memory(out);
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn b25_gate_checkpoint_rejects_invalid_bits_and_sizes() {
    let seed = Seed([0., 2200., -0.25, 0.], [2; 174]);
    assert!(seed.load().is_err());
    let seed = Seed([0., 2200., -0.25, 0.], [1; 174]);
    let mut v = serde_json::to_value(&seed).unwrap();
    let recovered = serde_json::from_value::<Seed>(v.clone())
        .unwrap()
        .load()
        .unwrap();
    assert_eq!(position(recovered.p), seed.0);
    assert_eq!(recovered.bits, seed.1);
    v[1].as_array_mut().unwrap().pop();
    assert!(serde_json::from_value::<Seed>(v).is_err());
}
