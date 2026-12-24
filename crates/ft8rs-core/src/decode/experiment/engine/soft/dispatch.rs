//! Blind feed adapter. Use B11's existing soft value, native blind
//! kernel, CRC, re-encoding, type and raw-wave checks. Only the ordinary
//! event receiver is exposed. Cells never enter A7, AP or residual seeds.
use super::*;
use crate::{
    pool::{Mapper, Node},
    Event,
};
use std::{collections::BTreeMap, sync::mpsc::Sender};

pub(crate) fn dispatch(
    frame: &super::super::Frame<'_>,
    plan: Plan,
    deadline: Instant,
    jobs: &[&Node],
    mapper: &dyn Mapper,
    events: &Sender<Event>,
) -> Result<Value, String> {
    let begin = Instant::now();
    let mut check = Check::v5(frame.raw(), deadline, plan);
    check.use_registered();
    let decoder = plan.runtime.pool_decoder;
    let mut logs = Vec::new();
    let (mut attempts, mut hits, mut fresh, mut votes, mut paired, mut identical) =
        (0, 0, 0, 0, 0, 0);
    let mut max_delta = 0f32;
    let mut statuses = BTreeMap::new();
    let mut first = None;
    'batch: for (batch, chunk) in jobs.chunks(16).enumerate() {
        if Instant::now() >= deadline {
            break;
        }
        let mappings = mapper.map(chunk, plan.runtime.reuse_v5, deadline)?;
        attempts += chunk.len();
        for item in mappings {
            if Instant::now() >= deadline {
                break 'batch;
            }
            let node = chunk.get(item.local).ok_or("mapper origin")?;
            if item.reused {
                hits += 1
            } else {
                fresh += 1
            }
            if let Some(v) = &node.value {
                paired += 1;
                identical += usize::from(
                    v.iter()
                        .zip(item.values)
                        .all(|(a, b)| a.to_bits() == b.to_bits()),
                );
                for (a, b) in v.iter().zip(item.values) {
                    max_delta = max_delta.max((a - b).abs())
                }
            }
            let i = batch * 16 + item.local;
            let Some(input) = Soft::new(item.values.map(f64::from)) else {
                let status = fec::Outcome::NoMetric;
                *statuses.entry(format!("{status:?}")).or_insert(0) += 1;
                logs.push(json!([i, item.f, item.dt, null, status, item.reused]));
                continue;
            };
            let fix = Fix {
                f: item.f,
                dt: item.dt,
                band: 0,
                start: ((item.dt + 0.5) * 200.).round() as isize,
            };
            let word = check
                .port
                .blind(crate::plan::Route::Primary, decoder, &input);
            #[cfg(any(test, feature = "receiver-lab"))]
            if crate::capture::enabled() {
                crate::capture::f64s(
                    "graph_fec",
                    &input.values,
                    json!({"path":"pool","job":i,"id":input.id,"fec":decoder,"word":word,"src":node.src.name(),"index":node.index,"view":node.view,"reused":item.reused}),
                );
            }
            let (status, message) = if let Some(word) = word {
                let result = check.verify_word(&word, fix);
                (result.status, result.message)
            } else {
                (fec::Outcome::NoWord, None)
            };
            *statuses.entry(format!("{status:?}")).or_insert(0) += 1;
            logs.push(json!([i, item.f, item.dt, input.id, status, item.reused]));
            if let Some(m) = message {
                first.get_or_insert_with(|| crate::ms(begin));
                events
                    .send(Event {
                        m,
                        via: format!("v5/{}/{decoder:?}", node.src.name()),
                        at: 0.,
                        ci: Some(i),
                        hi: Some(node.index),
                        native_source: None,
                        duplicate: false,
                    })
                    .map_err(|_| "delivery closed")?;
                votes += 1;
            }
        }
    }
    Ok(
        json!({"inferred":fresh,"reused":hits,"attempted":attempts,"accepted":votes,"status":statuses,
        "paired":paired,"bit_equal":identical,"max_delta":max_delta,"decoder":decoder,"records":logs,
        "fits":[check.fits,check.hits],"elapsed_ms":crate::ms(begin),"first_ms":first,"timed_out":Instant::now()>=deadline}),
    )
}
