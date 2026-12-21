use std::collections::HashMap;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use berber_core::learn::{Learned, Lesson};
use berber_core::llm::keys::{self, ApiKey, KeySource, OsKeyring, SecretStore};
use berber_core::llm::{self, ApiProvider};
use berber_core::moments;
use berber_core::paths::human_bytes;
use berber_core::pipeline::{Cancel, Env, Event, Framing, Render, ask};
use berber_core::remove;
use berber_core::render::{Rendered, export};
use berber_core::settings::{Llm as LlmKind, WhisperModel};
use berber_core::store::{JobStatus, RejectReason, SharePlatform, Short, Stream, StreamStatus};
use berber_core::tools::UpdateOutcome;
use berber_core::{
    Error, Llm, Models, Paths, Pipeline, Settings, Source, Store, Tools, Worker, chat, models,
    transcript,
};
use clap::{Parser, Subcommand};

/// `println!` that ends berber quietly once whoever reads its output has gone, the way `head`
/// leaves after enough lines.
macro_rules! outln {
    () => {
        print_line(format_args!(""))
    };
    ($($arg:tt)*) => {
        print_line(format_args!($($arg)*))
    };
}

fn print_line(args: std::fmt::Arguments) {
    if let Err(err) = write_line(&mut std::io::stdout().lock(), args) {
        if err.kind() == std::io::ErrorKind::BrokenPipe {
            std::process::exit(0);
        }
        panic!("failed printing to stdout: {err}");
    }
}

fn write_line(out: &mut impl std::io::Write, args: std::fmt::Arguments) -> std::io::Result<()> {
    out.write_fmt(args)?;
    out.write_all(b"\n")
}

#[derive(Parser)]
#[command(
    name = "berber",
    version,
    about = "Turn long livestream VODs into vertical shorts"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Add a stream from a Twitch VOD link or a local video file
    Add {
        #[arg(value_name = "URL_OR_FILE")]
        source: String,
    },
    /// List added streams
    List,
    /// Process streams: the given ones, or every stream that is not done yet
    Run {
        #[arg(value_name = "ID")]
        ids: Vec<i64>,
    },
    /// Show a stream and how far each of its stages got
    Status { id: i64 },
    /// Print a stream's chat replay
    Chat {
        id: i64,
        /// Print only the first N messages
        #[arg(long, value_name = "N")]
        limit: Option<usize>,
    },
    /// List a stream's shorts, or show one of them in full
    Shorts {
        id: i64,
        /// The short's number in the list
        #[arg(value_name = "N")]
        number: Option<i64>,
    },
    /// Render shorts to video: the given ones, or every pending or approved one whose edit
    /// changed since it was last rendered
    Render {
        id: i64,
        /// The shorts' numbers in the list
        #[arg(value_name = "N")]
        numbers: Vec<i64>,
        /// Render even when nothing changed
        #[arg(long)]
        force: bool,
    },
    /// Approve shorts, so they are rendered and exported
    Approve {
        id: i64,
        /// The shorts' numbers in the list
        #[arg(value_name = "N", required = true)]
        numbers: Vec<i64>,
    },
    /// Reject shorts, saying why so berber cuts the next ones better
    Reject {
        id: i64,
        /// The shorts' numbers in the list
        #[arg(value_name = "N", required = true)]
        numbers: Vec<i64>,
        /// too_long, boring, cut_badly (the start or end is cut off), personal, bad_av
        /// (bad picture or sound) or other
        #[arg(long, value_parser = parse_reason)]
        reason: RejectReason,
        /// Your own words; they reach Claude only with `learn_from_notes` on and at most 120
        /// characters
        #[arg(long)]
        note: Option<String>,
    },
    /// Take back an approval or a rejection
    Pending {
        id: i64,
        /// The shorts' numbers in the list
        #[arg(value_name = "N", required = true)]
        numbers: Vec<i64>,
    },
    /// Change a short's title; Claude's stays kept
    Title {
        id: i64,
        /// The short's number in the list
        #[arg(value_name = "N")]
        number: i64,
        /// The new title; leave it out to put Claude's back
        title: Option<String>,
    },
    /// Change a short's description; Claude's stays kept
    Description {
        id: i64,
        /// The short's number in the list
        #[arg(value_name = "N")]
        number: i64,
        /// The new description; leave it out to put Claude's back
        description: Option<String>,
    },
    /// Mark shorts as posted
    Shared {
        id: i64,
        /// The shorts' numbers in the list
        #[arg(value_name = "N", required = true)]
        numbers: Vec<i64>,
        /// youtube, tiktok, instagram or other (default: other; with --undo, every platform)
        #[arg(long, value_parser = parse_platform)]
        platform: Option<SharePlatform>,
        /// Where it was posted
        #[arg(long)]
        url: Option<String>,
        /// Take the mark off again
        #[arg(long, conflicts_with_all = ["url"])]
        undo: bool,
    },
    /// Show what berber learned from approved and rejected shorts
    Learned {
        /// Forget it; the decisions themselves stay in the history
        #[arg(long)]
        reset: bool,
    },
    /// Print the path of a short's edit file, writing it first if there is none
    Edit {
        id: i64,
        /// The short's number in the list
        #[arg(value_name = "N")]
        number: i64,
        /// Write it again from the short and the current settings, keeping only its ranges
        #[arg(long)]
        reset: bool,
    },
    /// Copy rendered shorts out with readable names, each with a .txt to post with it
    Export {
        id: i64,
        /// The shorts' numbers in the list (default: every approved one)
        #[arg(value_name = "N")]
        numbers: Vec<i64>,
        /// Where to put them (default: the output_dir setting)
        #[arg(long, value_name = "DIR")]
        to: Option<std::path::PathBuf>,
    },
    /// Print a stream's transcript
    Transcript {
        id: i64,
        /// Start at this point of the stream, e.g. 1:02:30
        #[arg(long, value_name = "H:MM:SS", value_parser = parse_clock)]
        from: Option<f64>,
        /// Print only the first N lines
        #[arg(long, value_name = "N")]
        limit: Option<usize>,
    },
    /// Set a stage up to be done again by the next `berber run`, throwing away what it kept;
    /// decisions on shorts and their edits stay
    Rerun {
        id: i64,
        stage: String,
        /// Every later stage too
        #[arg(long)]
        from: bool,
    },
    /// Remove a stream and everything berber made from it, or only some of its shorts; a
    /// local video you added and shorts exported to the output folder always stay
    Remove {
        id: i64,
        /// The shorts' numbers in the list (default: the whole stream)
        #[arg(value_name = "N")]
        numbers: Vec<i64>,
        /// Delete only the downloaded video of a finished stream, keeping its shorts and
        /// transcript; `berber rerun <id> video` downloads it again
        #[arg(long, conflicts_with = "numbers")]
        video: bool,
    },
    /// Show or change settings
    Config {
        #[command(subcommand)]
        action: Option<ConfigAction>,
    },
    /// Show where berber keeps its files
    Paths,
    /// Show, install or update ffmpeg, ffprobe and yt-dlp
    Tools {
        #[command(subcommand)]
        action: Option<ToolsAction>,
    },
    /// Show or install the speech-to-text models
    Models {
        #[command(subcommand)]
        action: Option<ModelsAction>,
    },
    /// Manage the Anthropic API key used when `llm = api_key`
    Auth {
        #[command(subcommand)]
        action: AuthAction,
    },
    /// Talk to Claude through the configured provider
    Llm {
        #[command(subcommand)]
        action: LlmAction,
    },
}

