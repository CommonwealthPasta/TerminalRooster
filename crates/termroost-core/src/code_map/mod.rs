//! The map of a project's code: the functions and types each file defines,
//! and which of them use which.
//!
//! A file's text says what it defines and every name in it ([`outline`]),
//! but not what a name refers to: many types have a `new`. The language
//! server that serves the file says that, so the map shows what the
//! program does rather than what looks alike. What joins the two sides of a
//! Tauri app is only text to a server, and read from the code ([`tauri`]).

pub mod commits;
mod find;
pub mod graph;
mod language;
pub mod links;
pub mod outline;
pub mod said;
pub mod scan;
pub mod scene;
pub mod tauri;
pub mod whole;

pub use language::Language;
