//! Context menu and project dropdown.

use crate::agents::{agent_note, mode_hint, AGENT_PICKER, MODE_PICKER};
use crate::model::{now_ts, ContextMenuTarget, SettingsPage, SidePanel, Tab};
use crate::sessions::snooze_presets;
use crate::state::State;
use crate::style::{Look, BADGE, LABEL, LABEL_SM};
use crate::widgets::{workspace_badge, CLOCK};
use ciel_core::protocol::{AgentStatus, ChatMode, WorkspaceInfo};
use rune::{
    col, el, icon, row, rule, text, Color, Cursor, El, Icon, PointerPress, ScrollSpec, Shadow,
    TextEdit, Tx,
};
use rune_theme_opencode::icons as ic;

/// Right-click menu.
pub(crate) fn context_menu(
    s: &State,
    look: &Look,
    mx: f32,
    my: f32,
    target: ContextMenuTarget,
    mut layered: El,
) -> El {
    let Look {
        surface_raised,
        border,
        fg,
        muted,
        hover_bg,
        pressed_bg,
        ..
    } = *look;
    let ctx_row = |key: &str, glyph: &'static Icon, label: &str, hint: &str| {
        row()
            .key(key)
            .role("button")
            .cursor(Cursor::Pointer)
            .w_full()
            .h(28.0)
            .px(10.0)
            .gap(8.0)
            .center_y()
            .radius(6.0)
            .hover(hover_bg)
            .press(pressed_bg)
            .child(icon(glyph, 14.0).color(muted))
            .child(
                text(label)
                    .font(LABEL_SM)
                    .color(fg)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            .child(text(hint).font(BADGE).color(muted))
    };
    let mut menu = col()
        .key("context-menu-card")
        .w(210.0)
        .px(4.0)
        .py(4.0)
        .gap(2.0)
        .radius(8.0)
        .fill(surface_raised)
        .border(1.0, border)
        .shadow(8.0, 24.0, Color::srgb_u8(0, 0, 0).alpha(0.35));
    match target {
        ContextMenuTarget::SessionTab(idx) => {
            if s.selected_sessions.len() > 1 {
                menu = menu
                    .child(
                        row()
                            .key("cm-sel-caption")
                            .w_full()
                            .h(24.0)
                            .px(10.0)
                            .center_y()
                            .child(
                                text(format!("{} sessions selected", s.selected_sessions.len()))
                                    .font(BADGE)
                                    .color(muted),
                            ),
                    )
                    .child(rule(1.0, border));
            }
            // T3 Code's triage actions: settle (the session leaves the active list for the
            // Settled shelf) and snooze (hidden until a preset time), plus the per-session
            // auto-settle opt-out.
            if s.selected_sessions.len() > 1 {
                let mut idxs: Vec<usize> = s.selected_sessions.iter().copied().collect();
                idxs.sort_unstable();
                let n = idxs.len();
                let settle_idxs = idxs.clone();
                let snooze_idxs = idxs.clone();
                menu = menu
                    .child(
                        ctx_row(
                            "cm-settle",
                            &ic::CIRCLE_CHECK,
                            &format!("Settle ({n})"),
                            "⌘⇧S",
                        )
                        .on_press(move |s: &mut State| {
                            s.context_menu = None;
                            s.settle_sessions(&settle_idxs, now_ts());
                        }),
                    )
                    .child(
                        ctx_row("cm-snooze", &CLOCK, &format!("Snooze ({n})"), "").on_press(
                            move |s: &mut State| {
                                s.snooze_menu(snooze_idxs.clone());
                            },
                        ),
                    )
                    .child(rule(1.0, border));
            } else if let Some(sess) = s.sessions.get(idx) {
                let settled = sess.settled_at.is_some();
                let busy = s.streaming_idx() == Some(idx);
                let auto_off = sess.auto_settle_disabled;
                menu = menu.child(if settled {
                    ctx_row("cm-unsettle", &ic::CIRCLE_CHECK, "Unsettle", "").on_press(
                        move |s: &mut State| {
                            s.context_menu = None;
                            s.unsettle_session(idx);
                        },
                    )
                } else if busy {
                    ctx_row(
                        "cm-settle",
                        &ic::CIRCLE_CHECK,
                        "Settle (run in progress)",
                        "",
                    )
                } else {
                    ctx_row("cm-settle", &ic::CIRCLE_CHECK, "Settle", "⌘⇧S").on_press(
                        move |s: &mut State| {
                            s.context_menu = None;
                            s.settle_sessions(&[idx], now_ts());
                        },
                    )
                });
                let snoozed = sess.snoozed_until.is_some_and(|t| t > now_ts());
                if !settled && !busy {
                    menu = menu.child(if snoozed {
                        ctx_row("cm-unsnooze", &CLOCK, "Wake now", "").on_press(
                            move |s: &mut State| {
                                s.context_menu = None;
                                s.unsnooze_session(idx);
                            },
                        )
                    } else {
                        ctx_row("cm-snooze", &CLOCK, "Snooze", "").on_press(move |s: &mut State| {
                            s.snooze_menu(vec![idx]);
                        })
                    });
                }
                if !settled {
                    menu = menu.child(
                        ctx_row(
                            "cm-auto-settle",
                            &ic::ARCHIVE,
                            if auto_off {
                                "Turn auto-settle on"
                            } else {
                                "Turn auto-settle off"
                            },
                            "",
                        )
                        .on_press(move |s: &mut State| {
                            s.context_menu = None;
                            s.toggle_auto_settle(idx);
                        }),
                    );
                }
                menu = menu.child(rule(1.0, border));
            }
            menu = menu
                .child(
                    ctx_row("cm-new", &ic::PLUS, "New session", "").on_press(|s: &mut State| {
                        s.context_menu = None;
                        s.create_session();
                    }),
                )
                .child(
                    ctx_row("cm-review", &ic::REVIEW, "Open Review", "⌃⌘R").on_press(
                        |s: &mut State| {
                            s.context_menu = None;
                            s.open_panel(SidePanel::Review);
                        },
                    ),
                )
                .child(
                    ctx_row("cm-term", &ic::CONSOLE, "Open Terminal", "⌃⌥T").on_press(
                        |s: &mut State| {
                            s.context_menu = None;
                            s.open_panel(SidePanel::Terminal);
                        },
                    ),
                )
                .child(
                    ctx_row("cm-files", &ic::CODE_LINES, "Open file", "⌃⌘P").on_press(
                        |s: &mut State| {
                            s.context_menu = None;
                            s.open_panel(SidePanel::Files);
                        },
                    ),
                );
            if s.selected_sessions.len() > 1 {
                let count = s.selected_sessions.len();
                menu = menu
                    .child(
                        row()
                            .key("cm-bulk-close")
                            .role("button")
                            .cursor(Cursor::Pointer)
                            .w_full()
                            .h(28.0)
                            .px(10.0)
                            .gap(8.0)
                            .center_y()
                            .radius(6.0)
                            .hover(hover_bg)
                            .press(pressed_bg)
                            .on_press(|s: &mut State| {
                                s.context_menu = None;
                                s.close_selected_sessions();
                            })
                            .child(icon(&ic::CLOSE, 14.0).color(Color::srgb_u8(239, 68, 68)))
                            .child(
                                text(format!("Close ({count})"))
                                    .font(LABEL_SM)
                                    .color(Color::srgb_u8(239, 68, 68)),
                            ),
                    )
                    .child(
                        ctx_row("cm-clear-sel", &ic::CLOSE, "Clear selection", "Esc").on_press(
                            |s: &mut State| {
                                s.context_menu = None;
                                s.selected_sessions.clear();
                                s.selection_anchor = None;
                            },
                        ),
                    );
            } else if s.sessions.len() > 1 {
                menu = menu.child(ctx_row("cm-close", &ic::CLOSE, "Close tab", "").on_press(
                    move |s: &mut State| {
                        s.context_menu = None;
                        s.close_session(idx);
                    },
                ));
            }
        }
        ContextMenuTarget::SnoozeMenu(idxs) => {
            menu = menu.child(
                row()
                    .key("cm-snooze-caption")
                    .w_full()
                    .h(24.0)
                    .px(10.0)
                    .center_y()
                    .child(text("Snooze until").font(BADGE).color(muted)),
            );
            for (i, (label, until)) in snooze_presets(now_ts()).into_iter().enumerate() {
                let idxs = idxs.clone();
                menu = menu.child(
                    ctx_row(&format!("cm-snooze-{i}"), &CLOCK, &label, "").on_press(
                        move |s: &mut State| {
                            s.context_menu = None;
                            s.snooze_sessions(&idxs, until);
                        },
                    ),
                );
            }
        }
        ContextMenuTarget::Workspace(ws_id) => {
            let wid1 = ws_id.clone();
            let wid2 = ws_id.clone();
            let wid3 = ws_id.clone();
            let wid4 = ws_id.clone();
            let wid5 = ws_id.clone();
            let cur_folders = s
                .workspaces
                .iter()
                .find(|w| w.id == ws_id)
                .map(|w| w.folders.clone())
                .unwrap_or_default();
            let cur_name = s
                .workspaces
                .iter()
                .find(|w| w.id == ws_id)
                .map(|w| w.name.clone())
                .unwrap_or_default();
            menu = menu
                .child(
                    ctx_row("cm-ws-rename", &ic::PENCIL_LINE, "Rename...", "").on_press(
                        move |s: &mut State| {
                            s.context_menu = None;
                            s.rename_target = Some(wid4.clone());
                            s.rename_input = TextEdit::new(&cur_name);
                            let end = s.rename_input.text.len();
                            s.rename_input.set_caret(end);
                            s.rename_error.clear();
                            s.rename_open = true;
                        },
                    ),
                )
                .child(
                    ctx_row("cm-ws-folders", &ic::FOLDER, "Linked folders...", "").on_press(
                        move |s: &mut State| {
                            s.context_menu = None;
                            s.folders_target = Some(wid5.clone());
                            s.folders_draft = cur_folders.clone();
                            s.folders_input = TextEdit::new("");
                            s.folders_error.clear();
                            s.folders_open = true;
                            s.load_workspace_repos();
                        },
                    ),
                )
                .child(
                    ctx_row("cm-ws-new", &ic::PLUS, "New session here", "").on_press(
                        move |s: &mut State| {
                            s.context_menu = None;
                            s.active_workspace = Some(wid1.clone());
                            s.create_session();
                        },
                    ),
                )
                .child(
                    ctx_row("cm-ws-rev", &ic::REVIEW, "Open Review", "⌃⌘R").on_press(
                        move |s: &mut State| {
                            s.context_menu = None;
                            s.active_workspace = Some(wid2.clone());
                            s.open_panel(SidePanel::Review);
                        },
                    ),
                )
                .child(
                    ctx_row("cm-ws-term", &ic::CONSOLE, "Open Terminal", "⌃⌥T").on_press(
                        move |s: &mut State| {
                            s.context_menu = None;
                            s.active_workspace = Some(wid3.clone());
                            s.open_panel(SidePanel::Terminal);
                        },
                    ),
                );
        }
        ContextMenuTarget::ChatArea => {
            menu = menu
                .child(
                    ctx_row("cm-chat-new", &ic::PLUS, "New session", "").on_press(
                        |s: &mut State| {
                            s.context_menu = None;
                            s.create_session();
                        },
                    ),
                )
                .child(
                    ctx_row(
                        "cm-chat-ws",
                        &ic::MAGNIFYING_GLASS,
                        "Switch workspace",
                        "⌘K",
                    )
                    .on_press(|s: &mut State| {
                        s.context_menu = None;
                        s.open_picker();
                    }),
                )
                .child(
                    ctx_row("cm-chat-rev", &ic::REVIEW, "Open Review", "⌃⌘R").on_press(
                        |s: &mut State| {
                            s.context_menu = None;
                            s.open_panel(SidePanel::Review);
                        },
                    ),
                )
                .child(
                    ctx_row("cm-chat-term", &ic::CONSOLE, "Open Terminal", "⌃⌥T").on_press(
                        |s: &mut State| {
                            s.context_menu = None;
                            s.open_panel(SidePanel::Terminal);
                        },
                    ),
                )
                .child(
                    ctx_row("cm-chat-files", &ic::CODE_LINES, "Open file", "⌃⌘P").on_press(
                        |s: &mut State| {
                            s.context_menu = None;
                            s.open_panel(SidePanel::Files);
                        },
                    ),
                )
                .child(
                    ctx_row("cm-chat-panel", &ic::LAYOUT_RIGHT, "Toggle right panel", "").on_press(
                        |s: &mut State| {
                            s.context_menu = None;
                            s.side_panel = if s.side_panel.is_some() {
                                None
                            } else {
                                Some(SidePanel::Launcher)
                            };
                        },
                    ),
                );
        }
    }
    let scrim = el()
        .key("context-menu-scrim")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .on_press(|s: &mut State| s.context_menu = None)
        .on_secondary_press(|s: &mut State, _: PointerPress, _tx: &mut Tx| s.context_menu = None);
    layered = layered
        .child(scrim)
        .child(menu.absolute(mx.max(8.0), my.max(8.0)));
    layered
}

