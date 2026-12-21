//! The stages that turn an added stream into shorts, run one after another in the background.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use crate::store::{JobStatus, Stream, StreamInfo, StreamStatus};
use crate::{Error, Failure, Message, Paths, Result, Settings, Store, Tool, Tools};

pub mod ask;
mod audio;
mod chat;
mod framing;
mod layout;
mod metadata;
mod moments;
mod render;
mod rerun;
mod shorts;
mod signals;
mod transcript;
mod video;
mod worker;

pub use ask::{Connect, Spend};
pub(crate) use audio::AUDIO_BYTES_PER_SECOND;
pub use audio::Audio;
pub use chat::Chat;
pub use framing::{Framing, short_framing};
pub use layout::Layouts;
pub use metadata::Metadata;
pub use moments::Moments;
pub use render::Render;
pub use shorts::Shorts;
pub use signals::Signals;
pub use transcript::Transcript;
pub use video::Video;
pub use worker::{Remover, Worker};

pub trait Stage: Send + Sync {
    /// Stable id, stored in `jobs.stage`.
    fn name(&self) -> &'static str;
    fn run(&self, ctx: &mut StageContext) -> Result<()>;
}

/// What a running pipeline tells whoever listens: a [`Worker`]'s receiver gets every event
/// of every stream it runs.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    StageStarted {
        stream_id: i64,
        stage: &'static str,
    },
    /// How far the stage is, `0.0..=1.0`, with what it is doing.
    Progress {
        stream_id: i64,
        stage: &'static str,
        fraction: f64,
        message: Option<Message>,
    },
    /// The shorts stage stored a short: it can be listed, played once rendered, and decided on.
    ShortReady {
        stream_id: i64,
        short_id: i64,
        position: i64,
    },
    /// How far one short's video is; `1.0` once it is written.
    RenderProgress {
        stream_id: i64,
        short_id: i64,
        fraction: f64,
    },
    StageFinished {
        stream_id: i64,
        stage: &'static str,
    },
    StreamFinished {
        stream_id: i64,
    },
    /// `stage` is `None` when the stream could not be started at all.
    StreamFailed {
        stream_id: i64,
        stage: Option<&'static str>,
        error: Failure,
    },
    /// `stage` is `None` when the stream was taken off the queue before it started.
    StreamCancelled {
        stream_id: i64,
        stage: Option<&'static str>,
    },
}

impl Event {
    pub fn stream_id(&self) -> i64 {
        match *self {
            Self::StageStarted { stream_id, .. }
            | Self::Progress { stream_id, .. }
            | Self::ShortReady { stream_id, .. }
            | Self::RenderProgress { stream_id, .. }
            | Self::StageFinished { stream_id, .. }
            | Self::StreamFinished { stream_id }
            | Self::StreamFailed { stream_id, .. }
            | Self::StreamCancelled { stream_id, .. } => stream_id,
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::StreamFinished { .. } | Self::StreamFailed { .. } | Self::StreamCancelled { .. }
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Done,
    Failed { stage: &'static str, error: Failure },
    Cancelled { stage: &'static str },
}

#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    pub(crate) fn flag(&self) -> &AtomicBool {
        &self.0
    }
}

/// What a stage may use besides the stream itself.
#[derive(Clone, Copy)]
pub struct Env<'a> {
    pub store: &'a Store,
    pub paths: &'a Paths,
    pub tools: &'a Tools,
    pub settings: &'a Settings,
}

pub struct Pipeline {
    stages: Vec<Box<dyn Stage>>,
}

impl Pipeline {
    pub fn standard() -> Self {
        Self::new(vec![
            Box::new(Metadata),
            Box::new(Video),
            Box::new(Chat),
            Box::new(Audio),
            Box::new(Transcript),
            Box::new(Signals),
            Box::new(Moments::default()),
            Box::new(Shorts::default()),
            Box::new(Framing),
            Box::new(Layouts::default()),
            Box::new(Render::default()),
        ])
    }

    pub fn new(stages: Vec<Box<dyn Stage>>) -> Self {
        Self { stages }
    }

    pub fn stage_names(&self) -> Vec<&'static str> {
        self.stages.iter().map(|stage| stage.name()).collect()
    }

