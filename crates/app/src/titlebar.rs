//! Title bar: sidebar toggle, session tabs and panel buttons.

use crate::model::{ContextMenuTarget, SidePanel, Tab};
use crate::state::State;
use crate::style::{Look, LABEL_SM, TITLEBAR_H};
use crate::widgets::workspace_badge;
use rune::{el, icon, row, text, Color, Cursor, El, PointerPress, Tx};
use rune_kit::shell::WindowTitlebar;
use rune_theme_opencode::icons as ic;

/// Title bar.
pub(crate) fn titlebar(s: &State, look: &Look, insets: rune::ChromeInsets) -> El {
    let Look {
        dark,
        bg_deep,
        surface_raised,
        border,
        fg,
        muted,
        hover_bg,
        pressed_bg,
        k,
        ..
    } = *look;
    let sidebar_btn = el()
        .key("toggle-sidebar")
        .role("button")
        .cursor(Cursor::Pointer)
        .size(26.0, 26.0)
        .radius(6.0)
        .center()
        .hover(hover_bg)
        .press(pressed_bg)
        .on_press(|s: &mut State| s.sidebar_open = !s.sidebar_open)
        .child(icon(&ic::SIDEBAR, 16.0).color(muted));

    let search_btn = el()
        .key("titlebar-search")
        .role("button")
        .cursor(Cursor::Pointer)
        .size(26.0, 26.0)
        .radius(6.0)
        .center()
        .hover(hover_bg)
        .press(pressed_bg)
        .on_press(|s: &mut State| s.open_picker())
        .child(icon(&ic::MAGNIFYING_GLASS, 14.0).color(muted));

    let new_btn = el()
        .key("titlebar-new")
        .role("button")
        .cursor(Cursor::Pointer)
        .size(26.0, 26.0)
        .radius(6.0)
        .center()
        .hover(hover_bg)
        .press(pressed_bg)
        .on_press(|s: &mut State| s.create_session())
        .child(icon(&ic::PLUS, 15.0).color(muted));

    // OpenCode titlebar tab strip: [project badge] Session Title pills + '+' button
    let mut tab_strip = row().key("hd-session-tabs").gap(4.0).center_y();
    for idx in s.tab_indexes().into_iter().take(6) {
        let sess = &s.sessions[idx];
        let is_active = idx == s.active_session && s.tab == Tab::Chat;
        let is_multi = s.selected_sessions.contains(&idx);
        let ws_info = sess
            .workspace_id
            .as_deref()
            .and_then(|wid| s.workspaces.iter().find(|w| w.id == wid));
        let ws_label = ws_info
            .map(|w| w.name.as_str())
            .or(sess.workspace_id.as_deref())
            .unwrap_or("HD");
        let ws_px = ws_info.and_then(|w| s.project_icons.get(&w.root).and_then(|o| o.as_ref()));
        let mut tab_el = row()
            .key(format!("tab-{idx}"))
            .role("button")
            .cursor(Cursor::Pointer)
            .h(26.0)
            .px(8.0)
            .gap(6.0)
            .center_y()
            .radius(6.0)
            .hover(hover_bg)
            .press(pressed_bg)
            .on_press(move |s: &mut State, tx: &mut Tx| {
                let m = tx.mods();
                s.click_session(idx, m.shift, m.cmd || m.ctrl);
            })
            .on_secondary_press(move |s: &mut State, p: PointerPress, _tx: &mut Tx| {
                s.context_menu = Some((p.x, p.y, ContextMenuTarget::SessionTab(idx)));
            })
            .child(workspace_badge(ws_label, ws_px, dark))
            .child(
                text(sess.title.clone())
                    .font(LABEL_SM)
                    .color(if is_active { fg } else { muted })
                    .truncate()
                    .max_w(220.0),
            );
        if is_multi {
            let accent = Color::srgb_u8(99, 102, 241);
            tab_el = tab_el
                .fill(accent.alpha(0.20))
                .border(1.0, accent.alpha(0.65));
        } else if is_active {
            tab_el = tab_el.fill(surface_raised).border(1.0, border);
        }
        tab_strip = tab_strip.child(tab_el);
    }
    tab_strip = tab_strip.child(new_btn);

    WindowTitlebar::from_insets(insets)
        .key("titlebar")
        .height(TITLEBAR_H)
        .top_padding(if cfg!(target_os = "macos") { 4.0 } else { 0.0 })
        .leading_padding(if cfg!(target_os = "macos") {
            10.0
        } else {
            12.0
        })
        .fill(bg_deep)
        .leading(sidebar_btn)
        .leading(search_btn)
        // Kit titlebar `tabs` slot: takes the space between the sides and shrinks cleanly, so
        // every pill and the `+` stay visible instead of being clipped inside `leading`.
        .tabs(tab_strip)
        .trailing(
            el().key("toggle-side-panel")
                .role("button")
                .cursor(Cursor::Pointer)
                .size(26.0, 26.0)
                .radius(6.0)
                .center()
                .hover(hover_bg)
                .press(pressed_bg)
                .on_press(|s: &mut State| {
                    s.side_panel = if s.side_panel.is_some() {
                        None
                    } else {
                        Some(SidePanel::Launcher)
                    };
                })
                .child(
                    icon(&ic::LAYOUT_RIGHT, 16.0).color(if s.side_panel.is_some() {
                        fg
                    } else {
                        muted
                    }),
                ),
        )
        .build(k)
}
