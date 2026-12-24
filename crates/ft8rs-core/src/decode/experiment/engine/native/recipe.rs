//! B24. Compile once per owner. WSJT-X Plus and JTDX use different
//! state representations. Arbitrary cross-ABI combinations belong on
//! immutable observation ports, not in a live native AP/phase workspace.
use super::fec::{JtdxFec, PlusFec};
use crate::plan::{Execution, PlusStages, Task};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
#[derive(Clone, Copy, Serialize, Deserialize, Debug, Eq, PartialEq, Ord, PartialOrd)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stage {
    Early,
    Subtract,
    Final,
    View,
    Agc,
    Begin,
    History,
    Passes,
    Shift,
    Pass,
    Scan,
    Candidate,
    Context,
    Down,
    Align,
    Soft,
    Fec,
    Ap,
    Deep,
    SignalMemory,
    Cancel,
    Admit,
    Emit,
    Write,
    Finish,
    Compat,
    Retry,
    Older,
    Repeat,
    Peer,
    LocalRetry,
    AdaptiveRetry,
    CqRetry,
    A7,
    A8,
}
use Stage::*;
const POST: [Stage; 5] = [LocalRetry, AdaptiveRetry, CqRetry, Older, Repeat];
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Post {
    stages: [Stage; 5],
    len: u8,
}
impl Default for Post {
    fn default() -> Self {
        Self {
            stages: POST,
            len: 5,
        }
    }
}
impl Serialize for Post {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.stages[..self.len as usize].serialize(s)
    }
}
impl<'de> Deserialize<'de> for Post {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let stages = Vec::<Stage>::deserialize(d)?;
        let mut out = Self::default();
        for (i, &stage) in stages.iter().enumerate() {
            if !POST.contains(&stage) || stages[..i].contains(&stage) {
                return Err(serde::de::Error::custom("invalid or duplicate post stage"));
            }
            out.stages[i] = stage;
        }
        out.len = stages.len() as u8;
        Ok(out)
    }
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Memory {
    Continuous,
    Cold,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Input {
    Raw,
    Agc,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
struct Plus {
    fec: PlusFec,
    history: Memory,
    ap: bool,
    compatibility: bool,
    cancel: bool,
    a7: bool,
    a8: bool,
    post: Post,
    passes: u8,
    early: bool,
}
impl Default for Plus {
    fn default() -> Self {
        Self {
            fec: PlusFec::default(),
            history: Memory::Continuous,
            ap: true,
            compatibility: true,
            cancel: true,
            a7: true,
            a8: true,
            post: Post::default(),
            passes: 3,
            early: true,
        }
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Jtdx {
    #[serde(default)]
    fec: JtdxFec,
    view: Input,
    history: Memory,
    ap: bool,
    cycles: u8,
    cancel: bool,
    deep: bool,
    signal_memory: bool,
}
impl Jtdx {
    fn default_for(agc: bool) -> Self {
        Self {
            fec: JtdxFec::default(),
            view: if agc { Input::Agc } else { Input::Raw },
            history: Memory::Continuous,
            ap: true,
            cycles: 3,
            deep: true,
            signal_memory: true,
            cancel: true,
        }
    }
}
#[derive(Default, Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Programs {
    #[serde(skip_serializing_if = "Option::is_none")]
    graph_fec: Option<JtdxFec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plus: Option<Plus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    jtdx: Option<Jtdx>,
    #[serde(skip_serializing_if = "Option::is_none")]
    agc: Option<Jtdx>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Binding {
    Plus(PlusFec),
    Jtdx(JtdxFec),
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Lane {
    binding: Binding,
    name: &'static str,
    agc: bool,
    history: bool,
    ap: bool,
    cycles: usize,
    deep: bool,
    signal_memory: bool,
    cancel: bool,
    compatibility: bool,
    a7: bool,
    a8: bool,
    peer: bool,
    post: Post,
    early: bool,
    passes: u8,
}
impl Lane {
    pub(crate) fn plus(s: PlusStages) -> Self {
        let mut post = Post {
            len: 0,
            ..Post::default()
        };
        for k in POST {
            if match k {
                Older => s.older,
                Repeat => s.repeat,
                _ => s.retry,
            } {
                post.stages[post.len as usize] = k;
                post.len += 1;
            }
        }
        Self::from_plus(
            Plus {
                ap: s.ap,
                compatibility: s.compatibility,
                post,
                ..Default::default()
            },
            false,
        )
    }
    pub(crate) fn jtdx(agc: bool) -> Self {
        Self::from_j(Jtdx::default_for(agc), agc)
    }
    fn from_plus(p: Plus, peer: bool) -> Self {
        Self {
            binding: Binding::Plus(p.fec),
            name: "plus",
            history: p.history == Memory::Continuous,
            ap: p.ap,
            cycles: 0,
            deep: false,
            signal_memory: false,
            cancel: p.cancel,
            compatibility: p.compatibility,
            a7: p.a7,
            a8: p.a8,
            peer,
            post: p.post,
            early: p.early,
            passes: p.passes,
            agc: false,
        }
    }
    fn from_j(p: Jtdx, complement: bool) -> Self {
        Self {
            binding: Binding::Jtdx(p.fec),
            name: if complement { "agc" } else { "jtdx" },
            agc: p.view == Input::Agc,
            history: p.history == Memory::Continuous,
            ap: p.ap,
            cycles: p.cycles.into(),
            deep: p.deep,
            signal_memory: p.signal_memory,
            cancel: p.cancel,
            early: false,
            passes: 0,
            compatibility: false,
            a7: true,
            a8: false,
            peer: false,
            post: Post {
                stages: POST,
                len: 0,
            },
        }
    }
    pub(crate) fn label(self) -> &'static str {
        self.name
    }
    pub(crate) fn agc(self) -> bool {
        self.agc
    }
    pub(crate) fn ap(self) -> bool {
        self.ap
    }
    pub(crate) fn passes(self) -> usize {
        self.passes.into()
    }
    pub(crate) fn cycles(self) -> usize {
        self.cycles
    }
    /// The B candidate graph owns a single cold candidate sequence on
    /// original PCM. It never sees JTDX/AGC history or peer channels.
    pub(crate) fn graph_for(programs: Option<Programs>) -> Self {
        let mut lane = Self::graph();
        lane.binding = Binding::Jtdx(programs.and_then(|p| p.graph_fec).unwrap_or_default());
        lane
    }
    pub(crate) fn plus_fec(self) -> PlusFec {
        let Binding::Plus(solver) = self.binding else {
            unreachable!("Plus port requires f64 input")
        };
        solver
    }
    pub(crate) fn jtdx_fec(self) -> JtdxFec {
        let Binding::Jtdx(solver) = self.binding else {
            unreachable!("JTDX port requires f32 input")
        };
        solver
    }
    pub(crate) fn graph() -> Self {
        let mut lane = Self::jtdx(false);
        lane.name = "graph/jtdx";
        lane.history = false;
        lane.cancel = false;
        lane
    }
    pub(crate) fn sic(self) -> bool {
        self.name.starts_with("sic/")
    }
    pub(crate) fn recovery(mut self) -> Self {
        self.name = if self.cycles == 0 {
            "sic/plus"
        } else {
            "sic/jtdx"
        };
        self.history = false;
        self.peer = false;
        self.compatibility = false;
        self.post.len = 0;
        self
    }
    pub(crate) fn post(self) -> impl Iterator<Item = Stage> {
        self.post.stages.into_iter().take(self.post.len as usize)
    }
    pub(crate) fn enabled(self, k: Stage) -> bool {
        match k {
            Early => self.early,
            History => self.history,
            Agc => self.agc,
            Deep => self.deep,
            SignalMemory => self.signal_memory,
            Ap => self.ap,
            Cancel | Subtract => self.cancel,
            A7 => self.a7,
            A8 => self.a8,
            Compat => self.compatibility,
            Peer => self.peer,
            Retry => self
                .post()
                .any(|k| matches!(k, LocalRetry | AdaptiveRetry | CqRetry)),
            LocalRetry | AdaptiveRetry | CqRetry | Older | Repeat => self.post().any(|s| k == s),
            _ => true,
        }
    }
    pub(crate) fn plus_flags(self) -> PlusStages {
        PlusStages {
            ap: self.ap,
            compatibility: self.compatibility,
            retry: self.enabled(Retry),
            older: self.enabled(Older),
            repeat: self.enabled(Repeat),
        }
    }
    pub(crate) fn description(self) -> Value {
        let mut v = json!({"owner":self.label(),"view":if self.agc{"agc"}else{"raw"},
            "history":if self.history{"continuous"}else{"cold"},"ap":self.ap,
            "post":self.post,"peer":self.peer,"private_state":true});
        if self.cycles != 0 {
            v["recipe"] = json!("jtdx");
            v["fec"] = json!(self.jtdx_fec());
            v["cycles"] = json!(self.cycles);
            v["deep"] = json!(self.deep);
            v["signal_memory"] = json!(self.signal_memory);
            v["passes"] = json!(3 * self.cycles);
            v["cancellation"] = json!(if self.cancel {
                "per_native_pass"
            } else {
                "off"
            });
            v["path"] = json!([
                View, Begin, History, Passes, Shift, Pass, Scan, Context, Candidate, Down, Align,
                Soft, Ap, Fec, Deep, Cancel, Admit, Write, Emit, Finish
            ]);
        } else {
            v["recipe"] = json!("plus");
            v["fec"] = json!(self.plus_fec());
            v["early_search"] = json!(self.early);
            v["max_passes"] = json!(self.passes);
            v["windows"] = json!([41, 47, 50]);
            v["cancellation"] = json!(self.cancel);
            v["a7"] = json!(self.a7);
            v["a8"] = json!(self.a8);
            v["compatibility"] = json!(self.compatibility);
            v["path"] = json!([
                Begin, Early, Subtract, Final, Passes, Pass, Scan, Candidate, Down, Align, Soft,
                Ap, Fec, Cancel, Admit, Emit, Write, Finish
            ]);
        }
        v
    }
}
impl Execution {
    pub(crate) fn lane(&self, task: Task) -> Lane {
        let programs = self.runtime.native.unwrap_or_default();
        match task {
            Task::Plus => {
                let mut lane = programs
                    .plus
                    .map(|p| Lane::from_plus(p, false))
                    .unwrap_or_else(|| Lane::plus(self.runtime.plus.unwrap_or_default()));
                lane.peer = self.native_a7() && lane.history;
                lane
            }
            Task::Jtdx => programs
                .jtdx
                .map(|p| Lane::from_j(p, false))
                .unwrap_or_else(|| Lane::jtdx(false)),
            Task::Agc => programs
                .agc
                .map(|p| Lane::from_j(p, true))
                .unwrap_or_else(|| Lane::jtdx(true)),
            _ => unreachable!("task has no native stage bindings"),
        }
    }
    pub(crate) fn native_description(&self) -> Value {
        let v: Vec<_> = [Task::Plus, Task::Jtdx, Task::Agc]
            .into_iter()
            .filter(|&t| self.enabled(t))
            .map(|t| self.lane(t).description())
            .collect();
        json!(v)
    }
}
impl Programs {
    pub(crate) fn validate(self, e: &Execution) -> Result<(), String> {
        if self.plus.is_some() && e.runtime.plus.is_some() {
            return Err("ambiguous Plus recipe".into());
        }
        for (task, present) in [
            (Task::Plus, self.plus.is_some()),
            (Task::Jtdx, self.jtdx.is_some()),
            (Task::Agc, self.agc.is_some()),
        ] {
            if present && !e.enabled(task) {
                return Err(format!("no {task:?} owner for program"));
            }
        }
        if self.plus.is_some_and(|p| !(1..=3).contains(&p.passes)) {
            return Err("Plus passes expected 1..3".into());
        }
        if self.plus.is_some_and(|p| p.history == Memory::Cold) && e.native_a7() {
            return Err("peer history requires continuous Plus state".into());
        }
        for (j, view) in [(self.jtdx, Input::Raw), (self.agc, Input::Agc)] {
            if let Some(j) = j {
                if !(1..=3).contains(&j.cycles) {
                    return Err("JTDX cycles expected 1..3".into());
                }
                if j.view != view {
                    return Err("native source identity does not match audio view".into());
                }
            }
        }
        Ok(())
    }
}