    /// Runs the stream's unfinished stages in order. Stage errors become an [`Outcome`];
    /// `Err` means the stream could not be run at all.
    pub fn run_stream(
        &self,
        env: Env<'_>,
        stream_id: i64,
        cancel: &Cancel,
        on_event: &mut dyn FnMut(Event),
    ) -> Result<Outcome> {
        let store = env.store;
        if store.stream(stream_id)?.is_none() {
            return Err(Error::StreamNotFound(stream_id));
        }
        store.ensure_jobs(stream_id, &self.stage_names())?;
        let jobs = store.jobs(stream_id)?;
        let stream_dir = env.paths.stream_dir(stream_id)?;
        store.set_stream_status(stream_id, StreamStatus::Running, None)?;

        for stage in &self.stages {
            let name = stage.name();
            if jobs
                .iter()
                .any(|job| job.stage == name && job.status == JobStatus::Done)
            {
                continue;
            }
            if cancel.is_cancelled() {
                return cancelled(store, stream_id, name, on_event);
            }

            store.set_job_status(stream_id, name, JobStatus::Running, None)?;
            on_event(Event::StageStarted {
                stream_id,
                stage: name,
            });
            let stream = store
                .stream(stream_id)?
                .ok_or(Error::StreamNotFound(stream_id))?;
            let mut ctx = StageContext {
                stream,
                stream_dir: stream_dir.clone(),
                env,
                cancel,
                stage: name,
                throttle: Throttle::default(),
                on_event: &mut *on_event,
                recorded: true,
            };
            match stage.run(&mut ctx) {
                Ok(()) => {
                    store.set_job_status(stream_id, name, JobStatus::Done, None)?;
                    on_event(Event::StageFinished {
                        stream_id,
                        stage: name,
                    });
                }
                Err(_) if cancel.is_cancelled() => {
                    return cancelled(store, stream_id, name, on_event);
                }
                Err(Error::Cancelled) => return cancelled(store, stream_id, name, on_event),
                Err(err) => {
                    let error = Failure::from(&err);
                    store.record_failure(stream_id, name, &error)?;
                    on_event(Event::StreamFailed {
                        stream_id,
                        stage: Some(name),
                        error: error.clone(),
                    });
                    return Ok(Outcome::Failed { stage: name, error });
                }
            }
        }

        store.set_stream_status(stream_id, StreamStatus::Done, None)?;
        on_event(Event::StreamFinished { stream_id });
        Ok(Outcome::Done)
    }
}

impl Pipeline {
    /// Runs every stage once, whatever their jobs say, without recording them as jobs or
    /// changing the stream's status: for redoing part of a finished stream on request.
    pub fn run_stages(
        &self,
        env: Env<'_>,
        stream_id: i64,
        cancel: &Cancel,
        on_event: &mut dyn FnMut(Event),
    ) -> Result<()> {
        let stream = env
            .store
            .stream(stream_id)?
            .ok_or(Error::StreamNotFound(stream_id))?;
        let stream_dir = env.paths.stream_dir(stream_id)?;
        for stage in &self.stages {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let mut ctx = StageContext {
                stream: stream.clone(),
                stream_dir: stream_dir.clone(),
                env,
                cancel,
                stage: stage.name(),
                throttle: Throttle::default(),
                on_event: &mut *on_event,
                recorded: false,
            };
            stage.run(&mut ctx)?;
        }
        Ok(())
    }
}

/// A cancelled stream goes back to `queued`, so the next run picks it up at the cancelled stage.
fn cancelled(
    store: &Store,
    stream_id: i64,
    stage: &'static str,
    on_event: &mut dyn FnMut(Event),
) -> Result<Outcome> {
    store.set_job_status(stream_id, stage, JobStatus::Cancelled, None)?;
    store.set_stream_status(stream_id, StreamStatus::Queued, None)?;
    on_event(Event::StreamCancelled {
        stream_id,
        stage: Some(stage),
    });
    Ok(Outcome::Cancelled { stage })
}

pub struct StageContext<'a> {
    stream: Stream,
    stream_dir: PathBuf,
    env: Env<'a>,
    cancel: &'a Cancel,
    stage: &'static str,
    throttle: Throttle,
    on_event: &'a mut dyn FnMut(Event),
    /// Whether progress is kept in the stage's job.
    recorded: bool,
}

