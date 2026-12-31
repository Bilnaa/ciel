//! Modal dialogs about workspaces.

use crate::state::State;
use crate::style::{danger, Look, BADGE, BODY, LABEL, LABEL_SM, TITLE};
use crate::widgets::{kbd_pill, workspace_badge};
use crate::workspaces::{dir_browse, set_path_field};
use rune::{col, el, icon, row, rule, text, text_input, Color, Cursor, El, ScrollSpec, Shadow};
use rune_theme_opencode::icons as ic;

/// T3-style workspace switcher & command modal (⌘K).
#[allow(clippy::too_many_arguments)]
pub(crate) fn workspace_picker_modal(
    s: &State,
    dark: bool,
    bg: Color,
    surface: Color,
    border: Color,
    fg: Color,
    muted: Color,
    hover_bg: Color,
    pressed_bg: Color,
) -> El {
    let filtered = s.filtered_workspaces();
    let mut list = col().key("picker-list").w_full().gap(2.0).px(8.0).py(6.0);

    list = list.child(
        el().px(8.0)
            .py(4.0)
            .child(text("Projects").font(LABEL_SM).color(muted)),
    );

    for (idx, ws) in filtered.iter().enumerate() {
        let id = ws.id.clone();
        let is_current = s.active_workspace.as_deref() == Some(ws.id.as_str());
        let is_highlighted = idx == s.picker_index;
        let subtitle = if is_current {
            format!("Current · {} ({}) · {}", ws.host, ws.os, ws.root)
        } else {
            format!("{} ({}) · {}", ws.host, ws.os, ws.root)
        };
        let mut item = row()
            .key(format!("pick-ws-{}", ws.id))
            .role("button")
            .cursor(Cursor::Pointer)
            .w_full()
            .px(10.0)
            .py(8.0)
            .gap(10.0)
            .center_y()
            .radius(7.0)
            .fill(if is_highlighted {
                pressed_bg
            } else {
                Color::TRANSPARENT
            })
            .hover(if is_highlighted {
                Color::TRANSPARENT
            } else {
                hover_bg
            })
            .on_press(move |s: &mut State| s.select_workspace(Some(id.clone())))
            .child(workspace_badge(
                &ws.name,
                s.project_icons.get(&ws.root).and_then(|o| o.as_ref()),
                dark,
            ))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(2.0)
                    .child(text(ws.name.clone()).font(LABEL).color(fg))
                    .child(text(subtitle).font(LABEL_SM).color(muted)),
            );
        if is_current {
            item = item.child(icon(&ic::CHECK, 14.0).color(fg));
        } else if idx < 9 {
            item = item.child(kbd_pill(&format!("⌘{}", idx + 1), bg, border, muted));
        }
        list = list.child(item);
    }

    // "No workspace" row (like T3's "No project")
    let no_ws_highlighted = s.picker_index == filtered.len();
    let no_ws_current = s.active_workspace.is_none();
    let mut no_ws_row = row()
        .key("pick-ws-none")
        .role("button")
        .cursor(Cursor::Pointer)
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(10.0)
        .center_y()
        .radius(7.0)
        .fill(if no_ws_highlighted {
            pressed_bg
        } else {
            Color::TRANSPARENT
        })
        .hover(if no_ws_highlighted {
            Color::TRANSPARENT
        } else {
            hover_bg
        })
        .on_press(|s: &mut State| s.select_workspace(None))
        .child(
            el().size(20.0, 20.0)
                .radius(5.0)
                .center()
                .border(1.0, border)
                .child(icon(&ic::CLOSE_SMALL, 11.0).color(muted)),
        )
        .child(
            col()
                .grow(1.0)
                .gap(2.0)
                .child(text("No workspace").font(LABEL).color(fg))
                .child(
                    text("Chat without attaching a project directory")
                        .font(LABEL_SM)
                        .color(muted),
                ),
        );
    if no_ws_current {
        no_ws_row = no_ws_row.child(icon(&ic::CHECK, 14.0).color(fg));
    }
    list = list.child(no_ws_row);

    // Quick actions section
    list = list
        .child(el().py(4.0).child(rule(0.5, border)))
        .child(
            el().px(8.0)
                .py(4.0)
                .child(text("Actions").font(LABEL_SM).color(muted)),
        )
        .child(
            row()
                .key("pick-action-new")
                .role("button")
                .cursor(Cursor::Pointer)
                .w_full()
                .px(10.0)
                .py(7.0)
                .gap(10.0)
                .center_y()
                .radius(7.0)
                .hover(hover_bg)
                .on_press(|s: &mut State| s.create_session())
                .child(icon(&ic::PLUS, 14.0).color(muted))
                .child(
                    text("New session in current workspace")
                        .font(LABEL)
                        .color(fg),
                ),
        )
        .child(
            row()
                .key("pick-action-mount")
                .role("button")
                .cursor(Cursor::Pointer)
                .w_full()
                .px(10.0)
                .py(7.0)
                .gap(10.0)
                .center_y()
                .radius(7.0)
                .hover(hover_bg)
                .on_press(|s: &mut State| {
                    s.picker_open = false;
                    s.new_ws_open = true;
                    // T3 Code's add-project field starts on the home folder (`~/`), so the
                    // browser lists the user's folders before anything is typed.
                    set_path_field(&mut s.new_ws_input, "~/");
                    s.new_ws_error.clear();
                })
                .child(icon(&ic::FOLDER_ADD_LEFT, 14.0).color(muted))
                .child(text("New workspace from path...").font(LABEL).color(fg)),
        );

    let search_bar = row()
        .w_full()
        .h(44.0)
        .px(14.0)
        .gap(10.0)
        .center_y()
        .child(icon(&ic::MAGNIFYING_GLASS, 15.0).color(muted))
        .child(
            text_input(&s.picker_query, BODY)
                .key("picker-search")
                .single_line()
                .label("Search workspaces")
                .placeholder("Search projects, host, or path...", muted)
                .color(fg)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .on_edit(|s: &mut State| {
                    s.picker_index = 0;
                    &mut s.picker_query
                }),
        )
        .child(
            el().key("picker-close")
                .role("button")
                .cursor(Cursor::Pointer)
                .size(24.0, 24.0)
                .radius(5.0)
                .center()
                .hover(hover_bg)
                .on_press(|s: &mut State| s.close_picker())
                .child(icon(&ic::CLOSE, 13.0).color(muted)),
        );

    let footer = row()
        .w_full()
        .px(14.0)
        .py(9.0)
        .gap(12.0)
        .center_y()
        .child(
            row()
                .gap(4.0)
                .center_y()
                .child(kbd_pill("↑", bg, border, muted))
                .child(kbd_pill("↓", bg, border, muted))
                .child(text("Navigate").font(LABEL_SM).color(muted)),
        )
        .child(
            row()
                .gap(4.0)
                .center_y()
                .child(kbd_pill("Enter", bg, border, muted))
                .child(text("Select").font(LABEL_SM).color(muted)),
        )
        .child(
            row()
                .gap(4.0)
                .center_y()
                .child(kbd_pill("Esc", bg, border, muted))
                .child(text("Close").font(LABEL_SM).color(muted)),
        );

    // OpenCode `DialogSize::Normal` (opencode-ui/src/dialog.rs):
    // width = min(win_w - 32, 480), height = min(win_h - 32, 368), top = (win_h - height) / 2.
    let [win_w, win_h] = rune::memo::layout_size("zoom").unwrap_or([1200.0, 800.0]);
    let dlg_w = (win_w - 32.0).clamp(0.0, 480.0);
    let dlg_h = (win_h - 32.0).clamp(0.0, 368.0);
    let dlg_x = (win_w - dlg_w) / 2.0;
    let dlg_y = ((win_h - dlg_h) / 2.0).max(0.0);

    let modal = col()
        .key("workspace-picker-modal")
        .w(dlg_w)
        .h(dlg_h)
        .radius(12.0)
        .fill(surface)
        .border(1.0, border)
        .clip_soft(12.0)
        .box_shadow(Shadow {
            y: 16.0,
            blur: 40.0,
            spread: 0.0,
            color: Color::BLACK.alpha(if dark { 0.55 } else { 0.22 }),
            ..Shadow::default()
        })
        .child(search_bar)
        .child(rule(0.5, border))
        .child(
            col().w_full().grow(1.0).min_h(0.0).child(
                list.scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .grow(1.0)
                .shrink()
                .min_h(0.0),
            ),
        )
        .child(rule(0.5, border))
        .child(footer);

    el().key("workspace-picker-overlay")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .child(
            el().key("workspace-picker-backdrop")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .fill(Color::BLACK.alpha(if dark { 0.48 } else { 0.28 }))
                .on_press(|s: &mut State| s.close_picker()),
        )
        .child(modal.absolute(dlg_x, dlg_y))
}

