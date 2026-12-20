use super::{Platform, ytdlp};
use crate::chat::ChatMessage;
use crate::pipeline::StageContext;
use crate::store::StreamInfo;
use crate::{Result, Source};

mod chat;

pub struct Twitch {
    vod_id: String,
    url: String,
}

impl Twitch {
    pub fn new(vod_id: &str) -> Self {
        let url = Source::Twitch {
            vod_id: vod_id.to_string(),
        }
        .to_string();
        Self {
            vod_id: vod_id.to_string(),
            url,
        }
    }
}

impl Platform for Twitch {
    fn metadata(&self, ctx: &mut StageContext) -> Result<StreamInfo> {
        ytdlp::metadata(ctx, &self.url)
    }

    fn fetch_video(&self, ctx: &mut StageContext) -> Result<()> {
        ytdlp::download(ctx, &self.url)
    }

    fn fetch_chat(&self, ctx: &mut StageContext) -> Result<Option<Vec<ChatMessage>>> {
        chat::fetch(ctx, &self.vod_id).map(Some)
    }
}
