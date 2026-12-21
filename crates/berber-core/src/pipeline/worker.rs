use std::collections::{HashSet, VecDeque};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};

use super::{Cancel, Env, Event, Outcome, Pipeline};
use crate::remove::{self, Removed};
use crate::store::JobStatus;
use crate::{Failure, Paths, Result, Settings, Store, Tools};

/// Runs queued streams through a [`Pipeline`] one at a time on a background thread.
pub struct Worker {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    idle: Condvar,
    events: Sender<Event>,
    paths: Paths,
    stages: Vec<&'static str>,
    /// Whether to start waiting streams from the database whenever the queue runs dry.
    auto: bool,
}

#[derive(Default)]
struct State {
    queue: VecDeque<i64>,
    current: Option<(i64, Cancel)>,
    shutdown: bool,
    /// Streams that could not be run at all, so picking them up again would only loop.
    unrunnable: HashSet<i64>,
}

impl Worker {
    /// Opens its own database connection and puts work left `running` by an earlier crash back to `pending`.
    /// Settings are read again for each stream, so changes saved meanwhile apply to the next one.
    pub fn spawn(paths: Paths, pipeline: Pipeline) -> Result<(Self, Receiver<Event>)> {
        Self::start(paths, pipeline, false)
    }

    /// Like [`Worker::spawn`], and whenever nothing is queued it also starts the oldest
    /// stream the database has waiting, as [`Store::waiting_streams`] lists them. Missing
    /// tools are downloaded when a stream needs them.
    pub fn spawn_auto(paths: Paths, pipeline: Pipeline) -> Result<(Self, Receiver<Event>)> {
        Self::start(paths, pipeline, true)
    }

