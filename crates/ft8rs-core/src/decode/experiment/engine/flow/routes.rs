//! B25. Adapted from B15/B23 flow::routes. Consume immutable batches as they
//! are sealed. A route waits only for its own source, model and explicit retry
//! parent. A missing batch cannot be treated as an empty successful scan.
//! The only messages that can leave a route have passed the raw-PCM verifier.
//! A route cannot write to native history, the source catalog, or another route.
use super::schedule::{outcome, position, Position, Tasks};
use super::*;
use crate::{
    decode::experiment::receiver::route_b::graph::Frame as GraphFrame,
    learning::{ldpc::Omit, Frame, Order},
    plan::Plan,
    pool::{Detector, Directory},
    Event,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::{mpsc::Sender, Arc, Condvar, Mutex, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Origin {
    NativePlus,
    NativeJtdx,
    NativeAgc,
    Own,
    Plus,
    Jtdx,
    Agc,
    Exp,
    Gate,
    Reference,
    Ft8Ml,
    // Distinct from the raw Gate scan. These are first-pass aligned points
    // from gate::Capture. The selected target is independently remeasured.
    Single,
    Wide,
}
impl Origin {
    fn native(self) -> Option<(crate::plan::Task, &'static str)> {
        use crate::plan::Task;
        match self {
            Self::NativePlus => Some((Task::Plus, "plus")),
            Self::NativeJtdx => Some((Task::Jtdx, "jtdx")),
            Self::NativeAgc => Some((Task::Agc, "agc")),
            _ => None,
        }
    }
    fn port(self) -> Option<Kernel> {
        match self {
            Self::Gate | Self::Single | Self::Wide => Some(Kernel::Gate),
            Self::Reference => Some(Kernel::Reference),
            _ => None,
        }
    }
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::NativePlus => "native_plus",
            Self::NativeJtdx => "native_jtdx",
            Self::NativeAgc => "native_agc",
            Self::Own => "b",
            Self::Plus => "plus",
            Self::Jtdx => "jtdx",
            Self::Agc => "agc",
            Self::Exp => "exp",
            Self::Gate => "gate",
            Self::Reference => "reference",
            Self::Ft8Ml => "ft8_ml",
            Self::Single => "single",
            Self::Wide => "wide",
        }
    }
}
/// A detector view never chooses the samples used by a subscriber.
/// The requested target owns a stable task namespace even if AGC bypassed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(usize)]
pub(super) enum Target {
    #[default]
    Raw = 0,
    Agc = 1,
    Clean = 2,
}
impl Target {
    fn raw(&self) -> bool {
        *self == Self::Raw
    }
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Agc => "agc",
            Self::Clean => "clean",
        }
    }
    fn select<'a>(self, frame: &'a GraphFrame<'_>) -> (&'a [f32], Self) {
        match self {
            Self::Raw => (frame.pcm, self),
            Self::Clean => (frame.clean_pcm(), self),
            Self::Agc => {
                let (x, on) = frame.agc();
                if on && x != frame.pcm {
                    (x, self)
                } else {
                    (frame.pcm, Self::Raw)
                }
            }
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Loop {
    pub(super) cancel: Kernel,
    pub(super) scan: Kernel,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Route {
    pub(super) source: Origin,
    #[serde(default, skip_serializing_if = "Target::raw")]
    pub(super) target: Target,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) native_misses: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) scan: Option<u16>,
    /// Restrict this consumer to exact failed pass-zero observations of
    /// an earlier route. No previous word or residual is imported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) on_miss_of: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) omit: Option<Omit>,
    #[serde(default, skip_serializing_if = "Order::native")]
    pub(super) order: Order,
    pub(super) align: Kernel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) down: Option<Kernel>,
    pub(super) soft: Kernel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) metric: Option<crate::data::Map>,
    /// B25. Independently addressable envelope reader, same IQ ABI.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) frozen_mapper: bool,
    pub(super) fec: Sequence<Fec, 10>,
    pub(super) limit: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) residual: Option<Loop>,
    pub(super) publish: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Routes(pub(super) Sequence<Route, 25>);

/// Per-slot write-once ports. The model is borrowed from this session.
/// Only the optional consumer can wait. Producers never join the consumer.
#[derive(Default)]
pub(crate) struct Exchange {
    seeds: [OnceLock<Vec<Point>>; 5],
    weights: OnceLock<(Arc<rten::Model>, usize)>,
    lock: Mutex<()>,
    ready: Condvar,
    wake: OnceLock<crate::pool::Wake>,
    model_failed: OnceLock<()>,
}
impl Exchange {
    pub(crate) fn subscribe(&self, wake: crate::pool::Wake) {
        let _guard = self.lock.lock().unwrap();
        assert!(self.wake.set(wake).is_ok(), "duplicate exchange registry");
    }
    pub(crate) fn fail_model(&self) {
        let _guard = self.lock.lock().unwrap();
        let _ = self.model_failed.set(());
        if let Some(wake) = self.wake.get() {
            wake.signal();
        }
    }
    pub(crate) fn published(&self, k: Kernel) -> Option<&[Point]> {
        self.bank(k).get().map(Vec::as_slice)
    }

