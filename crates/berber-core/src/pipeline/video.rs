use super::{Stage, StageContext};
use crate::{Result, platform};

/// Downloads the video into the stream folder; a local file is used where it is.
pub struct Video;

impl Stage for Video {
    fn name(&self) -> &'static str {
        "video"
    }

    fn run(&self, ctx: &mut StageContext) -> Result<()> {
        ctx.fetch_missing_tools()?;
        platform::for_source(&ctx.stream().source).fetch_video(ctx)
    }
}
