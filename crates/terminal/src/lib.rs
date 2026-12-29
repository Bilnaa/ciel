//! Native Ghostty terminal core (`libghostty-vt` `v1.4.0`), aspirated from OpenCode (Rune)
//! `packages/desktop/crates/terminal` to render the Hermes Desk terminal panel.
//!
//! Unsafe FFI is confined to `ffi_fns` and `ghostty`.

#![deny(unsafe_code)]
#![deny(clippy::undocumented_unsafe_blocks)]
// The terminal crate is aspirated from OpenCode (Rune): it keeps the whole API surface of their
// crate, including parts Hermes Desk does not call yet.
#![allow(dead_code)]

mod compress;
pub mod core;
pub mod ffi;
mod ffi_fns;
mod find;
mod ghostty;
mod grapheme;
mod input;
mod marks;
mod render_extract;
mod selection;
pub mod theme;
pub mod types;

pub use core::VtCore;
pub use ffi::GhosttyKey;
pub use grapheme::Grapheme;
pub use theme::{Rgb, TerminalTheme};
pub use types::CommandMark;
pub use types::{
    BgSpan, CellFlags, CursorShape, CursorSnapshot, FindHit, FindView, GridPoint, HyperlinkSpan,
    HyperlinkView, KeyAction, KeyInput, MouseBtn, MouseInput, MouseKind, RenderedCell, ScrollOp,
    ScrollbarSnapshot, SelectionOp, TerminalRow, TerminalSnapshot, UnderlineKind, VtEvent,
};
