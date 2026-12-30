//! Conversation and composer.

use crate::activity::{activity_clauses, render_tool_step};
use crate::agents::{AGENT_PICKER, MODE_PICKER};
use crate::approvals::approval_card;
use crate::model::{split_media, MediaState};
use crate::opencode_style;
use crate::state::State;
use crate::style::{Look, DOCK_MAX_W, HERO, LABEL_SM, NARROW_BREAKPOINT, PROMPT};
use crate::view::chat_split;
use crate::widgets::{
    context_total_tokens, kbd_pill, open_external_url, session_header_row, shimmer_text,
    submit_button, workspace_badge,
};
use rune::{col, el, icon, row, rule, text, text_input, Cursor, El, ScrollSpec};
use rune_kit::Markdown;
use rune_theme_opencode::icons as ic;

/// The open session.
pub(crate) fn chat_page(s: &State, look: &Look) -> El {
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
    let active_ws_name = s
        .active_workspace_info()
        .map(|w| w.name.as_str())
        .or(s.active_workspace.as_deref())
        .unwrap_or("No workspace");

    let mut msg_list = col()
        .key("messages")
        .w_full()
        .max_w(DOCK_MAX_W)
        .gap(16.0)
        .py(20.0);
    let sess = s.current_session();
    // Header: workspace / session title and the context token total of the last reply.
    // OpenCode shows the context in the header instead of under every message.
    let context_tokens = sess
        .messages
        .iter()
        .rev()
        .find(|m| m.role != "You" && m.duration_s > 0.0)
        .map(context_total_tokens)
        .unwrap_or(0);
    let ws_info = sess
        .workspace_id
        .as_deref()
        .and_then(|wid| s.workspaces.iter().find(|w| w.id == wid));
    let ws_name = ws_info
        .map(|w| w.name.as_str())
        .or(sess.workspace_id.as_deref())
        .unwrap_or("No workspace");
    let ws_px = ws_info.and_then(|w| s.project_icons.get(&w.root).and_then(|o| o.as_ref()));
    let session_header = session_header_row(ws_name, ws_px, dark, &sess.title, context_tokens, k);
    let last_idx = sess.messages.len().saturating_sub(1);
    for (i, m) in sess.messages.iter().enumerate() {
        let is_user = m.role == "You";
        if is_user {
            // OpenCode prompt bubble (`session-view/src/timeline/parts_ui.rs`): a column
            // sizes to its longest wrapped line up to `BUBBLE_MAX` (570.5), with 14/21
            // text on `layer-02`, 12 by 8 padding, and uniform 10 pt corners (per-corner
            // radii and fractional widths are not exposed in this Rune revision).
            let bubble = row()
                .key(format!("msg-{}-{}", sess.key, m.id))
                .w_full()
                .justify_end()
                .child(
                    col()
                        .max_w(opencode_style::BUBBLE_MAX)
                        .shrink()
                        .min_w(0.0)
                        .px(12.0)
                        .py(8.0)
                        .radius(10.0)
                        .fill(k.c.layer_02)
                        .child(
                            text(m.content.clone())
                                .font(opencode_style::BUBBLE)
                                .color(fg)
                                .wrap()
                                .shrink()
                                .min_w(0.0),
                        ),
                );
            msg_list = msg_list.child(bubble);
        } else {
            let is_streaming = s.streaming_here() && i == last_idx;
            let mut block = col()
                .key(format!("msg-{}-{}", sess.key, m.id))
                .w_full()
                .gap(8.0)
                .px(4.0);
            if !m.tools.is_empty() || !m.reasoning.is_empty() {
                let group_key = format!("tg-{}-{}", sess.key, m.id);
                let collapsed = s.collapsed_tools.contains(&group_key);
                let gk = group_key.clone();
                let mut label_row = row().center_y();
                let clauses = activity_clauses(&m.tools);
                if clauses.is_empty() {
                    label_row = label_row
                        .child(text("Thought").font(opencode_style::UI_SMALL).color(muted));
                }
                for (ci, (verb, target)) in clauses.iter().enumerate() {
                    if ci > 0 {
                        label_row = label_row
                            .child(text(" · ").font(opencode_style::UI_SMALL).color(muted));
                    }
                    label_row = label_row
                        .child(
                            text(format!("{verb} "))
                                .font(opencode_style::UI_SMALL)
                                .color(muted),
                        )
                        .child(
                            text(target.clone())
                                .font(opencode_style::UI_SMALL)
                                .color(fg),
                        );
                }
                let header = row()
                    .key(format!("{group_key}-hdr"))
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .gap(4.0)
                    .py(2.0)
                    .center_y()
                    .on_press(move |s: &mut State| {
                        if !s.collapsed_tools.remove(&gk) {
                            s.collapsed_tools.insert(gk.clone());
                        }
                    })
                    .child(label_row)
                    .child(icon(&ic::CHEVRON_DOWN, 11.0).color(muted));
                block = block.child(header);
                if !collapsed {
                    let mut inner = col().w_full().gap(4.0).pl(12.0);
                    if !m.reasoning.is_empty() {
                        let summary: String =
                            m.reasoning.replace('\n', " ").chars().take(110).collect();
                        inner = inner.child(
                            row()
                                .key(format!("reason-{}-{}", sess.key, m.id))
                                .w_full()
                                .gap(6.0)
                                .center_y()
                                .child(text("Thought").font(LABEL_SM).color(muted))
                                .child(
                                    text(summary)
                                        .font(LABEL_SM)
                                        .color(muted.alpha(0.75))
                                        .grow(1.0)
                                        .shrink()
                                        .min_w(0.0),
                                ),
                        );
                    }
                    for (ti, step) in m.tools.iter().enumerate() {
                        inner = inner.child(render_tool_step(
                            &format!("tool-{}-{}-{}", sess.key, m.id, ti),
                            step,
                            fg,
                            muted,
                        ));
                    }
                    let rail = row()
                        .key(format!("{group_key}-rail"))
                        .w_full()
                        .child(el().w(1.0).h_full().fill(border))
                        .child(inner.grow(1.0).shrink().min_w(0.0));
                    block = block.child(rail);
                }
            }
            let (body, media) = split_media(&m.content);
            if !body.is_empty() {
                let md = Markdown::new(body)
                    .key(format!("md-{}-{}", sess.key, m.id))
                    .streaming(is_streaming)
                    .selectable(true)
                    .on_link(|_s: &mut State, url: &str| open_external_url(url))
                    .build(k);
                block = block.child(md);
            }
            // `MEDIA:<path>` attachments: the bytes come from the hub (`GET /media`), so
            // a screenshot taken on the hub machine lands in the chat as an image.
            for (mi, path) in media.iter().enumerate() {
                let name = path.rsplit('/').next().unwrap_or(path.as_str()).to_string();
                let key = format!("media-{}-{}-{}", sess.key, m.id, mi);
                let loading = row()
                    .key(key.clone())
                    .gap(6.0)
                    .center_y()
                    .px(8.0)
                    .py(6.0)
                    .radius(6.0)
                    .fill(surface_raised)
                    .child(shimmer_text(
                        &format!("{key}-sh"),
                        "Loading attachment",
                        LABEL_SM,
                        muted,
                        fg,
                    ));
                match s.media_states.get(path) {
                    Some(MediaState::Image(px)) => {
                        // `pixels_fit` needs an explicit box (the badge passes 20x20);
                        // size it from the bitmap, capped at 420 pt wide.
                        let (iw, ih) = px.size();
                        let scale = (420.0 / iw.max(1) as f32).min(1.0);
                        let w = (iw as f32 * scale).max(1.0);
                        let h = (ih as f32 * scale).max(1.0);
                        let open_path = path.clone();
                        block = block.child(
                            el().key(key)
                                .role("button")
                                .cursor(Cursor::Pointer)
                                .focusable(true)
                                .cursor(Cursor::Pointer)
                                .size(w, h)
                                .radius(8.0)
                                .border(1.0, border)
                                .clip_x()
                                .pixels_fit(px, rune::SurfaceFit::Fit)
                                .on_press(move |s: &mut State| {
                                    s.image_zoom.reset();
                                    s.viewing_media = Some(open_path.clone());
                                }),
                        );
                    }
                    Some(MediaState::Unsupported) => {
                        block = block.child(
                            row()
                                .key(key)
                                .gap(6.0)
                                .center_y()
                                .px(8.0)
                                .py(6.0)
                                .radius(6.0)
                                .fill(surface_raised)
                                .border(1.0, border)
                                .child(icon(&ic::FOLDER, 14.0).color(muted))
                                .child(text(name).font(LABEL_SM).color(fg)),
                        );
                    }
                    _ => {
                        block = block.child(loading);
                    }
                }
            }
            msg_list = msg_list.child(block);
        }
    }
    if let Some(round) = s.round_here() {
        msg_list = msg_list.child(
            row()
                .key("timeline-status")
                .w_full()
                .px(4.0)
                .py(4.0)
                .gap(8.0)
                .center_y()
                .child(shimmer_text(
                    "working-shimmer",
                    if round.approvals.is_empty() {
                        &round.status
                    } else {
                        "Waiting for your approval"
                    },
                    LABEL_SM,
                    muted,
                    fg,
                )),
        );
    } else if s.status.starts_with("Offline")
        || s.status.starts_with("Error:") && s.error_session.as_ref() == Some(&sess.key)
    {
        msg_list = msg_list.child(
            row()
                .key("timeline-error")
                .w_full()
                .px(4.0)
                .py(4.0)
                .child(text(s.status.clone()).font(LABEL_SM).color(muted)),
        );
    }
    if sess.messages.is_empty() {
        // OpenCode truncation (`opencode-pickers/src/drawer.rs`, `dialog.rs`):
        // `.truncate().shrink().min_w(0.0)` on the text, inside a `w_full().justify_center()`
        // row — the layout engine elides the workspace name when the column is too narrow.
        let hero_ws_btn = col()
            .key("hero-ws-picker")
            .role("button")
            .cursor(Cursor::Pointer)
            .shrink()
            .min_w(0.0)
            .px(6.0)
            .py(2.0)
            .radius(6.0)
            .hover(hover_bg)
            .on_press(|s: &mut State| s.open_dropdown("hero-ws-picker"))
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .shrink()
                    .min_w(0.0)
                    .child(text(active_ws_name).font(HERO).color(fg).truncate())
                    .child(icon(&ic::CHEVRON_DOWN, 15.0).color(muted)),
            )
            .child(rule(1.5, fg.alpha(0.45)));
        // Single-line hero needs the whole line (heading 275.3 pt + gaps + the
        // picker's natural 269.3 pt = 569.6 pt); below that the picker moves to its
        // own line instead of collapsing to a bare ellipsis. The room comes from the
        // previous frame's layout, so no width formula is duplicated here.
        let [hero_win_w, _] = rune::memo::layout_size("zoom").unwrap_or([1200.0, 800.0]);
        let hero_narrow = hero_win_w < NARROW_BREAKPOINT;
        let (hero_chat_w, hero_avail) = chat_split(
            hero_win_w,
            s.sidebar_open,
            hero_narrow,
            s.side_panel.is_some(),
            s.chat_w,
        );
        // In narrow mode the chat takes the whole strip (the second component).
        let hero_chat_w = if hero_narrow { hero_avail } else { hero_chat_w };
        // The hero line sits inside the 20 pt gutters of the timeline.
        let hero_stacked = hero_chat_w - 40.0 < 570.0;
        let hero_line = if hero_stacked {
            col()
                .key("hero-title")
                .w_full()
                .min_w(0.0)
                .gap(2.0)
                .items_center()
                .child(text("What should we build in").font(HERO).color(fg))
                .child(
                    row()
                        .max_w_full()
                        .min_w(0.0)
                        .gap(6.0)
                        .center_y()
                        .child(hero_ws_btn)
                        .child(text("?").font(HERO).color(fg)),
                )
        } else {
            row()
                .key("hero-title")
                .max_w_full()
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .child(text("What should we build in").font(HERO).color(fg))
                .child(hero_ws_btn)
                .child(text("?").font(HERO).color(fg))
        };
        msg_list = msg_list.child(
            col()
                .w_full()
                .pt(72.0)
                .gap(10.0)
                .items_center()
                .child(hero_line)
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(text("or press").font(LABEL_SM).color(muted))
                        .child(kbd_pill("⌘K", surface_raised, border, muted))
                        .child(text("to switch workspace").font(LABEL_SM).color(muted)),
                ),
        );
    }

    // OpenCode unified composer card (session-view/src/composer/view.rs)
    let can_send = !s.prompt_input.text.trim().is_empty();
    let prompt_field = text_input(&s.prompt_input, PROMPT)
        .key("prompt")
        .label("Message")
        .placeholder("Ask anything...", muted)
        .color(fg)
        .w_full()
        .min_h(44.0)
        .pl(16.0)
        .pr(16.0)
        .pt(14.0)
        .pb(8.0)
        .on_edit(|s: &mut State| &mut s.prompt_input)
        .on_submit(|s: &mut State, _| s.send_prompt());

    let queue_badge = if s.queued_here() > 0 {
        format!(" · {} queued", s.queued_here())
    } else {
        String::new()
    };

    let mut composer_ws_btn = row()
        .key("composer-ws-picker")
        .role("button")
        .cursor(Cursor::Pointer)
        .h(26.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .hover(hover_bg)
        .press(pressed_bg)
        .on_press(|s: &mut State| s.open_dropdown("composer-ws-picker"));
    if let Some(ws) = s.active_workspace_info() {
        composer_ws_btn = composer_ws_btn.child(workspace_badge(
            &ws.name,
            s.project_icons.get(&ws.root).and_then(|o| o.as_ref()),
            dark,
        ));
    } else {
        composer_ws_btn = composer_ws_btn.child(icon(&ic::FOLDER, 13.0).color(muted));
    }
    composer_ws_btn = composer_ws_btn
        .child(
            text(format!("{active_ws_name}{queue_badge}"))
                .font(LABEL_SM)
                .color(muted),
        )
        .child(icon(&ic::CHEVRON_DOWN, 11.0).color(muted));

    let picker_btn = |key: &'static str, label: String| {
        row()
            .key(key)
            .role("button")
            .cursor(Cursor::Pointer)
            .h(26.0)
            .px(8.0)
            .gap(6.0)
            .center_y()
            .radius(6.0)
            .hover(hover_bg)
            .press(pressed_bg)
            .on_press(move |s: &mut State| s.open_dropdown(key))
            .child(text(label).font(LABEL_SM).color(muted))
            .child(icon(&ic::CHEVRON_DOWN, 11.0).color(muted))
    };
    let mut pickers = row()
        .key("composer-pickers")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .clip_x()
        .gap(2.0)
        .center_y();
    // A hub without agents ignores modes too: offer neither.
    // Except to a session left in Ask or Plan, which needs its way back to Build.
    let mode = s.current_session().mode;
    if s.modes_supported() != Some(false) || mode.read_only() {
        pickers = pickers.child(
            picker_btn(MODE_PICKER, mode.label().to_string())
                .label(format!("Mode: {}", mode.label())),
        );
    }
    let agent_name = s.current_agent_name();
    let offered = s.offered_agents();
    if offered.len() > 1 || offered.first().is_some_and(|a| a.id != agent_name) {
        pickers = pickers.child(
            picker_btn(AGENT_PICKER, agent_name.clone()).label(format!("Agent: {agent_name}")),
        );
    }
    let pickers = pickers.child(composer_ws_btn);

    let action_btn = if s.streaming_here() && !can_send {
        el().key("stop-btn")
            .role("button")
            .cursor(Cursor::Pointer)
            .label("Stop")
            .size(28.0, 28.0)
            .radius(6.0)
            .center()
            .fill(fg)
            .hover(fg.alpha(0.88))
            .on_press(|s: &mut State| s.stop_open_session())
            .child(icon(&ic::STOP, 13.0).color(bg))
    } else {
        submit_button(can_send, dark, fg, bg).on_press(|s: &mut State| s.send_prompt())
    };

    let composer_toolbar = row()
        .w_full()
        .px(10.0)
        .pb(10.0)
        .center_y()
        .justify_between()
        .child(pickers)
        .child(action_btn);

    // OpenCode composer surface (`composer/view.rs` `apply_card_surface_in`): fill with
    // `composer_fill` (layer1 in dark, bg_base in light), apply the kit's raised
    // elevation shadow layers, and soften the clip so the card stands off the panel.
    let mut composer_card = col()
        .key("composer")
        .w_full()
        .max_w(opencode_style::DOCK_W)
        .radius(opencode_style::COMPOSER_RADIUS)
        .fill(if dark { k.c.layer_01 } else { k.c.bg_base });
    for sh in &k.elevation.raised {
        composer_card = composer_card.box_shadow(*sh);
    }
    let composer_card = composer_card
        .clip_soft(0.0)
        .child(prompt_field)
        .child(composer_toolbar);

    let timeline = col().w_full().items_center().px(20.0).child(msg_list);

    col()
        .w_full()
        .min_w(0.0)
        .grow(1.0)
        .h_full()
        .child(session_header)
        .child(
            timeline
                .scroll(ScrollSpec::stick_bottom())
                .grow(1.0)
                .shrink()
                .min_h(0.0),
        )
        .child(
            col()
                .w_full()
                .items_center()
                .px(16.0)
                .pb(14.0)
                .pt(6.0)
                .gap(8.0)
                .children(s.round_here().and_then(|r| approval_card(r, look)))
                .children(s.plan_ready().then(|| {
                    el().key("run-plan")
                        .role("button")
                        .cursor(Cursor::Pointer)
                        .h(30.0)
                        .px(12.0)
                        .center()
                        .radius(6.0)
                        .fill(fg)
                        .hover(fg.alpha(0.88))
                        .on_press(|s: &mut State| s.run_plan())
                        .child(text("Carry out this plan").font(LABEL_SM).color(bg))
                }))
                .child(composer_card),
        )
}
