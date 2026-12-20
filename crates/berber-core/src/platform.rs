//! Where a stream comes from: one module per streaming site, plus local files.

use std::path::Path;

use crate::chat::ChatMessage;
use crate::pipeline::StageContext;
use crate::store::StreamInfo;
use crate::{Error, Result, Source, Tool};

mod file;
mod twitch;
mod ytdlp;

pub trait Platform {
    /// Title, channel and length, read without downloading the video.
    fn metadata(&self, ctx: &mut StageContext) -> Result<StreamInfo>;

    /// Makes the video readable at [`Paths::video_path`](crate::Paths::video_path).
    fn fetch_video(&self, ctx: &mut StageContext) -> Result<()>;

    /// The whole chat replay in VOD order, or `None` if the source has no chat.
    fn fetch_chat(&self, _ctx: &mut StageContext) -> Result<Option<Vec<ChatMessage>>> {
        Ok(None)
    }
}

pub fn for_source(source: &Source) -> Box<dyn Platform> {
    match source {
        Source::Twitch { vod_id } => Box::new(twitch::Twitch::new(vod_id)),
        Source::File(path) => Box::new(file::LocalFile::new(path)),
    }
}

fn parse_json<T: serde::de::DeserializeOwned>(tool: Tool, json: &[u8]) -> Result<T> {
    serde_json::from_slice(json).map_err(|err| Error::ToolOutput {
        tool,
        message: err.to_string(),
    })
}

fn non_empty(text: Option<String>) -> Option<String> {
    text.map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

pub(crate) fn require_file(path: &Path) -> Result<()> {
    if path.is_file() {
        Ok(())
    } else {
        Err(Error::VideoMissing(path.to_path_buf()))
    }
}
