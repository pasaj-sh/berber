use std::process::ExitCode;

use anyhow::{Context, Result};
use berber_core::store::Stream;
use berber_core::tools::UpdateOutcome;
use berber_core::{Paths, Settings, Source, Store, Tools};
use clap::{Parser, Subcommand};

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
    /// Remove a stream and everything made from it
    Remove { id: i64 },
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
    /// Change one setting
    Set { key: String, value: String },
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
        Command::Remove { id } => {
            open_store(&paths)?.remove_stream(id)?;
            let dir = paths.stream_dir_path(id);
            if dir.exists() {
                std::fs::remove_dir_all(&dir)?;
            }
            println!("removed #{id}");
            Ok(())
        }
        Command::Config { action } => config(&paths, action),
        Command::Paths => {
            println!("data dir:    {}", paths.data_dir().display());
            println!("database:    {}", paths.db_path().display());
            println!("config file: {}", paths.config_path().display());
            Ok(())
        }
        Command::Tools { action } => tools(&paths, action),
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
    println!(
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
        println!("No streams yet. Add one with: berber add <twitch-vod-url-or-video-file>");
        return Ok(());
    }
    let id_width = streams
        .iter()
        .map(|s| s.id.to_string().len() + 1)
        .max()
        .unwrap_or(0)
        .max(2);
    println!(
        "{:<id_width$}  {:<6}  {:<7}  {:<10}  TITLE",
        "ID", "KIND", "STATUS", "ADDED"
    );
    for stream in &streams {
        println!(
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

fn config(paths: &Paths, action: Option<ConfigAction>) -> Result<()> {
    let path = paths.config_path();
    let mut settings = Settings::load(&path)?;
    match action {
        None => {
            for key in Settings::KEYS {
                println!("{key} = {}", settings.get(key)?);
            }
        }
        Some(ConfigAction::Get { key }) => println!("{}", settings.get(&key)?),
        Some(ConfigAction::Set { key, value }) => {
            settings.set(&key, &value)?;
            settings.save(&path)?;
            println!("{key} = {}", settings.get(&key)?);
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
                println!("all tools are installed");
            } else {
                let names: Vec<&str> = missing.iter().map(|t| t.as_str()).collect();
                println!(
                    "installing {} into {}",
                    names.join(", "),
                    tools.dir().display()
                );
                tools.install(&missing, &mut DownloadPrinter::default())?;
                println!();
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
                println!("{:<8} {message}", update.tool.as_str());
            }
        }
    }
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
    println!(
        "{:<8} {:<7}  {:<7}  {:<width$}  PATH",
        "TOOL", "STATUS", "SOURCE", "VERSION"
    );
    for [tool, status, origin, version, path] in rows {
        println!("{tool:<8} {status:<7}  {origin:<7}  {version:<width$}  {path}");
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
            Some(total) if total > 0 => println!(
                "  {file} {:>3}%  {:.1} / {:.1} MB",
                step * 10,
                mb(done),
                mb(total)
            ),
            _ => println!("  {file} {:.1} MB", mb(done)),
        }
    }
}