impl StageContext<'_> {
    pub fn stream(&self) -> &Stream {
        &self.stream
    }

    pub fn stream_dir(&self) -> &Path {
        &self.stream_dir
    }

    pub fn store(&self) -> &Store {
        self.env.store
    }

    pub fn paths(&self) -> &Paths {
        self.env.paths
    }

    pub fn settings(&self) -> &Settings {
        self.env.settings
    }

    pub fn tool(&self, tool: Tool) -> Result<PathBuf> {
        self.env
            .tools
            .locate(tool)
            .map(|located| located.path)
            .ok_or(Error::ToolMissing(tool))
    }

    /// Downloads missing tools, when they are set up to install themselves.
    pub fn fetch_missing_tools(&mut self) -> Result<()> {
        let tools = self.env.tools;
        if !tools.installs_itself() {
            return Ok(());
        }
        self.check_cancelled()?;
        tools.install_missing(&mut |_: &str, done: u64, total: Option<u64>| {
            let message = Message::Downloading {
                done: Some(done),
                total,
                total_is_estimate: false,
                bytes_per_s: None,
                left_s: None,
            };
            let _ = self.progress(0.0, Some(message));
        })?;
        self.check_cancelled()
    }

    pub fn set_stream_info(&mut self, info: StreamInfo) -> Result<()> {
        self.env.store.set_stream_info(self.stream.id, &info)?;
        self.stream.title = info.title;
        self.stream.channel = info.channel;
        self.stream.duration_s = info.duration_s;
        Ok(())
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// A handle that sees this stage's cancellation from other threads.
    pub fn cancel_flag(&self) -> Cancel {
        self.cancel.clone()
    }

    pub fn check_cancelled(&self) -> Result<()> {
        if self.cancelled() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }

    /// Records how far the stage is, `0.0..=1.0`. Cheap to call often: the database and
    /// listeners only see changes of at least 1% or ones at least 250 ms apart.
    pub fn progress(&mut self, fraction: f64, message: Option<Message>) -> Result<()> {
        let fraction = fraction.clamp(0.0, 1.0);
        if !self
            .throttle
            .admit(Instant::now(), fraction, message.as_ref())
        {
            return Ok(());
        }
        if self.recorded {
            self.env
                .store
                .set_job_progress(self.stream.id, self.stage, fraction)?;
        }
        (self.on_event)(Event::Progress {
            stream_id: self.stream.id,
            stage: self.stage,
            fraction,
            message,
        });
        Ok(())
    }

    pub fn short_ready(&mut self, short_id: i64, position: i64) {
        (self.on_event)(Event::ShortReady {
            stream_id: self.stream.id,
            short_id,
            position,
        });
    }

    /// Not throttled: callers report a few times a second at most.
    pub fn render_progress(&mut self, short_id: i64, fraction: f64) {
        (self.on_event)(Event::RenderProgress {
            stream_id: self.stream.id,
            short_id,
            fraction: fraction.clamp(0.0, 1.0),
        });
    }

    /// Runs `tool` to completion and returns its output, killing it if the stage is cancelled.
    /// A non-zero exit becomes [`Error::ToolFailed`] with the last line of its stderr.
    pub fn run_tool(&self, tool: Tool, command: &mut Command) -> Result<Vec<u8>> {
        let output = self.output(command)?;
        if output.status.success() {
            return Ok(output.stdout);
        }
        Err(tool_failed(tool, output.status, &output.stderr))
    }

    /// Like [`run_tool`](Self::run_tool), but hands each line of stdout to `on_line` as it
    /// arrives instead of collecting it. An error from `on_line` stops the tool.
    pub fn run_tool_lines(
        &mut self,
        tool: Tool,
        command: &mut Command,
        mut on_line: impl FnMut(&mut Self, &str) -> Result<()>,
    ) -> Result<()> {
        let (mut child, program) = spawn(command)?;
        let stdout = child.stdout.take().map(BufReader::new);
        let stderr = child.stderr.take().map(drain);
        let (lines_tx, lines) = mpsc::channel();
        if let Some(mut stdout) = stdout {
            thread::spawn(move || {
                let mut line = Vec::new();
                while matches!(stdout.read_until(b'\n', &mut line), Ok(n) if n > 0) {
                    let text = String::from_utf8_lossy(&line);
                    if lines_tx.send(text.trim_end().to_string()).is_err() {
                        break;
                    }
                    line.clear();
                }
            });
        }
        loop {
            if self.cancelled() {
                kill(&mut child);
                return Err(Error::Cancelled);
            }
            match lines.recv_timeout(POLL) {
                Ok(line) => {
                    if let Err(err) = on_line(self, &line) {
                        kill(&mut child);
                        return Err(err);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        let status = self.wait(&mut child, &program)?;
        if status.success() {
            return Ok(());
        }
        Err(tool_failed(tool, status, &collect(stderr)))
    }

    pub fn output(&self, command: &mut Command) -> Result<Output> {
        let (mut child, program) = spawn(command)?;
        let stdout = child.stdout.take().map(drain);
        let stderr = child.stderr.take().map(drain);
        let status = self.wait(&mut child, &program)?;
        Ok(Output {
            status,
            stdout: collect(stdout),
            stderr: collect(stderr),
        })
    }

    fn wait(&self, child: &mut Child, program: &Path) -> Result<ExitStatus> {
        loop {
            if let Some(status) = child.try_wait().map_err(Error::io(program))? {
                return Ok(status);
            }
            if self.cancelled() {
                kill(child);
                return Err(Error::Cancelled);
            }
            thread::sleep(POLL);
        }
    }
}

pub(crate) const POLL: Duration = Duration::from_millis(50);

/// How often stages pass on progress from tools that print a line per chunk.
pub(crate) const REPORT_EVERY: Duration = Duration::from_millis(500);

/// `h:mm:ss`
pub(crate) fn clock(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    format!("{}:{:02}:{:02}", total / 3600, total / 60 % 60, total % 60)
}

fn spawn(command: &mut Command) -> Result<(Child, PathBuf)> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    own_process_group(command);
    let program = PathBuf::from(command.get_program());
    let child = command.spawn().map_err(Error::io(&program))?;
    Ok((child, program))
}

/// Own process group, so a terminal Ctrl-C reaches berber only and the child
/// stops through cancellation rather than failing first.
pub(crate) fn own_process_group(command: &mut Command) {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(
        command,
        0x0000_0200 | crate::tools::CREATE_NO_WINDOW,
    );
}

fn tool_failed(tool: Tool, status: ExitStatus, stderr: &[u8]) -> Error {
    let stderr = String::from_utf8_lossy(stderr);
    let message = stderr
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map(|line| line.strip_prefix("ERROR: ").unwrap_or(line).to_string())
        .unwrap_or_else(|| status.to_string());
    Error::ToolFailed { tool, message }
}

pub(crate) fn collect(reader: Option<thread::JoinHandle<Vec<u8>>>) -> Vec<u8> {
    reader
        .and_then(|reader| reader.join().ok())
        .unwrap_or_default()
}

/// Kills the whole process group: the yt-dlp release binary unpacks itself and runs
/// as a child process, which would outlive a kill of the parent alone.
pub(crate) fn kill(child: &mut Child) {
    #[cfg(unix)]
    if let Ok(pid) = i32::try_from(child.id()) {
        // SAFETY: kill(2) only takes integers; the child was started as the leader of group `pid`.
        unsafe { libc::kill(-pid, libc::SIGKILL) };
    }
    let _ = child.kill();
    let _ = child.wait();
}

pub(crate) fn drain(mut pipe: impl Read + Send + 'static) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = pipe.read_to_end(&mut buf);
        buf
    })
}

const MIN_STEP: f64 = 0.01;
const MIN_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Debug, Default)]
struct Throttle {
    last: Option<(Instant, f64)>,
    message: Option<Message>,
}