    fn bank(&self, k: Kernel) -> &OnceLock<Vec<Point>> {
        &self.seeds[match k {
            Kernel::Gate => 0,
            Kernel::Reference => 1,
            Kernel::Own => 2,
            Kernel::Plus => 3,
            Kernel::Jtdx => 4,
        }]
    }
    pub(crate) fn borrow(&self, k: Kernel, deadline: Instant) -> Result<&[Point], String> {
        self.wait(self.bank(k), deadline).map(Vec::as_slice)
    }
    pub fn install(&self, model: Arc<rten::Model>, workers: usize) {
        let _guard = self.lock.lock().unwrap();
        self.weights.get_or_init(|| (model, workers));
        self.ready.notify_all();
        if let Some(wake) = self.wake.get() {
            wake.signal();
        }
    }
    pub fn offer(&self, k: Kernel, points: impl Iterator<Item = Point>) {
        let snapshot = points.collect();
        let _guard = self.lock.lock().unwrap();
        self.bank(k).get_or_init(|| snapshot);
        self.ready.notify_all();
        if let Some(wake) = self.wake.get() {
            wake.signal();
        }
    }
    fn wait<'a, T>(&'a self, cell: &'a OnceLock<T>, deadline: Instant) -> Result<&'a T, String> {
        if let Some(v) = cell.get() {
            return Ok(v);
        }
        let lock = self.lock.lock().unwrap();
        let _guard = self
            .ready
            .wait_timeout_while(
                lock,
                deadline.saturating_duration_since(Instant::now()),
                |_| cell.get().is_none(),
            )
            .unwrap();
        cell.get()
            .ok_or_else(|| "slot observation unavailable before deadline".into())
    }
}
#[derive(Clone, Copy)]
pub(crate) struct PeakObservation {
    pub(crate) candidate: Option<usize>,
    pub(crate) index: usize,
    pub(crate) version: u8,
    pub(crate) seed: Point,
    pub(crate) detector: Detector,
    pub(crate) scan: u16,
}
pub(super) type Misses = std::collections::HashSet<(Option<usize>, u8, usize, Position)>;
pub(super) use PeakObservation as Observation;
impl PeakObservation {
    pub(super) fn restore(value: &Value) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Saved {
            candidate: Option<usize>,
            rank: usize,
            view: u8,
            seed_bits: Position,
            #[serde(default)]
            detector: Detector,
            #[serde(default)]
            scan: u16,
        }
        let row: Saved = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
        let [origin, f, dt, score] = row.seed_bits.map(f64::from_bits);
        if ![origin, f, dt, score].into_iter().all(f64::is_finite) {
            return Err("non-finite route seed".into());
        }
        Ok(Self {
            candidate: row.candidate,
            index: row.rank,
            version: row.view,
            seed: Point {
                origin,
                f,
                dt,
                score,
            },
            detector: row.detector,
            scan: row.scan,
        })
    }

    fn key(&self) -> (Option<usize>, u8, usize, Position) {
        (
            self.candidate,
            self.version,
            self.index,
            position(self.seed),
        )
    }
}
impl Route {
    fn observations(&self, directory: &Directory, input: Input<'_>) -> Vec<Observation> {
        let mut source: Vec<_> = directory
            .source(self.source.id())
            .filter(|n| n.scan == self.scan.unwrap_or_default() && n.point.valid(input))
            .filter(|n| !self.native_misses || directory.missed(n.source, n.scan, n.index))
            .map(|n| Observation {
                candidate: Some(n.id),
                index: n.index,
                version: n.view,
                seed: n.point,
                detector: n.detector,
                scan: n.scan,
            })
            .collect();
        source.sort_by_key(|o| o.index);
        source
    }
}

