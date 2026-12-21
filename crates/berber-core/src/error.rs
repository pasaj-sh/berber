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
    #[error("#{0} is not done yet; its video is still needed")]
    StreamNotDone(i64),
    #[error("{0} is your own file; berber never deletes it")]
    OwnFile(PathBuf),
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
    #[error("the {0} speech model is in use by a transcription; wait for it or cancel it first")]
    ModelInUse(crate::settings::WhisperModel),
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
    #[error("there is no short with id {0}")]
    NoSuchShort(i64),
    #[error("a title cannot be empty")]
    EmptyTitle,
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
    /// What went wrong, as a stable kind a UI can word in its own language.
    pub fn kind(&self) -> ErrorKind {
        use crate::llm::LlmError as L;
        match self {
            Self::NoHome => ErrorKind::NoHome,
            Self::Io { .. } => ErrorKind::Io,
            Self::Db(_) => ErrorKind::Database,
            Self::DbTooNew { .. } => ErrorKind::DatabaseTooNew,
            Self::ConfigParse { .. } | Self::ConfigWrite(_) | Self::ManifestParse { .. } => {
                ErrorKind::ConfigInvalid
            }
            Self::UnknownSetting(_) => ErrorKind::UnknownSetting,
            Self::InvalidSetting { .. } => ErrorKind::InvalidSetting,
            Self::UnrecognizedSource(_) => ErrorKind::UnrecognizedSource,
            Self::UnsupportedSource(_) => ErrorKind::UnsupportedSource,
            Self::MissingFile(_) => ErrorKind::FileMissing,
            Self::NotAFile(_) => ErrorKind::NotAFile,
            Self::NonUtf8Path(_) => ErrorKind::PathNotUtf8,
            Self::StreamNotFound(_) => ErrorKind::StreamNotFound,
            Self::UnknownStage { .. } => ErrorKind::UnknownStage,
            Self::StreamRunning(_) => ErrorKind::StreamRunning,
            Self::StreamNotDone(_) => ErrorKind::StreamNotDone,
            Self::OwnFile(_) => ErrorKind::OwnFile,
            Self::UnsupportedPlatform { .. } => ErrorKind::PlatformUnsupported,
            Self::FfmpegOnMacos => ErrorKind::FfmpegOnMacos,
            Self::Http { .. } => ErrorKind::Network,
            Self::Download { .. } => ErrorKind::DownloadFailed,
            Self::AssetMissing { .. }
            | Self::ChecksumMissing { .. }
            | Self::ChecksumMismatch { .. }
            | Self::Archive { .. } => ErrorKind::BadDownload,
            Self::ToolMissing(_) => ErrorKind::ToolMissing,
            Self::ToolFailed { .. } => ErrorKind::ToolFailed,
            Self::ToolOutput { .. } => ErrorKind::ToolOutput,
            Self::Cancelled => ErrorKind::Cancelled,
            Self::VideoMissing(_) => ErrorKind::VideoMissing,
            Self::NotEnoughSpace { .. } => ErrorKind::DiskFull,
            Self::Chat(_) => ErrorKind::ChatUnavailable,
            Self::ChatFile { .. } | Self::TranscriptFile { .. } | Self::EditFile { .. } => {
                ErrorKind::CorruptFile
            }
            Self::ModelMissing(_) => ErrorKind::SpeechModelMissing,
            Self::ModelInUse(_) => ErrorKind::SpeechModelInUse,
            Self::Whisper(_) => ErrorKind::Speech,
            Self::AudioFormat { .. } => ErrorKind::AudioFormat,
            Self::Faces(_) => ErrorKind::FaceDetection,
            Self::EditTooNew { .. } => ErrorKind::EditTooNew,
            Self::InvalidEdit(_) => ErrorKind::InvalidEdit,
            Self::ShortNotFound { .. } | Self::NoSuchShort(_) => ErrorKind::ShortNotFound,
            Self::EmptyTitle => ErrorKind::EmptyTitle,
            Self::NotRendered { .. } => ErrorKind::NotRendered,
            Self::Render(_) => ErrorKind::Render,
            Self::NoEncoder(_) => ErrorKind::NoEncoder,
            Self::Llm(err) => match err {
                L::NoApiKey => ErrorKind::NoApiKey,
                L::InvalidApiKey => ErrorKind::InvalidApiKey,
                L::PermissionDenied(_) => ErrorKind::ApiPermission,
                L::OutOfCredit(_) => ErrorKind::OutOfCredit,
                L::RateLimited { .. } => ErrorKind::RateLimited,
                L::Overloaded => ErrorKind::Overloaded,
                L::Server { .. } => ErrorKind::LlmServer,
                L::Refused { .. } => ErrorKind::Refused,
                L::CutOff(_) => ErrorKind::AnswerCutOff,
                L::TooLong => ErrorKind::RequestTooLong,
                L::Network(_) => ErrorKind::LlmNetwork,
                L::Timeout(_) => ErrorKind::LlmTimeout,
                L::BadRequest(_) => ErrorKind::BadRequest,
                L::ClaudeCodeMissing => ErrorKind::ClaudeCodeMissing,
                L::ClaudeCodeLoggedOut => ErrorKind::ClaudeCodeLoggedOut,
                L::UsageLimit(_) => ErrorKind::UsageLimit,
                L::ClaudeCodeTools(_) => ErrorKind::ClaudeCodeTools,
                L::ClaudeCode(_) => ErrorKind::ClaudeCodeFailed,
                L::SchemaMismatch(_) => ErrorKind::BadAnswer,
                L::Keyring(_) => ErrorKind::Keyring,
            },
        }
    }

    pub(crate) fn io(path: impl Into<PathBuf>) -> impl FnOnce(std::io::Error) -> Self {
        let path = path.into();
        move |source| Self::Io { path, source }
    }
}

