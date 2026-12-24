//! B26. Data-only algorithms. The owner of the session is never a kernel argument.
//! Registry entries also generate the isolated runner. There is no replay switch.
mod binding;
mod block;
#[cfg(test)]
pub(crate) use binding::check;
pub(crate) use binding::{enter, failed, invalid, namespace, scoped_routes};
mod radio;
pub(crate) mod wire;
pub(crate) use block::Block;
pub(crate) fn begin() {
    block::clear();
}
pub(crate) use radio::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{any::Any, collections::BTreeMap, sync::OnceLock};
use wire::Wire;

type Id = &'static str;
#[cfg(any(test, feature = "receiver-lab"))]
type Run = Box<dyn Fn(&[u8]) -> Result<Vec<u8>, String> + Send + Sync>;
struct Entry {
    implementation: Box<dyn Any + Send + Sync>,
    #[cfg(any(test, feature = "receiver-lab"))]
    runner: Run,
    signature: Id,
}
#[derive(Default)]
pub(crate) struct Registry {
    entries: BTreeMap<Id, BTreeMap<Id, Entry>>,
    defaults: BTreeMap<Id, Id>,
    spaces: BTreeMap<String, usize>,
    choices: BTreeMap<String, String>,
}
pub(crate) struct Port<I, O>(Id, std::marker::PhantomData<fn(&I) -> O>);
impl<I: Wire + 'static, O: Wire + 'static> Port<I, O> {
    pub(crate) const fn new(id: Id) -> Self {
        Self(id, std::marker::PhantomData)
    }
    pub(crate) fn run(&self, input: I) -> O {
        self.call(input, None).0
    }
    // Opt in only for immutable, cloneable large data. Resolution, including
    // a scoped provider override, happens before the cache lookup.
    pub(crate) fn run_shared(&self, input: I, limit: usize) -> O
    where
        O: Clone + Send + Sync,
    {
        if self.0 == "down.reference" && crate::live::stage() >= 1 {
            // Search already memoizes the exact bin within an immutable spectrum.
            return self.run(input);
        }
        if crate::live::level() < 4 {
            return self.run(input);
        }
        let (name, e) = registry().resolve(self.0, None).expect("unbound port");
        let f = *e
            .implementation
            .downcast_ref::<fn(&I) -> O>()
            .expect("invalid contract");
        crate::live::shared(self.0, name, &input.bytes(), limit, || f(&input))
    }
    pub(crate) fn run_arc(&self, input: I, limit: usize) -> std::sync::Arc<O>
    where
        O: Clone + Send + Sync,
    {
        if crate::live::stage() == 0 {
            return std::sync::Arc::new(self.run_shared(input, limit));
        }
        let (name, e) = registry().resolve(self.0, None).expect("unbound port");
        let f = *e
            .implementation
            .downcast_ref::<fn(&I) -> O>()
            .expect("invalid contract");
        crate::live::shared_arc(self.0, name, &input.bytes(), limit, || f(&input))
    }
    pub(crate) fn call(&self, input: I, preferred: Option<Id>) -> (O, bool) {
        self.invoke(registry(), input, preferred)
    }
    fn invoke(&self, r: &Registry, input: I, preferred: Option<Id>) -> (O, bool) {
        self.try_invoke(r, &input, preferred)
            .expect("invalid numerical output")
    }
    pub(crate) fn selected(&self, preferred: Id) -> Id {
        registry()
            .resolve(self.0, Some(preferred))
            .expect("unbound port")
            .0
    }
    #[cfg(any(test, feature = "receiver-lab"))]
    pub(crate) fn frozen(&self, name: &str, input: I) -> Result<O, String> {
        let e = registry().entries[self.0]
            .get(name)
            .ok_or_else(|| format!("unknown frozen provider {name}"))?;
        O::decode(&(e.runner)(&input.bytes())?)
            .ok_or_else(|| format!("invalid frozen output {name}"))
    }
    pub(crate) fn checked(&self, input: I, preferred: Option<Id>) -> Result<(O, bool), String> {
        self.try_invoke(registry(), &input, preferred)
    }
    pub(crate) fn run_ref(&self, input: &I) -> O {
        self.try_invoke(registry(), input, None)
            .expect("invalid numerical output")
            .0
    }
    fn try_invoke(
        &self,
        r: &Registry,
        input: &I,
        preferred: Option<Id>,
    ) -> Result<(O, bool), String> {
        let (name, e) = r.resolve(self.0, preferred)?;
        let f = *e
            .implementation
            .downcast_ref::<fn(&I) -> O>()
            .expect("invalid contract");
        if crate::live::direct(self.0) {
            return Ok((f(input), false));
        }
        let bytes = input.bytes();
        let (out, hit) =
            crate::reuse::compute(name, &[self.0.as_bytes(), &bytes], || f(input).bytes());
        #[cfg(any(test, feature = "receiver-lab"))]
        if crate::capture::diagnostic(self.0) {
            let calculation = crate::reuse::identity(name, &[self.0.as_bytes(), &bytes]);
            let request = binding::REQUEST.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            #[cfg(any(test, feature = "receiver-lab"))]
            crate::capture::component(
                bytes,
                json!({"port":self.0,"provider":name,"preferred":preferred,"node":binding::node(),"request":request,"calculation":calculation,"contract":binding::exit(self.0),"visibility":binding::visibility(self.0),"hit":hit,"out":digest(&out)}),
            );
        }
        O::decode(&out)
            .map(|v| (v, hit))
            .ok_or_else(|| format!("invalid {} output from {name}", self.0))
    }
}
fn digest(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
impl Registry {
    pub(crate) fn add<I: Wire + 'static, O: Wire + 'static>(
        &mut self,
        p: &Port<I, O>,
        name: Id,
        f: fn(&I) -> O,
    ) {
        assert!(
            self.defaults.insert(p.0, name).is_none(),
            "multiple defaults for {}",
            p.0
        );
        self.variant(p, name, f)
    }
    pub(crate) fn variant<I: Wire + 'static, O: Wire + 'static>(
        &mut self,
        p: &Port<I, O>,
        name: Id,
        f: fn(&I) -> O,
    ) {
        let signature = std::any::type_name::<fn(&I) -> O>();
        let table = self.entries.entry(p.0).or_default();
        assert!(
            table.values().all(|e| e.implementation.is::<fn(&I) -> O>()),
            "duplicate contract {}",
            p.0
        );
        let e = Entry {
            signature,
            implementation: Box::new(f),
            #[cfg(any(test, feature = "receiver-lab"))]
            runner: Box::new(move |b| {
                let input = I::decode(b).ok_or_else(|| format!("invalid input {name}"))?;
                Ok(f(&input).bytes())
            }),
        };
        assert!(table.insert(name, e).is_none(), "duplicate provider {name}");
    }
    // Extension point for a new module. No route or replay dispatch changes.
    pub(crate) fn provide<I: Wire + 'static, O: Wire + 'static>(
        &mut self,
        id: Id,
        name: Id,
        f: fn(&I) -> O,
    ) -> Result<(), String> {
        let table = self
            .entries
            .get(id)
            .ok_or_else(|| format!("unknown port {id}"))?;
        if table.contains_key(name) || !table.values().all(|e| e.implementation.is::<fn(&I) -> O>())
        {
            return Err(format!("duplicate or incompatible provider {id} {name}"));
        }
        self.variant(&Port::new(id), name, f);
        Ok(())
    }
    fn resolve(&self, id: &str, preferred: Option<&str>) -> Result<(Id, &Entry), String> {
        let name = self
            .scoped(id)
            .or_else(|| self.choices.get(id).map(String::as_str))
            .or(preferred)
            .or_else(|| self.defaults.get(id).copied())
            .ok_or_else(|| format!("unknown port {id}"))?;
        self.entries
            .get(id)
            .and_then(|t| t.get_key_value(name))
            .map(|(k, v)| (*k, v))
            .ok_or_else(|| format!("incompatible binding {id} -> {name}"))
    }
    fn configure(&mut self, m: BTreeMap<String, String>) -> Result<(), String> {
        let mut grouped = BTreeMap::<String, Vec<(String, String)>>::new();
        for (key, v) in &m {
            let p = if let Some((owner, p)) = key.rsplit_once('/') {
                if !binding::legal(owner, p) || m.contains_key(p) {
                    return Err(format!("illegal or conflicting binding {key}"));
                }
                grouped
                    .entry(owner.into())
                    .or_default()
                    .push((p.into(), v.clone()));
                p
            } else {
                key.as_str()
            };
            if p.starts_with("accept.") {
                return Err(format!("{key}: mandatory check cannot be overridden"));
            }
            if !self
                .entries
                .get(p)
                .is_some_and(|t| t.contains_key(v.as_str()))
            {
                return Err(format!("incompatible binding {p} -> {v}"));
            }
        }
        let mut groups = BTreeMap::new();
        self.spaces = grouped
            .into_iter()
            .map(|(owner, v)| {
                let next = groups.len() + 1;
                (owner, *groups.entry(v).or_insert(next))
            })
            .collect();
        self.choices = m;
        Ok(())
    }
    fn describe(&self) -> Value {
        self.entries.iter().map(|(id,t)|{let (provider,e)=self.resolve(id,None).unwrap();
 (id.to_string(),json!({"scope":binding::visibility(id),"exit":binding::exit(id),"selected":provider,"variants":t.keys().collect::<Vec<_>>(),"type":e.signature}))}).collect::<serde_json::Map<_,_>>().into()
    }
}
fn assemble() -> Registry {
    let mut r = Registry::default();
    radio::register(&mut r);
    crate::flow::register(&mut r);
    use crate::decode::{
        experiment::{neural, receiver::route_b},
        lib_wsjtx_plus as wp,
    };
    wp::ft8_decode::b24::register(&mut r);
    wp::session::stages::register(&mut r);
    route_b::register(&mut r);
    neural::gate::register(&mut r);
    neural::reference::register(&mut r);
    crate::native::fec::register(&mut r);
    crate::native::Jtdx::register(&mut r);
    assert!(
        r.entries.keys().all(|p| r.defaults.contains_key(p)),
        "missing contract default"
    );
    extensions::register(&mut r);
    r
}
mod extensions;
pub(crate) fn choices() -> Value {
    json!(registry().choices)
}
static REGISTRY: OnceLock<Registry> = OnceLock::new();
fn registry() -> &'static Registry {
    REGISTRY.get_or_init(assemble)
}
#[cfg(any(test, feature = "receiver-lab"))]
fn verify(root: &Path, slot: Option<&String>, only: Option<&String>) -> Result<(), String> {
    let mut counts = BTreeMap::<String, usize>::new();
    let mut changed = BTreeMap::<String, usize>::new();
    let slots = match slot {
        Some(s) if s != "all" => {
            let n = s.parse::<usize>().map_err(|e| e.to_string())?;
            n..n + 1
        }
        _ => 0..crate::capture::slot_count(root)?,
    };
    for s in slots {
        begin();
        let records = crate::capture::file(root, s, "stages.jsonl")?;
        let samples = crate::capture::file(root, s, "samples.bin")?;
        for line in records
            .split(|&c| c == 10)
            .filter(|l| l.windows(11).any(|w| w == b"\"component\""))
        {
            let row: Value = serde_json::from_slice(line).map_err(|e| e.to_string())?;
            if row["stage"] != "component" {
                continue;
            }
            let v = &row["value"];
            let p = v["port"].as_str().unwrap_or("");
            if !p.is_empty() && only.is_some_and(|k| k != p) {
                continue;
            }
            let b = &row["block"];
            let offset = b["offset"].as_u64().ok_or("offset")? as usize;
            let size = b["bytes"].as_u64().ok_or("size")? as usize;
            let data = samples
                .get(offset..offset.checked_add(size).ok_or("overflow")?)
                .ok_or("truncated")?;
            if b["kind"] != "wire" || b["sha256"] != digest(data) {
                return Err("bad input".into());
            }
            if v["block"] == true {
                block::restore(data);
                continue;
            }
            let _context = enter(v["node"].as_str().ok_or("missing component owner")?.into());
            let orig = v["provider"].as_str().ok_or("missing provider")?;
            if v["calculation"] != crate::reuse::identity(orig, &[p.as_bytes(), data]) {
                return Err("stale calculation identity".into());
            }
            let (name, e) = registry().resolve(p, Some(orig))?;
            if registry().scoped(p).is_none()
                && !registry().choices.contains_key(p)
                && v["provider"] != name
            {
                return Err("absent or stale implementation".into());
            }
            let out = (e.runner)(data)?;
            *counts.entry(p.into()).or_default() += 1;
            if digest(&out) != v["out"] {
                if name == v["provider"] {
                    return Err(format!("different result {s} {p} {} {name}", row["seq"]));
                }
                *changed.entry(p.into()).or_default() += 1;
            }
        }
    }
    if counts.is_empty() {
        return Err("no component inputs".into());
    }
    println!("{}", json!({"recomputed":counts,"changed":changed}));
    Ok(())
}
#[cfg(any(test, feature = "receiver-lab"))]
pub(crate) use binding::node;

#[cfg(any(test, feature = "receiver-lab"))]
use std::path::Path;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn b26_independent_registration() {
        let mut r = assemble();
        let p = Port::<Vec<f32>, f32>::new("fixture");
        r.add(&p, "sum", |x| x.iter().sum());
        r.variant(&p, "peak", |x| x.iter().copied().fold(f32::MIN, f32::max));
        assert!(r
            .configure([("fixture".into(), "absent".into())].into())
            .is_err());
        r.configure([("fixture".into(), "peak".into())].into())
            .unwrap();
        let f = &r.resolve("fixture", None).unwrap().1.runner;
        assert_eq!(f(&vec![1f32, 2.].bytes()).unwrap(), 2f32.bytes());
        assert!(f(&[1]).is_err());
    }
}
