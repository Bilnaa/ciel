//! Type scale and layout sizes, from OpenCode.

use crate::opencode_style;
use rune::{Color, TextStyle};

// OpenCode (Rune) typography & layout constants (opencode-ui/src/widgets.rs, session-view/src/composer/mod.rs, shell/view/sidebar.rs)

/// Red of the actions that delete.
pub(crate) fn danger() -> Color {
    Color::srgb_u8(239, 68, 68)
}

pub(crate) const BODY: TextStyle = TextStyle::new(13.0, 440.0).lh(20.0).tracking(-0.04);
pub(crate) const LABEL: TextStyle = opencode_style::UI_MED;
pub(crate) const LABEL_SM: TextStyle = opencode_style::UI_SMALL;
/// OpenCode `settings-row-description`: 13 on 18 at 440 so multi-line descriptions wrap cleanly.
pub(crate) const ROW_DESC: TextStyle = TextStyle::new(13.0, 440.0).lh(18.0).tracking(-0.04);
/// OpenCode page header: 15 on 20 at 640 over a 13 on 24 description.
pub(crate) const PAGE_TITLE: TextStyle = TextStyle::new(15.0, 640.0).lh(20.0);
pub(crate) const PAGE_DESC: TextStyle = TextStyle::new(13.0, 440.0).lh(24.0);
pub(crate) const TITLE: TextStyle = TextStyle::new(16.0, 560.0).lh(22.0).tracking(-0.04);
pub(crate) const HERO: TextStyle = TextStyle::new(24.0, 560.0).lh(30.0).tracking(-0.04);
pub(crate) const BADGE: TextStyle = TextStyle::new(10.0, 650.0).lh(12.0);
/// OpenCode `keycap::LABEL_MD` (11 pt weight 530) for 18 pt keycap chips.
pub(crate) const KEYCAP: TextStyle = TextStyle::new(11.0, 530.0).lh(11.0).tracking(0.05);
/// OpenCode narrow session switcher tab (`narrow/src/session.rs`: 13 / 16 at 440, -0.04 tracking).
pub(crate) const NARROW_TAB: TextStyle = TextStyle::new(13.0, 440.0).lh(16.0).tracking(-0.04);
/// OpenCode narrow More rows (`MENU`: 13 / 24 at 440).
pub(crate) const NARROW_MENU: TextStyle = TextStyle::new(13.0, 440.0).lh(24.0);
/// The composer's editor text, exactly as OpenCode sets it (`bubble_font` = BUBBLE 14/21).
pub(crate) const PROMPT: TextStyle = opencode_style::BUBBLE;

pub(crate) const SIDEBAR_W: f32 = 240.0;
/// OpenCode `narrow::BREAKPOINT`: below this shell width the sidebar and side region collapse.
pub(crate) const NARROW_BREAKPOINT: f32 = 768.0;
/// OpenCode `SESSION_MIN_W` (width.rs): the chat column never shrinks below this once resized.
pub(crate) const CHAT_MIN_W: f32 = 400.0;
/// OpenCode `SESSION_FIT_W`: the chat floor before any divider drag.
pub(crate) const CHAT_FIT_W: f32 = 450.0;
/// OpenCode `REVIEW_FIT_W`: side width kept for a panel before any divider drag.
pub(crate) const SIDE_FIT_W: f32 = 480.0;
/// OpenCode `SIDE_PANE_MIN_W`.
pub(crate) const SIDE_MIN_W: f32 = 320.0;
/// OpenCode `SESSION_DEFAULT_W`: default chat width, the side region taking the remainder.
pub(crate) const CHAT_DEFAULT_W: f32 = 600.0;
pub(crate) const DOCK_MAX_W: f32 = 720.0;
pub(crate) const TITLEBAR_H: f32 = 36.0;

/// Colours of the current theme.
#[derive(Clone, Copy)]
pub(crate) struct Look {
    pub(crate) dark: bool,
    pub(crate) bg: Color,
    pub(crate) bg_deep: Color,
    pub(crate) surface_raised: Color,
    pub(crate) border: Color,
    pub(crate) fg: Color,
    pub(crate) muted: Color,
    pub(crate) faint: Color,
    pub(crate) hover_bg: Color,
    pub(crate) pressed_bg: Color,
    pub(crate) k: &'static rune_kit::Kit,
}