/// "New workspace from path" dialog: the hub registers whatever directory is typed here and
/// this machine serves it through a mount loop, so the folder becomes a regular workspace.
#[allow(clippy::too_many_arguments)]
pub(crate) fn new_workspace_modal(
    s: &State,
    dark: bool,
    bg: Color,
    surface: Color,
    border: Color,
    fg: Color,
    muted: Color,
    hover_bg: Color,
    pressed_bg: Color,
) -> El {
    let [win_w, win_h] = rune::memo::layout_size("zoom").unwrap_or([1200.0, 800.0]);
    let dlg_w = (win_w - 32.0).clamp(0.0, 440.0);
    let dlg_x = (win_w - dlg_w) / 2.0;

    let cancel = el()
        .key("new-ws-cancel")
        .role("button")
        .cursor(Cursor::Pointer)
        .h(30.0)
        .px(12.0)
        .center()
        .radius(6.0)
        .hover(hover_bg)
        .press(pressed_bg)
        .on_press(|s: &mut State| {
            s.new_ws_open = false;
            s.new_ws_error.clear();
        })
        .child(text("Cancel").font(LABEL_SM).color(muted));

    let create = el()
        .key("new-ws-create")
        .role("button")
        .cursor(Cursor::Pointer)
        .h(30.0)
        .px(14.0)
        .center()
        .radius(6.0)
        .fill(fg)
        .hover(fg.alpha(0.88))
        .press(fg.alpha(0.78))
        .on_press(|s: &mut State| s.create_workspace_from_path())
        .child(text("Create workspace").font(LABEL_SM).color(bg));

    let mut body = col()
        .w_full()
        .px(18.0)
        .py(16.0)
        .gap(10.0)
        .child(text("New workspace").font(TITLE).color(fg))
        .child(
            text("Folder path on this machine. The folder is mounted as a workspace through the hub.")
                .font(LABEL_SM)
                .color(muted)
                .wrap(),
        )
        .child(
            row()
                .w_full()
                .h(34.0)
                .px(10.0)
                .center_y()
                .radius(7.0)
                .fill(bg)
                .border(1.0, border)
                .clip_x()
                .child(
                    text_input(&s.new_ws_input, BODY)
                        .key("new-ws-path")
                        .single_line()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .placeholder("/Users/you/dev/project", muted)
                        .color(fg)
                        .on_edit(|s: &mut State| &mut s.new_ws_input)
                        .on_submit(|s: &mut State, _| s.create_workspace_from_path()),
                ),
        );
    // Folder browser, T3 Code's browse mode: the typed path lists its subdirectories, a click
    // walks into one (the field follows) and `..` goes back up. Hidden folders appear only
    // when the filter starts with a dot.
    if let Some(browse) = dir_browse(&s.new_ws_input.text) {
        let mut list = col().key("new-ws-browse").w_full().gap(1.0);
        let caption = if browse.filter.is_empty() {
            format!("Directories in {}", browse.dir_text)
        } else {
            format!(
                "Directories in {} matching \"{}\"",
                browse.dir_text, browse.filter
            )
        };
        list = list.child(
            row()
                .w_full()
                .h(22.0)
                .px(8.0)
                .center_y()
                .child(text(caption).font(BADGE).color(muted)),
        );
        if let Some(parent) = browse.parent_text.clone() {
            list = list.child(
                el().key("new-ws-up")
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .w_full()
                    .h(26.0)
                    .px(8.0)
                    .gap(8.0)
                    .center_y()
                    .radius(5.0)
                    .hover(hover_bg)
                    .press(pressed_bg)
                    .on_press(move |s: &mut State| {
                        set_path_field(&mut s.new_ws_input, &parent);
                        s.new_ws_error.clear();
                    })
                    .child(icon(&ic::ARROW_LEFT, 13.0).color(muted))
                    .child(text("..").font(LABEL).color(fg)),
            );
        }
        if browse.entries.is_empty() {
            list = list.child(
                row()
                    .w_full()
                    .h(26.0)
                    .px(8.0)
                    .center_y()
                    .child(text("No subdirectories").font(LABEL_SM).color(muted)),
            );
        }
        for (i, name) in browse.entries.iter().enumerate() {
            let next = format!("{}{}/", browse.dir_text, name);
            list = list.child(
                el().key(format!("new-ws-dir-{i}"))
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .w_full()
                    .h(26.0)
                    .px(8.0)
                    .gap(8.0)
                    .center_y()
                    .radius(5.0)
                    .hover(hover_bg)
                    .press(pressed_bg)
                    .on_press(move |s: &mut State| {
                        set_path_field(&mut s.new_ws_input, &next);
                        s.new_ws_error.clear();
                    })
                    .child(icon(&ic::FOLDER, 14.0).color(muted))
                    .child(text(name.clone()).font(LABEL).color(fg)),
            );
        }
        body = body.child(
            list.scroll(ScrollSpec {
                stick_bottom: false,
            })
            .w_full()
            .max_h(210.0)
            .clip_soft(6.0)
            .scroll_edge_fade(14.0),
        );
    }
    if !s.new_ws_error.is_empty() {
        body = body.child(
            text(s.new_ws_error.clone())
                .font(LABEL_SM)
                .color(Color::srgb_u8(239, 68, 68))
                .wrap(),
        );
    }
    body = body.child(
        row()
            .w_full()
            .gap(8.0)
            .justify_end()
            .center_y()
            .child(cancel)
            .child(create),
    );

    let modal = col()
        .key("new-workspace-modal")
        .w(dlg_w)
        .radius(12.0)
        .fill(surface)
        .border(1.0, border)
        .clip_soft(12.0)
        .box_shadow(Shadow {
            y: 16.0,
            blur: 40.0,
            spread: 0.0,
            color: Color::BLACK.alpha(if dark { 0.55 } else { 0.22 }),
            ..Shadow::default()
        })
        .child(body);
    let dlg_y = ((win_h * 0.28).max(0.0)).min((win_h - 200.0).max(0.0));

    el().key("new-workspace-overlay")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .child(
            el().key("new-workspace-backdrop")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .fill(Color::BLACK.alpha(if dark { 0.48 } else { 0.28 }))
                .on_press(|s: &mut State| {
                    s.new_ws_open = false;
                    s.new_ws_error.clear();
                }),
        )
        .child(modal.absolute(dlg_x, dlg_y))
}

