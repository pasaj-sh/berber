use std::fs;
use std::path::{Path, PathBuf};

use directories::ProjectDirs;

use crate::store::Stream;
use crate::{Error, Result, Source};

const VIDEO_FILE: &str = "source.mp4";
const CHAT_FILE: &str = "chat.jsonl";
const AUDIO_FILE: &str = "audio.wav";
const TRANSCRIPT_FILE: &str = "transcript.jsonl";
const TRANSCRIPT_META_FILE: &str = "transcript.meta.json";
const TRANSCRIPT_PARTS_DIR: &str = "transcript.parts";
const SIGNALS_FILE: &str = "signals.json";
const MOMENTS_FILE: &str = "moments.json";
const MOMENTS_PARTS_DIR: &str = "moments.parts";
const SHORTS_PARTS_DIR: &str = "shorts.parts";
const LAYOUT_PARTS_DIR: &str = "layout.parts";
const FRAMING_PARTS_DIR: &str = "framing.parts";
const USAGE_FILE: &str = "usage.json";
const FRAMING_FILE: &str = "framing.json";
const SHORTS_DIR: &str = "shorts";
const EDIT_FILE: &str = "edit.json";
const SHORT_VIDEO_FILE: &str = "short.mp4";
const RENDERED_FILE: &str = "rendered.json";
const LEVELS_FILE: &str = "levels.json";
const THUMBNAIL_FILE: &str = "thumbnail.jpg";

#[derive(Debug, Clone)]
pub struct Paths {
    data_dir: PathBuf,
    config_dir: PathBuf,
}

impl Paths {
    pub fn from_env() -> Result<Self> {
        match std::env::var_os("BERBER_HOME") {
            Some(home) if !home.is_empty() => Ok(Self::portable(home)),
            _ => Self::system(),
        }
    }

    pub fn system() -> Result<Self> {
        let dirs = ProjectDirs::from("sh", "pasaj", "berber").ok_or(Error::NoHome)?;
        Ok(Self {
            data_dir: dirs.data_dir().to_path_buf(),
            config_dir: dirs.config_dir().to_path_buf(),
        })
    }

    pub fn portable(home: impl AsRef<Path>) -> Self {
        let home = home.as_ref();
        Self {
            data_dir: home.join("data"),
            config_dir: home.join("config"),
        }
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("berber.db")
    }

