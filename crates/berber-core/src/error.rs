use std::path::PathBuf;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not find a home directory; set BERBER_HOME")]
    NoHome,
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("database: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("database is at schema version {found}, newer than this berber supports ({supported})")]
    DbTooNew { found: i64, supported: usize },
    #[error("invalid config file {path}: {source}")]
    ConfigParse {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[error("could not write config: {0}")]
    ConfigWrite(#[from] toml::ser::Error),
    #[error("unknown setting `{0}` (known: {known})", known = crate::Settings::KEYS.join(", "))]
    UnknownSetting(String),
    #[error("invalid value `{value}` for {key} (expected one of: {expected})")]
    InvalidSetting {
        key: &'static str,
        value: String,
        expected: String,
    },
    #[error(
        "`{0}` is not something berber can add; use a Twitch VOD link \
         (https://www.twitch.tv/videos/<id>) or a path to a local video file"
    )]
    UnrecognizedSource(String),
    #[error("{0} links are not supported yet; use a Twitch VOD link or a local video file")]
    UnsupportedSource(&'static str),
    #[error("no such file: {0}")]
    MissingFile(PathBuf),
    #[error("{0} is a directory, not a video file")]
    NotAFile(PathBuf),
    #[error("path is not valid UTF-8: {0}")]
    NonUtf8Path(PathBuf),
    #[error("no stream #{0}")]
    StreamNotFound(i64),
    #[error("unknown stage `{stage}` (stages: {known})")]
    UnknownStage { stage: String, known: String },
    #[error("#{0} is running; wait for it or cancel it first")]
    StreamRunning(i64),
    #[error(
        "berber cannot download {tool} for {os}/{arch}; install it yourself and make sure it is on PATH"
    )]
    UnsupportedPlatform {
        tool: &'static str,
        os: &'static str,
        arch: &'static str,
    },
    #[error(
        "ffmpeg is not installed and berber does not download it on macOS; \
         install it with `brew install ffmpeg`"
    )]
    FfmpegOnMacos,
    #[error("{url}: {source}")]
    Http {
        url: String,
        source: Box<ureq::Error>,
    },
    #[error("downloading {file}: {source}")]
    Download {
        file: String,
        source: std::io::Error,
    },
    #[error("release {release} has no file named {asset}")]
    AssetMissing { release: String, asset: String },
    #[error("{file} is not listed in {list}")]
    ChecksumMissing { file: String, list: String },
    #[error(
        "checksum mismatch for {file}: expected {expected}, got {actual}; the download was deleted"
    )]
    ChecksumMismatch {
        file: String,
        expected: String,
        actual: String,
    },
    #[error("{archive}: {message}")]
    Archive { archive: String, message: String },
    #[error("{0} is not installed; run `berber tools install`")]
    ToolMissing(crate::Tool),
    #[error("{tool} failed: {message}")]
    ToolFailed { tool: crate::Tool, message: String },
    #[error("could not read {tool} output: {message}")]
    ToolOutput { tool: crate::Tool, message: String },
    #[error("cancelled")]
    Cancelled,
    #[error("the video file {0} is gone; put it back, or remove the stream and add it again")]
    VideoMissing(PathBuf),
    #[error(
        "not enough free disk space in {dir}: this stream needs about {needed}, but only {available} is free",
        needed = crate::paths::human_bytes(*needed),
        available = crate::paths::human_bytes(*available)
    )]
    NotEnoughSpace {
        dir: PathBuf,
        needed: u64,
        available: u64,
    },
    #[error("could not fetch chat from Twitch: {0}")]
    Chat(String),
    #[error("{path}:{line}: {source}")]
    ChatFile {
        path: PathBuf,
        line: usize,
        source: serde_json::Error,
    },
    #[error("the {0} speech model is not installed; run `berber models install`")]
    ModelMissing(crate::settings::WhisperModel),
    #[error("speech recognition: {0}")]
    Whisper(String),
    #[error("{path}: {message}")]
    AudioFormat { path: PathBuf, message: String },
    #[error("{path}:{line}: {source}")]
    TranscriptFile {
        path: PathBuf,
        line: usize,
        source: serde_json::Error,
    },
    #[error(transparent)]
    Llm(#[from] crate::llm::LlmError),
    #[error("face detection: {0}")]
    Faces(String),
    #[error("{path}: {source}")]
    EditFile {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("{path} is edit version {found}, newer than this berber supports ({supported})")]
    EditTooNew {
        path: PathBuf,
        found: u32,
        supported: u32,
    },
    #[error("invalid edit: {0}")]
    InvalidEdit(String),
    #[error("#{stream_id} has no short {position}")]
    ShortNotFound { stream_id: i64, position: i64 },
    #[error(
        "short {position} of #{stream_id} is not rendered yet; run `berber render {stream_id} {position}`"
    )]
    NotRendered { stream_id: i64, position: i64 },
    #[error("render: {0}")]
    Render(String),
    #[error("ffmpeg has no H.264 encoder that works here (tried: {0})")]
    NoEncoder(String),
    #[error("invalid tools manifest {path}: {source}")]
    ManifestParse {
        path: PathBuf,
        source: toml::de::Error,
    },
}

impl Error {
    pub(crate) fn io(path: impl Into<PathBuf>) -> impl FnOnce(std::io::Error) -> Self {
        let path = path.into();
        move |source| Self::Io { path, source }
    }
}
