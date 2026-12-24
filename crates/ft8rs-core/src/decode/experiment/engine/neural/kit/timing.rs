//! Per-call wall time. Spans may be nested and may overlap across searches.
use serde::Serialize;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Instant,
};
#[derive(Default, Serialize)]
struct Interval {
    count: usize,
    ms: f64,
    first_ms: f64,
    last_ms: f64,
}
struct Book {
    origin: Instant,
    rows: Mutex<BTreeMap<&'static str, Interval>>,
}

#[derive(Clone, Default)]
pub(crate) struct Clock(Option<Arc<Book>>);
#[must_use]
pub(crate) struct Span(Option<(Arc<Book>, &'static str, Instant)>);

impl Clock {
    pub fn start(origin: Instant) -> Self {
        Self(Some(Arc::new(Book {
            origin,
            rows: Mutex::default(),
        })))
    }
    pub fn span(&self, name: &'static str) -> Span {
        Span(
            self.0
                .as_ref()
                .map(|log| (log.clone(), name, Instant::now())),
        )
    }
    pub fn snapshot(&self) -> serde_json::Value {
        if let Some(log) = &self.0 {
            serde_json::json!(&*log.rows.lock().unwrap())
        } else {
            serde_json::Value::Null
        }
    }
}
impl Drop for Span {
    fn drop(&mut self) {
        let Some((log, name, at)) = self.0.take() else {
            return;
        };
        let end = Instant::now();
        let time = |t: Instant| t.saturating_duration_since(log.origin).as_secs_f64() * 1000.;
        let mut rows = log.rows.lock().unwrap();
        let row = rows.entry(name).or_default();
        if row.count == 0 || row.first_ms > time(at) {
            row.first_ms = time(at);
        }
        row.count += 1;
        row.last_ms = row.last_ms.max(time(end));
        row.ms += end.duration_since(at).as_secs_f64() * 1000.;
    }
}
