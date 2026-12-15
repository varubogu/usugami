//! Infrastructure: file system, OS integration, fonts.
//!
//! Everything here is a concrete implementation that the UI layer uses; the
//! core crate knows nothing about it.

pub mod file_io;
pub mod fonts;
pub mod paths;
pub mod platform;
pub mod profile_store;
