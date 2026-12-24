//! Experiment-level B21 publication and recovery choices. Defaults preserve
//! B19/C binary semantics, including the complete tail when exp is enabled.
use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SicTarget {
    #[default]
    Both,
    Jtdx,
    Plus,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum A7Delivery {
    #[default]
    Suppress,
    Grid,
    Allow,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Tail {
    pub impulse: bool,
    pub drift: bool,
    pub polar: bool,
}
impl Default for Tail {
    fn default() -> Self {
        Self {
            impulse: true,
            drift: true,
            polar: true,
        }
    }
}
impl Tail {
    pub fn switches(self) -> [bool; 3] {
        [self.impulse, self.drift, self.polar]
    }
}
#[cfg(test)]
mod tests {
    use super::Tail;
    use crate::plan::{A7Delivery, Plan, SicTarget, Task};
    #[test]
    fn b21_wave_without_tail_and_profile_defaults() {
        let mut plan = Plan::default();
        plan.branches.exp = true;
        let e = plan.execution().unwrap();
        assert!(e.enabled(Task::ExpTail));
        assert_eq!(e.runtime.a7_delivery, A7Delivery::Suppress);
        assert_eq!(e.runtime.sic_target, SicTarget::Both);
        plan.runtime.tail = Tail {
            impulse: false,
            drift: false,
            polar: false,
        };
        let e = plan.execution().unwrap();
        assert!(e.enabled(Task::Exp));
        assert!(!e.enabled(Task::ExpTail));
        assert_eq!(e.budget_ms(Task::ExpTail), None);
    }
}
