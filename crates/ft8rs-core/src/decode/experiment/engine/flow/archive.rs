//! B25. Promote immutable alignment and IQ artifacts from a sealed tape to
//! the live tables. Exclude all decisions, text, messages and labels.
//! A residual is eligible only when the new branch regenerated identical audio.
use super::continuation::point;
use super::*;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path, sync::Mutex};

#[derive(Default)]
struct Frozen {
    gains: Option<(f64, f64)>,
    aligned: Vec<((Kernel, Position), Point)>,
    iq: Vec<((Kernel, bool, Position), Band)>,
}
#[derive(Default)]
struct Archive {
    views: BTreeMap<[u8; 32], Frozen>,
    loaded: [usize; 2],
    hits: [usize; 2],
}
static ARCHIVE: Mutex<Option<Archive>> = Mutex::new(None);
type Address = (usize, u8, usize);
fn slice<'a>(b: &Value, data: &'a [u8]) -> Result<&'a [u8], String> {
    let offset = b["offset"].as_u64().ok_or("no blob offset")? as usize;
    let len = b["bytes"].as_u64().ok_or("no blob size")? as usize;
    data.get(offset..offset.checked_add(len).ok_or("blob overflow")?)
        .ok_or_else(|| "missing blob".into())
}
pub(crate) fn import(root: &Path, slot: usize) -> Result<(), String> {
    let data = crate::capture::file(root, slot, "samples.bin")?;
    let log = crate::capture::file(root, slot, "stages.jsonl")?;
    let mut out = Archive::default();
    let mut peer_clock = None;
    let mut audio = HashMap::<String, [u8; 32]>::new();
    let mut seeds = HashMap::<Address, Position>::new();
    for line in log.split(|&c| c == b'\n').filter(|s| !s.is_empty()) {
        let r: Value = serde_json::from_slice(line).map_err(|e| e.to_string())?;
        let v = &r["value"];
        let stage = r["stage"].as_str().ok_or("missing stage")?;
        if stage == "peer_clock" {
            if peer_clock.replace(v["steps"].clone()).is_some() {
                return Err("duplicate peer clock".into());
            }
            continue;
        }
        let id = v["route"].as_u64().unwrap_or_default() as usize;
        let scope = v["scope"].as_str().map(str::to_owned).unwrap_or_else(|| {
            if v["pass"] == 1 {
                format!("residual:{id}")
            } else {
                "raw".into()
            }
        });
        if matches!(stage, "input" | "route_residual" | "route_target") {
            let block = slice(&r["block"], &data)?;
            if block.len() != 720000 || r["block"]["kind"] != "f32le" {
                return Err("wrong view".into());
            }
            audio.insert(scope, Sha256::digest(block).into());
            continue;
        }
        if !matches!(stage, "route_candidate" | "route_align" | "route_iq") {
            continue;
        }
        let pass = v["pass"].as_u64().ok_or("missing route pass")? as u8;
        let key = (
            id,
            pass,
            v["row"].as_u64().ok_or("missing route row")? as usize,
        );
        let view = *audio.get(&scope).ok_or("missing input audio version")?;
        let frozen = out.views.entry(view).or_default();
        match stage {
            "route_candidate" => {
                seeds.insert(key, position(point(&v["seed_bits"])?));
            }
            "route_align" if v["reused"] == false && !v["peak_bits"].is_null() => {
                let k = serde_json::from_value(v["align"].clone()).map_err(|e| e.to_string())?;
                let seed = *seeds.get(&key).ok_or("missing prior observation")?;
                frozen.aligned.push(((k, seed), point(&v["peak_bits"])?));
            }
            "route_iq" if !r["block"].is_null() => {
                let front =
                    serde_json::from_value(v["front"].clone()).map_err(|e| e.to_string())?;
                let mapper = if v["format"] == "reference_native" {
                    Kernel::Reference
                } else {
                    Kernel::Own
                };
                let k = down_key(front, mapper, point(&v["peak_bits"])?);
                let bytes = slice(&r["block"], &data)?;
                if r["block"]["kind"] != "f64le" || bytes.len() % 8 != 0 {
                    return Err("bad IQ type".into());
                }
                let samples = bytes
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .map(|b| f64::from_le_bytes(*b))
                    .collect::<Vec<_>>();
                let (band, scale, norm) = Envelope::thaw(v, &samples)?;
                frozen.gains = Some((scale, norm));
                frozen.iq.push((k, Arc::new(band)));
            }
            _ => {}
        }
    }
    crate::peer_order::import(peer_clock)?;
    *ARCHIVE.lock().unwrap() = Some(out);
    Ok(())
}

pub(super) fn apply(tasks: &mut Tasks, input: Input<'_>) -> Result<(), String> {
    let mut slot = ARCHIVE.lock().unwrap();
    let Some(archive) = slot.as_mut() else {
        return Ok(());
    };
    if input.lo != 200. || input.hi != 3000. {
        return Ok(());
    }
    let bytes = input
        .pcm
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect::<Vec<_>>();
    let hash: [u8; 32] = Sha256::digest(bytes).into();
    if let Some(data) = archive.views.get(&hash) {
        tasks.gains = data.gains;
        tasks.thawed = data.gains.is_some();
        for &(key, p) in &data.aligned {
            tasks.align.rows([key], |_| Ok(vec![Some(p)]))?;
        }
        for (key, iq) in &data.iq {
            tasks.down.rows([*key], |_| Ok(vec![Some(iq.clone())]))?;
        }
        tasks.imported = [tasks.align.values.len(), tasks.down.values.len()];
        archive.loaded[0] += data.aligned.len();
        archive.loaded[1] += data.iq.len();
    }
    Ok(())
}
pub(super) fn count<T>(rows: &[Row<T>], stage: usize, limit: usize) {
    if limit > 0 {
        let n = rows.iter().filter(|v| v.reused && v.task < limit).count();
        if let Some(a) = ARCHIVE.lock().unwrap().as_mut() {
            a.hits[stage] += n;
        }
    }
}
pub(crate) fn clear() -> Value {
    ARCHIVE.lock().unwrap().take().map_or(
        Value::Null,
        |a| json!({"hit_align":a.hits[0],"hit_iq":a.hits[1],"views":a.views.len(),"loaded_align":a.loaded[0],"loaded_iq":a.loaded[1]}),
    )
}