/// T3-style inline project dropdown anchored under its trigger (hero title / composer picker);
/// also lists modes and agents.
pub(crate) fn dropdown(s: &State, look: &Look, anchor: &'static str, mut layered: El) -> El {
    let Look {
        dark,
        surface_raised,
        border,
        fg,
        muted,
        hover_bg,
        ..
    } = *look;
    let wz = rune::memo::layout_size("zoom").unwrap_or([1200.0, 800.0]);
    if let Some([ax, ay, _aw, ah]) = rune::memo::window_layout(anchor) {
        let dw = 300.0_f32.min((wz[0] - 16.0).max(160.0));
        let dx = ax.min(wz[0] - dw - 8.0).max(8.0);
        // Under the trigger when there is room, above it otherwise: the composer sits at the
        // bottom of the window, so its menu opens upward instead of covering the input.
        let below = wz[1] - (ay + ah + 6.0) - 8.0;
        let (dy, max_h) = if below >= 120.0 {
            (ay + ah + 6.0, below.min(340.0))
        } else {
            let above = (ay - 14.0).clamp(120.0, 340.0);
            ((ay - 6.0 - above).max(8.0), above)
        };
        // T3's project menu is a plain list: no search field, the workspaces are few enough
        // to read at a glance. Search lives in the ⌘K dialog only.
        let mut rows: Vec<&WorkspaceInfo> = s.workspaces.iter().collect();
        rows.sort_by_key(|w| (s.active_workspace.as_deref() != Some(w.id.as_str())) as u8);

        let mut dd_list = col().key("dd-list").w_full().gap(2.0).px(6.0).py(6.0);
        let choice = |key: String, title: &str, note: &str, current: bool, live: bool| {
            row()
                .key(key)
                .role("button")
                .w_full()
                .px(8.0)
                .py(6.0)
                .gap(8.0)
                .center_y()
                .radius(6.0)
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(title)
                                .font(LABEL)
                                .color(if live { fg } else { muted })
                                .truncate(),
                        )
                        .child(text(note).font(LABEL_SM).color(muted).truncate()),
                )
                .children(current.then(|| icon(&ic::CHECK, 13.0).color(muted)))
                .a11y_selected(current)
                .disabled(!live)
        };
        if anchor == MODE_PICKER {
            rows.clear();
            for mode in ChatMode::ALL {
                let current = s.current_session().mode == mode;
                let live = !mode.read_only() || s.modes_supported() != Some(false);
                let mut item = choice(
                    format!("dd-mode-{}", mode.label()),
                    mode.label(),
                    if live {
                        mode_hint(mode)
                    } else {
                        "Needs a newer Ciel on the Hermes machine"
                    },
                    current,
                    live,
                );
                if live {
                    item = item
                        .cursor(Cursor::Pointer)
                        .hover(hover_bg)
                        .on_press(move |s: &mut State| s.select_mode(mode));
                }
                dd_list = dd_list.child(item);
            }
        } else if anchor == AGENT_PICKER {
            rows.clear();
            let started = !s.current_session().messages.is_empty();
            let name = s.current_agent_name();
            for a in s.offered_agents() {
                let ready = a.status == AgentStatus::Ready;
                let current = a.id == name;
                let note = if ready && started && !current {
                    "Opens a new session".to_string()
                } else {
                    agent_note(a)
                };
                let mut item = choice(format!("dd-agent-{}", a.id), &a.id, &note, current, ready);
                if ready {
                    let id = a.id.clone();
                    item = item
                        .cursor(Cursor::Pointer)
                        .hover(hover_bg)
                        .on_press(move |s: &mut State| s.select_agent(&id));
                }
                dd_list = dd_list.child(item);
            }
            dd_list = dd_list.child(
                choice(
                    "dd-agent-manage".to_string(),
                    "Choose agents...",
                    "Pick which ones appear here",
                    false,
                    true,
                )
                .cursor(Cursor::Pointer)
                .hover(hover_bg)
                .on_press(|s: &mut State| {
                    s.dropdown_anchor = None;
                    s.tab = Tab::Settings;
                    s.settings_page = SettingsPage::Agents;
                    s.refresh_agents();
                }),
            );
        }
        for ws in rows {
            let id = ws.id.clone();
            let is_current = s.active_workspace.as_deref() == Some(ws.id.as_str());
            let px = s.project_icons.get(&ws.root).and_then(|o| o.as_ref());
            let mut rowel = row()
                .key(format!("dd-ws-{}", ws.id))
                .role("button")
                .cursor(Cursor::Pointer)
                .w_full()
                .h(30.0)
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(6.0)
                .hover(hover_bg)
                .on_press(move |s: &mut State| {
                    s.select_workspace(Some(id.clone()));
                })
                .child(workspace_badge(&ws.name, px, dark))
                .child(
                    text(ws.name.clone())
                        .font(LABEL)
                        .color(fg)
                        .truncate()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                );
            if is_current {
                rowel = rowel.child(icon(&ic::CHECK, 13.0).color(muted));
            }
            dd_list = dd_list.child(rowel);
        }
        if s.workspaces.is_empty() && anchor != MODE_PICKER && anchor != AGENT_PICKER {
            dd_list = dd_list.child(
                el().px(8.0)
                    .py(6.0)
                    .child(text("No workspaces").font(LABEL_SM).color(muted)),
            );
        }

        let card = col()
            .key("ws-dropdown")
            .w(dw)
            .max_h(max_h)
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
            .child(dd_list.shrink().min_h(0.0).scroll(ScrollSpec {
                stick_bottom: false,
            }));
        // The slot spans the room the menu may use; an upward menu sits at its bottom,
        // against the trigger, whatever its height.
        let slot = col().key("dd-slot").w(dw).h(max_h);
        let slot = if dy < ay { slot.justify_end() } else { slot };
        let slot = slot.child(card);
        let scrim = el()
            .key("dd-scrim")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .on_press(|s: &mut State| s.dropdown_anchor = None)
            .on_secondary_press(|s: &mut State, _: PointerPress, _: &mut Tx| {
                s.dropdown_anchor = None
            });
        layered = layered.child(scrim).child(slot.absolute(dx, dy));
    }
    layered
}