pub(super) struct Runner<'a> {
    pub(super) model: Option<&'a rten::Model>,
    pub(super) options: &'a rten::RunOptions,
    pub(super) raw: Input<'a>,
    pub(super) tx: &'a Sender<Event>,
    pub(super) start: Instant,
}
impl Runner<'_> {
    #[expect(
        clippy::too_many_arguments,
        reason = "keep borrowed inputs and mutable receiver state separate"
    )]
    pub(super) fn pass(
        &self,
        id: usize,
        pass: u8,
        route: &Route,
        pcm: &[f32],
        observations: &[public::PeakObservation],
        offset: usize,
        hits: &mut Vec<StreamDecodedMessage>,
        tasks: &mut Tasks,
        misses: &mut Misses,
    ) -> Result<Value, String> {
        let _node = crate::foundation::enter(format!("route.{id}"));
        let metric = public::metric(route.soft, route.metric)?;
        let start = Instant::now();
        let input = Input { pcm, ..self.raw };
        let capture = crate::capture::enabled();
        let scope = if pass == 0 {
            route.target.id().to_owned()
        } else {
            format!("residual:{id}")
        };
        let tag = |i: usize| json!({"route":id,"pass":pass,"row":offset+i,"scope":scope});
        let points: Vec<_> = observations.iter().map(|o| o.seed).collect();
        if capture {
            for (i, o) in observations.iter().enumerate() {
                let mut data = tag(i);
                data["source"] = if pass == 0 {
                    json!(route.source)
                } else {
                    json!(route.residual.unwrap().scan)
                };
                data["scan"] = json!(o.scan);
                data["detector"] = json!(o.detector);
                data["observation"] = if pass == 0 {
                    json!([route.source.id(), o.scan, o.index, o.version])
                } else {
                    json!(["residual", id, pass, o.index])
                };
                data["target"] = if pass == 0 {
                    json!(route.target)
                } else {
                    json!(["residual", id, pass])
                };
                data["candidate"] = json!(o.candidate);
                data["rank"] = json!(o.index);
                data["view"] = json!(o.version);
                data["seed_bits"] = json!(position(o.seed));
                data["on_miss_of"] = json!(route.on_miss_of);
                #[cfg(any(test, feature = "receiver-lab"))]
                crate::capture::record("route_candidate", data);
            }
        }
        let mut status = vec!["align_miss"; points.len()];
        let aligned = tasks.align(route.align, input, &points)?;
        if capture {
            for (i, row) in aligned.iter().enumerate() {
                let mut data = tag(i);
                data["align"] = json!(route.align);
                data["from_archive"] = json!(tasks.imported_task(0, row.task));
                data["peak_bits"] = json!(row.result.map(position));
                data["task"] = json!(row.task);
                data["reused"] = json!(row.reused);
                #[cfg(any(test, feature = "receiver-lab"))]
                crate::capture::record("route_align", data);
            }
        }
        let (ids, peaks): (Vec<_>, Vec<_>) = aligned
            .iter()
            .enumerate()
            .filter_map(|(i, row)| row.result.map(|p| (i, p)))
            .unzip();
        if tasks.stop == Some("align") {
            return Ok(json!({"stop":"align"}));
        }
        let ta = crate::ms(start);
        let front = route.down.unwrap_or(route.soft);
        let bands = tasks.down(front, route.soft, input, &peaks)?;
        #[cfg(any(test, feature = "receiver-lab"))]
        if capture {
            for (&i, row) in ids.iter().zip(&bands) {
                let mut data = tag(i);
                data["front"] = json!(front);
                data["align_task"] = json!(aligned[i].task);
                data["task"] = json!(row.task);
                data["reused"] = json!(row.reused);
                data["available"] = json!(row.result.is_some());
                let imported = tasks.imported_task(1, row.task);
                data["from_archive"] = json!(imported);
                if let Some(band) = row.result.as_ref().filter(|_| !row.reused || imported) {
                    #[cfg(any(test, feature = "receiver-lab"))]
                    band.capture(data, tasks.capture_gains(input));
                } else {
                    #[cfg(any(test, feature = "receiver-lab"))]
                    crate::capture::record("route_iq", data);
                }
            }
        }
        if tasks.stop == Some("iq") {
            return Ok(json!({"stop":"iq"}));
        }
        let td = crate::ms(start);
        let values = tasks.soft(
            route.frozen_mapper,
            metric,
            route.soft,
            input,
            &bands,
            self.model,
            self.options,
        )?;
        if capture {
            for (band_index, (&i, row)) in ids.iter().zip(&values).enumerate() {
                let mut data = tag(i);
                data["iq_task"] = json!(bands[band_index].task);
                data["soft"] = json!(route.soft);
                data["metric"] = json!(metric);
                data["contract"] = json!("blind-llr174-f32/1");
                data["frozen_mapper"] = json!(route.frozen_mapper);
                data["task"] = json!(row.task);
                data["reused"] = json!(row.reused);
                data["llr_bits"] = match row.result {
                    Some(llr) => {
                        debug_assert_eq!((llr.mapper, llr.metric), (route.soft, metric));
                        json!(llr.values.map(f32::to_bits).as_slice())
                    }
                    None => Value::Null,
                };
                #[cfg(any(test, feature = "receiver-lab"))]
                crate::capture::record("route_soft", data);
            }
        }
        if tasks.stop == Some("soft") {
            return Ok(json!({"stop":"soft"}));
        }
        let ts = crate::ms(start);
        let mut attempts = [0usize; 10];
        let mut words = vec![];
        let mut sources = vec![];
        let mut mapped = 0;
        let mut reused_fec = 0;
        for (i, item) in values.iter().enumerate() {
            let index = ids[i];
            if Instant::now() >= input.deadline {
                status[index] = "deadline";
                continue;
            }
            let Some(y) = &item.result else {
                status[index] = if bands[i].result.is_none() {
                    "down_miss"
                } else {
                    "soft_miss"
                };
                continue;
            };
            mapped += 1;
            status[index] = "fec_skipped";
            for (j, &decoder) in route.fec.items().iter().enumerate() {
                if route
                    .omit
                    .zip(decoder.external())
                    .is_some_and(|(omit, k)| omit.skips(k))
                {
                    continue;
                }
                attempts[j] += 1;
                let trial = tasks.fec(decoder, &y.values, route.omit)?;
                let resolved = trial.result.ok_or("unresolved trial")?;
                // A protocol veto has its own diagnostic but remains eligible
                // for the same retry subscribers as any other failed attempt.
                status[index] = "fec_miss";
                reused_fec += usize::from(trial.reused);
                if capture {
                    let mut data = outcome(decoder, resolved.candidate);
                    data["reason"] = json!(resolved.reason);
                    data["soft_task"] = json!(item.task);
                    data["scope"] = json!(scope);
                    data["route"] = json!(id);
                    data["pass"] = json!(pass);
                    data["row"] = json!(offset + index);
                    data["task"] = json!(trial.task);
                    data["reused"] = json!(trial.reused);
                    data["attempt"] = json!(j);
                    #[cfg(any(test, feature = "receiver-lab"))]
                    crate::capture::record("route_fec", data);
                }
                if let Some((bits, method)) = resolved.candidate {
                    sources.push((index, decoder, method));
                    words.push((peaks[i], bits));
                    break;
                }
            }
        }
        if tasks.stop == Some("fec") {
            return Ok(json!({"stop":"fec"}));
        }
        let tf = crate::ms(start);
        // Even residual proposals must explain the original recording.
        let verified = tasks.check(self.raw, &words)?;
        let reused_check = verified.iter().filter(|row| row.reused).count();
        let mut records = vec![];
        let mut delivered = 0;
        for ((checked, (i, decoder, method)), (peak, word)) in
            verified.into_iter().zip(sources).zip(words)
        {
            let seed = observations[i];
            let text = message(&word).unwrap().0;
            let mut state = "rejected";
            let mut admission = Value::Null;
            let diagnostics = checked
                .result
                .as_ref()
                .map(|v| (&v.reason, v.support))
                .map(|(r, s)| json!({"reason":r,"support":s}));
            if let Some(m) = checked.result.and_then(|v| v.message) {
                if capture {
                    admission = json!({"freq_bits":m.freq.to_bits(),"dt_bits":m.dt.to_bits(),
                        "sync_bits":m.sync.to_bits(),"snr_bits":m.snr.to_bits(),
                        "msg":m.msg,"tones":m.itone.as_slice()});
                }
                if hits.iter().any(|x| x.itone == m.itone) {
                    state = "duplicate";
                } else {
                    if route.publish {
                        self.tx
                            .send(Event {
                                m: m.clone(),
                                at: 0.,
                                via: format!("mix/{id}/{pass}/{decoder:?}"),
                                ci: seed.candidate.or(Some(offset + i)),
                                hi: Some(seed.index),
                                native_source: None,
                                duplicate: false,
                            })
                            .map_err(|_| "publication closed")?;
                        delivered += 1;
                    }
                    state = if route.publish {
                        "submitted"
                    } else {
                        "observed"
                    };
                    hits.push(m);
                }
            }
            status[i] = state;
            if capture {
                let mut data = tag(i);
                data["task"] = json!(checked.task);
                data["reused"] = json!(checked.reused);
                data["source_pcm"] = json!("raw");
                data["state"] = json!(state);
                data["verification"] = json!(diagnostics);
                data["admission"] = admission;
                data["word"] = json!(word.as_slice());
                #[cfg(any(test, feature = "receiver-lab"))]
                crate::capture::record("route_check", data);
            }
            records.push(json!({"candidate":seed.candidate,"rank":seed.index,"view":seed.version,"seed":seed.seed,"peak":peak,"fec":decoder,"method":method,"msg":text,"tones":crate::digits(&crate::decode::genft8::get_ft8_tones_from_codeword(&word)),"state":state,"at_ms":crate::ms(self.start)}));
        }
        let jobs: Vec<_> = observations
            .iter()
            .enumerate()
            .map(|(i, o)| {
                let state = status[i];
                if pass == 0
                    && matches!(
                        state,
                        "align_miss" | "down_miss" | "soft_miss" | "fec_miss" | "rejected"
                    )
                {
                    misses.insert(o.key());
                }
                if capture {
                    let mut terminal=tag(i);
                    terminal["state"]=json!(state);
                    terminal["retry_eligible"]=json!(pass==0 && misses.contains(&o.key()));
#[cfg(any(test, feature = "receiver-lab"))]
                    crate::capture::record("route_stop",terminal);
                }
                json!({"row":offset+i,"candidate":o.candidate,"rank":o.index,"view":o.version,"state":state})
            })
            .collect();
        Ok(
            json!({"pass":pass,"scope":scope,"requested":observations.len(),"aligned":peaks.len(),"mapped":mapped,"frozen_mapper":route.frozen_mapper,"mapper_calls":values.iter().filter(|r|!r.reused).count(),
             "down":bands.iter().filter(|b|b.result.is_some()).count(),
             "attempts":&attempts[..route.fec.items().len()],"submitted":delivered,"records":records,
             "jobs":jobs,"reused":{"align":aligned.iter().filter(|b|b.reused).count(),
                "down":bands.iter().filter(|b|b.reused).count(),"soft":values.iter().filter(|b|b.reused).count(),
                "fec":reused_fec,"check":reused_check},
             "align_ms":ta,"down_ms":td-ta,"map_ms":ts-td,"soft_ms":ts-ta,"fec_ms":tf-ts,"elapsed_ms":crate::ms(start)}),
        )
    }
}

