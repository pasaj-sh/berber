use super::{Stage, StageContext};
use crate::{Message, Result, chat, platform};

/// Saves the chat replay as `chat.jsonl`. A source without chat leaves no file, so a
/// finished stage with no file means "this stream has no chat".
pub struct Chat;

impl Stage for Chat {
    fn name(&self) -> &'static str {
        "chat"
    }

    fn run(&self, ctx: &mut StageContext) -> Result<()> {
        let path = ctx.paths().chat_path(ctx.stream().id);
        match platform::for_source(&ctx.stream().source).fetch_chat(ctx)? {
            Some(messages) => {
                chat::write(&path, &messages)?;
                let summary = Message::ChatFetched {
                    messages: messages.len(),
                };
                ctx.progress(1.0, Some(summary))
            }
            None => ctx.progress(1.0, Some(Message::NoChat)),
        }
    }
}
