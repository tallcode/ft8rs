//! B27. Lane ownership selects implementations, never numerical identity.
//! Stateful session steps are intentionally absent from this registry.
use super::*;
use std::{
    cell::RefCell,
    sync::atomic::{AtomicUsize, Ordering},
};
thread_local! {static NODE:RefCell<String>=RefCell::new("shared".into());}
pub(crate) struct Guard(String);
impl Drop for Guard {
    fn drop(&mut self) {
        NODE.with(|n| n.replace(std::mem::take(&mut self.0)));
    }
}
pub(crate) fn enter(node: String) -> Guard {
    Guard(NODE.with(|n| n.replace(node)))
}
pub(crate) fn node() -> String {
    NODE.with(|n| n.borrow().clone())
}
pub(crate) fn namespace() -> usize {
    let r = registry();
    if r.spaces.is_empty() {
        return 0;
    }
    NODE.with(|n| r.spaces.get(n.borrow().as_str()).copied().unwrap_or(0))
}
pub(crate) fn scoped_routes() -> bool {
    registry().spaces.keys().any(|k| k.starts_with("route."))
}
static INVALID: AtomicUsize = AtomicUsize::new(0);
pub(super) static REQUEST: AtomicUsize = AtomicUsize::new(0);
pub(crate) fn invalid(p: &str, reason: &str) {
    INVALID.fetch_add(1, Ordering::Relaxed);
    eprintln!("component_error {} {p} {reason}", node());
    #[cfg(any(test, feature = "receiver-lab"))]
    crate::capture::record(
        "component_error",
        json!({"node":node(),"port":p,"reason":reason}),
    );
}
pub(crate) fn failed() -> bool {
    INVALID.load(Ordering::Relaxed) > 0
}
pub(crate) fn check() -> Result<(), String> {
    let n = INVALID.swap(0, Ordering::Relaxed);
    if n == 0 {
        Ok(())
    } else {
        Err(format!("{n} invalid component calls, slot excluded"))
    }
}
pub(super) fn visibility(p: &str) -> &'static str {
    match p {
        "audio.clean" | "audio.agc" | "spectrum.graph" | "search.graph" | "search.clean"
        | "fec.bp" | "fec.osd" | "fec.channel" | "fec.nn.osd" | "fec.wsjt.osd" => "exchange",
        _ if p.starts_with("accept.") => "mandatory",
        _ => "local",
    }
}
pub(super) fn exit(p: &str) -> &'static str {
    match p.split('.').next().unwrap() {
        "audio" => "AudioView",
        "spectrum" if p == "spectrum.graph" => "SpectrumView",
        "spectrum" | "search" => "PeakObservation",
        "align" => "RefinedPeak",
        "down" => "IQFrame",
        "soft" | "prior" => "SoftFrame",
        "fec" => "FecResult",
        _ => "VerifiedHit",
    }
}
pub(super) fn legal(owner: &str, p: &str) -> bool {
    match owner {
        "gate" | "reference" => matches!(p, "fec.nn.bp" | "fec.nn.osd"),
        "agc" | "jtdx" => matches!(
            p,
            "fec.bp" | "fec.osd" | "down.jtdx" | "search.jtdx" | "soft.jtdx" | "align.jtdx"
        ),
        "plus" => matches!(p, "fec.channel" | "down.plus" | "search.plus" | "soft.plus"),
        s if s
            .strip_prefix("route.")
            .and_then(|v| v.parse::<usize>().ok())
            .is_some() =>
        {
            matches!(
                p,
                "fec.bp"
                    | "fec.osd"
                    | "fec.channel"
                    | "fec.nn.bp"
                    | "fec.nn.osd"
                    | "down.plus"
                    | "down.jtdx"
                    | "down.graph"
                    | "soft.plus"
                    | "soft.jtdx"
                    | "soft.graph"
                    | "soft.graph.maxlog"
            )
        }
        _ => false,
    }
}
impl Registry {
    pub(super) fn scoped<'a>(&'a self, p: &str) -> Option<&'a str> {
        if self.spaces.is_empty() {
            return None;
        }
        NODE.with(|n| {
            self.choices
                .get(&format!("{}/{p}", n.borrow()))
                .map(String::as_str)
        })
    }
    pub(super) fn compile(&self, t: &Value) -> Result<Value, String> {
        let mut nodes = serde_json::Map::new();
        let mut bind = |owner: &str,
                        p: &str,
                        preferred: Option<&str>,
                        source: &str,
                        target: &str|
         -> Result<(), String> {
            let _context = enter(owner.to_owned());
            let (actual, _) = self.resolve(p, preferred)?;
            nodes.insert(format!("{owner}/{p}"),json!({"port":p,"preferred":preferred.unwrap_or(self.defaults[p]),"implementation":actual,
 "input":source,"consumer":target,"contract":exit(p),"scope":visibility(p),"replay":"immutable"}));
            Ok(())
        };
        for native in t["native_programs"].as_array().into_iter().flatten() {
            let name = native["owner"].as_str().ok_or("native owner")?;
            let plus = name == "plus";
            let backend = native["fec"].as_str();
            for p in if plus {
                &["search.plus", "down.plus", "soft.plus", "fec.channel"][..]
            } else {
                &[
                    "search.jtdx",
                    "align.jtdx",
                    "down.jtdx",
                    "soft.jtdx",
                    "fec.bp",
                    "fec.osd",
                ][..]
            } {
                let pref = match (*p, backend) {
                    ("fec.bp", Some("plus_bp")) => Some("plus.bp.f32.v1"),
                    ("fec.channel", Some("jtdx")) => Some("jtdx.channel.f64_to_f32.v1"),
                    _ => None,
                };
                let (src, dst) = match p.split('.').next().unwrap() {
                    "search" => ("private spectrum", "ordered candidates"),
                    "align" => ("candidate", "mixer"),
                    "down" => ("lane audio", "native reader"),
                    "soft" => ("native IQ", "ordered AP"),
                    _ => ("masked LLR", "native checks"),
                };
                bind(name, p, pref, src, dst)?;
            }
        }
        let stack = &t["plan"]["runtime"]["stack"];
        if t["plan"]["neural"] == "v5" {
            for owner in ["gate", "reference"] {
                let lanes = stack["lanes"].as_str().unwrap_or("both");
                if lanes != "both" && lanes != owner {
                    continue;
                }
                for op in ["bp", "osd"] {
                    let omit = format!("{owner}.{op}");
                    if !stack["disabled"]
                        .as_array()
                        .is_some_and(|v| v.iter().any(|x| x == &omit))
                    {
                        bind(
                            owner,
                            &format!("fec.nn.{op}"),
                            None,
                            "v5 LLR + private priors",
                            "local verification",
                        )?;
                    }
                }
            }
        }
        for (i, v) in t["plan"]["runtime"]["routes"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let owner = format!("route.{i}");
            let mapper = v["soft"].as_str().ok_or("missing soft")?;
            let front = v["down"].as_str().unwrap_or(mapper);
            for (stage, family) in [("down", front), ("soft", mapper)] {
                let alg = if family == "own" { "graph" } else { family };
                let port = format!(
                    "{stage}.{alg}{}",
                    if stage == "soft" && v["metric"] == "MaxLog" {
                        ".maxlog"
                    } else {
                        ""
                    }
                );
                let (src, dst) = if stage == "soft" {
                    ("IQFrame", "blind FEC")
                } else {
                    ("RefinedPeak", "IQFrame")
                };
                bind(&owner, &port, None, src, dst)?;
            }
            for k in v["fec"].as_array().into_iter().flatten() {
                let ports: &[&str] = match k.as_str() {
                    Some("plus") => &["fec.channel"],
                    Some("jtdx") => &["fec.bp", "fec.osd"],
                    Some("bp") => &["fec.nn.bp"],
                    Some("osd") => &["fec.nn.osd"],
                    _ => &[],
                };
                for p in ports {
                    bind(&owner, p, None, "SoftFrame", "protocol + raw waveform")?;
                }
            }
        }
        let mut paths = serde_json::Map::new();
        for (i, route) in t["plan"]["runtime"]["routes"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let metric = route["metric"]
                .as_str()
                .unwrap_or(match route["soft"].as_str() {
                    Some("own") => "Amp",
                    Some("plus") => "PlusA",
                    Some("jtdx") => "CsA",
                    _ => "v5",
                });
            paths.insert(format!("route.{i}"),json!({"source":route["source"],"target":route["target"].as_str().unwrap_or("raw"),
           "subscribes_to_misses":route["on_miss_of"],"align":route["align"],"down":route.get("down").unwrap_or(&route["soft"]),
           "reader":route["soft"],"metric":metric,"ordered_fec":route["fec"],"commit_history":false,
           "publish":route["publish"],"local_sic":route["residual"],"checks":["protocol","raw_waveform"]}));
        }
        for key in self.choices.keys().filter(|k| k.contains('/')) {
            if !nodes.contains_key(key) {
                return Err(format!("{key}: disabled owner or incompatible input"));
            }
        }
        Ok(
            json!({"nodes":nodes,"public_routes":paths,"native":t["native_programs"],"graph":t["bound_fec"],"nn":stack,"overrides":self.choices,"contracts":catalogue()}),
        )
    }
}
pub(crate) fn compile(t: &Value) -> Result<Value, String> {
    registry().compile(t)
}
pub(crate) fn catalogue() -> Value {
    json!({"version":"ft8-b27/1","AudioView":"normalized 12 kHz real f32, valid interval",
 "SpectrumView":"raw f64 FFT 180000, unshifted, 1/15 Hz, compatible readers only",
 "PeakObservation":"ordered detector, scan, view, rank, candidate id",
 "RefinedPeak":"physical Hz, origin Hz, dt seconds, local score",
 "IQFrame":"200 Hz complex, center, valid samples, native or calibrated gain",
 "SoftFrame":"blind LLR174 f32 positive one, explicit family and metric",
 "FecResult":"174 bits, signed hard errors, optional native distance",
 "VerifiedHit":"raw support, verdict, optional message, no history rights",
 "metrics":{"own":["Amp","Block","Phase","MaxLog"],"plus":["PlusA","PlusB","PlusC","PlusD","PlusE"],"jtdx":["CsA","CsB","CsC","CsD","CsrA","CsrB","CsrC","CsrD"],"gate":"calibrated v5","reference":"calibrated v5"}})
}

