//! teer: the essence of every revision.
//!
//! Library crate behind the `teer` binary. `units`, `graph`, `review` and
//! `session` hold no terminal code, so reviews can be prepared headless
//! (`teer --json`) and driven by another front end. The terminal front
//! end (`tui`, and the `cli` that opens it) is the `tui` feature, on by
//! default.
//!
//! `server` is the background process that holds the inbox and the
//! reviews; `client` attaches to it over `proto`. `lsp`, `mcp` and
//! `notify` are clients of it, and none of them needs the `tui` feature.

pub mod agent;
pub mod approve;
#[cfg(feature = "tui")]
pub mod cli;
pub mod client;
pub mod clipboard;
pub mod commit;
pub mod config;
pub mod editor;
pub mod fix;
pub mod flow;
pub mod gh;
pub mod git;
pub mod graph;
pub mod hooks;
pub mod keymap;
pub mod log;
pub mod lsp;
pub mod mcp;
pub mod notes;
pub mod notify;
pub mod pr;
pub mod proto;
pub mod review;
pub mod security;
pub mod send;
pub mod server;
pub mod session;
pub mod setup;
pub mod severity;
pub mod start;
pub mod syntax;
#[cfg(feature = "tui")]
pub mod tui;
pub mod units;
pub mod useful;
pub mod util;
pub mod watch;
