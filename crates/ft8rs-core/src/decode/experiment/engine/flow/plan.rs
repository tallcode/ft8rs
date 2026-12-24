//! B15. The program is data, including ordered recovery and the two state
//! barriers. The owner determines the numeric representation of the private
//! history, not which provider can run a blind DSP stage.
use serde::{Deserialize, Serialize};

macro_rules! keys {
    ($name:ident, $($id:ident),+) => {
        #[derive(Clone,Copy,Debug,PartialEq,Eq,Hash,Ord,PartialOrd,Serialize,Deserialize)]
        #[serde(rename_all="snake_case")]
        pub(crate) enum $name { $($id),+ }
    }
}
keys!(Kernel, Own, Plus, Jtdx, Gate, Reference);
keys!(Fec, Gate, Reference, Bp, Osd, Plus, Jtdx, Ft8Ldpc, Fms, PbOsd, Wu2007);
impl Fec {
    pub(crate) fn external(self) -> Option<crate::learning::ldpc::Algorithm> {
        use crate::learning::ldpc::Algorithm;
        match self {
            Self::Ft8Ldpc => Some(Algorithm::Stack),
            Self::Fms => Some(Algorithm::Fms),
            Self::PbOsd => Some(Algorithm::Pb),
            Self::Wu2007 => Some(Algorithm::Wu),
            _ => None,
        }
    }
}
keys!(
    Step, Revisit, Freeze, Supplement, Repeat, Focus, Cochannel, Refine, Chase, Rescan, Publish,
    Retry
);
impl Kernel {
    pub fn neural(self) -> bool {
        matches!(self, Self::Gate | Self::Reference)
    }
}
/// Fixed-capacity arrays keep receiver plans Copy. Encode just actual steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sequence<T, const N: usize> {
    len: u8,
    buf: [T; N],
}
impl<T: Copy, const N: usize> Sequence<T, N> {
    fn from_slice(items: &[T]) -> Self {
        assert!(!items.is_empty() && items.len() <= N && N <= 255);
        let mut buf = [items[0]; N];
        buf[..items.len()].copy_from_slice(items);
        Self {
            buf,
            len: items.len() as u8,
        }
    }
    pub fn items(&self) -> &[T] {
        &self.buf[..self.len as usize]
    }
}
impl<T: Copy + Serialize, const N: usize> Serialize for Sequence<T, N> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.items().serialize(s)
    }
}
impl<'de, T: Copy + PartialEq + Deserialize<'de>, const N: usize> Deserialize<'de>
    for Sequence<T, N>
{
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let data = Vec::<T>::deserialize(d)?;
        if data.is_empty() || data.len() > N {
            return Err(D::Error::custom(format!("expected 1..={N} elements")));
        }
        if data.iter().enumerate().any(|(i, x)| data[..i].contains(x)) {
            return Err(D::Error::custom("duplicate flow element"));
        }
        Ok(Self::from_slice(&data))
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Spec {
    pub search: Sequence<Kernel, 5>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub borrow: Option<Sequence<Kernel, 4>>,
    pub align: Kernel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub down: Option<Kernel>,
    pub soft: Kernel,
    pub fec: Fec,
    pub cancel: Kernel,
    pub passes: usize,
    #[serde(default)]
    pub limit: Option<usize>,
    pub post: Sequence<Step, 7>,
}

impl Spec {
    pub fn preset(k: Kernel) -> Self {
        use std::sync::OnceLock;
        static GATE: OnceLock<Spec> = OnceLock::new();
        static REFERENCE: OnceLock<Spec> = OnceLock::new();
        let (cache, source) = match k {
            Kernel::Gate => (&GATE, include_str!("presets/gate.json")),
            Kernel::Reference => (&REFERENCE, include_str!("presets/reference.json")),
            _ => unreachable!("unknown state policy"),
        };
        *cache.get_or_init(|| serde_json::from_str(source).expect("embedded FT8 flow"))
    }
    pub fn validate(&self, owner: Kernel) -> Result<(), String> {
        use Step::*;
        if !(1..=4).contains(&self.passes) || self.limit.is_some_and(|n| !(1..=4096).contains(&n)) {
            return Err("invalid pass count or candidate limit".into());
        }
        if let Some(list) = self.borrow {
            if list
                .items()
                .iter()
                .any(|&s| s == owner || !self.search.items().contains(&s))
            {
                return Err("only foreign members of search can be borrowed".into());
            }
        }
        let steps = self.post.items();
        if !owner.neural() {
            return Err("invalid state policy".into());
        }
        let allowed = Self::preset(owner);
        if steps.iter().any(|s| !allowed.post.items().contains(s)) {
            return Err(format!("incompatible {owner:?} history or residual stage"));
        }
        match owner {
            Kernel::Gate => {
                let Some(at) = steps.iter().position(|s| *s == Freeze) else {
                    return Err("gate requires a snapshot".into());
                };
                if steps[..at]
                    .iter()
                    .any(|s| !matches!(s, Cochannel | Refine | Revisit))
                    || steps[at + 1..]
                        .iter()
                        .any(|s| !matches!(s, Supplement | Repeat | Focus))
                {
                    return Err("freeze separates the observation pass from recovery".into());
                }
            }
            Kernel::Reference => {
                let core = steps.strip_suffix(&[Retry]).unwrap_or(steps);
                let Some(pre) = core.strip_suffix(&[Publish]) else {
                    return Err("publish must precede optional retry".into());
                };
                if pre.contains(&Retry)
                    || pre.strip_suffix(&[Rescan]).unwrap_or(pre).contains(&Rescan)
                {
                    return Err("rescan must end recovery and retry must follow publication".into());
                }
            }
            _ => return Err("no private history for this provider".into()),
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct Program {
    pub owner: Kernel,
    pub align: Kernel,
    pub soft: Kernel,
    pub fec: Fec,
    pub cancel: Kernel,
    pub passes: usize,
    pub spec: Spec,
}
impl Program {
    pub fn compile(owner: Kernel, spec: Option<Spec>) -> Self {
        let spec = spec.unwrap_or_else(|| Spec::preset(owner));
        Self {
            owner,
            align: spec.align,
            soft: spec.soft,
            fec: spec.fec,
            cancel: spec.cancel,
            passes: spec.passes,
            spec,
        }
    }
    pub fn native_only(&self, k: Kernel) -> bool {
        self.spec.search.items() == [k] && self.spec.limit.is_none()
    }
    pub fn steps(&self) -> &[Step] {
        self.spec.post.items()
    }
}
