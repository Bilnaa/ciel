//! Sidebar: workspaces, sessions and their shelves.

use crate::model::{now_ts, relative_age, ContextMenuTarget, Tab};
use crate::sessions::UNDO_WINDOW_S;
use crate::state::State;
use crate::style::{Look, BADGE, LABEL, LABEL_SM, SIDEBAR_W};
use crate::widgets::{action_row, shimmer_text, workspace_badge, CLOCK};
use rune::{col, el, icon, row, text, Color, Cursor, El, PointerPress, ScrollSpec, Tx};
use rune_theme_opencode::icons as ic;

/// Sidebar.
pub(crate) fn sidebar(s: &State, look: &Look) -> El {
    let Look {
        dark,
        bg_deep,
        fg,
        muted,
        hover_bg,
        pressed_bg,
        ..
    } = *look;
    // Sidebar (OpenCode 240pt vertical sidebar, clean inset padding, no theme button clutter)
    let mut ws_list = col().key("ws-list").gap(2.0).w_full();
    for ws in &s.workspaces {
        let id = ws.id.clone();
        let selected = s.active_workspace.as_deref() == Some(ws.id.as_str());
        // The project's own logo when the workspace has one, its monogram otherwise (same
        // badge as the session rows, the picker and the session header).
        let ws_px = s.project_icons.get(&ws.root).and_then(|o| o.as_ref());
        let item = row()
            .key(format!("ws-{}", ws.id))
            .role("button")
            .cursor(Cursor::Pointer)
            .label(&ws.name)
            .h(28.0)
            .w_full()
            .px(8.0)
            .gap(8.0)
            .center_y()
            .radius(6.0)
            .fill(if selected {
                pressed_bg
            } else {
                Color::TRANSPARENT
            })
            .hover(if selected {
                Color::TRANSPARENT
            } else {
                hover_bg
            })
            .on_press({
                let id = id.clone();
                move |s: &mut State| s.open_workspace(id.clone())
            })
            .on_secondary_press(move |s: &mut State, p: PointerPress, _tx: &mut Tx| {
                s.context_menu = Some((p.x, p.y, ContextMenuTarget::Workspace(id.clone())));
            })
            .child(workspace_badge(&ws.name, ws_px, dark))
            .child(
                text(ws.name.clone())
                    .font(LABEL)
                    .color(if selected { fg } else { muted })
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            );
        ws_list = ws_list.child(item);
    }
    if s.workspaces.is_empty() {
        ws_list = ws_list.child(
            el().px(8.0)
                .py(4.0)
                .child(text("No workspaces").font(LABEL_SM).color(muted)),
        );
    }

    let mut sess_list = col().key("sess-list").gap(2.0).w_full();
    if s.selected_sessions.len() > 1 {
        let accent = Color::srgb_u8(99, 102, 241);
        let bulk_bar = row()
            .key("sess-bulk-bar")
            .w_full()
            .h(26.0)
            .px(8.0)
            .gap(6.0)
            .center_y()
            .radius(6.0)
            .fill(accent.alpha(0.16))
            .border(1.0, accent.alpha(0.45))
            .child(
                text(format!("{} selected", s.selected_sessions.len()))
                    .font(BADGE)
                    .color(fg)
                    .grow(1.0),
            )
            .child(
                el().key("bulk-close")
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .px(6.0)
                    .py(2.0)
                    .radius(4.0)
                    .hover(hover_bg)
                    .on_press(|s: &mut State| s.close_selected_sessions())
                    .child(text("Close").font(BADGE).color(Color::srgb_u8(239, 68, 68))),
            )
            .child(
                el().key("bulk-clear")
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .px(4.0)
                    .py(2.0)
                    .radius(4.0)
                    .hover(hover_bg)
                    .on_press(|s: &mut State| {
                        s.selected_sessions.clear();
                        s.selection_anchor = None;
                    })
                    .child(icon(&ic::CLOSE, 11.0).color(muted)),
            );
        sess_list = sess_list.child(bulk_bar);
    }
    let accent = Color::srgb_u8(99, 102, 241);
    let now = now_ts();
    let (snoozed_idxs, settled_idxs) = s.shelf_indexes(now);
    for idx in 0..s.sessions.len() {
        if !State::is_active_session(&s.sessions[idx], now) {
            continue;
        }
        let selected = idx == s.active_session && s.tab == Tab::Chat;
        let is_multi = s.selected_sessions.contains(&idx);
        let busy = s.is_busy(&s.sessions[idx].key);
        let hovered = s.hovered_session == Some(idx) && !busy;
        let (key, title, updated_at, ws_id) = {
            let sess = &s.sessions[idx];
            (
                sess.key.clone(),
                sess.title.clone(),
                sess.updated_at,
                sess.workspace_id.clone(),
            )
        };
        let ws_info = ws_id
            .as_deref()
            .and_then(|wid| s.workspaces.iter().find(|w| w.id == wid));
        let ws_label = ws_info
            .map(|w| w.name.as_str())
            .or(ws_id.as_deref())
            .unwrap_or("HD");
        let ws_px = ws_info.and_then(|w| s.project_icons.get(&w.root).and_then(|o| o.as_ref()));
        let age = relative_age(updated_at);
        let mut item = row()
            .key(format!("sess-{key}"))
            .role("button")
            .cursor(Cursor::Pointer)
            .h(30.0)
            .w_full()
            .px(6.0)
            .gap(8.0)
            .center_y()
            .radius(6.0)
            .fill(if is_multi {
                accent.alpha(0.26)
            } else if selected {
                pressed_bg
            } else {
                Color::TRANSPARENT
            })
            .hover(if is_multi {
                Color::TRANSPARENT
            } else {
                hover_bg
            })
            .on_press(move |s: &mut State, tx: &mut Tx| {
                let m = tx.mods();
                s.click_session(idx, m.shift, m.cmd || m.ctrl);
            })
            .on_secondary_press(move |s: &mut State, p: PointerPress, _tx: &mut Tx| {
                s.context_menu = Some((p.x, p.y, ContextMenuTarget::SessionTab(idx)));
            })
            .on_hover_change(move |s: &mut State, inside: bool, _tx: &mut Tx| {
                if inside {
                    s.hovered_session = Some(idx);
                } else if s.hovered_session == Some(idx) {
                    s.hovered_session = None;
                }
            })
            .child(workspace_badge(ws_label, ws_px, dark))
            .child(
                text(title)
                    .font(LABEL)
                    .color(if selected || is_multi { fg } else { muted })
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            );
        // T3 Code's sidebar row: the Settle and Snooze controls take the place of the age
        // while the row is under the pointer.
        if hovered {
            let settle_key = key.clone();
            let snooze_key = key.clone();
            item = item
                .child(
                    el().key(format!("sess-settle-{settle_key}"))
                        .role("button")
                        .cursor(Cursor::Pointer)
                        .size(20.0, 20.0)
                        .center()
                        .radius(4.0)
                        .hover(pressed_bg)
                        .on_press(move |s: &mut State| {
                            if idx == s.active_session {
                                s.settle_and_advance();
                            } else {
                                s.settle_sessions(&[idx], now_ts());
                            }
                        })
                        .child(icon(&ic::CIRCLE_CHECK, 14.0).color(muted)),
                )
                .child(
                    el().key(format!("sess-snooze-{snooze_key}"))
                        .role("button")
                        .cursor(Cursor::Pointer)
                        .size(20.0, 20.0)
                        .center()
                        .radius(4.0)
                        .hover(pressed_bg)
                        .on_press(move |s: &mut State, tx: &mut Tx| {
                            if let Some(p) = tx.press_point() {
                                s.context_menu =
                                    Some((p.x, p.y, ContextMenuTarget::SnoozeMenu(vec![idx])));
                            }
                        })
                        .child(icon(&CLOCK, 14.0).color(muted)),
                );
        } else if s.awaits_approval(&key) {
            item = item.child(text("Needs approval").font(BADGE).color(accent));
        } else if busy {
            item = item.child(shimmer_text(
                &format!("sess-working-{key}"),
                "Working",
                BADGE,
                muted,
                fg,
            ));
        } else {
            item = item.child(text(age).font(BADGE).color(muted));
        }
        if is_multi {
            item = item.border(1.0, accent.alpha(0.75));
        }
        sess_list = sess_list.child(item);
    }

    // The two shelves under the active list, collapsed by default: snoozed sessions until the
    // preset time, settled sessions until reopened. T3 Code's sidebar.
    let shelf_row = |idx: usize, badge: String| {
        let (key, title, tag) = {
            let sess = &s.sessions[idx];
            (
                sess.key.clone(),
                sess.title.clone(),
                sess.workspace_id.clone(),
            )
        };
        let ws_info = tag
            .as_deref()
            .and_then(|wid| s.workspaces.iter().find(|w| w.id == wid));
        let ws_label = ws_info
            .map(|w| w.name.as_str())
            .or(tag.as_deref())
            .unwrap_or("HD");
        let ws_px = ws_info.and_then(|w| s.project_icons.get(&w.root).and_then(|o| o.as_ref()));
        row()
            .key(format!("shelf-{key}"))
            .role("button")
            .cursor(Cursor::Pointer)
            .h(28.0)
            .w_full()
            .px(6.0)
            .gap(8.0)
            .center_y()
            .radius(6.0)
            .hover(hover_bg)
            .on_press(move |s: &mut State, tx: &mut Tx| {
                let m = tx.mods();
                s.click_session(idx, m.shift, m.cmd || m.ctrl);
            })
            .on_secondary_press(move |s: &mut State, p: PointerPress, _tx: &mut Tx| {
                s.context_menu = Some((p.x, p.y, ContextMenuTarget::SessionTab(idx)));
            })
            .child(workspace_badge(ws_label, ws_px, dark))
            .child(
                text(title)
                    .font(LABEL)
                    .color(muted)
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            .child(text(badge).font(BADGE).color(muted))
    };
    if !snoozed_idxs.is_empty() {
        let open = s.snoozed_open;
        sess_list = sess_list.child(
            el().key("shelf-snoozed")
                .role("button")
                .cursor(Cursor::Pointer)
                .w_full()
                .h(26.0)
                .px(6.0)
                .gap(6.0)
                .center_y()
                .radius(6.0)
                .hover(hover_bg)
                .on_press(|s: &mut State| s.snoozed_open = !s.snoozed_open)
                .child(
                    icon(
                        if open {
                            &ic::CHEVRON_DOWN
                        } else {
                            &ic::CHEVRON_RIGHT
                        },
                        12.0,
                    )
                    .color(muted),
                )
                .child(
                    text(format!("Snoozed ({})", snoozed_idxs.len()))
                        .font(LABEL_SM)
                        .color(muted),
                ),
        );
        if open {
            for &idx in &snoozed_idxs {
                let until = s.sessions[idx].snoozed_until.unwrap_or(now);
                let left = (until - now).max(0);
                let badge = if left < 3600 {
                    format!("{}m", (left / 60).max(1))
                } else if left < 86_400 {
                    format!("{}h", left / 3600)
                } else {
                    format!("{}d", left / 86_400)
                };
                let rowel = shelf_row(idx, badge);
                sess_list = sess_list.child(rowel);
            }
        }
    }
    if !settled_idxs.is_empty() {
        let open = s.settled_open;
        sess_list = sess_list.child(
            el().key("shelf-settled")
                .role("button")
                .cursor(Cursor::Pointer)
                .w_full()
                .h(26.0)
                .px(6.0)
                .gap(6.0)
                .center_y()
                .radius(6.0)
                .hover(hover_bg)
                .on_press(|s: &mut State| s.settled_open = !s.settled_open)
                .child(
                    icon(
                        if open {
                            &ic::CHEVRON_DOWN
                        } else {
                            &ic::CHEVRON_RIGHT
                        },
                        12.0,
                    )
                    .color(muted),
                )
                .child(
                    text(format!("Settled ({})", settled_idxs.len()))
                        .font(LABEL_SM)
                        .color(muted),
                ),
        );
        if open {
            for &idx in &settled_idxs {
                let badge = relative_age(s.sessions[idx].settled_at.unwrap_or(0));
                let rowel = shelf_row(idx, badge);
                sess_list = sess_list.child(rowel);
            }
        }
    }

    let sidebar = col()
        .key("sidebar")
        .w(SIDEBAR_W)
        .h_full()
        .pl(11.0)
        .pr(6.0)
        .pt(8.0)
        .pb(10.0)
        .gap(10.0)
        .fill(bg_deep)
        .child(
            action_row(
                "btn-new-sess",
                &ic::PLUS,
                "New session",
                false,
                fg,
                muted,
                hover_bg,
                pressed_bg,
            )
            .on_press(|s: &mut State| s.create_session()),
        )
        .child(
            row()
                .w_full()
                .px(8.0)
                .justify_between()
                .center_y()
                .child(text("Workspaces").font(LABEL_SM).color(muted))
                .child(
                    el().key("refresh-ws")
                        .role("button")
                        .cursor(Cursor::Pointer)
                        .size(22.0, 22.0)
                        .radius(5.0)
                        .center()
                        .hover(hover_bg)
                        .on_press(|s: &mut State| s.refresh_workspaces())
                        .child(icon(&ic::REFRESH, 13.0).color(muted)),
                ),
        )
        .child(ws_list)
        .child(
            el().px(8.0)
                .child(text("Sessions").font(LABEL_SM).color(muted)),
        )
        .child(
            sess_list
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .grow(1.0)
                .shrink()
                .min_h(0.0),
        );
    let undo_banner = s
        .undo_notice
        .as_ref()
        .filter(|n| n.at.elapsed().as_secs_f64() < UNDO_WINDOW_S)
        .map(|n| {
            row()
                .key("undo-notice")
                .w_full()
                .h(30.0)
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(6.0)
                .fill(hover_bg)
                .child(
                    text(n.label.clone())
                        .font(BADGE)
                        .color(fg)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(
                    el().key("undo-btn")
                        .role("button")
                        .cursor(Cursor::Pointer)
                        .px(6.0)
                        .py(2.0)
                        .radius(4.0)
                        .hover(pressed_bg)
                        .on_press(|s: &mut State| s.undo_last())
                        .child(text("Undo").font(BADGE).color(fg)),
                )
        });
    let mut sidebar = sidebar;
    if let Some(banner) = undo_banner {
        sidebar = sidebar.child(banner);
    }
    sidebar.child(
        action_row(
            "nav-settings",
            &ic::SETTINGS_GEAR,
            "Settings",
            s.tab == Tab::Settings,
            fg,
            muted,
            hover_bg,
            pressed_bg,
        )
        .on_press(|s: &mut State| {
            s.tab = if s.tab == Tab::Settings {
                Tab::Chat
            } else {
                Tab::Settings
            };
        }),
    )
}
