//! Berber's pipeline: VOD in, vertical shorts out. Knows nothing about the UI.

#[macro_use]
mod text_enum;

pub mod chat;
mod error;
pub mod paths;
pub mod pipeline;
pub mod platform;
pub mod settings;
pub mod source;
pub mod store;
pub mod tools;

pub use error::{Error, Result};
pub use paths::Paths;
pub use pipeline::{Pipeline, Worker};
pub use settings::Settings;
pub use source::{Source, SourceKind};
pub use store::Store;
pub use tools::{Tool, Tools};
