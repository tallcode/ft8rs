//! B25. The subscription loop is the sole writer of the observation
//! directory. B13 occupancy and Gate's aligned observations jointly close
//! v5 input. They do not gate a raw neural, graph or native-scan subscriber.
//! A wake is never a data transfer, and can safely be coalesced.
use super::*;
use std::sync::mpsc::TryRecvError;

struct Inputs {
    graph: Option<Front>,
    graph_published: bool,
    gate: Option<Burst>,
    failed: bool,
    started: bool,
}
impl Inputs {
    fn new(job: &Job) -> Self {
        Self {
            graph: None,
            graph_published: false,
            gate: job.neural.is_none().then(|| Burst {
                nodes: vec![],
                mapper: None,
            }),
            failed: false,
            started: false,
        }
    }

    fn graph_ready(&mut self, plan: Plan, d: &mut Directory, points: &[Node]) {
        if !self.graph_published {
            d.nodes(points);
            for source in plan.candidates().primary() {
                d.seal(source, 0, Ok(()));
            }
            self.graph_published = true;
        }
    }

    fn poll(&mut self, job: &Job, plan: Plan, d: &mut Directory, errors: &mut Vec<String>) {
        if self.started {
            return;
        }
        if self.graph.is_none() {
            if !self.graph_published {
                if let Ok(rows) = job.preview.try_recv() {
                    self.graph_ready(plan, d, &rows);
                }
            }
            match job.primary.try_recv() {
                Ok(front) => {
                    self.graph_ready(plan, d, &front.nodes);
                    self.graph = Some(front);
                }
                Err(TryRecvError::Disconnected) => {
                    if !self.graph_published {
                        for source in plan.candidates().primary() {
                            d.seal(source, 0, Err("owner_failed"));
                        }
                    }
                    errors.push("acquisition feed closed".into());
                    self.failed = true;
                    self.graph = Some(Front::prepare(vec![], &[], 0));
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if self.gate.is_none() {
            match job.neural.as_ref().unwrap().try_recv() {
                Ok(burst) => {
                    d.nodes(&burst.nodes);
                    for s in ["single", "wide"] {
                        d.seal(s, 0, Ok(()));
                    }
                    self.gate = Some(burst);
                }
                Err(TryRecvError::Disconnected) => {
                    for s in ["single", "wide"] {
                        d.seal(s, 0, Err("owner_failed"));
                    }
                    errors.push("gate feed closed".into());
                    self.failed = true;
                    self.gate = Some(Burst {
                        nodes: vec![],
                        mapper: None,
                    });
                }
                Err(TryRecvError::Empty) => {}
            }
        }
    }

    fn take(&mut self) -> Option<(Front, Burst)> {
        if self.started || self.graph.is_none() || self.gate.is_none() {
            return None;
        }
        self.started = true;
        if self.failed {
            return None;
        }
        Some((self.graph.take().unwrap(), self.gate.take().unwrap()))
    }
}

// The original v5 queue has its own eligibility, grouping and ordering.
// Each job is also indexed in the registry, without late observations
// changing the cutoff or adding work to this queue.
struct V5 {
    catalog: Catalog,
    jobs: Vec<usize>,
    mapper: Option<Box<dyn Mapper>>,
}
impl V5 {
    fn freeze(
        plan: Plan,
        front: Front,
        burst: Burst,
        d: &mut Directory,
        report: &mut Value,
    ) -> Result<Self, String> {
        #[cfg(not(any(test, feature = "receiver-lab")))]
        let _ = (&report,);
        let policy = plan.runtime.routing;
        let (catalog, occupied, agenda) = Catalog::extend(front, burst.nodes, policy);
        #[cfg(not(any(test, feature = "receiver-lab")))]
        let _ = (&agenda,);
        d.link(&catalog)?;
        // B33: v5/mod.rs Capture::finish normally lends Gate's RTEN pool
        // to this queue. The mixed routes own another pool and remain live.
        let limit = if plan.runtime.v5 && burst.mapper.is_some() {
            plan.runtime.pool_limit
        } else {
            0
        };
        let selection = if limit == 0 {
            agenda::Selection::default()
        } else {
            catalog.schedule(limit, &occupied)
        };
        let jobs: Vec<_> = selection.jobs.iter().map(|t| t.observation).collect();
        #[cfg(any(test, feature = "receiver-lab"))]
        {
            let directory_ids = d.agenda_ids(&jobs);
            #[cfg(any(test, feature = "receiver-lab"))]
            if crate::capture::enabled() {
                let mut v = catalog.snapshot(policy, &occupied, &agenda, &selection, limit);
                v["directory_ids"] = json!(directory_ids);
                #[cfg(any(test, feature = "receiver-lab"))]
                crate::capture::record("candidate_catalog", v);
            }
            report["routing"] = selection.stats(&agenda, policy, &occupied);
            report["routing"]["directory_ids"] = json!(directory_ids);
            report["catalog"] = catalog.stats(&jobs);
        }
        Ok(Self {
            catalog,
            jobs,
            mapper: burst.mapper,
        })
    }

    fn run(
        self,
        frame: &Frame<'_>,
        plan: Plan,
        models: &Models,
        deadline: Instant,
        events: mpsc::Sender<Event>,
    ) -> Result<Value, String> {
        if Instant::now() >= deadline {
            return Err("v5 deadline before execution".into());
        }
        let cpu = crate::cpu::Cpu::start();
        let engine = match self.mapper {
            Some(m) => m,
            None => models.independent(frame, plan.runtime.rten_threads)?,
        };
        let work: Vec<_> = self.jobs.iter().map(|&i| &self.catalog.nodes[i]).collect();
        let mut out = soft::dispatch(frame, plan, deadline, &work, &*engine, &events)?;
        out["cpu_ms"] = json!(cpu.ms());
        Ok(out)
    }
}

struct Native {
    source: &'static str,
    owner: &'static str,
    scan: u16,
    await_misses: bool,
    log: Option<Value>,
}

impl Native {
    fn poll(&mut self, job: &Job, d: &mut Directory) {
        self.poll_scan(job, d);
        let Some(log) = &mut self.log else { return };
        if !self.await_misses || d.misses_ready(self.source, self.scan).is_some() {
            return;
        }
        let Some(result) = job
            .native
            .as_ref()
            .map_or(Some(Err("owner_missing")), |bus| {
                bus.peek_misses(self.owner, usize::from(self.scan))
            })
        else {
            return;
        };
        let outcomes = result.as_ref().map_err(|&e| e).and_then(|scan| {
            scan.completed
                .as_deref()
                .filter(|r| r.len() == scan.points.len())
                .ok_or("invalid_native_outcomes")
        });
        log["miss_status"] = json!(outcomes.err().unwrap_or("ready"));
        d.seal_misses(self.source, self.scan, outcomes);
    }

    fn poll_scan(&mut self, job: &Job, d: &mut Directory) {
        if self.log.is_some() {
            return;
        }
        let (name, n) = (self.source, self.scan);
        let Some(result) = job
            .native
            .as_ref()
            .map_or(Some(Err("owner_missing")), |bus| {
                bus.peek(self.owner, usize::from(n))
            })
        else {
            return;
        };
        self.log = Some(match result {
            Ok(scan) => {
                let accepted = d.append_native(name, n, &scan);
                json!({"source":name,"scan":n,"status":"ready","pass":scan.pass,
                    "band":scan.band,"phase":scan.phase,"agc":scan.agc,
                    "observed":scan.points.len(),"accepted":accepted})
            }
            Err(reason) => {
                d.seal(name, n, Err(reason));
                json!({"source":name,"scan":n,"status":reason,"observed":0,"accepted":0})
            }
        });
    }
}

impl Job {
    pub(crate) fn run(
        self,
        plan: Plan,
        start: Instant,
        frame: &Frame<'_>,
        models: &Models,
        events: Option<mpsc::Sender<Event>>,
    ) -> Value {
        let cpu = crate::cpu::Cpu::start();
        let deadline = start + Duration::from_millis(plan.execution().unwrap().nn_ms);
        let deadline = self
            .native
            .as_ref()
            .map_or(deadline, |slot| slot.limit(deadline));
        let mut report = json!({"status":"ok"});
        let mut directory = Directory::default();
        let mut inputs = Inputs::new(&self);
        let mut errors = Vec::<String>::new();
        let mut scans: Vec<_> = plan
            .runtime
            .routes
            .map(|r| r.subscriptions())
            .unwrap_or_default()
            .into_iter()
            .map(|(source, owner, _, scan)| Native {
                source,
                owner,
                scan,
                await_misses: plan
                    .runtime
                    .routes
                    .is_some_and(|r| r.needs_misses(source, scan)),
                log: None,
            })
            .collect();
        let ex = self.exchange.as_deref();
        if let Some(ex) = ex {
            ex.subscribe(self.wake.clone());
        }
        if let Some(slot) = self.native.as_ref().filter(|_| !scans.is_empty()) {
            slot.subscribe(self.wake.clone());
        }
        let mut dispatch = plan
            .runtime
            .routes
            .filter(|_| events.is_some())
            .map(|r| r.dispatch());
        if dispatch.is_some() && ex.is_none() {
            errors.push("missing route exchange".into());
            dispatch = None;
        }
        let mut raw: Vec<_> = plan
            .runtime
            .stack
            .raw_sources()
            .filter(|_| plan.neural.is_some())
            .collect();
        if !raw.is_empty() && ex.is_none() {
            errors.push("missing raw exchange".into());
            raw.clear();
        }

        std::thread::scope(|scope| {
            let mut v5 = None;
            let mut install = None;
            if let Some(ex) = ex.filter(|_| {
                Instant::now() < deadline
                    && plan.neural.is_none()
                    && dispatch.is_some()
                    && plan.runtime.routes.is_some_and(|r| r.needs_model())
            }) {
                // Loading independent weights must not block traditional rows.
                install = Some(scope.spawn(move || {
                    let workers = plan.runtime.rten_threads;
                    match models.weights(workers) {
                        Ok(weights) => {
                            ex.install(weights.model.clone(), workers);
                            Ok(())
                        }
                        Err(e) => {
                            ex.fail_model();
                            Err(e)
                        }
                    }
                }));
            }
            while Instant::now() < deadline {
                inputs.poll(&self, plan, &mut directory, &mut errors);
                if let Some(ex) = ex {
                    raw.retain(|&k| {
                        if let Some(points) = ex.published(k) {
                            directory.append_raw(k, points);
                            false
                        } else {
                            true
                        }
                    });
                }
                for scan in &mut scans {
                    scan.poll(&self, &mut directory);
                }
                if let Some((front, burst)) = inputs.take() {
                    report["inputs_ms"] = json!(ms(start));
                    match V5::freeze(plan, front, burst, &mut directory, &mut report) {
                        Ok(queue) => {
                            if queue.mapper.is_none() {
                                assert!(queue.jobs.is_empty());
                                report["work"] = json!({"status":"disabled_gate_pool","cpu_ms":0.,"attempted":0});
                            } else if let Some(tx) =
                                events.as_ref().filter(|_| plan.runtime.v5).cloned()
                            {
                                // With NN absent, route and pool inference
                                // share one cold model load. Only the consumer
                                // needing those assets waits for completion.
                                let loader = install.take();
                                v5 = Some(scope.spawn(move || {
                                    if let Some(worker) = loader {
                                        worker
                                            .join()
                                            .map_err(|_| String::from("model loader panicked"))??;
                                    }
                                    queue.run(frame, plan, models, deadline, tx)
                                }));
                            }
                        }
                        Err(e) => errors.push(e),
                    }
                }
                // Recheck arrivals after *each* route. Ready publishing
                // subscribers have precedence over observation-only work.
                if let (Some(dispatch), Some(ex), Some(tx)) = (&mut dispatch, ex, events.as_ref()) {
                    if Instant::now() < deadline
                        && dispatch.advance(ex, &mut directory, frame, deadline, tx)
                    {
                        continue;
                    }
                }
                if inputs.started
                    && scans.iter().all(|s| s.log.is_some())
                    && dispatch.as_ref().is_none_or(|d| d.finished())
                {
                    break;
                }
                // No ready work. Publications before or during this wait
                // leave one signal. Every wake polls every unfinished source.
                if self
                    .signals
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .is_err()
                {
                    break;
                }
            }
            if let Some(worker) = v5 {
                match worker.join() {
                    Ok(Ok(value)) => report["work"] = value,
                    Ok(Err(error)) => errors.push(error),
                    Err(_) => errors.push("v5 worker panicked".into()),
                }
            }
            if let Some(loader) = install {
                match loader.join() {
                    Ok(Ok(())) => (),
                    Ok(Err(error)) => errors.push(error),
                    Err(_) => errors.push("route model loader panicked".into()),
                }
            }
        });
        if let Some(dispatch) = dispatch {
            errors.extend(dispatch.report(&mut report));
        }
        if !raw.is_empty() {
            // Optional sources that no route requested are diagnostic only.
            // Include whatever arrived without extending the deadline.
            for &k in &raw {
                if let Some(points) = ex.and_then(|e| e.published(k)) {
                    directory.append_raw(k, points);
                }
            }
        }
        report["native_scans"] = json!(scans
            .iter()
            .map(|s| s
                .log
                .clone()
                .unwrap_or_else(|| json!({"source":s.source,"scan":s.scan,"status":"deadline"})))
            .collect::<Vec<_>>());
        report["directory"] = directory.summary();
        if !inputs.started || Instant::now() >= deadline {
            errors.push("candidate deadline".into());
        }
        if !errors.is_empty() {
            report["error"] = json!(errors.join(" / "));
            report["status"] = json!("isolated_error");
        }
        report["cpu_ms"] = json!(cpu.ms() + report["work"]["cpu_ms"].as_f64().unwrap_or_default());
        report["end_ms"] = json!(ms(start));
        report["over_budget"] = json!(Instant::now() >= deadline);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{Lane, Slot, Stage};

    #[test]
    fn b25_original_ranks_are_visible_before_only_explicit_misses_are_released() {
        let (mut job, _, _) = Job::channels(false);
        let slot = Slot::default();
        job.native = Some(slot.clone());
        let lane = Lane::jtdx(true);
        let mut scan = Native {
            source: "native_agc",
            owner: "agc",
            scan: 0,
            await_misses: true,
            log: None,
        };
        let mut d = Directory::default();
        slot.drive(lane, Stage::Finish, || {
            lane.round(1, 0);
            lane.peaks([
                (400., 0., 0.),
                (420., 0., 3.),
                (440., 0., 2.),
                (460., 0., 1.),
            ]);
            scan.poll(&job, &mut d);
            assert_eq!(d.state("native_agc", 0), Some(Ok(())));
            assert_eq!(d.misses_ready("native_agc", 0), None);
            assert_eq!(lane.candidate(1, || Some(())), Some(()));
            assert_eq!(lane.candidate(2, || None::<()>), None);
        });
        scan.poll(&job, &mut d);
        assert_eq!(d.misses_ready("native_agc", 0), Some(Ok(())));
        let ranks = d
            .source("native_agc")
            .map(|r| (r.index, d.missed(r.source, r.scan, r.index)))
            .collect::<Vec<_>>();
        assert_eq!(ranks, vec![(1, false), (2, true), (3, false)]);
    }

    #[test]
    fn b25_deferred_occupancy_and_late_sources_preserve_exact_catalog_links() {
        struct InputMapper;
        impl Mapper for InputMapper {
            fn map(
                &self,
                _: &[&Node],
                _: bool,
                _: Instant,
            ) -> Result<Vec<crate::pool::Mapping>, String> {
                panic!("this test schedules without executing")
            }
        }
        let plan = Plan::parse(include_str!("../configs/current.json")).unwrap();
        let (mut job, source, gate) = Job::channels(true);
        let slot = Slot::default();
        let lane = Lane::jtdx(true);
        let mut scan = Native {
            source: "native_agc",
            owner: "agc",
            scan: 0,
            await_misses: false,
            log: None,
        };
        job.native = Some(slot.clone());
        slot.subscribe(job.wake.clone());
        let mut table = Directory::default();
        let mut inbox = Inputs::new(&job);
        let mut failures = vec![];
        assert!(slot.peek("agc", 0).is_none());
        slot.drive(lane, Stage::Finish, || {
            lane.round(4, 1);
            lane.scan_agc(true, true);
            lane.peaks([(501., 0.1, 0.), (502., 0.2, 3.)]);
        });
        job.signals.try_recv().unwrap();
        scan.poll(&job, &mut table);
        let native = table.source("native_agc").next().unwrap();
        assert_eq!((native.id, native.index, native.view), (0, 1, 0));
        assert!(matches!(
            native.detector,
            Detector::Native {
                pass: 4,
                band: 1,
                agc_bail: Some(true),
                effective_agc: Some(false),
                ..
            }
        ));
        assert!(matches!(slot.peek("agc", 1), Some(Err("not_triggered"))));
        let nodes = vec![Node::graph(SyncOrigin::Plus, 0, 42, 502., 0.2, 3.)];
        source.publish(&nodes);
        inbox.poll(&job, plan, &mut table, &mut failures);
        assert_eq!(table.state("plus", 0), Some(Ok(())));
        assert!(inbox.take().is_none());
        source.send(nodes).unwrap();
        inbox.poll(&job, plan, &mut table, &mut failures);
        assert!(inbox.take().is_none());
        assert!(gate
            .unwrap()
            .try_send(Burst {
                nodes: vec![],
                mapper: Some(Box::new(InputMapper))
            })
            .is_ok());
        inbox.poll(&job, plan, &mut table, &mut failures);
        let (front, burst) = inbox.take().unwrap();
        let mut report = json!({});
        let queue = V5::freeze(plan, front, burst, &mut table, &mut report).unwrap();
        assert_eq!(queue.jobs, vec![0]);
        assert_eq!(table.agenda_ids(&queue.jobs), vec![1]);
        assert_eq!(report["routing"]["directory_ids"], json!([1]));
        assert!(failures.is_empty());
    }
}