text_enum! {
    /// What went wrong, for a UI to word in the user's language. The names are stable: they
    /// are stored with failed streams and jobs, so a kind is never renamed or reused.
    pub enum ErrorKind {
        /// No home directory to keep berber's files in; `BERBER_HOME` fixes it.
        NoHome => "no_home",
        /// Reading or writing a file failed.
        Io => "io",
        /// berber's database could not be read or written.
        Database => "database",
        /// The database was made by a newer berber.
        DatabaseTooNew => "database_too_new",
        /// The settings file, or the tools list, cannot be read.
        ConfigInvalid => "config_invalid",
        UnknownSetting => "unknown_setting",
        /// A setting got a value it does not allow.
        InvalidSetting => "invalid_setting",
        /// What was added is neither a supported link nor a video file.
        UnrecognizedSource => "unrecognized_source",
        /// A link to a site berber cannot take streams from yet.
        UnsupportedSource => "unsupported_source",
        /// A file berber needs is not there, often because an earlier stage has not run.
        FileMissing => "file_missing",
        NotAFile => "not_a_file",
        PathNotUtf8 => "path_not_utf8",
        StreamNotFound => "stream_not_found",
        UnknownStage => "unknown_stage",
        /// The stream is being processed; wait or cancel first.
        StreamRunning => "stream_running",
        /// The stream has stages left that need its video.
        StreamNotDone => "stream_not_done",
        /// A file the user added, which berber never deletes.
        OwnFile => "own_file",
        /// berber cannot download a tool for this system; the user installs it.
        PlatformUnsupported => "platform_unsupported",
        /// ffmpeg is missing on macOS, where berber does not download it.
        FfmpegOnMacos => "ffmpeg_on_macos",
        /// A website could not be reached.
        Network => "network",
        /// A download broke off.
        DownloadFailed => "download_failed",
        /// A download arrived incomplete or altered.
        BadDownload => "bad_download",
        /// ffmpeg, ffprobe or yt-dlp is not installed.
        ToolMissing => "tool_missing",
        /// ffmpeg, ffprobe or yt-dlp stopped with an error.
        ToolFailed => "tool_failed",
        ToolOutput => "tool_output",
        /// The user stopped it.
        Cancelled => "cancelled",
        /// The local video file of a stream was moved or deleted.
        VideoMissing => "video_missing",
        /// Not enough free disk space to download the stream.
        DiskFull => "disk_full",
        /// The chat replay could not be fetched.
        ChatUnavailable => "chat_unavailable",
        /// A file berber wrote earlier cannot be read back.
        CorruptFile => "corrupt_file",
        /// The selected speech model is not downloaded.
        SpeechModelMissing => "speech_model_missing",
        /// A transcription is using the speech model.
        SpeechModelInUse => "speech_model_in_use",
        /// Speech recognition failed.
        Speech => "speech",
        AudioFormat => "audio_format",
        FaceDetection => "face_detection",
        /// An edit file was written by a newer berber.
        EditTooNew => "edit_too_new",
        InvalidEdit => "invalid_edit",
        ShortNotFound => "short_not_found",
        EmptyTitle => "empty_title",
        /// A short must be rendered before this.
        NotRendered => "not_rendered",
        Render => "render",
        /// No video encoder works on this system.
        NoEncoder => "no_encoder",
        /// `llm = api_key` but there is no key.
        NoApiKey => "no_api_key",
        InvalidApiKey => "invalid_api_key",
        ApiPermission => "api_permission",
        /// The Anthropic account has no credit left.
        OutOfCredit => "out_of_credit",
        /// Too many requests; try again shortly.
        RateLimited => "rate_limited",
        /// Claude is overloaded; try again in a few minutes.
        Overloaded => "overloaded",
        LlmServer => "llm_server",
        /// Claude declined to answer.
        Refused => "refused",
        AnswerCutOff => "answer_cut_off",
        RequestTooLong => "request_too_long",
        /// Claude could not be reached.
        LlmNetwork => "llm_network",
        LlmTimeout => "llm_timeout",
        BadRequest => "bad_request",
        ClaudeCodeMissing => "claude_code_missing",
        /// Claude Code needs the user to log in.
        ClaudeCodeLoggedOut => "claude_code_logged_out",
        /// The Claude subscription's usage limit is reached.
        UsageLimit => "usage_limit",
        ClaudeCodeTools => "claude_code_tools",
        ClaudeCodeFailed => "claude_code_failed",
        /// Claude's answer had the wrong shape.
        BadAnswer => "bad_answer",
        /// The system keyring is not available.
        Keyring => "keyring",
    }
}

