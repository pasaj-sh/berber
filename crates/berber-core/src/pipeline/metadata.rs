use super::{Stage, StageContext};
use crate::{Result, platform};

/// Reads the stream's title, channel and length without downloading the video.
pub struct Metadata;

impl Stage for Metadata {
    fn name(&self) -> &'static str {
        "metadata"
    }

    fn run(&self, ctx: &mut StageContext) -> Result<()> {
        ctx.fetch_missing_tools()?;
        let info = platform::for_source(&ctx.stream().source).metadata(ctx)?;
        ctx.set_stream_info(info)
    }
}
