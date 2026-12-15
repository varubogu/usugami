//! Core of the usugami text editor.
//!
//! This crate holds everything that does not depend on a GUI toolkit or on
//! the file system: the text buffer, documents with undo, search, encoding
//! conversion, and the profile/settings/session data model. The application
//! crate supplies concrete byte sources (e.g. memory-mapped files) through the
//! generic `S: AsRef<[u8]>` parameter, so the buffer stays statically dispatched.

pub mod document;
pub mod encoding;
pub mod profile;
pub mod search;
pub mod session;
pub mod text;

pub use document::{Document, EditOptions, Motion, Selection};
pub use encoding::{LineEnding, TextEncoding};
pub use profile::{ProfileName, ProfileNameError, Settings, Theme};
pub use search::SearchQuery;
pub use session::Session;