/// Rename dialog: the label the user sees for a workspace (T3 Code lets a project keep a
/// custom title that wins over its folder name).
#[allow(clippy::too_many_arguments)]
pub(crate) fn rename_workspace_modal(
    s: &State,
    dark: bool,
    bg: Color,
    surface: Color,
    border: Color,
    fg: Color,
    muted: Color,
    hover_bg: Color,
    pressed_bg: Color,
) -> El {
    let [win_w, win_h] = rune::memo::layout_size("zoom").unwrap_or([1200.0, 800.0]);
    let dlg_w = (win_w - 32.0).clamp(0.0, 400.0);
    let dlg_x = (win_w - dlg_w) / 2.0;

    let cancel = el()
        .key("rename-ws-cancel")
        .role("button")
        .cursor(Cursor::Pointer)
        .h(30.0)
        .px(12.0)
        .center()
        .radius(6.0)
        .hover(hover_bg)
        .press(pressed_bg)
        .on_press(|s: &mut State| {
            s.rename_open = false;
            s.rename_target = None;
            s.rename_error.clear();
        })
        .child(text("Cancel").font(LABEL_SM).color(muted));

    let save = el()
        .key("rename-ws-save")
        .role("button")
        .cursor(Cursor::Pointer)
        .h(30.0)
        .px(14.0)
        .center()
        .radius(6.0)
        .fill(fg)
        .hover(fg.alpha(0.88))
        .press(fg.alpha(0.78))
        .on_press(|s: &mut State| s.apply_rename())
        .child(text("Save").font(LABEL_SM).color(bg));

    let mut body = col()
        .w_full()
        .px(18.0)
        .py(16.0)
        .gap(10.0)
        .child(text("Rename workspace").font(TITLE).color(fg))
        .child(
            text("The name shown in the sidebar. The folder and its workspace id stay unchanged.")
                .font(LABEL_SM)
                .color(muted)
                .wrap(),
        )
        .child(
            row()
                .w_full()
                .h(34.0)
                .px(10.0)
                .center_y()
                .radius(7.0)
                .fill(bg)
                .border(1.0, border)
                .clip_x()
                .child(
                    text_input(&s.rename_input, BODY)
                        .key("rename-ws-name")
                        .single_line()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .placeholder("Workspace name", muted)
                        .color(fg)
                        .on_edit(|s: &mut State| &mut s.rename_input)
                        .on_submit(|s: &mut State, _| s.apply_rename()),
                ),
        );
    if !s.rename_error.is_empty() {
        body = body.child(
            text(s.rename_error.clone())
                .font(LABEL_SM)
                .color(Color::srgb_u8(239, 68, 68))
                .wrap(),
        );
    }
    body = body.child(
        row()
            .w_full()
            .gap(8.0)
            .justify_end()
            .center_y()
            .child(cancel)
            .child(save),
    );

    let modal = col()
        .key("rename-workspace-modal")
        .w(dlg_w)
        .radius(12.0)
        .fill(surface)
        .border(1.0, border)
        .clip_soft(12.0)
        .box_shadow(Shadow {
            y: 16.0,
            blur: 40.0,
            spread: 0.0,
            color: Color::BLACK.alpha(if dark { 0.55 } else { 0.22 }),
            ..Shadow::default()
        })
        .child(body);
    let dlg_y = ((win_h * 0.28).max(0.0)).min((win_h - 200.0).max(0.0));

    el().key("rename-workspace-overlay")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .child(
            el().key("rename-workspace-backdrop")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .fill(Color::BLACK.alpha(if dark { 0.48 } else { 0.28 }))
                .on_press(|s: &mut State| {
                    s.rename_open = false;
                    s.rename_target = None;
                    s.rename_error.clear();
                }),
        )
        .child(modal.absolute(dlg_x, dlg_y))
}