#[derive(Subcommand)]
enum AuthAction {
    /// Store an API key in the system keyring; it is read from a hidden prompt or from stdin
    SetKey,
    /// Show where the key comes from, and check it with a call that costs nothing
    Status,
    /// Remove the stored key from the system keyring
    Clear,
}

#[derive(Subcommand)]
enum LlmAction {
    /// Send one tiny paid request and show which model answered and what it cost in tokens
    Test,
}

#[derive(Subcommand)]
enum ModelsAction {
    /// Download a model: fast, balanced or best (default: the one in the settings)
    Install {
        #[arg(value_parser = parse_model)]
        model: Option<WhisperModel>,
    },
    /// Delete a downloaded model: fast, balanced or best
    Remove {
        #[arg(value_parser = parse_model)]
        model: WhisperModel,
    },
}

#[derive(Subcommand)]
enum ToolsAction {
    /// Download whichever tools are missing
    Install,
    /// Update the tools berber downloaded; tools found on PATH are left alone
    Update,
}

#[derive(Subcommand)]
enum ConfigAction {
    /// Print one setting
    Get { key: String },
    /// Change one setting; an empty value puts the default back where it can
    Set { key: String, value: String },
    /// Every setting with what it does and the values it takes
    Describe,
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    let paths = Paths::from_env()?;
    match cli.command {
        Command::Add { source } => add(&paths, &source),
        Command::List => list(&paths),
        Command::Run { ids } => run_streams(&paths, ids),
        Command::Status { id } => status(&paths, id),
        Command::Chat { id, limit } => chat(&paths, id, limit),
        Command::Shorts { id, number } => match number {
            Some(number) => show_short(&paths, id, number),
            None => list_shorts(&paths, id),
        },
        Command::Render { id, numbers, force } => render(&paths, id, numbers, force),
        Command::Approve { id, numbers } => {
            decide(&paths, id, &numbers, |store, short| store.approve(short))
        }
        Command::Reject {
            id,
            numbers,
            reason,
            note,
        } => decide(&paths, id, &numbers, |store, short| {
            store.reject(short, reason, note.as_deref())
        }),
        Command::Pending { id, numbers } => decide(&paths, id, &numbers, |store, short| {
            store.reset_decision(short)
        }),
        Command::Title { id, number, title } => {
            let store = open_store(&paths)?;
            let short = store.short_at(id, number)?;
            let short = store.set_title(short.id, title.as_deref())?;
            outln!(
                "{:>3}  {}",
                short.position,
                short.title.as_deref().unwrap_or("")
            );
            Ok(())
        }
        Command::Description {
            id,
            number,
            description,
        } => {
            let store = open_store(&paths)?;
            let short = store.short_at(id, number)?;
            let short = store.set_description(short.id, description.as_deref())?;
            outln!(
                "{:>3}  {}",
                short.position,
                short.description.as_deref().unwrap_or("")
            );
            Ok(())
        }
        Command::Shared {
            id,
            numbers,
            platform,
            url,
            undo,
        } => decide(&paths, id, &numbers, |store, short| {
            if undo {
                store.unmark_shared(short, platform)
            } else {
                store.mark_shared(
                    short,
                    platform.unwrap_or(SharePlatform::Other),
                    url.as_deref(),
                )
            }
        }),
        Command::Learned { reset } => learned(&paths, reset),
        Command::Edit { id, number, reset } => edit(&paths, id, number, reset),
        Command::Export { id, numbers, to } => export(&paths, id, &numbers, to),
        Command::Transcript { id, from, limit } => print_transcript(&paths, id, from, limit),
        Command::Rerun { id, stage, from } => {
            let store = open_store(&paths)?;
            let reset = Pipeline::standard().reset(&store, &paths, id, &stage, from)?;
            outln!("#{id} will redo {}", reset.join(", "));
            outln!("run it with `berber run {id}`");
            Ok(())
        }
        Command::Remove { id, numbers, video } => remove(&paths, id, &numbers, video),
        Command::Config { action } => config(&paths, action),
        Command::Paths => {
            outln!("data dir:    {}", paths.data_dir().display());
            outln!("database:    {}", paths.db_path().display());
            outln!("config file: {}", paths.config_path().display());
            Ok(())
        }
        Command::Tools { action } => tools(&paths, action),
        Command::Models { action } => models(&paths, action),
        Command::Auth { action } => auth(action),
        Command::Llm {
            action: LlmAction::Test,
        } => llm_test(&paths),
    }
}