impl Routes {
    pub(crate) fn subscriptions(
        &self,
    ) -> Vec<(&'static str, &'static str, crate::plan::Task, u16)> {
        let mut out = vec![];
        for r in self.0.items() {
            if let Some((t, owner)) = r.source.native() {
                let k = (r.source.id(), owner, t, r.scan.unwrap_or_default());
                if !out.contains(&k) {
                    out.push(k);
                }
            }
        }
        out
    }
    pub(crate) fn needs_misses(&self, source: &str, scan: u16) -> bool {
        self.0.items().iter().any(|r| {
            r.native_misses && r.source.id() == source && r.scan.unwrap_or_default() == scan
        })
    }
    pub(crate) fn publishes(&self) -> bool {
        self.0.items().iter().any(|r| r.publish)
    }
    pub(crate) fn needs_neural_source(&self) -> bool {
        self.0.items().iter().any(|r| r.source.port().is_some())
    }
    pub fn uses_ldpc(&self) -> bool {
        self.0.items().iter().any(|r| {
            r.fec.items().iter().any(|f| {
                f.external()
                    .is_some_and(|k| !r.omit.is_some_and(|mask| mask.skips(k)))
            })
        })
    }
    pub fn uses_xgb(&self) -> bool {
        self.0.items().iter().any(|r| !r.order.native())
    }
    pub fn needs_model(&self) -> bool {
        self.0.items().iter().any(|r| r.soft.neural())
    }
    pub fn validate(self, plan: &Plan) -> Result<(), String> {
        let r = plan.runtime;
        if !r.pool {
            return Err("live routes need the unified candidate pool".into());
        }
        for (id, route) in self.0.items().iter().enumerate() {
            public::metric(route.soft, route.metric)
                .map_err(|e| format!("route.{id}/soft: {e}"))?;
            if let Some(prior) = route.on_miss_of {
                if prior >= id
                    || self.0.items()[prior].source != route.source
                    || self.0.items()[prior].scan.unwrap_or_default()
                        != route.scan.unwrap_or_default()
                {
                    return Err("on_miss_of requires an earlier route with the same source".into());
                }
            }
            if !(1..=1024).contains(&route.limit) {
                return Err("invalid per-route work limit".into());
            }

            if let Some(omit) = route.omit {
                if !route
                    .fec
                    .items()
                    .iter()
                    .filter_map(|k| k.external())
                    .any(|a| a == crate::learning::ldpc::Algorithm::Stack || omit.skips(a))
                {
                    return Err("requested omission is not present in this FEC chain".into());
                }
            }
            if route.source != Origin::Ft8Ml && !route.order.native() {
                return Err("XGBoost requires the original 29-column ft8_ml observations".into());
            }
            if route.native_misses && route.source.native().is_none() {
                return Err("native_misses requires a native scan".into());
            }
            if route.scan.is_some() && route.source.native().is_none() {
                return Err("scan requires a native owner".into());
            }
            if let Some((t, _)) = route.source.native() {
                let b = plan.branches;
                if !match t {
                    crate::plan::Task::Plus => b.plus,
                    crate::plan::Task::Jtdx => b.jtdx,
                    crate::plan::Task::Agc => b.agc,
                    _ => false,
                } {
                    return Err("native producer absent".into());
                }
                continue;
            }
            if route.source == Origin::Ft8Ml {
                if route.limit > 64 {
                    return Err("ft8_ml supplies at most 64 original observations".into());
                }
                continue;
            }
            if let Some(k) = route.source.port() {
                let (available, program) = if k == Kernel::Gate {
                    (r.stack.has_gate(), r.stack.gate.flow)
                } else {
                    (r.stack.has_reference(), r.stack.reference.flow)
                };
                if plan.neural.is_none()
                    || !available
                    || (!matches!(route.source, Origin::Single | Origin::Wide)
                        && program.is_some_and(|s| !s.search.items().contains(&k)))
                {
                    return Err(format!("no local {k:?} search producer"));
                }
            } else if !plan.sync.iter().any(|s| s.id() == route.source.id()) {
                return Err(format!("no {:?} source in graph", route.source));
            }
        }
        Ok(())
    }

