//! B25. Replay a *selected* AP trial from the uncensored channel input.
//! Eligibility and history for a different upstream policy must be evaluated
//! by the owning program. Do not pretend that frozen symbols are new hints.
//! JTDX overlay contract from lib_jtdx/ft8b/regular.rs, ft8rs 7271a73.
//! The native control loop is included unchanged under jkernel/ports.rs.
use super::Jtdx;
use crate::decode::lib_wsjtx_plus::ft8_decode::b24 as plus;
use serde_json::{json, Value};

pub(crate) fn replay_bare(request: &Value) -> Result<Value, String> {
    let meta = &request["value"];
    match request["stage"].as_str() {
        Some("native_plus_bare") => {
            let bits: Vec<u64> =
                serde_json::from_value(request["bits"].clone()).map_err(|e| e.to_string())?;
            plus::replay_bare(meta, &bits)
        }
        Some("native_jtdx_bare") => {
            let mut values: Vec<u32> =
                serde_json::from_value(request["bits"].clone()).map_err(|e| e.to_string())?;
            if values.len() != 174 || values.iter().any(|&b| !f32::from_bits(b).is_finite()) {
                return Err("expected 174 finite f32 pre-AP values".into());
            }
            let mag = meta["apmag_bits"]
                .as_u64()
                .and_then(|b| u32::try_from(b).ok())
                .map(f32::from_bits)
                .filter(|x| x.is_finite() && *x >= 0.)
                .ok_or("missing or invalid magnitude")?;
            // There are sentinel entries in the native masks. Keep the actual
            // i16 symbols and do not clamp them to a presumed +/-1 alphabet.
            let symbols: Vec<(usize, i16)> =
                serde_json::from_value(meta["symbols"].clone()).map_err(|e| e.to_string())?;
            let mut indices = Vec::new();
            for (index, sym) in symbols {
                if index >= 77 || indices.contains(&index) {
                    return Err("invalid AP symbol index".into());
                }
                values[index] = (mag * f32::from(sym)).to_bits();
                indices.push(index);
            }
            let mut input = json!({"kernel":"bp","parameter":30,"apmask":indices});
            if let Some(binding) = meta.get("fec") {
                input["fec"] = binding.clone();
            }
            let result = Jtdx::replay_fec(&input, &values)?;
            Ok(json!({"eligible":true,"mask":indices,"bits":values,"result":result}))
        }
        _ => Err("unsupported pre-AP input".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn b25_pre_ap_requires_explicit_symbol_locations() {
        let mut r = json!({"stage":"native_jtdx_bare","value":{"symbols":[[2,1],[5,-1]],"apmag_bits":2.0f32.to_bits()},"bits":vec![0u32;174]});
        let out = replay_bare(&r).unwrap();
        assert_eq!(out["mask"], json!([2, 5]));
        assert_eq!(out["bits"][2], 2.0f32.to_bits());
        assert_eq!(out["bits"][5], (-2.0f32).to_bits());
        for bad in [json!([[5, 1], [5, -1]]), json!([[77, 1]]), Value::Null] {
            r["value"]["symbols"] = bad;
            assert!(replay_bare(&r).is_err());
        }
    }
}
