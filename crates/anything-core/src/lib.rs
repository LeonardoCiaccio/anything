//! Core engine of the **Anything** desktop search application.
//!
//! The crate is UI-agnostic: the GUI and the command line tool are thin
//! layers over [`Engine`](engine::Engine).

pub mod extract;
pub mod filetypes;
pub mod text;
pub mod tokenizer;
pub mod table;
pub mod query;
pub mod matcher;
pub mod textmatch;
pub mod content;
pub mod search;
pub mod config;
pub mod worker;
pub mod walk;
pub mod watch;
pub mod engine;
pub mod logging;