/// An error as a UI receives it: the kind to word it by, and berber's English message with
/// the details (paths, tool output) to show under it.
#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub kind: ErrorKind,
    pub message: String,
}

impl From<&Error> for Failure {
    fn from(error: &Error) -> Self {
        Self {
            kind: error.kind(),
            message: error.to_string(),
        }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::LlmError;

    #[test]
    fn errors_have_stable_kinds() {
        let cases = [
            (Error::StreamNotFound(3), "stream_not_found"),
            (Error::ToolMissing(crate::Tool::YtDlp), "tool_missing"),
            (Error::Cancelled, "cancelled"),
            (Error::Llm(LlmError::UsageLimit("5h".into())), "usage_limit"),
            (
                Error::Llm(LlmError::ClaudeCodeLoggedOut),
                "claude_code_logged_out",
            ),
            (Error::NoSuchShort(9), "short_not_found"),
            (Error::EmptyTitle, "empty_title"),
        ];
        for (error, kind) in cases {
            let failure = Failure::from(&error);
            assert_eq!(failure.kind.as_str(), kind);
            assert_eq!(ErrorKind::parse(kind), Some(failure.kind));
            assert_eq!(failure.to_string(), error.to_string());
        }
        let mut names = ErrorKind::NAMES.to_vec();
        names.sort_unstable();
        names.dedup();
        assert_eq!(
            names.len(),
            ErrorKind::NAMES.len(),
            "no kind is named twice"
        );
    }
}