    // A retry needs its parent even when the latter cannot publish. Earlier
    // parent IDs are required by validate(). Keep catalog producers and
    // observation-only experiments. No waveform or SNR enters this decision.
    fn demand(&self, delivery_only: bool) -> Vec<bool> {
        let items = self.0.items();
        if !delivery_only || !self.publishes() {
            return vec![true; items.len()];
        }
        let mut needed = items
            .iter()
            .map(|r| r.publish || r.source == Origin::Ft8Ml)
            .collect::<Vec<_>>();
        for (i, route) in items.iter().enumerate().rev() {
            if needed[i] {
                if let Some(parent) = route.on_miss_of {
                    if parent >= i {
                        return vec![true; items.len()];
                    }
                    needed[parent] = true;
                }
            }
        }
        needed
    }

    pub(crate) fn dispatch(&self) -> Dispatch {
        let count = self.0.items().len();
        Dispatch {
            mixed: crate::live::MIXED,
            routes: *self,
            needed: self.demand(crate::live::stage() >= 4 && !crate::foundation::scoped_routes()),
            learned: Frame::default(),
            ml_ids: None,
            shared: Default::default(),
            captured: [false; 3],
            failures: vec![None; count],
            logs: vec![None; count],
            order: vec![],
            options: OnceLock::new(),
            start: Instant::now(),
        }
    }

    #[cfg(test)]
    pub fn run(
        &self,
        ex: &Exchange,
        directory: &mut Directory,
        pcm: &[f32],
        deadline: Instant,
        tx: &Sender<Event>,
        log: &mut Vec<Value>,
    ) -> Result<(), String> {
        let mut state = self.dispatch();
        let frame = GraphFrame::new(pcm);
        for id in 0..self.0.items().len() {
            let (entry, failures) = state.execute(id, ex, directory, &frame, deadline, tx)?;
            state.failures[id] = Some(failures);
            log.push(entry);
        }
        Ok(())
    }
}

/// One ordered owner for route state. Task values are shared independently
/// of publication rights. Logical slots remain addressable by configured ID
/// even when an unrelated later subscriber is the first one to finish.
pub(crate) struct Dispatch {
    mixed: bool,
    routes: Routes,
    needed: Vec<bool>,
    learned: Frame,
    ml_ids: Option<std::collections::BTreeMap<usize, usize>>,
    shared: [Tasks; 3],
    captured: [bool; 3],
    failures: Vec<Option<Misses>>,
    logs: Vec<Option<Value>>,
    order: Vec<usize>,
    options: OnceLock<rten::RunOptions>,
    start: Instant,
}

