//! Dependency-checked optional work after the primary candidate search.
//! Absent selection preserves the B10 sequence. An explicit empty array
//! runs just the primary search and any independently requested residual.
use super::Plan;
use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Pass {
    Native,
    Recovery,
    Search,
}
use Pass::*;

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(try_from = "Vec<Pass>", into = "Vec<Pass>")]
pub(crate) struct Passes([Option<Pass>; 3]);
impl TryFrom<Vec<Pass>> for Passes {
    type Error = String;
    fn try_from(value: Vec<Pass>) -> Result<Self, String> {
        let mut out = [None; 3];
        for (i, p) in value.into_iter().enumerate() {
            if i >= out.len() || out.contains(&Some(p)) {
                return Err(format!("duplicate candidate pass {p:?}"));
            }
            out[i] = Some(p);
        }
        Ok(Self(out))
    }
}
impl From<Passes> for Vec<Pass> {
    fn from(p: Passes) -> Self {
        p.0.into_iter().flatten().collect()
    }
}
impl Plan {
    pub(crate) fn candidate_passes(&self) -> Result<Vec<Pass>, String> {
        if !self.branches.graph {
            return Ok(vec![]);
        }
        let list = self.passes.map(Vec::from).unwrap_or_else(|| {
            [
                self.recovery.native.then_some(Native),
                Some(Recovery),
                Some(Search),
            ]
            .into_iter()
            .flatten()
            .collect()
        });
        let mut seen = Vec::new();
        for &pass in &list {
            match pass {
                Native if !self.recovery.native => {
                    return Err("native pass disabled by recovery.native".into())
                }
                Recovery if self.recovery.refit && !seen.contains(&Native) => {
                    return Err("refit needs prior native candidates".into())
                }
                Search if self.search.enabled && !seen.contains(&Recovery) => {
                    return Err("search needs the missed groups from recovery".into())
                }
                _ => {}
            }
            seen.push(pass);
        }
        Ok(list)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn b11_phases_reject_unavailable_inputs_before_audio() {
        let mut v = json!(Plan::default());
        for bad in [
            json!(["search"]),
            json!(["recovery", "native"]),
            json!(["native", "native"]),
            json!(["unknown"]),
        ] {
            v["passes"] = bad;
            assert!(Plan::parse(&v.to_string()).is_err());
        }
        v["passes"] = json!([]);
        assert!(Plan::parse(&v.to_string())
            .unwrap()
            .candidate_passes()
            .unwrap()
            .is_empty());
        v["recovery"]["refit"] = json!(false);
        v["passes"] = json!(["recovery", "native"]);
        assert_eq!(
            Plan::parse(&v.to_string())
                .unwrap()
                .candidate_passes()
                .unwrap(),
            [Recovery, Native]
        );
    }
}
