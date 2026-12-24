//! Bind optional components to a small immutable set per session. No
//! strings or user limits enter FEC, hypotheses or admission decisions.
use super::super::{gate, reference};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Engine {
    #[default]
    Direct,
    Tiled,
}
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Alignment {
    #[default]
    Parallel,
    Serial,
}
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Binding {
    pub inference: Engine,
    pub alignment: Alignment,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flow: Option<crate::flow::Spec>,
}
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Select {
    #[default]
    Both,
    Gate,
    Reference,
}

fn optional() -> impl Iterator<Item = &'static str> {
    gate::OPTIONAL.iter().chain(reference::OPTIONAL).copied()
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Disabled(u64);
impl Disabled {
    fn bit(key: &str) -> Option<u64> {
        optional()
            .position(|k| k == key)
            .and_then(|i| 1u64.checked_shl(i as u32))
    }
    fn names(self) -> impl Iterator<Item = &'static str> {
        optional().filter(move |key| !self.enabled(key))
    }
    pub fn enabled(self, key: &str) -> bool {
        self.0 & Self::bit(key).unwrap_or_else(|| panic!("undeclared receiver node {key}")) == 0
    }
}
impl Serialize for Disabled {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(self.names())
    }
}
impl<'de> Deserialize<'de> for Disabled {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let mut out = Self::default();
        for key in Vec::<String>::deserialize(d)? {
            let bit = Self::bit(&key)
                .ok_or_else(|| D::Error::custom(format!("unknown NN stage {key}")))?;
            if out.0 & bit != 0 {
                return Err(D::Error::custom(format!("duplicate NN stage {key}")));
            }
            out.0 |= bit;
        }
        Ok(out)
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Stack {
    lanes: Select,
    pub gate: Binding,
    pub reference: Binding,
    pub(super) disabled: Disabled,
}
impl Stack {
    pub fn has_gate(self) -> bool {
        self.lanes != Select::Reference
    }
    pub fn has_reference(self) -> bool {
        self.lanes != Select::Gate
    }
    pub fn validate(self, active: bool, requires_gate: bool) -> Result<(), String> {
        if !active && self != Self::default() {
            return Err("NN components need an active NN path".into());
        }
        for (present, name, binding) in [
            (self.has_gate(), "gate.", self.gate),
            (self.has_reference(), "reference.", self.reference),
        ] {
            if !present
                && (binding != Binding::default()
                    || self.disabled.names().any(|k| k.starts_with(name)))
            {
                return Err(format!("settings for inactive NN lane {name}"));
            }
        }
        use crate::flow::Kernel;
        for (owner, b) in [
            (Kernel::Gate, self.gate),
            (Kernel::Reference, self.reference),
        ] {
            b.flow
                .unwrap_or_else(|| crate::flow::Spec::preset(owner))
                .validate(owner)?;
            if let Some(spec) = b.flow {
                if owner == Kernel::Gate
                    && requires_gate
                    && (spec.soft != owner
                        || spec.down.is_some_and(|d| d != owner)
                        || spec.align != owner
                        || spec.search.items() != [owner])
                {
                    return Err(
                        "Gate soft reuse requires its original acquisition and v5 representation"
                            .into(),
                    );
                }
            }
        }
        if requires_gate && !self.has_gate() {
            return Err("first-pass reuse and coordinate audits require the gate producer".into());
        }
        Ok(())
    }
    /// Raw pass-zero ports exist only for a lane executing its own scan.
    /// A mixed lane can still publish aligned rows without that raw source.
    pub(crate) fn raw_sources(self) -> impl Iterator<Item = crate::flow::Kernel> {
        use crate::flow::Kernel;
        [
            (Kernel::Gate, self.has_gate(), self.gate),
            (Kernel::Reference, self.has_reference(), self.reference),
        ]
        .into_iter()
        .filter_map(|(k, enabled, binding)| {
            (enabled && binding.flow.is_none_or(|s| s.search.items().contains(&k))).then_some(k)
        })
    }
    pub fn needs_exchange(self) -> bool {
        [self.gate, self.reference]
            .iter()
            .any(|b| b.flow.is_some_and(|f| f.borrow.is_some()))
    }
    pub fn validate_sources(self, plan: &crate::plan::Plan) -> Result<(), String> {
        use crate::flow::Kernel;
        if !self.needs_exchange() {
            return Ok(());
        }
        if !plan.runtime.pool {
            return Err("borrow needs the slot catalog".into());
        }
        let mut cross = 0;
        for binding in [self.gate, self.reference] {
            let Some(list) = binding.flow.and_then(|f| f.borrow) else {
                continue;
            };
            for &source in list.items() {
                if source.neural() {
                    cross += 1;
                    if !self.raw_sources().any(|k| k == source) {
                        return Err("borrowed neural source has no raw acquisition".into());
                    }
                } else {
                    let name = match source {
                        Kernel::Own => "b",
                        Kernel::Jtdx => "jtdx",
                        Kernel::Plus => "plus",
                        _ => unreachable!(),
                    };
                    if !plan.sync.iter().any(|s| s.id() == name) {
                        return Err(format!("borrowed {name} source inactive"));
                    }
                }
            }
        }
        if cross > 1 {
            return Err("cycle between first-pass observations".into());
        }
        Ok(())
    }
    pub fn describe(self) -> Value {
        use crate::flow::{Kernel, Spec};
        json!({"programs":{"gate":self.has_gate().then(||self.gate.flow.unwrap_or_else(||Spec::preset(Kernel::Gate))),"reference":self.has_reference().then(||self.reference.flow.unwrap_or_else(||Spec::preset(Kernel::Reference)))},
               "assembly":self,"gate_optional":gate::OPTIONAL,"reference_optional":reference::OPTIONAL,
               "gate_enabled":self.has_gate(),"reference_enabled":self.has_reference(),
               "shared":["verified_models","dsp_pool"],"private":["residual","history","display","options"]})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn b14_named_optional_ports_are_unambiguous_and_round_trip() {
        let names: Vec<_> = optional().collect();
        assert!(names.len() <= 64);
        for &name in &names {
            let config = json!({"disabled":[name]});
            let stack: Stack = serde_json::from_value(config).unwrap();
            assert_eq!(
                serde_json::to_value(stack).unwrap()["disabled"],
                json!([name])
            );
            for &other in &names {
                assert_eq!(stack.disabled.enabled(other), name != other);
            }
        }
        for bad in [
            json!({"disabled":["unknown"]}),
            json!({"disabled":[names[0],names[0]]}),
            json!({"gate":{"inference":"guess"}}),
        ] {
            assert!(serde_json::from_value::<Stack>(bad).is_err());
        }
    }
    #[test]
    fn b14_separately_installable_lanes_require_valid_producers() {
        let r: Stack = serde_json::from_value(json!({"lanes":"reference"})).unwrap();
        assert!(r.validate(true, false).is_ok());
        assert!(r.validate(true, true).is_err());
        assert!(r.validate(false, false).is_err());
        let g: Stack =
            serde_json::from_value(json!({"lanes":"gate","disabled":["reference.chase"]})).unwrap();
        assert!(g.validate(true, false).is_err());
    }
}
