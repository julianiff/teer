//! The review as the reviewer goes through it, whatever draws it: the
//! queue with its code pane, the `:w` sheet, what keys and
//! actions do to them, and the runtime that carries out what they ask
//! for. No terminal code: the terminal front end (`crate::tui`) draws an
//! [`App`] and feeds it keys; another front end can do the same.

pub mod app;
pub mod finish;
pub mod fix;
pub mod flow;
pub mod help;
pub mod jump;
pub mod link;
pub mod names;
pub mod own;
pub mod pane;
pub mod runtime;
pub mod send;
pub mod suggest;
pub mod tools;
pub mod tree;

pub use app::{App, AppEvent, Effect, Overlay};
pub use runtime::{Runtime, save};