    fn start(paths: Paths, pipeline: Pipeline, auto: bool) -> Result<(Self, Receiver<Event>)> {
        let (events, receiver) = mpsc::channel();
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            wake: Condvar::new(),
            idle: Condvar::new(),
            events,
            paths: paths.clone(),
            stages: pipeline.stage_names(),
            auto,
        });
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread = thread::spawn({
            let shared = shared.clone();
            move || {
                let setup = || -> Result<_> {
                    let store = Store::open(&paths.db_path())?;
                    store.reset_running()?;
                    let mut tools = Tools::new(&paths)?;
                    if auto {
                        tools = tools.self_installing();
                    }
                    Settings::load(&paths.config_path())?;
                    Ok((store, tools))
                };
                let (store, tools) = match setup() {
                    Ok(setup) => setup,
                    Err(err) => {
                        let _ = ready_tx.send(Err(err));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(()));
                work(&shared, &pipeline, &store, &paths, &tools);
            }
        });
        match ready_rx.recv() {
            Ok(ready) => ready?,
            Err(_) => match thread.join() {
                Err(panic) => std::panic::resume_unwind(panic),
                Ok(()) => unreachable!("worker thread exited without reporting setup"),
            },
        }
        let worker = Self {
            shared,
            thread: Some(thread),
        };
        Ok((worker, receiver))
    }

    /// Adds the stream to the end of the queue. Returns false if it is already queued or running.
    pub fn enqueue(&self, stream_id: i64) -> bool {
        let mut state = self.state();
        let running = matches!(state.current, Some((id, _)) if id == stream_id);
        if running || state.queue.contains(&stream_id) {
            return false;
        }
        state.queue.push_back(stream_id);
        self.shared.wake.notify_one();
        true
    }

    /// Stops the stream if it is running, or takes it off the queue and marks it stopped so
    /// it is not started on its own. Returns false if it was neither running nor waiting.
    pub fn cancel(&self, stream_id: i64) -> bool {
        let mut state = self.state();
        if let Some((id, cancel)) = &state.current
            && *id == stream_id
        {
            cancel.cancel();
            return true;
        }
        let queued = match state.queue.iter().position(|&id| id == stream_id) {
            Some(index) => state.queue.remove(index).is_some(),
            None => false,
        };
        if !queued && !self.shared.auto {
            return false;
        }
        let stopped = Store::open(&self.shared.paths.db_path())
            .and_then(|store| store.stop_queued(stream_id, &self.shared.stages))
            .unwrap_or(false);
        drop(state);
        if !queued && !stopped {
            return false;
        }
        let _ = self.shared.events.send(Event::StreamCancelled {
            stream_id,
            stage: None,
        });
        true
    }

    pub fn remover(&self) -> Remover {
        Remover {
            shared: self.shared.clone(),
        }
    }

    /// Cancels the running stream, drops the queue and waits for the thread to finish.
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        {
            let mut state = self.state();
            state.shutdown = true;
            state.queue.clear();
            if let Some((_, cancel)) = &state.current {
                cancel.cancel();
            }
            self.shared.wake.notify_one();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.shared.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Removes streams the worker may be running or have queued, as [`remove::stream`] does.
#[derive(Clone)]
pub struct Remover {
    shared: Arc<Shared>,
}

impl Remover {
    /// Takes the stream off the queue, or cancels it and waits until it has stopped, then
    /// removes it while the worker is kept from starting it again. Blocks until done.
    pub fn remove_stream(&self, stream_id: i64) -> Result<Removed> {
        let shared = &self.shared;
        let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        let queued = match state.queue.iter().position(|&id| id == stream_id) {
            Some(index) => state.queue.remove(index).is_some(),
            None => false,
        };
        if let Some((id, cancel)) = &state.current
            && *id == stream_id
        {
            cancel.cancel();
        }
        while matches!(&state.current, Some((id, _)) if *id == stream_id) {
            state = shared.idle.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        state.unrunnable.remove(&stream_id);
        if queued {
            let _ = shared.events.send(Event::StreamCancelled {
                stream_id,
                stage: None,
            });
        }
        let store = Store::open(&shared.paths.db_path())?;
        remove::stream(&store, &shared.paths, stream_id)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}

fn work(shared: &Shared, pipeline: &Pipeline, store: &Store, paths: &Paths, tools: &Tools) {
    loop {
        let (stream_id, cancel) = {
            let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if state.shutdown {
                    return;
                }
                let next = state.queue.pop_front().or_else(|| {
                    shared
                        .auto
                        .then(|| store.waiting_streams().unwrap_or_default())?
                        .into_iter()
                        .find(|id| !state.unrunnable.contains(id))
                });
                if let Some(id) = next {
                    let cancel = Cancel::default();
                    state.current = Some((id, cancel.clone()));
                    break (id, cancel);
                }
                state = shared.wake.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        };
        let mut send = |event| {
            let _ = shared.events.send(event);
        };
        let run = Settings::load(&paths.config_path()).and_then(|settings| {
            let env = Env {
                store,
                paths,
                tools,
                settings: &settings,
            };
            pipeline.run_stream(env, stream_id, &cancel, &mut send)
        });
        let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        state.current = None;
        shared.idle.notify_all();
        match run {
            Err(err) => {
                state.unrunnable.insert(stream_id);
                send(Event::StreamFailed {
                    stream_id,
                    stage: None,
                    error: Failure::from(&err),
                });
            }
            // Quitting is not the user stopping the stream: it carries on next time.
            Ok(Outcome::Cancelled { stage }) if state.shutdown => {
                let _ = store.set_job_status(stream_id, stage, JobStatus::Pending, None);
            }
            Ok(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::super::tests::fake;
    use super::*;
    use crate::Source;
    use crate::store::{JobStatus, StreamStatus};

    const TIMEOUT: Duration = Duration::from_secs(10);

    fn setup(count: usize) -> (tempfile::TempDir, Paths, Vec<i64>) {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::portable(home.path());
        let store = Store::open(&paths.db_path()).unwrap();
        let ids = (0..count)
            .map(|n| {
                let source = Source::Twitch {
                    vod_id: n.to_string(),
                };
                store.add_stream(&source).unwrap().stream.id
            })
            .collect();
        (home, paths, ids)
    }

    fn next(events: &Receiver<Event>) -> Event {
        events.recv_timeout(TIMEOUT).expect("no event from worker")
    }

    #[test]
    fn runs_the_queue_in_order_and_cancels_queued_streams() {
        let (_home, paths, ids) = setup(3);
        let [one, two, three] = ids[..] else { panic!() };
        let log = Arc::new(Mutex::new(Vec::new()));
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let gate = Mutex::new(gate_rx);
        let pipeline = Pipeline::new(vec![fake("a", &log, move |_| {
            gate.lock().unwrap().recv().unwrap();
            Ok(())
        })]);
        let (worker, events) = Worker::spawn(paths.clone(), pipeline).unwrap();

        assert!(worker.enqueue(one));
        assert!(worker.enqueue(two));
        assert!(worker.enqueue(three));
        assert!(!worker.enqueue(two));
        assert_eq!(
            next(&events),
            Event::StageStarted {
                stream_id: one,
                stage: "a"
            }
        );
        assert!(!worker.enqueue(one), "already running");
        assert!(worker.cancel(two));
        assert!(!worker.cancel(two));
        gate_tx.send(()).unwrap();
        gate_tx.send(()).unwrap();

        let mut seen = Vec::new();
        while seen.iter().filter(|e: &&Event| e.is_terminal()).count() < 3 {
            seen.push(next(&events));
        }
        assert_eq!(
            seen,
            [
                Event::StreamCancelled {
                    stream_id: two,
                    stage: None
                },
                Event::StageFinished {
                    stream_id: one,
                    stage: "a"
                },
                Event::StreamFinished { stream_id: one },
                Event::StageStarted {
                    stream_id: three,
                    stage: "a"
                },
                Event::StageFinished {
                    stream_id: three,
                    stage: "a"
                },
                Event::StreamFinished { stream_id: three },
            ]
        );
        assert_eq!(*log.lock().unwrap(), ["a", "a"]);
        worker.shutdown();

        let store = Store::open(&paths.db_path()).unwrap();
        let status = |id| store.stream(id).unwrap().unwrap().status;
        assert_eq!(status(one), StreamStatus::Done);
        assert_eq!(status(two), StreamStatus::Queued);
        assert_eq!(status(three), StreamStatus::Done);
        assert_eq!(store.jobs(two).unwrap()[0].status, JobStatus::Cancelled);
        assert!(store.waiting_streams().unwrap().is_empty());
    }

    #[test]
    fn cancels_the_running_stream_and_reports_failures() {
        let (_home, paths, ids) = setup(1);
        let log = Arc::new(Mutex::new(Vec::new()));
        let pipeline = Pipeline::new(vec![fake("wait", &log, |ctx| {
            ctx.progress(0.5, Some(crate::Message::MeasuringLoudness))?;
            while !ctx.cancelled() {
                thread::sleep(Duration::from_millis(5));
            }
            ctx.check_cancelled()
        })]);
        let (worker, events) = Worker::spawn(paths.clone(), pipeline).unwrap();

        worker.enqueue(ids[0]);
        assert!(matches!(next(&events), Event::StageStarted { .. }));
        assert_eq!(
            next(&events),
            Event::Progress {
                stream_id: ids[0],
                stage: "wait",
                fraction: 0.5,
                message: Some(crate::Message::MeasuringLoudness)
            }
        );
        assert!(worker.cancel(ids[0]));
        assert_eq!(
            next(&events),
            Event::StreamCancelled {
                stream_id: ids[0],
                stage: Some("wait")
            }
        );

        worker.enqueue(404);
        assert_eq!(
            next(&events),
            Event::StreamFailed {
                stream_id: 404,
                stage: None,
                error: Failure {
                    kind: crate::ErrorKind::StreamNotFound,
                    message: "no stream #404".into()
                }
            }
        );
        worker.shutdown();

        let store = Store::open(&paths.db_path()).unwrap();
        let job = &store.jobs(ids[0]).unwrap()[0];
        assert_eq!((job.status, job.progress), (JobStatus::Cancelled, 0.5));
    }

    #[test]
    fn shutdown_stops_the_running_stream() {
        let (_home, paths, ids) = setup(2);
        let log = Arc::new(Mutex::new(Vec::new()));
        let pipeline = Pipeline::new(vec![fake("wait", &log, |ctx| {
            while !ctx.cancelled() {
                thread::sleep(Duration::from_millis(5));
            }
            ctx.check_cancelled()
        })]);
        let (worker, events) = Worker::spawn(paths.clone(), pipeline).unwrap();
        worker.enqueue(ids[0]);
        worker.enqueue(ids[1]);
        assert!(matches!(next(&events), Event::StageStarted { .. }));
        worker.shutdown();
        let rest: Vec<Event> = events.try_iter().collect();
        assert_eq!(
            rest,
            [Event::StreamCancelled {
                stream_id: ids[0],
                stage: Some("wait")
            }]
        );
        assert_eq!(*log.lock().unwrap(), ["wait"]);
        let store = Store::open(&paths.db_path()).unwrap();
        assert_eq!(store.jobs(ids[0]).unwrap()[0].status, JobStatus::Pending);
        assert_eq!(store.waiting_streams().unwrap(), ids);
    }

    /// The streams that start: waits up to ten seconds for each of the first `expected`,
    /// then until nothing more happens for a moment.
    fn started(events: &Receiver<Event>, expected: usize) -> Vec<i64> {
        let mut started = Vec::new();
        loop {
            let wait = if started.len() < expected {
                Duration::from_secs(10)
            } else {
                Duration::from_millis(300)
            };
            let Ok(event) = events.recv_timeout(wait) else {
                return started;
            };
            if let Event::StageStarted { stream_id, .. } = event {
                started.push(stream_id);
            }
        }
    }

    #[test]
    fn auto_worker_runs_waiting_streams_oldest_first_and_skips_stopped_ones() {
        let (_home, paths, ids) = setup(4);
        let store = Store::open(&paths.db_path()).unwrap();
        store
            .set_stream_status(ids[1], StreamStatus::Done, None)
            .unwrap();
        store.stop_queued(ids[2], &["a"]).unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let pipeline = Pipeline::new(vec![fake("a", &log, |_| Ok(()))]);

        let (worker, events) = Worker::spawn_auto(paths.clone(), pipeline).unwrap();
        assert_eq!(started(&events, 2), [ids[0], ids[3]]);
        let status = |id| store.stream(id).unwrap().unwrap().status;
        assert_eq!(status(ids[0]), StreamStatus::Done);
        assert_eq!(status(ids[2]), StreamStatus::Queued);
        assert_eq!(status(ids[3]), StreamStatus::Done);

        assert!(worker.enqueue(ids[2]));
        assert_eq!(started(&events, 1), [ids[2]]);
        worker.shutdown();
    }

    #[test]
    fn auto_worker_moves_on_after_a_failure_and_leaves_cancelled_streams() {
        let (_home, paths, ids) = setup(3);
        let log = Arc::new(Mutex::new(Vec::new()));
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let gate = Mutex::new(gate_rx);
        let first = ids[0];
        let pipeline = Pipeline::new(vec![fake("a", &log, move |ctx| {
            if ctx.stream().id == first {
                return Err(crate::Error::StreamNotFound(0));
            }
            while !ctx.cancelled() {
                if gate.lock().unwrap().try_recv().is_ok() {
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(5));
            }
            ctx.check_cancelled()
        })]);

        let (worker, events) = Worker::spawn_auto(paths.clone(), pipeline).unwrap();
        let mut seen = Vec::new();
        while !matches!(seen.last(), Some(Event::StageStarted { stream_id, .. }) if *stream_id == ids[1])
        {
            seen.push(next(&events));
        }
        assert!(matches!(seen[1], Event::StreamFailed { stream_id, .. } if stream_id == ids[0]));
        assert!(worker.cancel(ids[2]), "waiting in the database");
        assert!(worker.cancel(ids[1]));
        assert!(started(&events, 0).is_empty());
        drop(gate_tx);
        worker.shutdown();

        let store = Store::open(&paths.db_path()).unwrap();
        let status = |id| store.stream(id).unwrap().unwrap().status;
        assert_eq!(status(ids[0]), StreamStatus::Failed);
        assert_eq!(status(ids[1]), StreamStatus::Queued);
        assert_eq!(store.jobs(ids[1]).unwrap()[0].status, JobStatus::Cancelled);
        assert_eq!(store.jobs(ids[2]).unwrap()[0].status, JobStatus::Cancelled);
        assert!(store.waiting_streams().unwrap().is_empty());
    }

    #[test]
    fn removing_a_running_stream_stops_it_first() {
        let (_home, paths, ids) = setup(1);
        let id = ids[0];
        let store = Store::open(&paths.db_path()).unwrap();
        std::fs::create_dir_all(paths.stream_dir_path(id)).unwrap();
        std::fs::write(paths.transcript_path(id), "{}").unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let pipeline = Pipeline::new(vec![fake("wait", &log, |ctx| {
            while !ctx.cancelled() {
                thread::sleep(Duration::from_millis(5));
            }
            thread::sleep(Duration::from_millis(50));
            ctx.check_cancelled()
        })]);
        let (worker, events) = Worker::spawn(paths.clone(), pipeline).unwrap();
        worker.enqueue(id);
        assert!(matches!(next(&events), Event::StageStarted { .. }));
        assert_eq!(
            store.stream(id).unwrap().unwrap().status,
            StreamStatus::Running
        );

        let remover = worker.remover();
        let removing = thread::spawn(move || remover.remove_stream(id));
        let removed = removing.join().unwrap().unwrap();
        assert!(removed.freed > 0);
        assert_eq!(
            next(&events),
            Event::StreamCancelled {
                stream_id: id,
                stage: Some("wait")
            }
        );
        assert!(store.stream(id).unwrap().is_none());
        assert!(store.jobs(id).unwrap().is_empty());
        assert!(!paths.stream_dir_path(id).exists());

        assert!(worker.enqueue(id));
        assert!(matches!(next(&events), Event::StreamFailed { .. }));
        worker.shutdown();
        assert!(!paths.stream_dir_path(id).exists(), "not made again");
    }

    #[test]
    fn removing_a_queued_stream_takes_it_off_the_queue() {
        let (_home, paths, ids) = setup(2);
        let [first, second] = ids[..] else { panic!() };
        let log = Arc::new(Mutex::new(Vec::new()));
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let gate = Mutex::new(gate_rx);
        let pipeline = Pipeline::new(vec![fake("a", &log, move |_| {
            let _ = gate.lock().unwrap().recv();
            Ok(())
        })]);
        let (worker, events) = Worker::spawn(paths.clone(), pipeline).unwrap();
        worker.enqueue(first);
        worker.enqueue(second);
        assert!(matches!(
            next(&events),
            Event::StageStarted { stream_id, .. } if stream_id == first
        ));

        worker.remover().remove_stream(second).unwrap();
        assert_eq!(
            next(&events),
            Event::StreamCancelled {
                stream_id: second,
                stage: None
            }
        );
        drop(gate_tx);
        while !next(&events).is_terminal() {}
        assert!(events.recv_timeout(Duration::from_millis(300)).is_err());
        worker.shutdown();
        assert_eq!(*log.lock().unwrap(), ["a"], "the removed stream never ran");
        let store = Store::open(&paths.db_path()).unwrap();
        assert!(store.stream(second).unwrap().is_none());
        assert_eq!(
            store.stream(first).unwrap().unwrap().status,
            StreamStatus::Done
        );
    }

    #[test]
    fn startup_resets_interrupted_jobs() {
        let (_home, paths, ids) = setup(1);
        let store = Store::open(&paths.db_path()).unwrap();
        store.ensure_jobs(ids[0], &["a"]).unwrap();
        store
            .set_job_status(ids[0], "a", JobStatus::Running, None)
            .unwrap();
        store
            .set_stream_status(ids[0], StreamStatus::Running, None)
            .unwrap();

        let (worker, _events) = Worker::spawn(paths, Pipeline::new(Vec::new())).unwrap();
        assert_eq!(store.jobs(ids[0]).unwrap()[0].status, JobStatus::Pending);
        assert_eq!(
            store.stream(ids[0]).unwrap().unwrap().status,
            StreamStatus::Queued
        );
        worker.shutdown();
    }

    #[test]
    fn each_stream_runs_with_the_settings_saved_before_it_starts() {
        let (_home, paths, ids) = setup(2);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::new(Mutex::new(Vec::new()));
        let record = seen.clone();
        let pipeline = Pipeline::new(vec![fake("a", &log, move |ctx| {
            record.lock().unwrap().push(ctx.settings().profile);
            Ok(())
        })]);
        let (worker, events) = Worker::spawn(paths.clone(), pipeline).unwrap();
        let finish = |id| {
            worker.enqueue(id);
            while !next(&events).is_terminal() {}
        };

        finish(ids[0]);
        let mut settings = Settings::default();
        settings.profile = crate::settings::Profile::Gaming;
        settings.save(&paths.config_path()).unwrap();
        finish(ids[1]);
        worker.shutdown();
        assert_eq!(
            *seen.lock().unwrap(),
            [
                crate::settings::Profile::Software,
                crate::settings::Profile::Gaming
            ]
        );
    }

    #[test]
    fn auto_worker_does_not_retry_streams_it_cannot_run() {
        let (_home, paths, _) = setup(0);
        let log = Arc::new(Mutex::new(Vec::new()));
        let pipeline = Pipeline::new(vec![fake("a", &log, |_| Ok(()))]);
        let (worker, events) = Worker::spawn_auto(paths.clone(), pipeline).unwrap();
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(paths.config_path(), "language = 3").unwrap();
        let store = Store::open(&paths.db_path()).unwrap();
        let source = Source::Twitch {
            vod_id: "1234567890".into(),
        };
        let id = store.add_stream(&source).unwrap().stream.id;

        assert!(worker.enqueue(id));
        assert!(matches!(
            next(&events),
            Event::StreamFailed { stage: None, .. }
        ));
        assert!(events.recv_timeout(Duration::from_millis(300)).is_err());
        worker.shutdown();
        assert!(log.lock().unwrap().is_empty());
    }

    #[test]
    fn spawn_reports_setup_errors() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::portable(home.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(paths.config_path(), "language = 3").unwrap();
        let result = Worker::spawn(paths, Pipeline::new(Vec::new()));
        assert!(matches!(result, Err(crate::Error::ConfigParse { .. })));
    }
}
