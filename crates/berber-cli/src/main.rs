use std::process::ExitCode;

use anyhow::{Context, Result};
use berber_core::store::Stream;
use berber_core::{Paths, Settings, Source, Store};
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