#[cfg(test)]
mod tests {
    use super::*;
    fn config(k: &str, s: &str) -> BTreeMap<String, String> {
        [(k.into(), s.into())].into()
    }
    #[test]
    fn b27_isolate_agc_bp_and_freeze_actual_implementation() {
        let mut r = assemble();
        let alt = "plus.bp.f32.v1";
        r.configure(config("agc/fec.bp", alt)).unwrap();
        let graph = json!({"native_programs":[{"owner":"agc"},{"owner":"jtdx"}]});
        let v = r.compile(&graph).unwrap();
        assert_eq!(v["nodes"]["agc/fec.bp"]["implementation"], alt);
        assert_eq!(
            v["nodes"]["jtdx/fec.bp"]["implementation"],
            "jtdx.bp.f32.v1"
        );
        assert!(r.compile(&json!({})).is_err());
        let _a = enter("agc".into());
        assert_eq!(r.resolve("fec.bp", None).unwrap().0, alt);
        let input = ([1f32; 174], [0i8; 174], 30usize);
        let p = Port::<_, Option<crate::native::fec::FecResult>>::new("fec.bp");
        let _slot = crate::reuse::lock_test_slot();
        crate::reuse::begin(None).unwrap();
        let (v, hit) = p.invoke(&r, input, None);
        assert!(!hit);
        assert!(p.invoke(&r, input, None).1);
        assert_eq!(v.bytes(), p.frozen(alt, input).unwrap().bytes());
        {
            let _j = enter("jtdx".into());
            assert!(!p.invoke(&r, input, None).1);
        }
        assert!(p.invoke(&r, input, None).1);
        crate::reuse::finish();
    }
    #[test]
    fn b27_reject_ambiguous_stale_or_weaker_binding() {
        let mut r = assemble();
        for (k, s) in [
            ("accept.plus.hard", "plus.hard.v1"),
            ("plus/fec.bp", "plus.bp.f32.v1"),
            ("agc/fec.bp", "missing"),
        ] {
            assert!(r.configure(config(k, s)).is_err())
        }
        let mut conflict = config("agc/fec.bp", "plus.bp.f32.v1");
        conflict.insert("fec.bp".into(), "jtdx.bp.f32.v1".into());
        assert!(r.configure(conflict).is_err());
        r.configure(config("route.0/fec.bp", "plus.bp.f32.v1"))
            .unwrap();
        let node = json!({"plan":{"runtime":{"routes":[{"soft":"plus","fec":["plus"]}]}}});
        assert!(r.compile(&node).is_err());
    }
    #[test]
    fn b27_no_fake_native_dependency() {
        let t = crate::plan::Plan::parse(include_str!("../configs/standalone.json"))
            .unwrap()
            .topology();
        assert_eq!(t["native_programs"], json!([]));
        let r = assemble();
        r.compile(&t).unwrap();
        for id in ["search.jtdx", "down.jtdx", "soft.jtdx", "fec.bp"] {
            assert!(r.resolve(id, None).is_ok())
        }
    }
}
