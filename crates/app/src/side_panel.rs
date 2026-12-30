//! Side panel: changes, files and terminal.

use crate::model::SidePanel;
use crate::state::State;
use crate::style::{Look, BODY, KEYCAP, LABEL, LABEL_SM, NARROW_BREAKPOINT};
use crate::terminal::{
    term_color, term_screen_el, term_view_key, term_view_wheel, terminal_tab_context,
    terminal_tab_label,
};
use crate::view::chat_split;
use rune::{
    col, el, icon, row, text, Color, Cursor, Drag, El, Icon, Phase, PointerPress, ScrollSpec,
    Shadow, Tx,
};
use rune_kit::Markdown;
use rune_theme_opencode::icons as ic;

/// Places the open panel in the window: beside the main one, or alone on a narrow window.
pub(crate) fn side_panel(
    s: &State,
    look: &Look,
    panel: SidePanel,
    win_w: f32,
    mut body: El,
    panel_frame: Option<El>,
) -> (El, Option<El>, Option<El>) {
    let Look {
        dark,
        bg,
        surface_raised,
        border,
        fg,
        muted,
        hover_bg,
        pressed_bg,
        k,
        ..
    } = *look;
    let narrow = win_w < NARROW_BREAKPOINT;
    let mut narrow_side: Option<El> = None;
    // --- OpenCode side panel (features/panels): 48 pt tab strip (28 pt tabs, 6 radius, 8 apart,
    // `+` add button) above the pane body; the New Tab view is a centered 560 pt column of 41 pt
    // launcher cards with 18 pt keycap chords (`view/strip.rs`, `menus.rs`, `keycap.rs`).
    let keycap = |label: &str| -> El {
        let single = label.chars().count() <= 1;
        let mut cap =
            row()
                .h(18.0)
                .center()
                .radius(4.0)
                .fill(fg.alpha(if dark { 0.082 } else { 0.062 }));
        cap = if single {
            cap.w(18.0)
        } else {
            cap.min_w(18.0).px(5.0)
        };
        cap.child(text(label.to_uppercase()).font(KEYCAP).color(muted))
    };
    let chord = |caps: [&str; 3]| -> El {
        let mut r = row().gap(3.0).center_y();
        for c in caps {
            r = r.child(keycap(c));
        }
        r
    };

    let panel_tab: Option<(&'static Icon, String)> = match &panel {
        SidePanel::Launcher => None,
        SidePanel::Review => Some((&ic::REVIEW, "Review".to_string())),
        SidePanel::Files => Some((&ic::CODE_LINES, "Open file".to_string())),
        SidePanel::File(f) => Some((&ic::CODE_LINES, f.clone())),
        // OpenCode's terminal tab reads `user@host:cwd`, home shortened to `~`
        // (`shell/view/terminal_tab.rs`); the panel has no second tab, so the title is
        // the working directory rather than a generic label.
        SidePanel::Terminal => {
            let (user, host, home) = terminal_tab_context();
            Some((
                &ic::CONSOLE,
                terminal_tab_label(s.term_cwd.as_deref(), &user, &host, &home),
            ))
        }
    };

    let mut strip = row()
        .key("panel-tab-strip")
        .gap(8.0)
        .center_y()
        .grow(1.0)
        .min_w(0.0);
    if let Some((glyph, title)) = panel_tab {
        strip = strip.child(
            row()
                .key("panel-tab")
                .role("tab")
                .cursor(Cursor::Pointer)
                .h(28.0)
                .px(8.0)
                .gap(6.0)
                .center_y()
                .radius(6.0)
                .fill(surface_raised)
                .child(icon(glyph, 14.0).color(muted))
                .child(text(title).font(LABEL).color(fg).truncate().max_w(180.0))
                .child(
                    el().key("panel-tab-close")
                        .role("button")
                        .cursor(Cursor::Pointer)
                        .size(20.0, 20.0)
                        .radius(4.0)
                        .center()
                        .hover(hover_bg)
                        .on_press(|s: &mut State| {
                            s.side_panel = None;
                            s.panel_menu_open = false;
                            s.close_term_session();
                        })
                        .child(icon(&ic::CLOSE, 12.0).color(muted)),
                ),
        );
    }
    strip = strip.child(
        el().key("panel-add")
            .role("button")
            .cursor(Cursor::Pointer)
            .size(28.0, 28.0)
            .radius(6.0)
            .center()
            .hover(hover_bg)
            .on_press(|s: &mut State| s.panel_menu_open = !s.panel_menu_open)
            .child(icon(&ic::PLUS, 14.0).color(muted)),
    );
    let tab_bar = row()
        .key("panel-tab-bar")
        .w_full()
        .h(48.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .child(strip);

    let content: El = match &panel {
        SidePanel::Launcher => {
            let card = |key: &'static str,
                        glyph: &'static Icon,
                        title: &'static str,
                        caps: [&str; 3],
                        target: SidePanel| {
                row()
                    .key(key)
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .w_full()
                    .h(41.0)
                    .px(14.0)
                    .gap(16.0)
                    .center_y()
                    .radius(8.0)
                    .fill(surface_raised)
                    .border(0.5, border)
                    .hover(hover_bg)
                    .on_press(move |s: &mut State| {
                        s.panel_menu_open = false;
                        s.open_panel(target.clone());
                    })
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .grow(1.0)
                            .min_w(0.0)
                            .child(icon(glyph, 16.0).color(muted))
                            .child(text(title).font(BODY).color(fg)),
                    )
                    .child(chord(caps))
            };
            let list = col()
                .key("side-launchers")
                .w_full()
                .max_w(560.0)
                .pt(48.0)
                .pb(40.0)
                .gap(12.0)
                .child(card(
                    "launch-review",
                    &ic::REVIEW,
                    "Review",
                    ["⌃", "⌘", "R"],
                    SidePanel::Review,
                ))
                .child(card(
                    "launch-files",
                    &ic::CODE_LINES,
                    "Open file",
                    ["⌃", "⌘", "P"],
                    SidePanel::Files,
                ))
                .child(card(
                    "launch-terminal",
                    &ic::CONSOLE,
                    "Terminal",
                    ["⌃", "⌥", "T"],
                    SidePanel::Terminal,
                ));
            col()
                .key("side-new-tab-view")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(
                    col()
                        .key("side-new-tab-scroll")
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .px(24.0)
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        })
                        .child(row().w_full().center().child(list)),
                )
        }
        SidePanel::Terminal => {
            let cwd_label = s
                .term_cwd
                .as_deref()
                .or_else(|| s.active_workspace_info().map(|w| w.root.as_str()))
                .unwrap_or("~");
            let short_cwd = std::path::Path::new(cwd_label)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(cwd_label);
            let out_md = if s.term_output.is_empty() {
                format!("```sh\n# Shell in {short_cwd} — type a command below\n```")
            } else {
                format!("```sh\n{}\n```", s.term_output.trim_end())
            };
            let md = Markdown::new(out_md)
                .key("panel-term-md")
                .selectable(true)
                .build(k);
            let term_view = match s.term_screen.as_ref() {
                Some(snap) => col()
                    .key("panel-term-grid")
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .fill(term_color(snap.bg))
                    .radius(8.0)
                    .px(10.0)
                    .py(8.0)
                    .clip_soft(8.0)
                    .on_layout(|s: &mut State, rect: [f32; 4]| {
                        s.apply_term_size(rect[2], rect[3]);
                    })
                    // Handlers sit on the viewport, which contains the focusable grid, exactly
                    // as OpenCode's `attach_viewport_handlers` does: keys bubble up from the
                    // focused screen element to here.
                    .on_mount(|_s: &mut State, tx: &mut Tx| {
                        tx.focus_when_shown("panel-term-surface", false);
                    })
                    .on_press(|_s: &mut State, tx: &mut Tx| {
                        tx.focus("panel-term-surface", false);
                    })
                    .on_key(term_view_key)
                    .on_wheel(term_view_wheel)
                    .child(term_screen_el(snap, k.c.text_accent.alpha(0.30))),
                None => col().w_full().grow(1.0).min_h(0.0).child(md),
            };
            let mut term_col = col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .px(12.0)
                .pt(4.0)
                .pb(8.0)
                .child(term_view);
            if let Some(pending) = s.term_pending_paste.clone() {
                let preview: String = pending
                    .lines()
                    .take(3)
                    .map(|l| l.chars().take(60).collect::<String>())
                    .collect::<Vec<_>>()
                    .join(" / ");
                term_col = term_col.child(
                    row()
                        .key("panel-term-paste-banner")
                        .w_full()
                        .mt(6.0)
                        .px(10.0)
                        .py(6.0)
                        .gap(8.0)
                        .center_y()
                        .fill(surface_raised)
                        .border(1.0, border)
                        .radius(8.0)
                        .child(
                            text(format!("Paste runs commands: {preview}"))
                                .font(LABEL_SM)
                                .color(fg)
                                .truncate()
                                .grow(1.0)
                                .min_w(0.0),
                        )
                        .child(
                            el().key("panel-term-paste-ok")
                                .role("button")
                                .cursor(Cursor::Pointer)
                                .h(24.0)
                                .px(8.0)
                                .radius(6.0)
                                .center_y()
                                .hover(hover_bg)
                                .on_press(|s: &mut State| s.confirm_term_paste())
                                .child(text("Paste").font(LABEL_SM).color(fg)),
                        )
                        .child(
                            el().key("panel-term-paste-cancel")
                                .role("button")
                                .cursor(Cursor::Pointer)
                                .h(24.0)
                                .px(8.0)
                                .radius(6.0)
                                .center_y()
                                .hover(hover_bg)
                                .on_press(|s: &mut State| s.term_pending_paste = None)
                                .child(text("Cancel").font(LABEL_SM).color(muted)),
                        ),
                );
            }
            term_col
        }
        SidePanel::Files => {
            let mut list = col()
                .key("panel-files")
                .w_full()
                .gap(1.0)
                .px(8.0)
                .pt(4.0)
                .pb(8.0);
            for f in &s.panel_files {
                let fp = f.clone();
                list = list.child(
                    row()
                        .key(format!("pf-{f}"))
                        .role("button")
                        .cursor(Cursor::Pointer)
                        .w_full()
                        .h(26.0)
                        .px(8.0)
                        .gap(8.0)
                        .center_y()
                        .radius(6.0)
                        .hover(hover_bg)
                        .on_press(move |s: &mut State| s.open_panel(SidePanel::File(fp.clone())))
                        .child(icon(&ic::CODE_LINES, 14.0).color(muted))
                        .child(
                            text(f.clone())
                                .font(LABEL_SM)
                                .color(fg)
                                .truncate()
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0),
                        ),
                );
            }
            col().w_full().grow(1.0).min_h(0.0).child(
                col()
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .child(list)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    }),
            )
        }
        SidePanel::Review | SidePanel::File(_) => {
            let md = Markdown::new(s.panel_body.clone())
                .key("panel-md")
                .selectable(true)
                .build(k);
            col().w_full().grow(1.0).min_h(0.0).child(
                col()
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .px(12.0)
                    .pb(12.0)
                    .child(md)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    }),
            )
        }
    };

    // Responsive row, ported from OpenCode `width.rs`: the chat panel holds a stored width
    // (default `SESSION_DEFAULT_W` 600, floor `SESSION_FIT_W` 450 before any drag then
    // `SESSION_MIN_W` 400), the side region takes the remainder with `REVIEW_FIT_W` 480 kept
    // before any drag and `SIDE_PANE_MIN_W` 320 after; below `narrow::BREAKPOINT` 768 pt the
    // sidebar and side region collapse like OpenCode's narrow shell.
    let side_open = s.side_panel.is_some();
    let (chat_w, side_w) = chat_split(win_w, s.sidebar_open, narrow, side_open, s.chat_w);
    s.chat_eff.set(chat_w);
    let handle = el()
        .key("side-resize")
        .w(8.0)
        .h_full()
        .cursor(Cursor::ResizeColumn)
        .on_drag(|s: &mut State, d: &mut Drag, _tx: &mut Tx| match d.phase {
            Phase::Down => {
                s.chat_drag = Some(s.chat_eff.get());
            }
            Phase::Move => {
                if let Some(start) = s.chat_drag {
                    s.chat_w = (start + d.dx).max(0.0);
                }
            }
            Phase::Up => {
                s.chat_drag = None;
                s.persist();
            }
        });
    let side_shown = side_open;
    if side_shown && !narrow {
        body = body.child(handle);
    }

    let side_region = el()
        .key("side-region")
        .w(side_w)
        .h_full()
        .radius(10.0)
        .fill(bg)
        .border(1.0, border)
        .clip_soft(10.0)
        .child({
            // In narrow mode the session switcher above already names the view: the
            // panel's own 48 pt tab strip is dropped (no double tab bars).
            let mut region = col().w_full().h_full().min_h(0.0);
            if !narrow {
                region = region.child(tab_bar);
            }
            region.child(content)
        });
    if narrow {
        narrow_side = Some(side_region);
    } else {
        body = body.child(side_region);
    }

    // The tab strip's `+` add menu (opencode-ui popover: 220 wide, option rows with keycaps).
    if !narrow && s.panel_menu_open {
        if let Some([ax, ay, _aw, ah]) = rune::memo::window_layout("panel-add") {
            let opts: [(
                &'static str,
                &'static Icon,
                &'static str,
                [&str; 3],
                SidePanel,
            ); 3] = [
                (
                    "add-review",
                    &ic::REVIEW,
                    "Review",
                    ["⌃", "⌘", "R"],
                    SidePanel::Review,
                ),
                (
                    "add-files",
                    &ic::CODE_LINES,
                    "Open file",
                    ["⌃", "⌘", "P"],
                    SidePanel::Files,
                ),
                (
                    "add-terminal",
                    &ic::CONSOLE,
                    "Terminal",
                    ["⌃", "⌥", "T"],
                    SidePanel::Terminal,
                ),
            ];
            let mut rows = col()
                .key("panel-add-rows")
                .w_full()
                .px(4.0)
                .py(4.0)
                .gap(1.0);
            for (key, glyph, title, caps, target) in opts {
                rows = rows.child(
                    row()
                        .key(key)
                        .role("menuitem")
                        .cursor(Cursor::Pointer)
                        .w_full()
                        .h(32.0)
                        .px(10.0)
                        .gap(8.0)
                        .center_y()
                        .radius(6.0)
                        .hover(hover_bg)
                        .press(pressed_bg)
                        .on_press(move |s: &mut State| {
                            s.panel_menu_open = false;
                            s.open_panel(target.clone());
                        })
                        .child(icon(glyph, 16.0).color(muted))
                        .child(text(title).font(BODY).color(fg).grow(1.0))
                        .child(chord(caps)),
                );
            }
            let menu = col()
                .key("panel-add-menu")
                .w(220.0)
                .radius(8.0)
                .fill(surface_raised)
                .border(1.0, border)
                .clip_soft(8.0)
                .box_shadow(Shadow {
                    y: 8.0,
                    blur: 24.0,
                    spread: 0.0,
                    color: Color::BLACK.alpha(if dark { 0.5 } else { 0.2 }),
                    ..Shadow::default()
                })
                .child(rows);
            let wz = rune::memo::layout_size("zoom").unwrap_or([1200.0, 800.0]);
            let mx = ax.min(wz[0] - 220.0 - 8.0).max(8.0);
            body = body.child(
                el().key("panel-add-scrim")
                    .absolute(0.0, 0.0)
                    .w_full()
                    .h_full()
                    .on_press(|s: &mut State| s.panel_menu_open = false)
                    .on_secondary_press(|s: &mut State, _: PointerPress, _: &mut Tx| {
                        s.panel_menu_open = false
                    }),
            );
            body = body.child(menu.absolute(mx, ay + ah + 4.0));
        }
    }
    (body, panel_frame, narrow_side)
}