impl Route {
    fn family(&self) -> (Kernel, bool) {
        let front = self.down.unwrap_or(self.soft);
        (front, MixSpec::new(front, self.soft).reference_origin)
    }
}

impl Dispatch {
    // Unready consumers, including retries, count until they terminate.
    fn retire(&mut self, route: Route) {
        let mut remaining = self
            .routes
            .0
            .items()
            .iter()
            .zip(&self.logs)
            .filter(|(r, log)| r.target == route.target && log.is_none())
            .peekable();
        let cache = &mut self.shared[route.target as usize];
        if remaining.peek().is_none() {
            *cache = Tasks::default();
        } else if !remaining.any(|(r, _)| r.family() == route.family()) {
            cache.retire_iq(route.family());
        }
    }

    pub(crate) fn finished(&self) -> bool {
        self.order.len() == self.logs.len()
    }

    fn ready(
        &self,
        id: usize,
        model: Option<Result<(), &'static str>>,
        d: &Directory,
    ) -> Option<Result<(), &'static str>> {
        if self.logs[id].is_some() {
            return None;
        }
        let route = &self.routes.0.items()[id];
        if let Some(prior) = route.on_miss_of {
            self.logs[prior].as_ref()?;
            if self.failures[prior].is_none() {
                return Some(Err("retry_parent_unavailable"));
            }
        }
        if route.source != Origin::Ft8Ml {
            if let Err(e) = d.state(route.source.id(), route.scan.unwrap_or_default())? {
                return Some(Err(e));
            }
        }
        if route.native_misses {
            if let Err(e) = d.misses_ready(route.source.id(), route.scan.unwrap_or_default())? {
                return Some(Err(e));
            }
        }
        if route.soft.neural() && self.mixed {
            return model;
        }
        Some(Ok(()))
    }

    fn next(
        &self,
        model: Option<Result<(), &'static str>>,
        d: &Directory,
    ) -> Option<(usize, Result<(), &'static str>)> {
        self.routes
            .0
            .items()
            .iter()
            .enumerate()
            .filter_map(|(id, r)| {
                self.ready(id, model, d)
                    .map(|state| ((!r.publish, id), state))
            })
            .min_by_key(|(priority, _)| *priority)
            .map(|((_, id), state)| (id, state))
    }

    pub(crate) fn advance(
        &mut self,
        ex: &Exchange,
        d: &mut Directory,
        frame: &GraphFrame<'_>,
        deadline: Instant,
        tx: &Sender<Event>,
    ) -> bool {
        let model_ready = ex.weights.get().is_some();
        let model = if model_ready {
            Some(Ok(()))
        } else {
            ex.model_failed.get().map(|_| Err("model_unavailable"))
        };
        let Some((id, state)) = self.next(model, d) else {
            return false;
        };
        let route = self.routes.0.items()[id];
        let begin = crate::ms(self.start);
        #[cfg(any(test, feature = "receiver-lab"))]
        if crate::capture::enabled() {
            // Document the exact scheduling choice, including alternatives.
            // A model can arrive concurrently after next(). Snapshot the
            // availability used by that decision, never a later read.
            #[cfg(any(test, feature = "receiver-lab"))]
            crate::capture::record(
                "route_begin",
                json!({"route":id,"sequence":self.order.len(),
                "source":route.source.id(),"scan":route.scan.unwrap_or_default(),
                "target":route.target,"native_misses":route.native_misses,
                "status":state.err().unwrap_or("ready"),"on_miss_of":route.on_miss_of,
                "model_ready":model_ready}),
            );
        }
        let mut log = match state {
            Ok(()) if route.soft.neural() && !self.mixed => {
                json!({"id":id,"route":route,"passes":[],"status":"not_triggered","reason":"mixed_disabled","accepted":0})
            }
            Ok(()) if !self.needed[id] => json!({"id":id,"route":route,"passes":[],
                "status":"not_triggered","reason":"unsubscribed_observer","accepted":0}),
            Err(status) => json!({"id":id,"route":route,"passes":[],"status":status,"accepted":0}),
            Ok(()) => match self.execute(id, ex, d, frame, deadline, tx) {
                Ok((mut entry, misses)) => {
                    self.failures[id] = Some(misses);
                    entry["status"] = json!("complete");
                    entry
                }
                Err(e) => json!({"id":id,"route":route,"passes":[],"status":"failed","error":e}),
            },
        };
        log["sequence"] = json!(self.order.len());
        log["begin_ms"] = json!(begin);
        log["end_ms"] = json!(crate::ms(self.start));
        self.order.push(id);
        self.logs[id] = Some(log);
        if crate::live::stage() >= 2 {
            self.retire(route);
        }
        true
    }

    pub(crate) fn report(self, result: &mut Value) -> Vec<String> {
        let mut errors = vec![];
        let logs = self
            .logs
            .into_iter()
            .enumerate()
            .map(|(id, log)| {
                let route = self.routes.0.items()[id];
                let log = log.unwrap_or_else(
                    || json!({"id":id,"route":route,"status":"deadline","passes":[]}),
                );
                if !matches!(
                    log["status"].as_str(),
                    Some("complete" | "not_triggered" | "retry_parent_unavailable")
                ) {
                    errors.push(format!("route {id}: {}", log["status"]));
                }
                log
            })
            .collect::<Vec<_>>();
        #[cfg(any(test, feature = "receiver-lab"))]
        if crate::capture::enabled() {
            crate::capture::record(
                "route_dispatch",
                json!({"order":self.order,
                "status":logs.iter().map(|x|&x["status"]).collect::<Vec<_>>() }),
            );
        }
        result["route_order"] = json!(self.order);
        result["routes"] = Value::Array(logs);
        errors
    }

    fn execute(
        &mut self,
        id: usize,
        ex: &Exchange,
        directory: &mut Directory,
        frame: &GraphFrame<'_>,
        deadline: Instant,
        tx: &Sender<Event>,
    ) -> Result<(Value, Misses), String> {
        let route = &self.routes.0.items()[id];
        let weights = if route.soft.neural() {
            Some(ex.weights.get().ok_or("v5 weights unavailable")?)
        } else {
            None
        };
        let options = rten::RunOptions::default();
        let raw = Input {
            pcm: frame.pcm,
            lo: 200.,
            hi: 3000.,
            deadline,
        };
        let run = Runner {
            model: weights.map(|w| w.0.as_ref()),
            options: weights.map_or(&options, |w| {
                self.options.get_or_init(|| {
                    rten::RunOptions::default()
                        .with_thread_pool(Some(Arc::new(rten::ThreadPool::with_num_threads(w.1))))
                })
            }),
            raw,
            tx,
            start: self.start,
        };
        let (pcm, effective) = route.target.select(frame);
        let view = route.target as usize;
        if !self.captured[view] && route.target != Target::Raw && crate::capture::enabled() {
            #[cfg(any(test, feature = "receiver-lab"))]
            crate::capture::pcm(
                "route_target",
                pcm,
                json!({
                    "scope":route.target,"target":route.target,"parent":"raw",
                    "effective":effective,"version":effective as usize,
                    "units":"normalized_f32","samples":pcm.len()
                }),
            );
            self.captured[view] = true;
        }
        let mut hits = vec![];
        let mut trace = None;
        let mut seeds: Vec<_> = if route.source == Origin::Ft8Ml {
            let ids = self.ml_ids.get_or_insert_with(|| {
                let (native, _) = self.learned.select(raw.pcm, Order::Native, 64, |_| true);
                let ids = native
                    .into_iter()
                    .map(|(index, p)| {
                        let id = directory.append(Origin::Ft8Ml.id(), index, p);
                        (index, id)
                    })
                    .collect::<std::collections::BTreeMap<_, _>>();
                directory.seal(Origin::Ft8Ml.id(), 0, Ok(()));
                ids
            });
            let (items, stats) = self.learned.select(
                raw.pcm,
                route.order,
                if route.on_miss_of.is_some() {
                    64
                } else {
                    usize::from(route.limit)
                },
                |p| p.valid(raw),
            );
            trace = Some(stats);
            items
                .into_iter()
                .map(|(index, seed)| Observation {
                    candidate: Some(ids[&index]),
                    index,
                    seed,
                    version: 0,
                    detector: Detector::Raw,
                    scan: 0,
                })
                .collect()
        } else {
            route.observations(directory, raw)
        };
        if let Some(prior) = route.on_miss_of {
            let failed = self.failures[prior]
                .as_ref()
                .ok_or("missing retry parent")?;
            seeds.retain(|s| failed.contains(&s.key()));
        }
        seeds.truncate(usize::from(route.limit));
        let mut misses = Misses::new();
        // Bound time to the first publication. Scoring changes work
        // order only, never the admissibility of a later batch.
        let mut passes = vec![];
        if trace.is_some() {
            for (chunk, group) in seeds.chunks(8).enumerate() {
                let mut report = run.pass(
                    id,
                    0,
                    route,
                    pcm,
                    group,
                    chunk * 8,
                    &mut hits,
                    &mut self.shared[view],
                    &mut misses,
                )?;
                report["indices"] = json!(group.iter().map(|s| s.index).collect::<Vec<_>>());
                passes.push(report);
            }
        } else {
            passes.push(run.pass(
                id,
                0,
                route,
                pcm,
                &seeds,
                0,
                &mut hits,
                &mut self.shared[view],
                &mut misses,
            )?);
        }
        if let Some(sic) = route.residual.filter(|_| !hits.is_empty()) {
            let mut residual = pcm.to_vec();
            let dsp = rayon::ThreadPoolBuilder::new()
                .num_threads(4)
                .build()
                .map_err(|e| e.to_string())?;
            #[cfg(any(test, feature = "receiver-lab"))]
            let mut removed = 0;
            for row in &hits {
                if Instant::now() >= deadline {
                    break;
                }
                cancel(sic.cancel, &mut residual, row, &dsp);
                #[cfg(any(test, feature = "receiver-lab"))]
                {
                    removed += 1;
                }
            }
            #[cfg(any(test, feature = "receiver-lab"))]
            if crate::capture::enabled() {
                crate::capture::pcm(
                    "route_residual",
                    &residual,
                    json!({
                        "route":id,"pass":1,"scope":format!("residual:{id}"),"parent":route.target,"cancel":sic.cancel,"scan":sic.scan,
                        "removed":hits.iter().take(removed).map(|m|crate::digits(&m.itone)).collect::<Vec<_>>()
                    }),
                );
            }
            let next = scan(
                sic.scan,
                Input {
                    pcm: &residual,
                    ..raw
                },
            )
            .into_iter()
            .enumerate()
            .filter(|(_, p)| p.valid(raw))
            .take(usize::from(route.limit))
            .map(|(index, seed)| Observation {
                candidate: None,
                index,
                version: 1,
                detector: Detector::Residual { route: id, pass: 1 },
                scan: 0,
                seed,
            })
            .collect::<Vec<_>>();
            passes.push(run.pass(
                id,
                1,
                route,
                &residual,
                &next,
                0,
                &mut hits,
                &mut Tasks::default(),
                &mut misses,
            )?);
        }
        let mut entry = json!({"id":id,"route":route,"target":route.target,"effective":effective,"passes":passes,"accepted":hits.len()});
        if let Some(data) = trace {
            entry["learning"] = data;
        }
        Ok((entry, misses))
    }
}

