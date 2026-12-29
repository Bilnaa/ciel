//! Numbers lifted verbatim from OpenCode's own style module
//! (`packages/desktop/crates/opencode-ui/src/style.rs`, rev `f8ee256`) so that the components
//! Hermes Desk shares with OpenCode — a prompt bubble, the composer, the markdown body, inline
//! code — are drawn identically instead of merely resembling it. Do not tune these locally: if
//! they need to change, copy the new upstream values.
#![allow(dead_code)] // a token table: every value is listed whether or not a component reads it yet

use rune::TextStyle;

/// Chrome text: sidebar rows, buttons, tabs.
pub const UI: TextStyle = TextStyle::new(13.0, 440.0).lh(16.0).tracking(-0.04);
/// Chrome text with emphasis (selected row, action labels).
pub const UI_MED: TextStyle = TextStyle::new(13.0, 530.0).lh(16.0).tracking(-0.04);
/// Small chrome text: captions, timestamps, workspace picker.
pub const UI_SMALL: TextStyle = TextStyle::new(12.0, 440.0).lh(16.0);
/// Reply body (markdown). The kit's Markdown component derives the same 14 / 22.4 body.
pub const MD: TextStyle = TextStyle::new(14.0, 440.0).lh(22.4);
/// User prompt bubble, and the composer's editor (OpenCode uses `bubble_font` for both).
pub const BUBBLE: TextStyle = TextStyle::new(14.0, 440.0).lh(21.0);
/// Inline code and code blocks.
pub const CODE: TextStyle = TextStyle::new(13.0, 440.0).mono().lh(20.0);
/// A tool's own text: a shell command, a console line.
pub const TOOL_CODE: TextStyle = TextStyle::new(13.0, 440.0).mono().lh(20.0).tracking(-0.04);

/// `--container-session`: 744 including 24 px padding on each side.
pub const CONTENT_W: f32 = 696.0;
/// The dock (composer) sits 12 pt off the chat's sides and bottom.
pub const DOCK_SIDE: f32 = 12.0;
pub const DOCK_W: f32 = CONTENT_W + 2.0 * DOCK_SIDE;
/// The composer box's corner radius (`rounded-xl`, 10 px).
pub const COMPOSER_RADIUS: f32 = 10.0;
/// Widest a prompt bubble may grow: `min(82% of the column, 570.5)`.
pub const BUBBLE_MAX: f32 = 570.5;
