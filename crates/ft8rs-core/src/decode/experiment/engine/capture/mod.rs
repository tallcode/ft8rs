//! B23 slot-local passive taps. Only the experiment driver can arm a recorder.
//! No filesystem access on workers. Finish after the last worker has joined.
//! Arrays are stored bit-for-bit, not rounded through JSON floats.
mod numeric;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    io::{self, BufRead},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};
#[derive(Default)]
struct Tape {
    records: Vec<u8>,
    samples: Vec<u8>,
    counts: BTreeMap<&'static str, usize>,
    seq: usize,
    blobs: BTreeMap<(String, String), usize>,
    saved: usize,
}
impl Tape {
    fn push(&mut self, stage: &'static str, value: Value, block: Option<(&str, Vec<u8>)>) {
        let block = block.map(|(kind, bytes)| {
            let id = digest(&bytes);
            let key = (kind.to_string(), id.clone());
            let offset = if let Some(&offset) = self.blobs.get(&key) {
                assert_eq!(
                    &self.samples[offset..offset + bytes.len()],
                    bytes.as_slice()
                );
                self.saved += bytes.len();
                offset
            } else {
                let offset = self.samples.len();
                self.samples.extend_from_slice(&bytes);
                self.blobs.insert(key, offset);
                offset
            };
            json!({"offset":offset,"bytes":bytes.len(),"kind":kind,"sha256":id})
        });
        let row = json!({"seq":self.seq,"stage":stage,"value":value,"block":block});
        serde_json::to_writer(&mut self.records, &row).unwrap();
        self.records.push(b'\n');
        *self.counts.entry(stage).or_default() += 1;
        self.seq += 1;
    }
}
static ACTIVE: AtomicBool = AtomicBool::new(false);
static SLOT: Mutex<Option<Tape>> = Mutex::new(None);
pub(crate) fn enabled() -> bool {
    ACTIVE.load(Ordering::Acquire)
}
fn push(stage: &'static str, value: Value, block: Option<(&str, Vec<u8>)>) {
    if enabled() {
        SLOT.lock()
            .unwrap()
            .as_mut()
            .expect("open slot")
            .push(stage, value, block)
    }
}
pub(crate) fn record(stage: &'static str, value: Value) {
    push(stage, value, None)
}
pub(crate) fn pcm(stage: &'static str, audio: &[f32], meta: Value) {
    if enabled() {
        push(
            stage,
            meta,
            Some((
                "f32le",
                audio.iter().flat_map(|v| v.to_le_bytes()).collect(),
            )),
        )
    }
}
pub(crate) fn f64s(stage: &'static str, data: &[f64], meta: Value) {
    if enabled() {
        push(
            stage,
            meta,
            Some(("f64le", data.iter().flat_map(|v| v.to_le_bytes()).collect())),
        )
    }
}
pub(crate) fn begin(slot: usize, line: &str, audio: &[f32], reset: bool) {
    let mut guard = SLOT.lock().unwrap();
    assert!(guard.is_none());
    *guard = Some(Tape::default());
    ACTIVE.store(true, Ordering::Release);
    drop(guard);
    pcm(
        "input",
        audio,
        json!({"slot":slot,"reset":reset,"stream":line}),
    );
}
fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}
pub(crate) fn finish(
    root: &Path,
    slot: usize,
    result: &Value,
    state: &Value,
    cache: Vec<u8>,
) -> io::Result<()> {
    ACTIVE.store(false, Ordering::Release);
    let t = SLOT.lock().unwrap().take().expect("missing recording");
    let tmp = root.join(format!(".{slot:02}.writing"));
    std::fs::create_dir(&tmp)?;
    let out = serde_json::to_vec(result)?;
    let saved_state = serde_json::to_vec(state)?;
    let mut files = json!({});
    for (name, bytes) in [
        ("checkpoint.json", &saved_state),
        ("reuse.bin", &cache),
        ("samples.bin", &t.samples),
        ("stages.jsonl", &t.records),
        ("delivery.json", &out),
    ] {
        std::fs::write(tmp.join(name), bytes)?;
        files[name] = json!({"bytes":bytes.len(),"sha256":digest(bytes)});
    }
    std::fs::write(
        tmp.join("index.json"),
        serde_json::to_vec_pretty(&json!({
            "schema":"ft8-b27/1","blocks":t.blobs.len(),"dedup_bytes":t.saved,"slot":slot,"records":t.seq,"counts":t.counts,"files":files
        }))?,
    )?;
    std::fs::rename(tmp, root.join(format!("{slot:02}")))
}
pub(crate) fn restart(root: &Path, slot: usize) -> Result<Vec<f32>, String> {
    // Only after verifying the parent manifest. The first block is always the original PCM.
    let dir = root.join(format!("{slot:02}"));
    let index: Value =
        serde_json::from_slice(&std::fs::read(dir.join("index.json")).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    let data = std::fs::read(dir.join("samples.bin")).map_err(|e| e.to_string())?;
    if index["schema"] != "ft8-b27/1"
        || index["slot"] != slot
        || index["files"]["samples.bin"]["sha256"] != digest(&data)
        || data.len() < 180000 * 4
    {
        return Err("invalid restart data".into());
    }
    Ok(data[..180000 * 4]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect())
}
pub(crate) fn replay(weights: &Path) -> Result<(), String> {
    crate::new_hybrid::bind_replay_model(weights)?;
    use std::io::Write;
    let mut out = io::BufWriter::new(io::stdout().lock());
    for row in io::stdin().lock().lines() {
        let v: Value =
            serde_json::from_str(&row.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        let result = match v["stage"].as_str() {
            Some("continue") => crate::flow::resume(&v)?,
            Some("scan" | "align" | "check") => numeric::run(&v)?,
            Some("route_iq") => {
                let bits: Vec<u64> =
                    serde_json::from_value(v["bits"].clone()).map_err(|e| e.to_string())?;
                let samples = bits.into_iter().map(f64::from_bits).collect::<Vec<_>>();
                let k = serde_json::from_value(v["soft"].clone()).map_err(|e| e.to_string())?;
                crate::flow::replay_route_iq(
                    &v["value"],
                    &samples,
                    k,
                    serde_json::from_value(v["metric"].clone()).map_err(|e| e.to_string())?,
                )?
            }
            Some("delivery") => delivery(&v)?,
            Some("inference") => infer_again(&v)?,
            Some("candidate_front") => crate::pool::replay_front(
                &v["value"],
                v["limit"].as_u64().ok_or("missing limit")? as usize,
            )?,
            Some("candidate_catalog") => crate::pool::replay_selection(
                &v["value"],
                v["limit"].as_u64().ok_or("missing limit")? as usize,
            )?,
            Some("native_plus_bare" | "native_jtdx_bare") => crate::native::replay_bare(&v)?,
            Some("native_history" | "native_round") => crate::native::restore(&v)?,
            Some("native_jtdx_fec" | "native_cancel") => {
                let bits: Vec<u32> =
                    serde_json::from_value(v["bits"].clone()).map_err(|e| e.to_string())?;
                if v["stage"] == "native_cancel" {
                    crate::native::Jtdx::replay_cancel(&v["value"], &bits)?
                } else {
                    crate::native::Jtdx::replay_fec(&v["value"], &bits)?
                }
            }
            Some("native_plus_fec") => {
                let bits: Vec<u64> =
                    serde_json::from_value(v["bits"].clone()).map_err(|e| e.to_string())?;
                crate::decode::lib_wsjtx_plus::ft8_decode::b24::replay_fec(&v["value"], &bits)?
            }
            Some("graph_fec") => crate::graph::replay_fec(&v)?,
            Some("route_soft") => {
                let fec: crate::flow::Fec =
                    serde_json::from_value(v["fec"].clone()).map_err(|e| e.to_string())?;
                if fec.external().is_some() {
                    return Err("disabled FEC".into());
                }
                crate::flow::replay_route_fec(&v["value"], fec)?
            }
            _ => return Err("unknown numeric stage".into()),
        };
        writeln!(out, "{}", json!({"seq":v["seq"],"result":result})).map_err(|e| e.to_string())?;
        out.flush().map_err(|e| e.to_string())?;
    }
    out.flush().map_err(|e| e.to_string())
}
#[test]
fn b23_tape_lossless_offsets_and_order() {
    let mut t = Tape::default();
    t.push(
        "input",
        json!({}),
        Some(("f32le", (-0.0f32).to_le_bytes().to_vec())),
    );
    t.push(
        "input",
        json!(2),
        Some(("f64le", 2.0f64.to_le_bytes().to_vec())),
    );
    let v: Vec<Value> = std::str::from_utf8(&t.records)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(v[1]["block"]["offset"], 4);
    assert_eq!(v[1]["seq"], 1);
    assert_eq!(t.samples[..4], (-0.0f32).to_le_bytes());
    assert_eq!(t.counts["input"], 2);
}

// B23. Keep RTEN tensors on request only. Width 1 = screener, 174 = demapper.
// Save both tensors in one record to preserve batch membership under concurrent runs.
pub(crate) fn inference(x: &[f32], y: &[f32], width: usize, engine: &str) {
    if enabled() {
        let blob = x.iter().chain(y).flat_map(|v| v.to_le_bytes()).collect();
        push(
            "inference",
            json!({"node":crate::foundation::node(),"engine":engine,"model":if width==1{"screener"}else{"ft8nn"},"width":width,"inputs":x.len(),"outputs":y.len()}),
            Some(("f32le", blob)),
        );
    }
}
fn infer_again(v: &Value) -> Result<Value, String> {
    use crate::decode::experiment::neural::kit;
    static NN: std::sync::OnceLock<Result<(kit::Resources, rten::RunOptions), String>> =
        std::sync::OnceLock::new();
    let (weights, opts) = NN
        .get_or_init(|| {
            let path = crate::new_hybrid::model_path();
            let n = kit::Resources::load(&path, 3)?;
            Ok((
                n,
                rten::RunOptions::default().with_thread_pool(Some(std::sync::Arc::new(
                    rten::ThreadPool::with_num_threads(3),
                ))),
            ))
        })
        .as_ref()
        .map_err(Clone::clone)?;
    let bits: Vec<u32> = serde_json::from_value(v["bits"].clone()).map_err(|e| e.to_string())?;
    let n = v["value"]["inputs"].as_u64().ok_or("invalid features")? as usize;
    let w = v["value"]["width"].as_u64().ok_or("invalid width")? as usize;
    let model = match w {
        1 => weights.screen.as_deref().ok_or("missing screener")?,
        174 => weights.model.as_deref().ok_or("missing replay model")?,
        _ => return Err("invalid width".into()),
    };
    if n == 0 || !n.is_multiple_of(3792) || n > bits.len() || bits.len() - n != n / 3792 * w {
        return Err("invalid tensor".into());
    }
    let input: Vec<_> = bits[..n].iter().map(|b| f32::from_bits(*b)).collect();
    let engine: kit::Infer = match v["value"]["engine"].as_str() {
        Some("rten.v5.direct") => kit::infer,
        Some("rten.v5.tiled") => kit::tiled,
        _ => return Err("unbound NN engine".into()),
    };
    if v["value"]["model"] != if w == 1 { "screener" } else { "ft8nn" } {
        return Err("wrong NN resource".into());
    }
    let output = engine(model, opts, &input, w)?;
    Ok(
        json!({"identical":output.iter().map(|v|v.to_bits()).eq(bits[n..].iter().copied()),"rows":n/3792,"width":w}),
    )
}
fn delivery(v: &Value) -> Result<Value, String> {
    use crate::{decode::hybrid::delivery::same_hybrid_delivery, StreamDecodedMessage};
    let mut first = Vec::<StreamDecodedMessage>::new();
    let mut indices = vec![];
    for (idx, m) in v["messages"]
        .as_array()
        .ok_or("missing messages")?
        .iter()
        .enumerate()
    {
        let candidate = serde_json::from_value(m.clone()).map_err(|e| e.to_string())?;
        if !first.iter().any(|s| same_hybrid_delivery(s, &candidate)) {
            first.push(candidate);
            indices.push(idx)
        }
    }
    Ok(json!(indices))
}

// B25. A fork only opens the parent inputs, state, and sealed numeric cache.
// The baseline deliveries and labels are never provided to a kernel.
fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("{} {e}", path.display()))
}
pub(crate) fn slot_count(root: &Path) -> Result<usize, String> {
    manifest(root)?["slots"]
        .as_array()
        .map(Vec::len)
        .ok_or_else(|| "missing slot list".into())
}
fn manifest(root: &Path) -> Result<Value, String> {
    let bytes = read(&root.join("manifest.json"))?;
    if read(&root.join("SEALED"))?.trim_ascii() != digest(&bytes).as_bytes() {
        return Err("tape manifest changed".into());
    }
    let m: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if m["schema"] != "ft8-b27/1" {
        return Err("legacy snapshot lacks whole slot state".into());
    }
    Ok(m)
}
pub(crate) fn check_parent(root: &Path, model: &Path, stream: &Path) -> Result<(), String> {
    let m = manifest(root)?;
    if m["bindings"] != crate::foundation::choices() {
        return Err("incompatible component bindings".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    for (file, pin) in [
        (exe.clone(), &m["exe"]),
        (root.join("plan.json"), &m["config"]),
        (exe.with_file_name("ALLCALL7.TXT"), &m["pins"]["db"]),
        (model.to_owned(), &m["pins"]["v5"]),
        (model.with_file_name("screener.onnx"), &m["pins"]["screen"]),
        (stream.to_owned(), &m["pins"]["stream"]),
    ] {
        if pin != &digest(&read(&file)?) {
            return Err(format!("incompatible fork input {}", file.display()));
        }
    }
    Ok(())
}
pub(crate) fn file(root: &Path, slot: usize, name: &str) -> Result<Vec<u8>, String> {
    let dir = root.join(format!("{slot:02}"));
    let bytes = read(&dir.join("index.json"))?;
    if manifest(root)?["slots"][slot] != digest(&bytes) {
        return Err("unsealed or missing slot".into());
    }
    let index: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let data = read(&dir.join(name))?;
    if index["slot"] != slot || index["files"][name]["sha256"] != digest(&data) {
        return Err(format!("corrupt {name} in slot {slot}"));
    }
    Ok(data)
}
pub(crate) fn state(root: &Path, slot: usize) -> Result<Value, String> {
    let checkpoint: Value =
        serde_json::from_slice(&file(root, slot, "checkpoint.json")?).map_err(|e| e.to_string())?;
    let cfg = crate::plan::Plan::load(root.join("plan.json").to_str().ok_or("invalid path")?)?;
    if checkpoint["body"]["plan"] != json!(cfg) {
        return Err("checkpoint not bound to parent plan".into());
    }
    Ok(checkpoint)
}

#[test]
fn b25_immutable_block_reuse_preserves_each_attempt() {
    let mut t = Tape::default();
    for i in 0..2 {
        t.push("attempt", json!(i), Some(("f32le", vec![0; 696])));
    }
    assert_eq!((t.seq, t.samples.len(), t.saved), (2, 696, 696));
}

/// Separate CLI process running a single subscriber. Its event channel ends
/// here. Numerical values sent back to the workbench never update histories.
pub(crate) fn isolated(f: impl FnOnce() -> Result<Value, String>) -> Result<Value, String> {
    {
        let mut slot = SLOT.lock().unwrap();
        if slot.is_some() {
            return Err("nested recorder".into());
        }
        *slot = Some(Tape::default());
        ACTIVE.store(true, Ordering::Release);
    }
    let status = f();
    ACTIVE.store(false, Ordering::Release);
    let trace = SLOT.lock().unwrap().take().unwrap();
    let stages = trace
        .records
        .split(|&b| b == b'\n')
        .filter(|x| !x.is_empty())
        .map(|x| serde_json::from_slice::<Value>(x).map_err(|e| e.to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    let rows = stages
        .into_iter()
        .filter(|r| r["stage"].as_str().unwrap().starts_with("route_"))
        .map(|mut row| {
            let data = &row["block"];
            if let (Some(start), Some(n)) = (data["offset"].as_u64(), data["bytes"].as_u64()) {
                row["bits"] = json!(trace.samples[start as usize..(start + n) as usize]
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .map(|c| u64::from_le_bytes(*c))
                    .collect::<Vec<_>>());
            }
            row
        })
        .collect::<Vec<_>>();
    Ok(json!({"status":status?,"stages":rows}))
}

/// Public boundaries are always recorded. Selecting a port keeps its block dependencies.
pub(crate) fn diagnostic(_port: &str) -> bool {
    enabled()
}
pub(crate) fn component(input: Vec<u8>, meta: Value) {
    push("component", meta, Some(("wire", input)))
}