    pub fn config_path(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    pub fn stream_dir(&self, stream_id: i64) -> Result<PathBuf> {
        create(self.stream_dir_path(stream_id))
    }

    pub fn stream_dir_path(&self, stream_id: i64) -> PathBuf {
        self.data_dir.join("streams").join(stream_id.to_string())
    }

    /// The stream's video: the user's own file for a local source, otherwise the
    /// download in the stream folder.
    pub fn video_path(&self, stream: &Stream) -> PathBuf {
        match &stream.source {
            Source::File(path) => path.clone(),
            Source::Twitch { .. } => self.stream_dir_path(stream.id).join(VIDEO_FILE),
        }
    }

    /// Missing when the source has no chat, or it has not been fetched yet.
    pub fn chat_path(&self, stream_id: i64) -> PathBuf {
        self.stream_dir_path(stream_id).join(CHAT_FILE)
    }

    /// 16 kHz mono 16-bit PCM, the input whisper.cpp expects.
    pub fn audio_path(&self, stream_id: i64) -> PathBuf {
        self.stream_dir_path(stream_id).join(AUDIO_FILE)
    }

    pub fn transcript_path(&self, stream_id: i64) -> PathBuf {
        self.stream_dir_path(stream_id).join(TRANSCRIPT_FILE)
    }

    pub fn transcript_meta_path(&self, stream_id: i64) -> PathBuf {
        self.stream_dir_path(stream_id).join(TRANSCRIPT_META_FILE)
    }

    /// Chunks finished by a transcription that has not finished yet.
    pub fn transcript_parts_dir(&self, stream_id: i64) -> PathBuf {
        self.stream_dir_path(stream_id).join(TRANSCRIPT_PARTS_DIR)
    }

    pub fn signals_path(&self, stream_id: i64) -> PathBuf {
        self.stream_dir_path(stream_id).join(SIGNALS_FILE)
    }

    /// The candidate moments the find pass saw, before any short is cut.
    pub fn moments_path(&self, stream_id: i64) -> PathBuf {
        self.stream_dir_path(stream_id).join(MOMENTS_FILE)
    }

    /// Claude's answer for each window of the find pass, kept to resume and re-run for free.
    pub fn moments_parts_dir(&self, stream_id: i64) -> PathBuf {
        self.stream_dir_path(stream_id).join(MOMENTS_PARTS_DIR)
    }

    /// The cut made from each candidate, kept to resume and re-run for free.
    pub fn shorts_parts_dir(&self, stream_id: i64) -> PathBuf {
        self.stream_dir_path(stream_id).join(SHORTS_PARTS_DIR)
    }

    /// The layout chosen for each short, kept so a re-run asks only about new cuts.
    pub fn layout_parts_dir(&self, stream_id: i64) -> PathBuf {
        self.stream_dir_path(stream_id).join(LAYOUT_PARTS_DIR)
    }

    /// Tokens and time spent asking Claude, per stage.
    pub fn usage_path(&self, stream_id: i64) -> PathBuf {
        self.stream_dir_path(stream_id).join(USAGE_FILE)
    }

    /// Where the streamer's camera and screen are in the video.
    pub fn framing_path(&self, stream_id: i64) -> PathBuf {
        self.stream_dir_path(stream_id).join(FRAMING_FILE)
    }

    /// What each short shows, by its ranges, so a render looks at its frames only once.
    pub fn framing_parts_dir(&self, stream_id: i64) -> PathBuf {
        self.stream_dir_path(stream_id).join(FRAMING_PARTS_DIR)
    }

    /// Everything made for one short, by its number in the list.
    pub fn short_dir(&self, stream_id: i64, position: i64) -> PathBuf {
        self.stream_dir_path(stream_id)
            .join(SHORTS_DIR)
            .join(position.to_string())
    }

    /// How the short is put together; the one file a render reads besides the video.
    pub fn edit_path(&self, stream_id: i64, position: i64) -> PathBuf {
        self.short_dir(stream_id, position).join(EDIT_FILE)
    }

    pub fn short_video_path(&self, stream_id: i64, position: i64) -> PathBuf {
        self.short_dir(stream_id, position).join(SHORT_VIDEO_FILE)
    }

    /// What the last render of a short was made from, so an unchanged short is not rendered again.
    pub fn rendered_path(&self, stream_id: i64, position: i64) -> PathBuf {
        self.short_dir(stream_id, position).join(RENDERED_FILE)
    }

    pub fn levels_path(&self, stream_id: i64, position: i64) -> PathBuf {
        self.short_dir(stream_id, position).join(LEVELS_FILE)
    }

    /// A small picture from the short's video, for lists.
    pub fn thumbnail_path(&self, stream_id: i64, position: i64) -> PathBuf {
        self.short_dir(stream_id, position).join(THUMBNAIL_FILE)
    }

    pub fn fonts_dir(&self) -> Result<PathBuf> {
        create(self.data_dir.join("fonts"))
    }

    pub fn models_dir(&self) -> Result<PathBuf> {
        create(self.data_dir.join("models"))
    }

    pub fn tools_dir(&self) -> Result<PathBuf> {
        create(self.data_dir.join("tools"))
    }
}

pub(crate) fn create(dir: PathBuf) -> Result<PathBuf> {
    fs::create_dir_all(&dir).map_err(Error::io(&dir))?;
    Ok(dir)
}

/// Bytes free for this user on the volume holding `dir`.
pub fn available_space(dir: &Path) -> Result<u64> {
    fs4::available_space(dir).map_err(Error::io(dir))
}

pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    if value < 1000.0 {
        return format!("{bytes} B");
    }
    let mut unit = "";
    for next in UNITS {
        value /= 1000.0;
        unit = next;
        if value < 1000.0 {
            break;
        }
    }
    format!("{value:.1} {unit}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_layout() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::portable(home.path());
        assert_eq!(paths.db_path(), home.path().join("data/berber.db"));
        assert_eq!(paths.config_path(), home.path().join("config/config.toml"));
        assert!(!paths.data_dir().exists());

        let stream = paths.stream_dir(7).unwrap();
        assert_eq!(stream, home.path().join("data/streams/7"));
        assert!(stream.is_dir());
        assert!(paths.models_dir().unwrap().is_dir());
        assert!(paths.tools_dir().unwrap().is_dir());
        assert_eq!(paths.fonts_dir().unwrap(), home.path().join("data/fonts"));
        assert!(available_space(home.path()).unwrap() > 0);
    }

    #[test]
    fn stream_files() {
        let paths = Paths::portable("/berber");
        let mut stream = crate::Store::open_in_memory()
            .unwrap()
            .add_stream(&Source::Twitch { vod_id: "1".into() })
            .unwrap()
            .stream;
        let dir = Path::new("/berber/data/streams/1");
        assert_eq!(paths.video_path(&stream), dir.join("source.mp4"));
        assert_eq!(paths.chat_path(1), dir.join("chat.jsonl"));
        assert_eq!(paths.audio_path(1), dir.join("audio.wav"));
        assert_eq!(paths.transcript_path(1), dir.join("transcript.jsonl"));
        assert_eq!(
            paths.transcript_meta_path(1),
            dir.join("transcript.meta.json")
        );
        assert_eq!(paths.transcript_parts_dir(1), dir.join("transcript.parts"));
        assert_eq!(paths.signals_path(1), dir.join("signals.json"));
        assert_eq!(paths.moments_path(1), dir.join("moments.json"));
        assert_eq!(paths.moments_parts_dir(1), dir.join("moments.parts"));
        assert_eq!(paths.shorts_parts_dir(1), dir.join("shorts.parts"));
        assert_eq!(paths.layout_parts_dir(1), dir.join("layout.parts"));
        assert_eq!(paths.framing_parts_dir(1), dir.join("framing.parts"));
        assert_eq!(paths.usage_path(1), dir.join("usage.json"));
        assert_eq!(paths.framing_path(1), dir.join("framing.json"));
        assert_eq!(paths.edit_path(1, 12), dir.join("shorts/12/edit.json"));
        assert_eq!(paths.short_video_path(1, 3), dir.join("shorts/3/short.mp4"));
        assert_eq!(
            paths.rendered_path(1, 3),
            dir.join("shorts/3/rendered.json")
        );

        stream.source = Source::File("/videos/vod.mkv".into());
        assert_eq!(paths.video_path(&stream), Path::new("/videos/vod.mkv"));
    }

    #[test]
    fn human_sizes() {
        assert_eq!(human_bytes(999), "999 B");
        assert_eq!(human_bytes(1_500), "1.5 KB");
        assert_eq!(human_bytes(8_160_000_000), "8.2 GB");
        assert_eq!(human_bytes(2_000_000_000_000), "2.0 TB");
    }
}
