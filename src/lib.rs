//! teer: the essence of every revision.
//!
//! Library crate behind the `teer` binary. `units`, `graph` and `review`
//! build a review. `server` is the background process that builds and
//! holds the reviews a client opened; `client` attaches to it over
//! `proto`. `lsp` and the command line (`cli`) are clients of it. `pick` lists what there is to
//! review in a repository. The review screen is the Neovim plugin in
//! `nvim/`.

pub mod agent;
pub mod approve;
pub mod cli;
pub mod client;
pub mod commit;
pub mod config;
pub mod editor;
pub mod fix;
pub mod flow;
pub mod gh;
pub mod git;
pub mod graph;
pub mod log;
pub mod lsp;
pub mod notes;
pub mod nvim;
pub mod pick;
pub mod pr;
pub mod proto;
pub mod review;
pub mod security;
pub mod send;
pub mod server;
pub mod setup;
pub mod severity;
pub mod start;
pub mod syntax;
pub mod units;
pub mod useful;
pub mod util;
pub mod watch;
