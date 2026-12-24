//! Repeat a batch at a specific boundary on an immutable waveform. The
//! verifier is always fed raw samples, regardless of the peak's owner.
use crate::flow::{self, Input, Point};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
fn point(v: &Value) -> Result<Point, String> {
    let b: [u64; 4] = serde_json::from_value(v.clone()).map_err(|e| e.to_string())?;
    let [origin, f, dt, score] = b.map(f64::from_bits);
    if ![origin, f, dt, score].iter().all(|v| v.is_finite()) {
        return Err("invalid point".into());
    }
    Ok(Point {
        origin,
        f,
        dt,
        score,
    })
}
fn pack(p: Point) -> [u64; 4] {
    [p.origin, p.f, p.dt, p.score].map(f64::to_bits)
}
pub(super) fn run(v: &Value) -> Result<Value, String> {
    let bits: Vec<u32> = serde_json::from_value(v["samples"].clone()).map_err(|e| e.to_string())?;
    let pcm = bits.into_iter().map(f32::from_bits).collect::<Vec<_>>();
    if pcm.len() != 180000 || !pcm.iter().all(|x| x.is_finite()) {
        return Err("invalid FT8 samples".into());
    }
    let input = Input {
        pcm: &pcm,
        lo: 200.,
        hi: 3000.,
        deadline: Instant::now() + Duration::from_secs(60),
    };
    let k = || serde_json::from_value(v["kernel"].clone()).map_err(|e| e.to_string());
    match v["stage"].as_str() {
        Some("scan") => Ok(json!(flow::scan(k()?, input)
            .into_iter()
            .map(pack)
            .collect::<Vec<_>>())),
        Some("align") => {
            let seeds = v["seeds"]
                .as_array()
                .ok_or("missing seeds")?
                .iter()
                .map(point)
                .collect::<Result<Vec<_>, _>>()?;
            Ok(json!(flow::align(k()?, input, &seeds)
                .into_iter()
                .map(|p| p.map(pack))
                .collect::<Vec<_>>()))
        }
        Some("check") => {
            if v["owner"] != "input" {
                return Err("raw waveform required".into());
            }
            let mut pairs = vec![];
            for job in v["jobs"].as_array().ok_or("missing words")? {
                let word: Vec<u8> =
                    serde_json::from_value(job["word"].clone()).map_err(|e| e.to_string())?;
                if word.iter().any(|b| *b > 1) {
                    return Err("invalid word".into());
                }
                pairs.push((
                    point(&job["peak"])?,
                    word.try_into().map_err(|_| "expected 174 bits")?,
                ));
            }
            Ok(json!(crate::graph::radio::checked(input, &pairs)))
        }
        _ => Err("unknown operation".into()),
    }
}
