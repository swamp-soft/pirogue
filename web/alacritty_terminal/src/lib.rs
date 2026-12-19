//! Alacritty's terminal emulation, trimmed to what a browser can run.
//!
//! Copied from `alacritty_terminal` 0.26.0 without `event_loop`, `thread`, `tty` and the tests.
#![allow(clippy::all, unexpected_cfgs)]

pub mod event;
pub mod grid;
pub mod index;
pub mod selection;
pub mod sync;
pub mod term;
pub mod vi_mode;

pub use crate::grid::Grid;
pub use crate::term::Term;
pub use vte;