fn open_store(paths: &Paths) -> Result<Store> {
    let path = paths.db_path();
    Store::open(&path).with_context(|| format!("could not open {}", path.display()))
}

fn add(paths: &Paths, input: &str) -> Result<()> {
    let source = Source::parse(input)?;
    let added = open_store(paths)?.add_stream(&source)?;
    let stream = &added.stream;
    let prefix = if added.is_new {
        "added"
    } else {
        "already added"
    };
    outln!(
        "{prefix} #{} {} {}",
        stream.id,
        stream.source.kind(),
        stream.source.reference()
    );
    Ok(())
}

fn list(paths: &Paths) -> Result<()> {
    let streams = open_store(paths)?.streams()?;
    if streams.is_empty() {
        outln!("No streams yet. Add one with: berber add <twitch-vod-url-or-video-file>");
        return Ok(());
    }
    let id_width = streams
        .iter()
        .map(|s| s.id.to_string().len() + 1)
        .max()
        .unwrap_or(0)
        .max(2);
    outln!(
        "{:<id_width$}  {:<6}  {:<7}  {:<10}  TITLE",
        "ID",
        "KIND",
        "STATUS",
        "ADDED"
    );
    for stream in &streams {
        outln!(
            "{:<id_width$}  {:<6}  {:<7}  {:<10}  {}",
            format!("#{}", stream.id),
            stream.source.kind().as_str(),
            stream.status.as_str(),
            stream.created_at.get(..10).unwrap_or(&stream.created_at),
            title(stream),
        );
    }
    Ok(())
}

fn title(stream: &Stream) -> String {
    match &stream.title {
        Some(title) => title.clone(),
        None => stream.source.to_string(),
    }
}

