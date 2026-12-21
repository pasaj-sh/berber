//! Berber's pipeline: VOD in, vertical shorts out. Knows nothing about the UI.

#[macro_use]
mod text_enum;

pub mod censor;
pub mod chat;
mod error;
pub mod framing;
pub mod learn;
pub mod llm;
pub mod message;
pub mod models;
pub mod moments;
pub mod paths;
pub mod pipeline;
pub mod platform;
pub mod profile;
pub mod remove;
pub mod render;
pub mod settings;
pub mod signals;
pub mod source;
pub mod store;
pub mod tools;
pub mod transcript;

pub use error::{Error, ErrorKind, Failure, Result};
pub use llm::Llm;
pub use message::Message;
pub use models::Models;
pub use paths::Paths;
pub use pipeline::{Pipeline, Worker};
pub use settings::Settings;
pub use source::{Source, SourceKind};
pub use store::Store;
pub use tools::{Tool, Tools};