#[cfg(test)]
mod b25_tests {
    use super::*;
    fn route(source: &str, soft: &str, publish: bool) -> Value {
        json!({"source":source,"align":"plus","soft":soft,"fec":["plus"],"limit":1,"publish":publish})
    }
    #[test]
    fn b32_reverse_demand_includes_unpublished_retry_ancestors() {
        let leaf = route("plus", "plus", false);
        let diagnostic = route("agc", "plus", false);
        let mut middle = leaf.clone();
        middle["on_miss_of"] = json!(0);
        let mut output = route("plus", "own", true);
        output["on_miss_of"] = json!(1);
        let list: Routes =
            serde_json::from_value(json!([leaf, middle, output, diagnostic])).unwrap();
        assert_eq!(list.demand(true), [true, true, true, false]);
        assert_eq!(list.demand(false), [true; 4]);
        let observe: Routes = serde_json::from_value(json!([leaf, diagnostic])).unwrap();
        assert_eq!(observe.demand(true), [true; 2]);
    }

    #[test]
    fn b25_publication_priority_does_not_wait_for_other_producers_or_weights() {
        let mut retry = route("plus", "own", true);
        retry["on_miss_of"] = json!(2);
        let routes: Routes = serde_json::from_value(json!([
            route("native_plus", "own", false),
            route("native_agc", "gate", true),
            route("plus", "plus", true),
            retry,
            route("reference", "plus", true)
        ]))
        .unwrap();
        let mut runner = routes.dispatch();
        runner.mixed = true;
        let mut directory = Directory::default();
        let ex = Exchange::default();
        let (tx, rx) = std::sync::mpsc::channel();
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        let audio = vec![0.; 180_000];
        let frame = GraphFrame::new(&audio);
        directory.seal("native_plus", 0, Ok(()));
        directory.seal("native_agc", 0, Ok(()));
        directory.seal("plus", 0, Ok(()));
        assert!(runner.ready(3, None, &directory).is_none());
        // Source 4 is still pending, and 1 has no model. Neither
        // can starve 2 nor cause 3 to be scheduled before its parent.
        for id in [2, 3, 0] {
            assert!(runner.advance(&ex, &mut directory, &frame, deadline, &tx));
            assert_eq!(runner.order.last(), Some(&id));
        }
        assert!(!runner.advance(&ex, &mut directory, &frame, deadline, &tx));
        ex.fail_model();
        directory.seal("reference", 0, Ok(()));
        for _ in 0..2 {
            assert!(runner.advance(&ex, &mut directory, &frame, deadline, &tx));
        }
        assert!(runner.finished());
        let mut report = json!({});
        assert_eq!(runner.report(&mut report).len(), 1);
        assert_eq!(report["route_order"], json!([2, 3, 0, 1, 4]));
        assert_eq!(report["routes"][1]["status"], "model_unavailable");
        assert_eq!(report["routes"][4]["status"], "complete");
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn b25_target_is_independent_of_detector_and_miss_subscribers_wait_only_for_results() {
        let raw = route("native_agc", "own", false);
        let mut missed = raw.clone();
        missed["native_misses"] = json!(true);
        missed["target"] = json!("clean");
        let mut compensated = route("native_plus", "own", false);
        compensated["target"] = json!("agc");
        let routes: Routes = serde_json::from_value(json!([raw, missed, compensated])).unwrap();
        assert_eq!(json!(routes)[0], raw);
        assert_eq!(routes.0.items()[0].target, Target::Raw);
        assert_eq!(routes.0.items()[1].target, Target::Clean);
        assert_eq!(routes.0.items()[2].target, Target::Agc);
        assert!(routes.needs_misses("native_agc", 0));
        assert!(!routes.needs_misses("native_plus", 0));
        let runner = routes.dispatch();
        let mut d = Directory::default();
        d.seal("native_agc", 0, Ok(()));
        assert_eq!(runner.ready(0, None, &d), Some(Ok(())));
        assert_eq!(runner.ready(1, None, &d), None);
        use crate::native::Outcome::{Hit, Miss, Unknown};
        d.seal_misses("native_agc", 0, Ok(&[Hit, Unknown, Miss]));
        assert_eq!(runner.ready(1, None, &d), Some(Ok(())));
        assert!(!d.missed("native_agc", 0, 0));
        assert!(!d.missed("native_agc", 0, 1));
        assert!(d.missed("native_agc", 0, 2));
    }

    #[test]
    fn b25_legacy_route_inputs_are_explicitly_unknown() {
        let mut data = json!({"candidate":3500,"rank":0,"view":0,
            "seed_bits":position(Point::new(2278.125,1.2,5.))});
        let obs = Observation::restore(&data).unwrap();
        assert_eq!(obs.detector, Detector::Unknown);
        assert_eq!(obs.seed.f, 2278.125);
        data["seed_bits"][1] = json!(f64::NAN.to_bits());
        assert!(Observation::restore(&data).is_err());
    }
}