fn run_streams(paths: &Paths, ids: Vec<i64>) -> Result<()> {
    let store = open_store(paths)?;
    let streams: Vec<Stream> = if ids.is_empty() {
        let stages = Pipeline::standard().stage_names();
        let mut unfinished = Vec::new();
        for stream in store.streams()? {
            let jobs = store.jobs(stream.id)?;
            let all_done = stages.iter().all(|stage| {
                jobs.iter()
                    .any(|job| job.stage == *stage && job.status == JobStatus::Done)
            });
            if stream.status != StreamStatus::Done || !all_done {
                unfinished.push(stream);
            }
        }
        unfinished
    } else {
        let mut streams: Vec<Stream> = Vec::new();
        for id in ids {
            if !streams.iter().any(|stream| stream.id == id) {
                streams.push(store.stream(id)?.ok_or(Error::StreamNotFound(id))?);
            }
        }
        streams
    };
    if streams.is_empty() {
        outln!("nothing to run; every stream is done");
        return Ok(());
    }

    let interrupted = Arc::new(AtomicBool::new(false));
    let flag = interrupted.clone();
    ctrlc::set_handler(move || flag.store(true, Ordering::Relaxed))
        .context("could not handle Ctrl-C")?;

    let (worker, events) = Worker::spawn(paths.clone(), Pipeline::standard())?;
    for stream in &streams {
        worker.enqueue(stream.id);
    }
    let mut worker = Some(worker);
    let mut printer = EventPrinter::default();
    while printer.ended.len() < streams.len() {
        if interrupted.load(Ordering::Relaxed)
            && let Some(worker) = worker.take()
        {
            outln!("cancelling...");
            worker.shutdown();
        }
        match events.recv_timeout(Duration::from_millis(100)) {
            Ok(event) => printer.print(&event),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(worker);

    outln!();
    let mut failed = 0;
    for stream in &streams {
        let stream = store.stream(stream.id)?.unwrap_or_else(|| stream.clone());
        let (label, detail) = match printer.ended.get(&stream.id) {
            Some(Ended::Done) => ("done", title(&stream)),
            Some(Ended::Failed(error)) => {
                failed += 1;
                ("failed", error.clone())
            }
            Some(Ended::Cancelled) => ("cancelled", title(&stream)),
            None => ("not run", title(&stream)),
        };
        outln!("#{:<4} {label:<9}  {detail}", stream.id);
    }
    if interrupted.load(Ordering::Relaxed) {
        bail!("interrupted");
    }
    if failed > 0 {
        bail!("{failed} of {} streams failed", streams.len());
    }
    Ok(())
}

enum Ended {
    Done,
    Failed(String),
    Cancelled,
}

const QUIET_FOR: Duration = Duration::from_secs(15);

#[derive(Default)]
struct EventPrinter {
    ended: HashMap<i64, Ended>,
    printed: HashMap<(i64, &'static str), Printed>,
}

struct Printed {
    step: u32,
    message: Option<berber_core::Message>,
    at: Instant,
}

impl EventPrinter {
    fn print(&mut self, event: &Event) {
        match event {
            Event::StageStarted { stream_id, stage } => outln!("#{stream_id} {stage}..."),
            Event::Progress {
                stream_id,
                stage,
                fraction,
                message,
            } => {
                let percent = (fraction * 100.0).floor() as u32;
                let step = percent / 10;
                // Stages tick their message often (bytes, speed); print every 10%, and a
                // changed message only after a quiet spell.
                if let Some(last) = self.printed.get(&(*stream_id, *stage))
                    && last.step == step
                    && (last.message == *message || last.at.elapsed() < QUIET_FOR)
                {
                    return;
                }
                self.printed.insert(
                    (*stream_id, *stage),
                    Printed {
                        step,
                        message: message.clone(),
                        at: Instant::now(),
                    },
                );
                match message {
                    Some(message) => outln!("#{stream_id} {stage} {percent:>3}%  {message}"),
                    None => outln!("#{stream_id} {stage} {percent:>3}%"),
                }
            }
            Event::ShortReady {
                stream_id,
                position,
                ..
            } => outln!("#{stream_id} short {position} ready"),
            Event::RenderProgress { .. } => {}
            Event::StageFinished { stream_id, stage } => outln!("#{stream_id} {stage} done"),
            Event::StreamFinished { stream_id } => {
                self.ended.insert(*stream_id, Ended::Done);
            }
            Event::StreamFailed {
                stream_id,
                stage,
                error,
            } => {
                match stage {
                    Some(stage) => outln!("#{stream_id} {stage} failed: {error}"),
                    None => outln!("#{stream_id} failed: {error}"),
                }
                self.ended
                    .insert(*stream_id, Ended::Failed(error.message.clone()));
            }
            Event::StreamCancelled { stream_id, stage } => {
                match stage {
                    Some(stage) => outln!("#{stream_id} {stage} cancelled"),
                    None => outln!("#{stream_id} cancelled"),
                }
                self.ended.insert(*stream_id, Ended::Cancelled);
            }
        }
    }
}

fn status(paths: &Paths, id: i64) -> Result<()> {
    let store = open_store(paths)?;
    let stream = store.stream(id)?.ok_or(Error::StreamNotFound(id))?;
    outln!("#{} {}", stream.id, title(&stream));
    outln!("  kind      {}  {}", stream.source.kind(), stream.source);
    if let Some(channel) = &stream.channel {
        outln!("  channel   {channel}");
    }
    let duration = stream.duration_s.map_or_else(|| "-".to_string(), hms);
    outln!("  duration  {duration}");
    outln!("  status    {}", stream.status);
    if let Some(error) = &stream.error {
        outln!("  error     {error}");
    }

    let jobs = store.jobs(id)?;
    let stages = Pipeline::standard().stage_names();
    let width = stages.iter().map(|s| s.len()).max().unwrap_or(0).max(5);
    outln!();
    outln!(
        "{:<width$}  {:<9}  {:>8}  ERROR",
        "STAGE",
        "STATUS",
        "PROGRESS"
    );
    for stage in stages {
        let job = jobs.iter().find(|job| job.stage == stage);
        let status = job.map_or(JobStatus::Pending, |job| job.status);
        let percent = job.map_or(0.0, |job| job.progress * 100.0).floor();
        let error = job.and_then(|job| job.error.as_deref()).unwrap_or("");
        let line = format!(
            "{stage:<width$}  {:<9}  {:>7}%  {error}",
            status.as_str(),
            percent
        );
        outln!("{}", line.trim_end());
    }

    let usage = ask::read_usage(&paths.usage_path(id));
    if !usage.is_empty() {
        outln!();
        outln!("CLAUDE");
        for (stage, spend) in &usage {
            outln!("{stage:<width$}  {}", spend.summary());
        }
    }
    Ok(())
}

/// Runs framing (when not done yet) and then `stage` for one stream, outside its jobs.
fn run_render_stages(paths: &Paths, id: i64, stage: Render) -> Result<()> {
    let store = open_store(paths)?;
    store.stream(id)?.ok_or(Error::StreamNotFound(id))?;
    export::chosen(store.shorts(id)?, &stage.positions, id)?;
    let tools = Tools::new(paths)?;
    let settings = Settings::load(&paths.config_path())?;
    let env = Env {
        store: &store,
        paths,
        tools: &tools,
        settings: &settings,
    };
    let cancel = Cancel::default();
    let handle = cancel.clone();
    ctrlc::set_handler(move || handle.cancel()).context("could not handle Ctrl-C")?;
    let pipeline = Pipeline::new(vec![Box::new(Framing), Box::new(stage)]);
    let mut printer = EventPrinter::default();
    pipeline.run_stages(env, id, &cancel, &mut |event| printer.print(&event))?;
    Ok(())
}

fn render(paths: &Paths, id: i64, numbers: Vec<i64>, force: bool) -> Result<()> {
    let started = std::time::SystemTime::now();
    run_render_stages(
        paths,
        id,
        Render {
            positions: numbers.clone(),
            force,
            ..Render::default()
        },
    )?;
    let (shorts, _) = stream_shorts(paths, id)?;
    for short in &shorts {
        if !numbers.is_empty() && !numbers.contains(&short.position) {
            continue;
        }
        let rendered_path = paths.rendered_path(id, short.position);
        let Some(rendered) = Rendered::read(&rendered_path) else {
            continue;
        };
        let fresh = std::fs::metadata(&rendered_path)
            .and_then(|meta| meta.modified())
            .is_ok_and(|at| at >= started);
        let label = if fresh { "rendered" } else { "up to date" };
        outln!(
            "{:>3}  {label:<10}  {:>6.1} s  {:<12}  {:>9}  {}",
            short.position,
            rendered.seconds,
            rendered.encoder,
            human_bytes(rendered.size),
            paths.short_video_path(id, short.position).display()
        );
    }
    Ok(())
}

fn edit(paths: &Paths, id: i64, number: i64, reset: bool) -> Result<()> {
    run_render_stages(
        paths,
        id,
        Render {
            positions: vec![number],
            edits_only: true,
            reset,
            ..Render::default()
        },
    )?;
    outln!("{}", paths.edit_path(id, number).display());
    Ok(())
}

/// Applies `change` to each numbered short of stream `id` and prints what it is now.
fn decide(
    paths: &Paths,
    id: i64,
    numbers: &[i64],
    change: impl Fn(&Store, i64) -> berber_core::Result<Short>,
) -> Result<()> {
    let store = open_store(paths)?;
    store.stream(id)?.ok_or(Error::StreamNotFound(id))?;
    let shorts = numbers
        .iter()
        .map(|&number| store.short_at(id, number))
        .collect::<berber_core::Result<Vec<Short>>>()?;
    let censor = Settings::load(&paths.config_path())?.censor;
    for short in shorts {
        let short = change(&store, short.id)?;
        outln!(
            "{:>3}  {:<22}  {}",
            short.position,
            verdict(&short),
            berber_core::censor::shown(short.title.as_deref().unwrap_or(""), censor)
        );
    }
    Ok(())
}

/// `approved`, `rejected: too long`, `approved, on youtube`...
fn verdict(short: &Short) -> String {
    let mut text = match short.reject_reason {
        Some(reason) => format!("{}: {}", short.status, reason.describe()),
        None => short.status.to_string(),
    };
    let platforms: Vec<&str> = short.shares.iter().map(|s| s.platform.as_str()).collect();
    if !platforms.is_empty() {
        text.push_str(&format!(", on {}", platforms.join(", ")));
    }
    text
}

fn learned(paths: &Paths, reset: bool) -> Result<()> {
    let store = open_store(paths)?;
    let settings = Settings::load(&paths.config_path())?;
    let profile = settings.profile;
    if reset {
        let forgotten = store.forget_learning(profile)?;
        outln!(
            "forgot what was learned from {forgotten} decisions on {profile} shorts; \
             the history of them stays"
        );
        return Ok(());
    }
    if !settings.learn {
        outln!("learning is off; turn it on with `berber config set learn true`");
        return Ok(());
    }
    for (i, learned) in Learned::all(&store, &settings)?.iter().enumerate() {
        if i > 0 {
            outln!();
        }
        let scope = match &learned.channel {
            Some(channel) => format!("channel {channel}, from its own"),
            None => format!("{profile} shorts, from"),
        };
        let rejected: usize = learned.rejected.values().sum();
        outln!(
            "{scope} {} decisions ({} approved, {rejected} rejected)",
            learned.decided,
            learned.approved
        );
        let lessons = learned.lessons();
        if lessons.is_empty() {
            outln!("  nothing learned yet");
        }
        for lesson in &lessons {
            let mark = match lesson {
                Lesson::NotLearned { .. } | Lesson::NotesLeftOut { .. } => '-',
                _ => '+',
            };
            outln!("  {mark} {lesson}");
        }
        let guidance = learned.guidance();
        if !guidance.is_empty() {
            outln!();
            outln!("added to the prompts that cut shorts:");
            for line in guidance.lines() {
                outln!("  | {line}");
            }
        }
    }
    Ok(())
}

fn parse_reason(text: &str) -> Result<RejectReason, String> {
    RejectReason::parse(text)
        .ok_or_else(|| format!("expected one of: {}", RejectReason::NAMES.join(", ")))
}

fn parse_platform(text: &str) -> Result<SharePlatform, String> {
    SharePlatform::parse(text)
        .ok_or_else(|| format!("expected one of: {}", SharePlatform::NAMES.join(", ")))
}

fn export(paths: &Paths, id: i64, numbers: &[i64], to: Option<std::path::PathBuf>) -> Result<()> {
    let store = open_store(paths)?;
    let stream = store.stream(id)?.ok_or(Error::StreamNotFound(id))?;
    let settings = Settings::load(&paths.config_path())?;
    let shorts = export::chosen(store.shorts(id)?, numbers, id)?;
    if shorts.is_empty() {
        bail!(
            "#{id} has no approved shorts; name the ones to export, e.g. `berber export {id} 1 2`"
        );
    }
    let dir = to.unwrap_or_else(|| settings.resolved_output_dir());
    let exported = export::export(paths, &stream, &shorts, &dir, settings.censor)?;
    for (short, done) in shorts.iter().zip(&exported) {
        store.set_exported(short.id, &done.video)?;
        let note = if done.reused { "  (already there)" } else { "" };
        outln!("{:>3}  {}{note}", done.position, done.video.display());
        if done.stale {
            outln!(
                "     note: its edit changed since it was rendered; run `berber render {id} {}`",
                done.position
            );
        }
    }
    Ok(())
}

fn stream_shorts(paths: &Paths, id: i64) -> Result<(Vec<Short>, bool)> {
    let store = open_store(paths)?;
    store.stream(id)?.ok_or(Error::StreamNotFound(id))?;
    let shorts = store.shorts(id)?;
    let done = store
        .jobs(id)?
        .iter()
        .any(|job| job.stage == "shorts" && job.status == JobStatus::Done);
    Ok((shorts, done))
}

fn list_shorts(paths: &Paths, id: i64) -> Result<()> {
    let (shorts, done) = stream_shorts(paths, id)?;
    if shorts.is_empty() {
        if done {
            outln!("#{id} has no shorts that scored high enough");
            return Ok(());
        }
        bail!("#{id} has no shorts yet; run `berber run {id}`");
    }
    let settings = Settings::load(&paths.config_path())?;
    let (censor, min_score) = (settings.censor, f64::from(settings.min_score()));
    let below = |score: Option<f64>| score.is_some_and(|s| s < min_score);
    outln!(
        "{:>3}  {:>5}  {:<7}  {:<7}  {:>5}  {:<8}  TITLE",
        "#",
        "SCORE",
        "START",
        "END",
        "LEN",
        "STATUS"
    );
    for short in &shorts {
        let title = short.title.as_deref().unwrap_or("");
        outln!(
            "{:>3}  {:>5}  {:<7}  {:<7}  {:>5}  {:<8}  {}",
            short.position,
            short.score.map_or_else(
                || "-".into(),
                |s| format!("{s:.0}{}", if below(Some(s)) { "*" } else { "" })
            ),
            hms(short.start_s),
            hms(short.end_s),
            minutes(short.duration()),
            short.status.as_str(),
            berber_core::censor::shown(title, censor)
        );
    }
    if shorts.iter().any(|short| below(short.score)) {
        outln!("* below min_score {min_score:.0}: kept so a long stream has enough to choose from");
    }
    let counts = open_store(paths)?.short_counts(id)?;
    outln!(
        "{} pending, {} approved, {} rejected, {} shared",
        counts.pending,
        counts.approved,
        counts.rejected,
        counts.shared
    );
    Ok(())
}

fn show_short(paths: &Paths, id: i64, number: i64) -> Result<()> {
    let (shorts, _) = stream_shorts(paths, id)?;
    let Some(short) = shorts.iter().find(|short| short.position == number) else {
        bail!("#{id} has no short {number}; list them with `berber shorts {id}`");
    };
    let censor = Settings::load(&paths.config_path())?.censor;
    let shown =
        |text: &Option<String>| berber_core::censor::shown(text.as_deref().unwrap_or(""), censor);
    outln!("{}  {}", short.position, shown(&short.title));
    let score = short
        .score
        .map_or_else(|| "-".into(), |s| format!("{s:.0}/10"));
    outln!("  score     {score}");
    outln!("  status    {}", verdict(short));
    if let Some(note) = &short.reject_note {
        outln!("  note      {note}");
    }
    for share in &short.shares {
        if let Some(url) = &share.url {
            outln!("  posted    {url}");
        }
    }
    if let Some(path) = &short.exported_to {
        outln!("  exported  {}", path.display());
    }
    if let Some(original) = &short.original_title {
        outln!(
            "  claude's  {}",
            berber_core::censor::shown(original, censor)
        );
    }
    match (short.layout, &short.layout_why) {
        (Some(layout), Some(why)) => outln!("  layout    {layout} ({why})"),
        (Some(layout), None) => outln!("  layout    {layout}"),
        (None, _) => {}
    }
    let ranges: Vec<String> = short
        .ranges
        .iter()
        .map(|&(start, end)| format!("{} - {}", clock(start), clock(end)))
        .collect();
    outln!(
        "  ranges    {}  ({})",
        ranges.join(", "),
        minutes(short.duration())
    );
    if let Some(message) = &short.chat_message {
        let at = short.start_s - message.offset_s;
        let when = if at >= 0.0 {
            format!("{at:.0} s before")
        } else {
            format!("{:.0} s after", -at)
        };
        outln!(
            "  chat      {}: {}  ({when})",
            message.user,
            berber_core::censor::shown(&message.text, censor)
        );
    }
    if let Some(model) = &short.model {
        let cost = short
            .cost_usd
            .map_or_else(String::new, |cost| format!(", ${cost:.2}"));
        outln!(
            "  model     {model}, {} tokens in, {} out{cost}",
            short.input_tokens,
            short.output_tokens
        );
    }
    outln!("  why       {}", short.why.as_deref().unwrap_or(""));
    outln!();
    outln!("{}", shown(&short.description));

    let path = paths.transcript_path(id);
    if path.exists() {
        outln!();
        let words = moments::words(&transcript::read(&path)?);
        for (i, &(start, end)) in short.ranges.iter().enumerate() {
            if i > 0 {
                let skipped = start - short.ranges[i - 1].1;
                outln!("  ... {skipped:.0} s left out ...");
            }
            let inside: Vec<moments::Word> = words
                .iter()
                .filter(|w| w.start >= start && w.end <= end)
                .cloned()
                .collect();
            for line in moments::lines(&inside, 12.0) {
                outln!("{}  {}", hms(line.start), line.text);
            }
        }
    }
    Ok(())
}

/// `h:mm:ss.s`
fn clock(seconds: f64) -> String {
    moments::clock(seconds, true)
}

/// `m:ss`
fn minutes(seconds: f64) -> String {
    let total = seconds.round() as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

fn chat(paths: &Paths, id: i64, limit: Option<usize>) -> Result<()> {
    let store = open_store(paths)?;
    store.stream(id)?.ok_or(Error::StreamNotFound(id))?;
    let path = paths.chat_path(id);
    if !path.exists() {
        let fetched = store
            .jobs(id)?
            .iter()
            .any(|job| job.stage == "chat" && job.status == JobStatus::Done);
        if fetched {
            outln!("#{id} has no chat");
            return Ok(());
        }
        bail!("the chat of #{id} has not been fetched yet; run `berber run {id}`");
    }
    for message in chat::read(&path, limit)? {
        outln!(
            "{}  {}: {}",
            hms(message.offset_s),
            message.user,
            message.text
        );
    }
    Ok(())
}

fn print_transcript(paths: &Paths, id: i64, from: Option<f64>, limit: Option<usize>) -> Result<()> {
    let store = open_store(paths)?;
    store.stream(id)?.ok_or(Error::StreamNotFound(id))?;
    let path = paths.transcript_path(id);
    if !path.exists() {
        bail!("#{id} has no transcript yet; run `berber run {id}`");
    }
    let primary = transcript::read_meta(&paths.transcript_meta_path(id))
        .map(|meta| meta.primary)
        .unwrap_or_default();
    let from = from.unwrap_or(0.0);
    let lines = transcript::read(&path)?
        .into_iter()
        .filter(|segment| segment.end > from)
        .take(limit.unwrap_or(usize::MAX));
    for segment in lines {
        if segment.lang.is_empty() || primary.is_empty() || segment.lang == primary {
            outln!("{}  {}", hms(segment.start), segment.text);
        } else {
            outln!(
                "{}  [{}] {}",
                hms(segment.start),
                segment.lang,
                segment.text
            );
        }
    }
    Ok(())
}

/// `h:mm:ss`, `m:ss` or plain seconds.
fn parse_clock(text: &str) -> Result<f64, String> {
    let mut seconds = 0.0;
    let parts: Vec<&str> = text.split(':').collect();
    if parts.len() > 3 {
        return Err(format!("`{text}` is not a time like 1:02:30"));
    }
    for part in parts {
        let value: f64 = part
            .parse()
            .ok()
            .filter(|v: &f64| v.is_finite() && *v >= 0.0)
            .ok_or_else(|| format!("`{text}` is not a time like 1:02:30"))?;
        seconds = seconds * 60.0 + value;
    }
    Ok(seconds)
}

fn parse_model(text: &str) -> Result<WhisperModel, String> {
    WhisperModel::parse(text)
        .ok_or_else(|| format!("expected one of: {}", WhisperModel::NAMES.join(", ")))
}

fn hms(seconds: f64) -> String {
    let total = seconds.round() as u64;
    format!("{}:{:02}:{:02}", total / 3600, total / 60 % 60, total % 60)
}

fn config(paths: &Paths, action: Option<ConfigAction>) -> Result<()> {
    let path = paths.config_path();
    let mut settings = Settings::load(&path)?;
    match action {
        None => {
            for entry in settings.list() {
                outln!("{} = {}", entry.meta.key, entry.value);
            }
        }
        Some(ConfigAction::Describe) => {
            let mut group = None;
            for entry in settings.list() {
                let meta = entry.meta;
                if group != Some(meta.group) {
                    if group.is_some() {
                        outln!();
                    }
                    outln!("[{}]", meta.group);
                    group = Some(meta.group);
                }
                outln!("{} = {}", meta.key, entry.value);
                outln!("    {}", meta.description);
                let default = if entry.default.is_empty() {
                    "(none)"
                } else {
                    &entry.default
                };
                outln!("    takes {}; default {default}", meta.kind.allowed());
            }
        }
        Some(ConfigAction::Get { key }) => outln!("{}", settings.get(&key)?),
        Some(ConfigAction::Set { key, value }) => {
            settings.set(&key, &value)?;
            settings.save(&path)?;
            outln!("{key} = {}", settings.get(&key)?);
        }
    }
    Ok(())
}

fn tools(paths: &Paths, action: Option<ToolsAction>) -> Result<()> {
    let tools = Tools::new(paths)?;
    match action {
        None => print_tools(&tools),
        Some(ToolsAction::Install) => {
            let missing = tools.missing();
            if missing.is_empty() {
                outln!("all tools are installed");
            } else {
                let names: Vec<&str> = missing.iter().map(|t| t.as_str()).collect();
                outln!(
                    "installing {} into {}",
                    names.join(", "),
                    tools.dir().display()
                );
                tools.install(&missing, &mut DownloadPrinter::default())?;
                outln!();
            }
            print_tools(&tools);
        }
        Some(ToolsAction::Update) => {
            for update in tools.update(&mut DownloadPrinter::default())? {
                let message = match update.outcome {
                    UpdateOutcome::Missing => "missing; run `berber tools install`".to_string(),
                    UpdateOutcome::System(path) => {
                        format!("system-managed, left alone ({})", path.display())
                    }
                    UpdateOutcome::UpToDate(version) => {
                        format!("up to date ({})", version.as_deref().unwrap_or("?"))
                    }
                    UpdateOutcome::Updated { from, to } => format!(
                        "updated {} -> {}",
                        from.as_deref().unwrap_or("?"),
                        to.as_deref().unwrap_or("?")
                    ),
                };
                outln!("{:<8} {message}", update.tool.as_str());
            }
        }
    }
    Ok(())
}

fn models(paths: &Paths, action: Option<ModelsAction>) -> Result<()> {
    let models = Models::new(paths)?;
    let selected = Settings::load(&paths.config_path())?.whisper_model;
    match action {
        None => print_models(&models, selected),
        Some(ModelsAction::Install { model }) => {
            let model = model.unwrap_or(selected);
            let file = models::file(model);
            outln!(
                "installing the {model} model ({}) into {}",
                file.name,
                models.dir().display()
            );
            if models.install(model, &mut DownloadPrinter::default())? {
                outln!();
            } else {
                outln!("already installed");
            }
            print_models(&models, selected);
        }
        Some(ModelsAction::Remove { model }) => {
            let freed = remove::model(&open_store(paths)?, &models, model)?;
            if freed == 0 {
                outln!("the {model} model is not downloaded");
            } else {
                outln!("removed the {model} model, freeing {}", human_bytes(freed));
            }
            print_models(&models, selected);
        }
    }
    Ok(())
}

fn remove(paths: &Paths, id: i64, numbers: &[i64], video: bool) -> Result<()> {
    let store = open_store(paths)?;
    if video {
        let freed = remove::source_video(&store, paths, id)?;
        outln!("removed the video of #{id}, freeing {}", human_bytes(freed));
        outln!("download it again with `berber rerun {id} video` and `berber run {id}`");
        return Ok(());
    }
    if numbers.is_empty() {
        let removed = remove::stream(&store, paths, id)?;
        match removed.freed {
            0 => outln!("removed #{id}"),
            freed => outln!("removed #{id}, freeing {}", human_bytes(freed)),
        }
        print_left(&removed);
        return Ok(());
    }
    let shorts = numbers
        .iter()
        .map(|&number| store.short_at(id, number))
        .collect::<berber_core::Result<Vec<Short>>>()?;
    for short in shorts {
        let removed = remove::short(&store, paths, short.id)?;
        outln!("removed short {} of #{id}", short.position);
        print_left(&removed);
    }
    Ok(())
}

fn print_left(removed: &remove::Removed) {
    if let Some(left) = &removed.left {
        eprintln!(
            "could not delete {}; berber tries again on the next removal",
            left.display()
        );
    }
}

fn print_models(models: &Models, selected: WhisperModel) {
    outln!("  {:<8}  {:<9}  {:>8}  FILE", "MODEL", "STATUS", "SIZE");
    for status in models.status() {
        let marker = if status.model == selected { '*' } else { ' ' };
        let installed = if status.installed {
            "installed"
        } else {
            "missing"
        };
        outln!(
            "{marker} {:<8}  {installed:<9}  {:>8}  {}",
            status.model.as_str(),
            berber_core::paths::human_bytes(status.file.size),
            status.file.name
        );
    }
    outln!("* selected; change with `berber config set whisper_model <name>`");
    outln!("runs on: {}", transcript::backend());
}

fn auth(action: AuthAction) -> Result<()> {
    let store = OsKeyring;
    match action {
        AuthAction::SetKey => {
            let key = read_key()?;
            let checked = ApiProvider::new(key.clone(), Default::default())?.verify_key();
            if let Err(err @ Error::Llm(llm::LlmError::InvalidApiKey)) = checked {
                return Err(err).context("the key was not saved");
            }
            store.set(&key)?;
            match checked {
                Ok(()) => outln!("saved the key in the system keyring; it works"),
                Err(err) => {
                    outln!("saved the key in the system keyring, but could not check it: {err}")
                }
            }
        }
        AuthAction::Status => {
            let found = keys::resolve(&store, keys::env_key());
            let found = match found {
                Ok(Some(found)) => found,
                Ok(None) => {
                    outln!("no API key; set one with `berber auth set-key`");
                    return Ok(());
                }
                Err(err) => {
                    outln!("no API key: {err}");
                    outln!("set {} or fix the keyring", keys::ENV_VAR);
                    return Ok(());
                }
            };
            let source = match found.source {
                KeySource::Keyring => "system keyring".to_string(),
                KeySource::Env => format!("environment variable {}", keys::ENV_VAR),
            };
            outln!("key from {source}");
            match ApiProvider::new(found.key, Default::default())?.verify_key() {
                Ok(()) => outln!("the key works"),
                Err(err) => bail!(err),
            }
        }
        AuthAction::Clear => {
            if store.delete()? {
                outln!("removed the key from the system keyring");
            } else {
                outln!("no key was stored in the system keyring");
            }
            if keys::env_key().is_some() {
                outln!("{} is still set in the environment", keys::ENV_VAR);
            }
        }
    }
    Ok(())
}

fn read_key() -> Result<ApiKey> {
    use std::io::IsTerminal;
    let text = if std::io::stdin().is_terminal() {
        rpassword::prompt_password("Anthropic API key (input is hidden): ")?
    } else {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        line
    };
    ApiKey::new(&text).context("no key given")
}

fn llm_test(paths: &Paths) -> Result<()> {
    let settings = Settings::load(&paths.config_path())?;
    let provider = match settings.llm {
        LlmKind::ClaudeCode => "Claude Code (experimental)",
        LlmKind::ApiKey => "Claude API",
    };
    outln!("provider:  {provider}");
    let llm = Llm::from_settings(&settings)?;
    let answer = llm::check(&llm)?;
    let model = if answer.fell_back() {
        format!(
            "{} (fell back from {})",
            answer.model, answer.requested_model
        )
    } else {
        answer.model.clone()
    };
    let usage = answer.usage;
    outln!("model:     {model}");
    outln!(
        "tokens:    {} in, {} out, {} cache read, {} cache write",
        usage.input_tokens,
        usage.output_tokens,
        usage.cache_read_tokens,
        usage.cache_write_tokens
    );
    if let Some(cost) = answer.cost_usd {
        outln!("cost:      ${cost:.4} (as reported by Claude Code)");
    }
    outln!("duration:  {:.1}s", answer.duration.as_secs_f64());
    outln!(
        "answer:    ok={} topic={:?}",
        answer.value.ok,
        answer.value.topic
    );
    Ok(())
}

fn print_tools(tools: &Tools) {
    let rows: Vec<[String; 5]> = tools
        .status()
        .into_iter()
        .map(|status| {
            let tool = status.tool.to_string();
            match status.located {
                None => [tool, "missing".into(), "-".into(), "-".into(), "-".into()],
                Some(located) => [
                    tool,
                    "ok".into(),
                    located.origin.to_string(),
                    status.version.unwrap_or_else(|| "?".into()),
                    located.path.display().to_string(),
                ],
            }
        })
        .collect();
    let width = rows
        .iter()
        .map(|row| row[3].len())
        .max()
        .unwrap_or(0)
        .max(7);
    outln!(
        "{:<8} {:<7}  {:<7}  {:<width$}  PATH",
        "TOOL",
        "STATUS",
        "SOURCE",
        "VERSION"
    );
    for [tool, status, origin, version, path] in rows {
        outln!("{tool:<8} {status:<7}  {origin:<7}  {version:<width$}  {path}");
    }
}

#[derive(Default)]
struct DownloadPrinter {
    file: String,
    step: Option<u64>,
}

impl berber_core::tools::Progress for DownloadPrinter {
    fn download(&mut self, file: &str, done: u64, total: Option<u64>) {
        if file != self.file {
            self.file = file.to_string();
            self.step = None;
        }
        let step = match total {
            Some(total) if total > 0 => done * 10 / total,
            _ => done / (10 << 20),
        };
        if self.step == Some(step) {
            return;
        }
        self.step = Some(step);
        let mb = |bytes: u64| bytes as f64 / 1_048_576.0;
        match total {
            Some(total) if total > 0 => outln!(
                "  {file} {:>3}%  {:.1} / {:.1} MB",
                step * 10,
                mb(done),
                mb(total)
            ),
            _ => outln!("  {file} {:.1} MB", mb(done)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Gone;

    impl std::io::Write for Gone {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn lines_end_with_a_newline_and_a_gone_reader_shows() {
        let mut out = Vec::new();
        write_line(&mut out, format_args!("#{} {}", 1, "done")).unwrap();
        write_line(&mut out, format_args!("")).unwrap();
        assert_eq!(out, b"#1 done\n\n");
        let err = write_line(&mut Gone, format_args!("x")).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe);
    }
}