/// Linked folders dialog (T3 Code's trackedFolders): extra folders the workspace's agent
/// may read, write and run in besides the workspace root. Each change is sent to the hub
/// right away; the mount picks it up on its next heartbeat.
#[allow(clippy::too_many_arguments)]
pub(crate) fn linked_folders_modal(
    s: &State,
    dark: bool,
    bg: Color,
    surface: Color,
    border: Color,
    fg: Color,
    muted: Color,
    hover_bg: Color,
    pressed_bg: Color,
) -> El {
    let [win_w, win_h] = rune::memo::layout_size("zoom").unwrap_or([1200.0, 800.0]);
    let dlg_w = (win_w - 32.0).clamp(0.0, 460.0);
    let dlg_x = (win_w - dlg_w) / 2.0;

    let done = el()
        .key("folders-ws-done")
        .role("button")
        .cursor(Cursor::Pointer)
        .h(30.0)
        .px(14.0)
        .center()
        .radius(6.0)
        .fill(fg)
        .hover(fg.alpha(0.88))
        .press(fg.alpha(0.78))
        .on_press(|s: &mut State| {
            s.folders_open = false;
            s.folders_target = None;
            s.folders_error.clear();
        })
        .child(text("Done").font(LABEL_SM).color(bg));

    let mut body = col()
        .w_full()
        .px(18.0)
        .py(16.0)
        .gap(10.0)
        .child(text("Linked folders").font(TITLE).color(fg))
        .child(
            text("Folders besides the workspace root that the agent may read, write and run in.")
                .font(LABEL_SM)
                .color(muted)
                .wrap(),
        );

    // Repositories found under the workspace root (discovered, not added by hand).
    body = body.child(
        row()
            .w_full()
            .pt(4.0)
            .center_y()
            .child(text("REPOSITORIES").font(BADGE).color(muted)),
    );
    let mut found = col().key("folders-repos-list").w_full().gap(2.0);
    if s.folder_repos_loading {
        found = found.child(
            row().w_full().h(26.0).px(8.0).center_y().child(
                text("Scanning the workspace root...")
                    .font(LABEL_SM)
                    .color(muted),
            ),
        );
    } else if s.folder_repos.is_empty() {
        found = found.child(
            row().w_full().h(26.0).px(8.0).center_y().child(
                text("No repository found in the workspace root")
                    .font(LABEL_SM)
                    .color(muted),
            ),
        );
    }
    for (i, repo) in s.folder_repos.iter().enumerate() {
        let is_git = repo.state == "git";
        let badge = if is_git { "GIT" } else { "FOLDER" };
        found = found.child(
            row()
                .key(format!("folders-repo-{i}"))
                .w_full()
                .min_h(28.0)
                .px(8.0)
                .py(3.0)
                .gap(8.0)
                .center_y()
                .child(icon(&ic::FOLDER, 14.0).color(muted))
                .child(
                    text(repo.name.clone())
                        .font(LABEL)
                        .color(fg)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(
                    row()
                        .h(16.0)
                        .px(5.0)
                        .center()
                        .radius(4.0)
                        .border(1.0, border)
                        .child(text(badge).font(BADGE).color(muted)),
                ),
        );
    }
    body = body.child(found);
    body = body.child(
        row()
            .w_full()
            .pt(4.0)
            .center_y()
            .child(text("LINKED FOLDERS").font(BADGE).color(muted)),
    );

    // Current list: one row per linked folder, with a remove button.
    let mut list = col().key("folders-ws-list").w_full().gap(2.0);
    if s.folders_draft.is_empty() {
        list = list.child(
            row()
                .w_full()
                .h(26.0)
                .px(8.0)
                .center_y()
                .child(text("No linked folders yet").font(LABEL_SM).color(muted)),
        );
    }
    for (i, path) in s.folders_draft.iter().enumerate() {
        let target = path.clone();
        list = list.child(
            row()
                .key(format!("folders-ws-item-{i}"))
                .w_full()
                .min_h(28.0)
                .px(8.0)
                .py(3.0)
                .gap(8.0)
                .center_y()
                .radius(5.0)
                .hover(hover_bg)
                .child(icon(&ic::FOLDER, 14.0).color(muted))
                .child(
                    text(path.clone())
                        .font(LABEL)
                        .color(fg)
                        .wrap()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(
                    el().key(format!("folders-ws-remove-{i}"))
                        .role("button")
                        .cursor(Cursor::Pointer)
                        .w(22.0)
                        .h(22.0)
                        .center()
                        .radius(4.0)
                        .hover(pressed_bg)
                        .press(pressed_bg)
                        .on_press(move |s: &mut State| s.remove_linked_folder(&target))
                        .child(icon(&ic::CLOSE_SMALL, 11.0).color(muted)),
                ),
        );
    }
    body = body.child(list);

    // Folder picker: the typed path lists its subdirectories (a click walks into one), the
    // Add button links the path shown in the field.
    body = body.child(
        row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(
                row()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .h(34.0)
                    .px(10.0)
                    .center_y()
                    .radius(7.0)
                    .fill(bg)
                    .border(1.0, border)
                    .clip_x()
                    .child(
                        text_input(&s.folders_input, BODY)
                            .key("folders-ws-path")
                            .single_line()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .placeholder("/Users/you/dev/other-repo", muted)
                            .color(fg)
                            .on_edit(|s: &mut State| &mut s.folders_input)
                            .on_submit(|s: &mut State, _| {
                                let p = s.folders_input.text.clone();
                                s.add_linked_folder(&p);
                            }),
                    ),
            )
            .child(
                el().key("folders-ws-add")
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .h(34.0)
                    .px(12.0)
                    .gap(6.0)
                    .center()
                    .radius(7.0)
                    .fill(bg)
                    .border(1.0, border)
                    .hover(hover_bg)
                    .press(pressed_bg)
                    .on_press(|s: &mut State| {
                        let p = s.folders_input.text.clone();
                        s.add_linked_folder(&p);
                    })
                    .child(icon(&ic::PLUS, 12.0).color(fg))
                    .child(text("Add").font(LABEL_SM).color(fg)),
            ),
    );

    if let Some(browse) = dir_browse(&s.folders_input.text) {
        let mut pick = col().key("folders-ws-browse").w_full().gap(1.0);
        let caption = if browse.filter.is_empty() {
            format!("Directories in {}", browse.dir_text)
        } else {
            format!(
                "Directories in {} matching \"{}\"",
                browse.dir_text, browse.filter
            )
        };
        pick = pick.child(
            row()
                .w_full()
                .h(22.0)
                .px(8.0)
                .center_y()
                .child(text(caption).font(BADGE).color(muted)),
        );
        if let Some(parent) = browse.parent_text.clone() {
            pick = pick.child(
                el().key("folders-ws-up")
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .w_full()
                    .h(26.0)
                    .px(8.0)
                    .gap(8.0)
                    .center_y()
                    .radius(5.0)
                    .hover(hover_bg)
                    .press(pressed_bg)
                    .on_press(move |s: &mut State| {
                        set_path_field(&mut s.folders_input, &parent);
                        s.folders_error.clear();
                    })
                    .child(icon(&ic::ARROW_LEFT, 13.0).color(muted))
                    .child(text("..").font(LABEL).color(fg)),
            );
        }
        if browse.entries.is_empty() {
            pick = pick.child(
                row()
                    .w_full()
                    .h(26.0)
                    .px(8.0)
                    .center_y()
                    .child(text("No subdirectories").font(LABEL_SM).color(muted)),
            );
        }
        for (i, name) in browse.entries.iter().enumerate() {
            let next = format!("{}{}/", browse.dir_text, name);
            pick = pick.child(
                el().key(format!("folders-ws-dir-{i}"))
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .w_full()
                    .h(26.0)
                    .px(8.0)
                    .gap(8.0)
                    .center_y()
                    .radius(5.0)
                    .hover(hover_bg)
                    .press(pressed_bg)
                    .on_press(move |s: &mut State| {
                        set_path_field(&mut s.folders_input, &next);
                        s.folders_error.clear();
                    })
                    .child(icon(&ic::FOLDER, 14.0).color(muted))
                    .child(text(name.clone()).font(LABEL).color(fg)),
            );
        }
        body = body.child(
            pick.scroll(ScrollSpec {
                stick_bottom: false,
            })
            .w_full()
            .max_h(190.0)
            .clip_soft(6.0)
            .scroll_edge_fade(14.0),
        );
    }
    if !s.folders_error.is_empty() {
        body = body.child(
            text(s.folders_error.clone())
                .font(LABEL_SM)
                .color(Color::srgb_u8(239, 68, 68))
                .wrap(),
        );
    }
    body = body.child(row().w_full().gap(8.0).justify_end().center_y().child(done));

    let modal = col()
        .key("linked-folders-modal")
        .w(dlg_w)
        .radius(12.0)
        .fill(surface)
        .border(1.0, border)
        .clip_soft(12.0)
        .box_shadow(Shadow {
            y: 16.0,
            blur: 40.0,
            spread: 0.0,
            color: Color::BLACK.alpha(if dark { 0.55 } else { 0.22 }),
            ..Shadow::default()
        })
        .child(body);
    let dlg_y = ((win_h * 0.24).max(0.0)).min((win_h - 220.0).max(0.0));

    el().key("linked-folders-overlay")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .child(
            el().key("linked-folders-backdrop")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .fill(Color::BLACK.alpha(if dark { 0.48 } else { 0.28 }))
                .on_press(|s: &mut State| {
                    s.folders_open = false;
                    s.folders_target = None;
                    s.folders_error.clear();
                }),
        )
        .child(modal.absolute(dlg_x, dlg_y))
}

/// Question asked before sessions are deleted (T3 Code's destructive confirm dialog).
pub(crate) fn delete_sessions_modal(s: &State, dark: bool, look: &Look) -> El {
    let Look {
        surface_raised,
        border,
        fg,
        muted,
        hover_bg,
        pressed_bg,
        ..
    } = *look;
    let [win_w, win_h] = rune::memo::layout_size("zoom").unwrap_or([1200.0, 800.0]);
    let dlg_w = (win_w - 32.0).clamp(0.0, 400.0);
    let dlg_x = (win_w - dlg_w) / 2.0;
    let dlg_y = ((win_h * 0.28).max(0.0)).min((win_h - 200.0).max(0.0));

    let (title, note) = match s.delete_pending.as_slice() {
        [key] => {
            let title = s.sessions.iter().find(|x| &x.key == key);
            (
                format!(
                    "Delete session \"{}\"?",
                    title.map_or("", |x| x.title.as_str())
                ),
                "This permanently clears its conversation history from Ciel.",
            )
        }
        keys => (
            format!("Delete {} sessions?", keys.len()),
            "This permanently clears their conversation history from Ciel.",
        ),
    };
    let button = |key: &str| {
        el().key(key)
            .role("button")
            .cursor(Cursor::Pointer)
            .h(30.0)
            .px(12.0)
            .center()
            .radius(6.0)
    };
    let cancel = button("delete-cancel")
        .border(1.0, border)
        .hover(hover_bg)
        .press(pressed_bg)
        .on_press(|s: &mut State| s.delete_pending.clear())
        .child(text("Cancel").font(LABEL_SM).color(fg));
    let confirm = button("delete-confirm")
        .fill(danger())
        .hover(danger().alpha(0.88))
        .press(danger().alpha(0.78))
        .on_press(|s: &mut State| s.delete_pending_sessions())
        .child(text("Confirm").font(LABEL_SM).color(Color::WHITE));

    let modal = col()
        .key("delete-sessions-modal")
        .w(dlg_w)
        .px(18.0)
        .py(16.0)
        .gap(10.0)
        .radius(12.0)
        .fill(surface_raised)
        .border(1.0, border)
        .box_shadow(Shadow {
            y: 16.0,
            blur: 40.0,
            spread: 0.0,
            color: Color::BLACK.alpha(if dark { 0.55 } else { 0.22 }),
            ..Shadow::default()
        })
        .child(text(title).font(TITLE).color(fg).wrap())
        .child(text(note).font(LABEL_SM).color(muted).wrap())
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .center_y()
                .child(cancel)
                .child(confirm),
        );
    el().key("delete-sessions-overlay")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .child(
            el().key("delete-sessions-backdrop")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .fill(Color::BLACK.alpha(if dark { 0.48 } else { 0.28 }))
                .on_press(|s: &mut State| s.delete_pending.clear()),
        )
        .child(modal.absolute(dlg_x, dlg_y))
}
