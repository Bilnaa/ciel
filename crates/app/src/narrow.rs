//! Layout for narrow windows.

use crate::model::{SidePanel, Tab};
use crate::state::State;
use crate::style::{Look, BADGE, NARROW_MENU, NARROW_TAB};
use rune::{col, el, icon, row, text, Color, Cursor, El, Icon, PointerPress, Shadow, Tx};
use rune_theme_opencode::icons as ic;

/// One view at a time, with a switcher above it.
pub(crate) fn narrow_body(
    s: &State,
    look: &Look,
    win_w: f32,
    mut body: El,
    mut panel_frame: Option<El>,
    narrow_side: Option<El>,
) -> El {
    let Look {
        dark,
        surface_raised,
        border,
        fg,
        muted,
        faint,
        hover_bg,
        pressed_bg,
        ..
    } = *look;
    // OpenCode narrow shell (`features/narrow/src/session.rs`): below 768 pt the session page
    // shows a 36 pt switcher — Session / Modification / Plus… — each view an equal share, the
    // picked one in text over a 1 pt faint rule; Plus… opens the More sheet.
    let active_tab: &'static str = match &s.side_panel {
        None => "Session",
        Some(SidePanel::Review) => "Modification",
        Some(SidePanel::Launcher) => "Plus…",
        Some(_) => "Plus…",
    };
    let ntab = |key: &'static str, label: &'static str, selected: bool, on: &'static str| -> El {
        let mut t = row()
            .key(key)
            .role("tab")
            .cursor(Cursor::Pointer)
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .h_full()
            .pb(7.0)
            .center()
            .hover_group()
            .border_sides(
                [0.0, 0.0, 1.0, 0.0],
                if selected { faint } else { Color::TRANSPARENT },
            )
            .child(
                text(label)
                    .font(NARROW_TAB)
                    .color(if selected { fg } else { muted }),
            );
        t = match on {
            "session" => t.on_press(|s: &mut State| {
                s.side_panel = None;
                s.close_term_session();
                s.narrow_more_open = false;
            }),
            "changes" => t.on_press(|s: &mut State| {
                s.narrow_more_open = false;
                s.close_term_session();
                s.open_panel(SidePanel::Review);
            }),
            _ => t.on_press(|s: &mut State| s.narrow_more_open = !s.narrow_more_open),
        };
        t
    };
    let bar = row()
        .key("narrow-view-tabs")
        .role("tablist")
        .w_full()
        .h(36.0)
        .min_h(36.0)
        .child(ntab(
            "narrow-tab-session",
            "Session",
            active_tab == "Session",
            "session",
        ))
        .child(ntab(
            "narrow-tab-changes",
            "Modification",
            active_tab == "Modification",
            "changes",
        ))
        .child(ntab(
            "narrow-tab-more",
            "Plus…",
            active_tab == "Plus…" || s.narrow_more_open,
            "more",
        ));

    let mut ncol = col()
        .key("narrow-col")
        .w_full()
        .h_full()
        .min_h(0.0)
        .gap(6.0);
    ncol = ncol.child(bar);
    ncol = ncol.child(match narrow_side {
        Some(region) => region.w_full().grow(1.0).min_h(0.0),
        None => panel_frame.take().unwrap(),
    });
    body = body.child(ncol);

    if s.narrow_more_open {
        let wrow = |key: &'static str,
                    glyph: &'static Icon,
                    label: &'static str,
                    hint: &'static str|
         -> El {
            row()
                .key(key)
                .role("menuitem")
                .cursor(Cursor::Pointer)
                .w_full()
                .h(44.0)
                .px(12.0)
                .gap(10.0)
                .center_y()
                .hover(hover_bg)
                .press(pressed_bg)
                .child(icon(glyph, 16.0).color(muted))
                .child(text(label).font(NARROW_MENU).color(fg).grow(1.0))
                .child(text(hint).font(BADGE).color(muted))
        };
        let sheet = col()
            .key("narrow-more-sheet")
            .w((win_w - 24.0).max(240.0))
            .radius(10.0)
            .fill(surface_raised)
            .border(1.0, border)
            .clip_soft(10.0)
            .box_shadow(Shadow {
                y: 10.0,
                blur: 28.0,
                spread: 0.0,
                color: Color::BLACK.alpha(if dark { 0.5 } else { 0.2 }),
                ..Shadow::default()
            })
            .child(
                wrow("nm-terminal", &ic::CONSOLE, "Terminal", "⌃⌥T").on_press(|s: &mut State| {
                    s.narrow_more_open = false;
                    s.open_panel(SidePanel::Terminal);
                }),
            )
            .child(
                wrow("nm-files", &ic::CODE_LINES, "Open file", "⌃⌘P").on_press(|s: &mut State| {
                    s.narrow_more_open = false;
                    s.open_panel(SidePanel::Files);
                }),
            )
            .child(
                wrow("nm-review", &ic::REVIEW, "Review", "⌃⌘R").on_press(|s: &mut State| {
                    s.narrow_more_open = false;
                    s.open_panel(SidePanel::Review);
                }),
            )
            .child(
                wrow("nm-workspaces", &ic::FOLDER, "Switch workspace", "⌘K").on_press(
                    |s: &mut State| {
                        s.narrow_more_open = false;
                        s.open_picker();
                    },
                ),
            )
            .child(
                wrow("nm-settings", &ic::SETTINGS_GEAR, "Settings", "").on_press(
                    |s: &mut State| {
                        s.narrow_more_open = false;
                        s.tab = Tab::Settings;
                    },
                ),
            );
        body = body.child(
            el().key("narrow-more-scrim")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .on_press(|s: &mut State| s.narrow_more_open = false)
                .on_secondary_press(|s: &mut State, _: PointerPress, _: &mut Tx| {
                    s.narrow_more_open = false
                }),
        );
        body = body.child(sheet.absolute(12.0, 46.0));
    }
    body
}