impl Throttle {
    fn admit(&mut self, now: Instant, fraction: f64, message: Option<&Message>) -> bool {
        let admit = match self.last {
            None => true,
            Some(_) if message != self.message.as_ref() => true,
            Some((at, last)) => {
                let moved = (fraction - last).abs();
                moved >= MIN_STEP || (moved > 0.0 && now.duration_since(at) >= MIN_INTERVAL)
            }
        };
        if admit {
            self.last = Some((now, fraction));
            self.message = message.cloned();
        }
        admit
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::Source;
    use crate::store::Job;
    use crate::tools::Platform;

    type Behavior = Box<dyn Fn(&mut StageContext) -> Result<()> + Send + Sync>;

    pub(super) struct Fake {
        pub name: &'static str,
        pub log: Arc<Mutex<Vec<&'static str>>>,
        pub behavior: Behavior,
    }

    impl Stage for Fake {
        fn name(&self) -> &'static str {
            self.name
        }

        fn run(&self, ctx: &mut StageContext) -> Result<()> {
            self.log.lock().unwrap().push(self.name);
            (self.behavior)(ctx)
        }
    }

    pub(super) fn fake(
        name: &'static str,
        log: &Arc<Mutex<Vec<&'static str>>>,
        behavior: impl Fn(&mut StageContext) -> Result<()> + Send + Sync + 'static,
    ) -> Box<dyn Stage> {
        Box::new(Fake {
            name,
            log: log.clone(),
            behavior: Box::new(behavior),
        })
    }

    struct Harness {
        _home: tempfile::TempDir,
        store: Store,
        paths: Paths,
        tools: Tools,
        settings: Settings,
    }

    impl Harness {
        fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            let paths = Paths::portable(home.path());
            let tools = Tools::with(home.path().join("tools"), None, Platform::current());
            Self {
                _home: home,
                store: Store::open_in_memory().unwrap(),
                paths,
                tools,
                settings: Settings::default(),
            }
        }

        fn with_system_tools() -> Self {
            let mut harness = Self::new();
            harness.tools = Tools::with(
                harness._home.path().join("tools"),
                std::env::var_os("PATH"),
                Platform::current(),
            );
            harness
        }

