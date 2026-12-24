//! B25. Thaw just the requested input boundary. Re-enter the *live*
//! route evaluator with a private delivery sink and no history capability.
use super::super::routes::{Observation, Route, Runner};
use super::*;
use std::time::Duration;

pub(super) fn point(data: &Value) -> Result<Point, String> {
    let bits: Position = serde_json::from_value(data.clone()).map_err(|e| e.to_string())?;
    let [origin, f, dt, score] = bits.map(f64::from_bits);
    if ![origin, f, dt, score].iter().all(|s| s.is_finite())
        || !(200.0..=3000.0).contains(&f)
        || !(-3.0..=3.5).contains(&dt)
    {
        return Err("bad peak".into());
    }
    Ok(Point {
        origin,
        f,
        dt,
        score,
    })
}
fn pcm(data: &Value) -> Result<Vec<f32>, String> {
    let bits: Vec<u32> = serde_json::from_value(data.clone()).map_err(|e| e.to_string())?;
    let data = bits.into_iter().map(f32::from_bits).collect::<Vec<_>>();
    if data.len() != 180000 || data.iter().any(|v| !v.is_finite()) {
        return Err("incomplete audio view".into());
    }
    Ok(data)
}
fn model() -> Result<&'static rten::Model, String> {
    static WEIGHTS: std::sync::OnceLock<Result<kit::Resources, String>> =
        std::sync::OnceLock::new();
    WEIGHTS
        .get_or_init(|| kit::Resources::load(&crate::new_hybrid::model_path(), 3))
        .as_ref()
        .map_err(Clone::clone)?
        .model
        .as_deref()
        .ok_or_else(|| "missing replay model".to_owned())
}

pub(crate) fn resume(v: &Value) -> Result<Value, String> {
    let mut route: Route =
        serde_json::from_value(v["binding"].clone()).map_err(|e| e.to_string())?;
    if route.fec.items().iter().any(|k| k.external().is_some()) || route.omit.is_some() {
        return Err("external FEC disabled in this program".into());
    }
    // A local branch cannot publish, even for an originally publishing route.
    route.publish = false;
    let candidate = &v["candidate"];
    let observation = Observation::restore(candidate)?;
    let id = candidate["route"].as_u64().ok_or("route")? as usize;
    let _node = crate::foundation::enter(format!("route.{id}"));
    let metric = public::metric(route.soft, route.metric)?;
    let offset = candidate["row"].as_u64().ok_or("row")? as usize;
    let pass = candidate["pass"].as_u64().ok_or("pass")?;
    if pass > 1 || (pass == 1 && route.residual.is_none()) {
        return Err("missing residual configuration".into());
    }
    let raw = pcm(&v["raw"])?;
    let private = if pass == 0 && route.target.id() != "raw" {
        Some(pcm(&v["target_pcm"])?)
    } else if pass == 0 {
        None
    } else {
        Some(pcm(&v["residual"])?)
    };
    let audio = private.as_deref().unwrap_or(&raw);
    let input = Input {
        pcm: &raw,
        lo: 200.,
        hi: 3000.,
        deadline: Instant::now() + Duration::from_secs(60),
    };
    let mut tasks = Tasks::default();
    let stages = ["candidate", "align", "iq", "soft", "fec", "check"];
    let at = |name: &Value| {
        stages
            .iter()
            .position(|k| name == *k)
            .ok_or("unknown boundary")
    };
    let from = at(&v["from"])?;
    let until = at(&v["until"])?;
    if from >= until || from > 3 {
        return Err("expected earlier input boundary".into());
    }
    tasks.stop = Some(stages[until]);
    tasks.loaded = true;
    if from >= 1 {
        let peak = point(&v["peak_bits"])?;
        tasks
            .align
            .rows([(route.align, position(observation.seed))], |_| {
                Ok(vec![Some(peak)])
            })?;
        if from >= 2 {
            let front = route.down.unwrap_or(route.soft);
            let k = down_key(front, route.soft, peak);
            let input_iq = if from == 2 {
                let bits: Vec<u64> =
                    serde_json::from_value(v["bits"].clone()).map_err(|e| e.to_string())?;
                let data = bits.into_iter().map(f64::from_bits).collect::<Vec<_>>();
                let meta = &v["iq"];
                let (band, scale, norm) = Envelope::thaw(meta, &data)?;
                tasks.thawed = true;
                tasks.gains = Some((scale, norm));
                if meta["front"] != json!(front)
                    || down_key(front, route.soft, point(&meta["peak_bits"])?) != k
                    || k.1 != (meta["format"] == "reference_native")
                {
                    return Err("IQ incompatible with target, resume from align".into());
                }
                Some(Arc::new(band))
            } else {
                None
            };
            // LLR-only entry uses a typed dependency placeholder, never sent to a mapper.
            tasks.down.rows([k], |_| Ok(vec![input_iq]))?;
            if from == 3 {
                let bits: Vec<u32> =
                    serde_json::from_value(v["llr_bits"].clone()).map_err(|e| e.to_string())?;
                let bits: [u32; 174] = bits
                    .try_into()
                    .map_err(|_| "174 bare soft values required")?;
                let llr = bits.map(f32::from_bits);
                if llr.iter().any(|s| !s.is_finite()) {
                    return Err("invalid soft input".into());
                }
                tasks
                    .soft
                    .rows([(route.soft, metric, route.frozen_mapper, 0)], |_| {
                        Ok(vec![Some(SoftFrame {
                            mapper: route.soft,
                            metric,
                            values: llr,
                        })])
                    })?;
            }
        }
    }
    let weights = if from < 3 && until >= 3 && route.soft.neural() {
        Some(model()?)
    } else {
        None
    };
    let (tx, _) = std::sync::mpsc::channel();
    let options = rten::RunOptions::default()
        .with_thread_pool(Some(Arc::new(rten::ThreadPool::with_num_threads(3))));
    let runner = Runner {
        model: weights,
        options: &options,
        raw: input,
        tx: &tx,
        start: Instant::now(),
    };
    let mut result = crate::capture::isolated(|| {
        runner.pass(
            id,
            pass as u8,
            &route,
            audio,
            &[observation],
            offset,
            &mut Vec::new(),
            &mut tasks,
            &mut Default::default(),
        )
    })?;
    // Suppress traversal of restored table entries in the reported execution list.
    let mut executed = vec![];
    result["stages"].as_array_mut().unwrap().retain(|entry| {
        let name = entry["stage"]
            .as_str()
            .unwrap()
            .trim_start_matches("route_");
        if stages
            .iter()
            .position(|&s| s == name)
            .is_some_and(|ix| ix > from)
        {
            executed.push(name.to_string());
            true
        } else {
            false
        }
    });
    result["executed"] = json!(executed);
    result["scope"] = json!("isolated");
    Ok(result)
}