        fn env(&self) -> Env<'_> {
            Env {
                store: &self.store,
                paths: &self.paths,
                tools: &self.tools,
                settings: &self.settings,
            }
        }

        fn add(&self, vod: &str) -> i64 {
            let source = Source::Twitch {
                vod_id: vod.to_string(),
            };
            self.store.add_stream(&source).unwrap().stream.id
        }

        fn run(&self, pipeline: &Pipeline, id: i64, cancel: &Cancel) -> (Outcome, Vec<Event>) {
            let mut events = Vec::new();
            let outcome = pipeline
                .run_stream(self.env(), id, cancel, &mut |event| events.push(event))
                .unwrap();
            (outcome, events)
        }

        fn jobs(&self, id: i64) -> Vec<(String, JobStatus)> {
            self.store
                .jobs(id)
                .unwrap()
                .into_iter()
                .map(|Job { stage, status, .. }| (stage, status))
                .collect()
        }

        fn status(&self, id: i64) -> StreamStatus {
            self.store.stream(id).unwrap().unwrap().status
        }
    }

    fn ok(_: &mut StageContext) -> Result<()> {
        Ok(())
    }

    fn statuses(pairs: &[(&str, JobStatus)]) -> Vec<(String, JobStatus)> {
        pairs.iter().map(|&(s, j)| (s.to_string(), j)).collect()
    }

    #[test]
    fn runs_stages_in_order_and_skips_done_ones() {
        let h = Harness::new();
        let id = h.add("1");
        let log = Arc::new(Mutex::new(Vec::new()));
        let pipeline = Pipeline::new(vec![
            fake("a", &log, ok),
            fake("b", &log, ok),
            fake("c", &log, ok),
        ]);
        assert_eq!(pipeline.stage_names(), ["a", "b", "c"]);

        h.store.ensure_jobs(id, &["a", "b", "c"]).unwrap();
        h.store
            .set_job_status(id, "b", JobStatus::Done, None)
            .unwrap();

        let (outcome, events) = h.run(&pipeline, id, &Cancel::default());
        assert_eq!(outcome, Outcome::Done);
        assert_eq!(*log.lock().unwrap(), ["a", "c"]);
        assert_eq!(
            events,
            [
                Event::StageStarted {
                    stream_id: id,
                    stage: "a"
                },
                Event::StageFinished {
                    stream_id: id,
                    stage: "a"
                },
                Event::StageStarted {
                    stream_id: id,
                    stage: "c"
                },
                Event::StageFinished {
                    stream_id: id,
                    stage: "c"
                },
                Event::StreamFinished { stream_id: id },
            ]
        );
        assert_eq!(
            h.jobs(id),
            statuses(&[
                ("a", JobStatus::Done),
                ("b", JobStatus::Done),
                ("c", JobStatus::Done)
            ])
        );
        assert_eq!(h.status(id), StreamStatus::Done);
        assert!(h.paths.stream_dir_path(id).is_dir());

        log.lock().unwrap().clear();
        let (outcome, events) = h.run(&pipeline, id, &Cancel::default());
        assert_eq!(outcome, Outcome::Done);
        assert!(log.lock().unwrap().is_empty());
        assert_eq!(events, [Event::StreamFinished { stream_id: id }]);
    }

    #[test]
    fn a_ui_hears_shorts_as_they_are_stored_and_rendered() {
        let h = Harness::new();
        let id = h.add("1");
        let log = Arc::new(Mutex::new(Vec::new()));
        let new_short = |start: f64| crate::store::NewShort {
            ranges: vec![(start, start + 40.0)],
            score: 8.0,
            title: format!("short at {start}"),
            description: String::new(),
            why: String::new(),
            chat_message: None,
            model: String::new(),
            input_tokens: 0,
            output_tokens: 0,
            cost_usd: None,
        };
        let pipeline = Pipeline::new(vec![
            fake("shorts", &log, move |ctx| {
                let total = 2;
                for done in 1..=total {
                    ctx.progress(
                        done as f64 / total as f64 * 0.9,
                        Some(Message::CandidatesCut { done, total }),
                    )?;
                }
                let id = ctx.stream().id;
                let sync = ctx
                    .store()
                    .sync_shorts(id, &[new_short(100.0), new_short(300.0)])?;
                for short_id in sync.stored {
                    let short = ctx.store().short(short_id)?;
                    ctx.short_ready(short.id, short.position);
                }
                Ok(())
            }),
            fake("render", &log, |ctx| {
                for short in ctx.store().shorts(ctx.stream().id)? {
                    for fraction in [0.0, 0.5, 1.0] {
                        ctx.render_progress(short.id, fraction);
                    }
                }
                Ok(())
            }),
        ]);
        let (outcome, events) = h.run(&pipeline, id, &Cancel::default());
        assert_eq!(outcome, Outcome::Done);
        let shorts = h.store.shorts(id).unwrap();
        let (one, two) = (shorts[0].id, shorts[1].id);
        let progress = |fraction: f64, done: usize| Event::Progress {
            stream_id: id,
            stage: "shorts",
            fraction,
            message: Some(Message::CandidatesCut { done, total: 2 }),
        };
        let render = |short_id: i64, fraction: f64| Event::RenderProgress {
            stream_id: id,
            short_id,
            fraction,
        };
        assert_eq!(
            events,
            [
                Event::StageStarted {
                    stream_id: id,
                    stage: "shorts"
                },
                progress(0.45, 1),
                progress(0.9, 2),
                Event::ShortReady {
                    stream_id: id,
                    short_id: one,
                    position: 1
                },
                Event::ShortReady {
                    stream_id: id,
                    short_id: two,
                    position: 2
                },
                Event::StageFinished {
                    stream_id: id,
                    stage: "shorts"
                },
                Event::StageStarted {
                    stream_id: id,
                    stage: "render"
                },
                render(one, 0.0),
                render(one, 0.5),
                render(one, 1.0),
                render(two, 0.0),
                render(two, 0.5),
                render(two, 1.0),
                Event::StageFinished {
                    stream_id: id,
                    stage: "render"
                },
                Event::StreamFinished { stream_id: id },
            ]
        );
        assert!(events.iter().all(|event| event.stream_id() == id));
        assert_eq!(events.iter().filter(|e| e.is_terminal()).count(), 1);
    }

    #[test]
    fn failure_stops_and_records_the_error_then_retry_resumes() {
        let h = Harness::new();
        let id = h.add("1");
        let log = Arc::new(Mutex::new(Vec::new()));
        let fail = Arc::new(AtomicBool::new(true));
        let should_fail = fail.clone();
        let pipeline = Pipeline::new(vec![
            fake("a", &log, ok),
            fake("b", &log, move |_| {
                if should_fail.load(Ordering::Relaxed) {
                    Err(Error::ToolMissing(Tool::YtDlp))
                } else {
                    Ok(())
                }
            }),
            fake("c", &log, ok),
        ]);

        let (outcome, events) = h.run(&pipeline, id, &Cancel::default());
        let error = Failure {
            kind: crate::ErrorKind::ToolMissing,
            message: "yt-dlp is not installed; run `berber tools install`".into(),
        };
        assert_eq!(
            outcome,
            Outcome::Failed {
                stage: "b",
                error: error.clone()
            }
        );
        assert_eq!(*log.lock().unwrap(), ["a", "b"]);
        assert_eq!(
            events.last(),
            Some(&Event::StreamFailed {
                stream_id: id,
                stage: Some("b"),
                error: error.clone()
            })
        );
        assert_eq!(
            h.jobs(id),
            statuses(&[
                ("a", JobStatus::Done),
                ("b", JobStatus::Failed),
                ("c", JobStatus::Pending)
            ])
        );
        let jobs = h.store.jobs(id).unwrap();
        assert_eq!(jobs[1].error.as_deref(), Some(error.message.as_str()));
        assert_eq!(jobs[1].error_kind, Some(error.kind));
        let stream = h.store.stream(id).unwrap().unwrap();
        assert_eq!(stream.status, StreamStatus::Failed);
        assert_eq!(stream.error.as_deref(), Some(error.message.as_str()));
        assert_eq!(stream.error_kind, Some(error.kind));

        fail.store(false, Ordering::Relaxed);
        log.lock().unwrap().clear();
        let (outcome, _) = h.run(&pipeline, id, &Cancel::default());
        assert_eq!(outcome, Outcome::Done);
        assert_eq!(*log.lock().unwrap(), ["b", "c"]);
        let stream = h.store.stream(id).unwrap().unwrap();
        assert_eq!((stream.status, stream.error), (StreamStatus::Done, None));
        assert_eq!(h.store.jobs(id).unwrap()[1].error, None);
    }

    #[test]
    fn cancel_mid_stage_then_resume_from_that_stage() {
        let h = Harness::new();
        let id = h.add("1");
        let log = Arc::new(Mutex::new(Vec::new()));
        let cancel = Cancel::default();
        let first_run = cancel.clone();
        let pipeline = Pipeline::new(vec![
            fake("a", &log, ok),
            fake("b", &log, move |ctx| {
                ctx.progress(0.3, None)?;
                first_run.cancel();
                ctx.check_cancelled()?;
                ctx.progress(1.0, None)
            }),
            fake("c", &log, ok),
        ]);

        let (outcome, events) = h.run(&pipeline, id, &cancel);
        assert_eq!(outcome, Outcome::Cancelled { stage: "b" });
        assert_eq!(*log.lock().unwrap(), ["a", "b"]);
        assert_eq!(
            events.last(),
            Some(&Event::StreamCancelled {
                stream_id: id,
                stage: Some("b")
            })
        );
        assert_eq!(
            h.jobs(id),
            statuses(&[
                ("a", JobStatus::Done),
                ("b", JobStatus::Cancelled),
                ("c", JobStatus::Pending)
            ])
        );
        assert_eq!(h.store.jobs(id).unwrap()[1].progress, 0.3);
        assert_eq!(h.status(id), StreamStatus::Queued);

        log.lock().unwrap().clear();
        let (outcome, _) = h.run(&pipeline, id, &Cancel::default());
        assert_eq!(outcome, Outcome::Done);
        assert_eq!(*log.lock().unwrap(), ["b", "c"]);
        assert_eq!(h.status(id), StreamStatus::Done);
    }

    #[test]
    fn a_stage_error_after_cancel_counts_as_cancelled() {
        let h = Harness::new();
        let id = h.add("1");
        let log = Arc::new(Mutex::new(Vec::new()));
        let cancel = Cancel::default();
        let trigger = cancel.clone();
        let pipeline = Pipeline::new(vec![fake("a", &log, move |_| {
            trigger.cancel();
            Err(Error::ToolFailed {
                tool: Tool::Ffmpeg,
                message: "killed".into(),
            })
        })]);
        let (outcome, _) = h.run(&pipeline, id, &cancel);
        assert_eq!(outcome, Outcome::Cancelled { stage: "a" });
        assert_eq!(h.jobs(id), statuses(&[("a", JobStatus::Cancelled)]));
    }

    #[test]
    fn already_cancelled_runs_nothing() {
        let h = Harness::new();
        let id = h.add("1");
        let log = Arc::new(Mutex::new(Vec::new()));
        let pipeline = Pipeline::new(vec![fake("a", &log, ok)]);
        let cancel = Cancel::default();
        cancel.cancel();
        let (outcome, _) = h.run(&pipeline, id, &cancel);
        assert_eq!(outcome, Outcome::Cancelled { stage: "a" });
        assert!(log.lock().unwrap().is_empty());
    }

    #[test]
    fn missing_stream_is_an_error() {
        let h = Harness::new();
        let pipeline = Pipeline::new(Vec::new());
        let result = pipeline.run_stream(h.env(), 42, &Cancel::default(), &mut |_| {});
        assert!(matches!(result, Err(Error::StreamNotFound(42))));
    }

    #[test]
    fn context_updates_stream_info_and_reports_missing_tools() {
        let h = Harness::new();
        let id = h.add("1");
        let log = Arc::new(Mutex::new(Vec::new()));
        let pipeline = Pipeline::new(vec![fake("a", &log, |ctx| {
            assert!(
                ctx.stream_dir()
                    .ends_with(format!("streams/{}", ctx.stream().id))
            );
            assert!(matches!(
                ctx.tool(Tool::YtDlp),
                Err(Error::ToolMissing(Tool::YtDlp))
            ));
            ctx.set_stream_info(StreamInfo {
                title: Some("t".into()),
                channel: None,
                duration_s: Some(1.5),
            })?;
            assert_eq!(ctx.stream().title.as_deref(), Some("t"));
            Ok(())
        })]);
        let (outcome, _) = h.run(&pipeline, id, &Cancel::default());
        assert_eq!(outcome, Outcome::Done);
        let stream = h.store.stream(id).unwrap().unwrap();
        assert_eq!(
            (stream.title.as_deref(), stream.duration_s),
            (Some("t"), Some(1.5))
        );
    }

    #[test]
    fn progress_is_throttled() {
        let h = Harness::new();
        let id = h.add("1");
        let log = Arc::new(Mutex::new(Vec::new()));
        let pipeline = Pipeline::new(vec![fake("a", &log, |ctx| {
            for i in 0..=10_000 {
                ctx.progress(f64::from(i) / 10_000.0, None)?;
            }
            Ok(())
        })]);
        let (_, events) = h.run(&pipeline, id, &Cancel::default());
        let fractions: Vec<f64> = events
            .iter()
            .filter_map(|event| match event {
                Event::Progress { fraction, .. } => Some(*fraction),
                _ => None,
            })
            .collect();
        assert!(
            (100..=110).contains(&fractions.len()),
            "{} progress events",
            fractions.len()
        );
        assert_eq!(fractions.first(), Some(&0.0));
        assert!(fractions.windows(2).all(|w| w[1] > w[0]));
    }

    #[test]
    fn local_file_runs_every_stage_in_place() {
        let h = Harness::with_system_tools();
        if h.tools.locate(Tool::Ffmpeg).is_none() || h.tools.locate(Tool::Ffprobe).is_none() {
            eprintln!("skipped: ffmpeg or ffprobe is not on PATH");
            return;
        }
        let videos = tempfile::tempdir().unwrap();
        let video = videos.path().join("clip.mp4");
        let made = Command::new(h.tools.locate(Tool::Ffmpeg).unwrap().path)
            .args(["-nostdin", "-loglevel", "error", "-f", "lavfi"])
            .args([
                "-i",
                "testsrc=duration=2:size=160x120:rate=10",
                "-f",
                "lavfi",
            ])
            .args(["-i", "sine=duration=2:sample_rate=44100", "-c:v", "libx264"])
            .args(["-c:a", "aac", "-shortest"])
            .arg(&video)
            .status()
            .unwrap();
        assert!(made.success());

        let source = Source::parse(video.to_str().unwrap()).unwrap();
        let id = h.store.add_stream(&source).unwrap().stream.id;
        assert_eq!(
            Pipeline::standard().stage_names(),
            [
                "metadata",
                "video",
                "chat",
                "audio",
                "transcript",
                "signals",
                "moments",
                "shorts",
                "framing",
                "layout",
                "render"
            ]
        );
        let pipeline = Pipeline::new(vec![
            Box::new(Metadata),
            Box::new(Video),
            Box::new(Chat),
            Box::new(Audio),
        ]);
        let (outcome, events) = h.run(&pipeline, id, &Cancel::default());
        assert_eq!(outcome, Outcome::Done, "{events:?}");
        assert!(events.contains(&Event::Progress {
            stream_id: id,
            stage: "chat",
            fraction: 1.0,
            message: Some(Message::NoChat),
        }));
        let stream = h.store.stream(id).unwrap().unwrap();
        assert_eq!(stream.title.as_deref(), Some("clip"));
        assert!((stream.duration_s.unwrap() - 2.0).abs() < 0.1, "{stream:?}");
        assert_eq!(h.paths.video_path(&stream), video.canonicalize().unwrap());

        let dir = h.paths.stream_dir_path(id);
        let mut files: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        assert_eq!(
            files,
            ["audio.wav"],
            "the video is not copied and there is no chat"
        );

        let wav = std::fs::read(h.paths.audio_path(id)).unwrap();
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        let u16_at = |at: usize| u16::from_le_bytes([wav[at], wav[at + 1]]);
        let u32_at = |at: usize| u32::from_le_bytes(wav[at..at + 4].try_into().unwrap());
        assert_eq!(u16_at(20), 1, "PCM");
        assert_eq!(u16_at(22), 1, "mono");
        assert_eq!(u32_at(24), 16_000);
        assert_eq!(u16_at(34), 16);
        let seconds = (wav.len() - 44) as f64 / AUDIO_BYTES_PER_SECOND;
        assert!((seconds - 2.0).abs() < 0.1, "{seconds} s of audio");

        std::fs::remove_file(&video).unwrap();
        for stage in ["video", "audio"] {
            h.store
                .set_job_status(id, stage, JobStatus::Pending, None)
                .unwrap();
        }
        let (outcome, _) = h.run(&pipeline, id, &Cancel::default());
        let Outcome::Failed { stage, error } = outcome else {
            panic!("{outcome:?}");
        };
        assert_eq!(stage, "video");
        assert_eq!(error.kind, crate::ErrorKind::VideoMissing);
        assert!(error.message.contains("clip.mp4 is gone"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn tool_lines_arrive_as_printed_and_cancel_stops_the_tool() {
        let h = Harness::new();
        let id = h.add("1");
        let log = Arc::new(Mutex::new(Vec::new()));
        let lines = Arc::new(Mutex::new(Vec::new()));
        let seen = lines.clone();
        let cancel = Cancel::default();
        let trigger = cancel.clone();
        let pipeline = Pipeline::new(vec![fake("a", &log, move |ctx| {
            let started = Instant::now();
            let result = ctx.run_tool_lines(
                Tool::Ffmpeg,
                Command::new("sh").args(["-c", "echo one; printf 'two\\r\\n'; sleep 30"]),
                |_, line| {
                    seen.lock().unwrap().push(line.to_string());
                    if line == "two" {
                        trigger.cancel();
                    }
                    Ok(())
                },
            );
            assert!(started.elapsed() < Duration::from_secs(10));
            result
        })]);
        let (outcome, _) = h.run(&pipeline, id, &cancel);
        assert_eq!(outcome, Outcome::Cancelled { stage: "a" });
        assert_eq!(*lines.lock().unwrap(), ["one", "two"]);

        let pipeline = Pipeline::new(vec![fake("b", &log, |ctx| {
            ctx.run_tool_lines(
                Tool::Ffmpeg,
                Command::new("sh").args(["-c", "echo out; echo bad >&2; exit 3"]),
                |_, _| Ok(()),
            )
        })]);
        let (outcome, _) = h.run(&pipeline, id, &Cancel::default());
        assert_eq!(
            outcome,
            Outcome::Failed {
                stage: "b",
                error: Failure {
                    kind: crate::ErrorKind::ToolFailed,
                    message: "ffmpeg failed: bad".into()
                }
            }
        );
    }

    #[test]
    fn throttle_rules() {
        let start = Instant::now();
        let ms = |n| start + Duration::from_millis(n);
        let mut throttle = Throttle::default();
        assert!(throttle.admit(ms(0), 0.0, None));
        assert!(!throttle.admit(ms(10), 0.005, None));
        assert!(throttle.admit(ms(20), 0.01, None));
        assert!(!throttle.admit(ms(100), 0.012, None));
        assert!(throttle.admit(ms(270), 0.012, None));
        assert!(!throttle.admit(ms(1000), 0.012, None), "unchanged");
        let message = Message::ChoosingFormat;
        assert!(throttle.admit(ms(1001), 0.012, Some(&message)));
        assert!(!throttle.admit(ms(1002), 0.013, Some(&message)));
        assert!(throttle.admit(ms(1003), 0.013, None));
    }
}
