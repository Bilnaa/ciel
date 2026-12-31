//! Settings pages.

use crate::agents::agent_rows;
use crate::model::{SettingsPage, Tab};
use crate::state::State;
use crate::style::{Look, LABEL, LABEL_SM, PAGE_DESC, PAGE_TITLE};
use crate::widgets::{setting_row, settings_card, settings_input, settings_section};
use rune::{col, el, icon, row, text, Color, Cursor, El, Icon, ScrollSpec};
use rune_theme_opencode::icons as ic;

/// Settings.
pub(crate) fn settings_page(s: &State, look: &Look) -> El {
    let Look {
        bg,
        surface_raised,
        border,
        fg,
        muted,
        hover_bg,
        pressed_bg,
        ..
    } = *look;
    // Measured from the panel (not the window): the settings screen lives inside it.
    let panel_w = rune::memo::layout_size("panel-frame")
        .map(|v| v[0])
        .unwrap_or(1000.0);
    let compact = panel_w < 800.0;
    // OpenCode `rows_wrap()`: the rows wrap their controls under their words at 520 or less.
    let wrap_rows = panel_w < 520.0;
    let theme_seg = |key: &str, label: &str, target: Option<bool>| {
        let active = s.dark_override == target;
        el().key(key)
            .role("button")
            .cursor(Cursor::Pointer)
            .h(26.0)
            .px(10.0)
            .center()
            .radius(5.0)
            .fill(if active {
                pressed_bg
            } else {
                Color::TRANSPARENT
            })
            .hover(if active { Color::TRANSPARENT } else { hover_bg })
            .on_press(move |s: &mut State| {
                s.dark_override = target;
                s.persist();
            })
            .child(
                text(label)
                    .font(LABEL_SM)
                    .color(if active { fg } else { muted }),
            )
    };
    let theme_control = row()
        .gap(2.0)
        .px(3.0)
        .py(3.0)
        .radius(7.0)
        .fill(bg)
        .border(1.0, border)
        .child(theme_seg("theme-sys", "System", None))
        .child(theme_seg("theme-light", "Light", Some(false)))
        .child(theme_seg("theme-dark", "Dark", Some(true)));

    // T3 Code's `sidebarAutoSettleAfterDays`: inactivity (in days) after which a session
    // settles itself. Off writes 0 and turns auto-settle off.
    let auto_seg = |key: &str, label: &str, days: u32| {
        let active = s.auto_settle_days == days;
        el().key(key)
            .role("button")
            .cursor(Cursor::Pointer)
            .h(26.0)
            .px(10.0)
            .center()
            .radius(5.0)
            .fill(if active {
                pressed_bg
            } else {
                Color::TRANSPARENT
            })
            .hover(if active { Color::TRANSPARENT } else { hover_bg })
            .on_press(move |s: &mut State| {
                s.auto_settle_days = days;
                s.persist();
            })
            .child(
                text(label)
                    .font(LABEL_SM)
                    .color(if active { fg } else { muted }),
            )
    };
    let auto_settle_control = row()
        .gap(2.0)
        .px(3.0)
        .py(3.0)
        .radius(7.0)
        .fill(bg)
        .border(1.0, border)
        .child(auto_seg("auto-off", "Off", 0))
        .child(auto_seg("auto-1", "1 day", 1))
        .child(auto_seg("auto-7", "7 days", 7))
        .child(auto_seg("auto-30", "30 days", 30));

    // T3 Code's `confirmThreadDelete`.
    let confirm_seg = |key: &str, label: &str, ask: bool| {
        let active = s.confirm_delete == ask;
        el().key(key)
            .role("button")
            .cursor(Cursor::Pointer)
            .h(26.0)
            .px(10.0)
            .center()
            .radius(5.0)
            .fill(if active {
                pressed_bg
            } else {
                Color::TRANSPARENT
            })
            .hover(if active { Color::TRANSPARENT } else { hover_bg })
            .on_press(move |s: &mut State| {
                s.confirm_delete = ask;
                s.persist();
            })
            .child(
                text(label)
                    .font(LABEL_SM)
                    .color(if active { fg } else { muted }),
            )
    };
    let confirm_control = row()
        .gap(2.0)
        .px(3.0)
        .py(3.0)
        .radius(7.0)
        .fill(bg)
        .border(1.0, border)
        .child(confirm_seg("confirm-delete-off", "Off", false))
        .child(confirm_seg("confirm-delete-on", "On", true));

    let save_btn = el()
        .key("save-settings")
        .role("button")
        .cursor(Cursor::Pointer)
        .h(30.0)
        .px(12.0)
        .center()
        .radius(6.0)
        .fill(fg)
        .hover(fg.alpha(0.88))
        .on_press(|s: &mut State| s.save_settings())
        .child(text("Save & Connect").font(LABEL_SM).color(bg));

    let setup_btn = el()
        .key("settings-setup")
        .role("button")
        .cursor(Cursor::Pointer)
        .h(30.0)
        .px(12.0)
        .center()
        .radius(6.0)
        .fill(bg)
        .border(1.0, border)
        .hover(hover_bg)
        .on_press(|s: &mut State| s.open_onboarding())
        .child(text("Setup assistant").font(LABEL_SM).color(fg));

    let mount_btn = el()
        .key("mount-now")
        .role("button")
        .cursor(Cursor::Pointer)
        .h(30.0)
        .px(12.0)
        .center()
        .radius(6.0)
        .fill(bg)
        .border(1.0, border)
        .hover(hover_bg)
        .on_press(|s: &mut State| s.mount_local())
        .child(text("Mount Folder").font(LABEL_SM).color(fg));

    let conn_card = settings_card(
        "settings-conn",
        surface_raised,
        border,
        vec![
            setting_row(
                "row-hub-url",
                "Hub URL",
                "Endpoint of your remote Ciel hub",
                fg,
                muted,
                settings_input(
                    "server-url",
                    &s.server_input,
                    "https://hub.example.com:7792",
                    fg,
                    muted,
                    bg,
                    border,
                    false,
                    |s| &mut s.server_input,
                ),
                wrap_rows,
            ),
            setting_row(
                "row-token",
                "Auth Token",
                "Bearer token used to authenticate with the hub",
                fg,
                muted,
                settings_input(
                    "token",
                    &s.token_input,
                    "Bearer token",
                    fg,
                    muted,
                    bg,
                    border,
                    true,
                    |s| &mut s.token_input,
                ),
                wrap_rows,
            ),
            setting_row(
                "row-setup",
                "First-time setup",
                "Walk through the hub address and pairing code again",
                fg,
                muted,
                setup_btn,
                wrap_rows,
            ),
            setting_row(
                "row-status",
                "Connection",
                &s.status,
                fg,
                muted,
                save_btn,
                wrap_rows,
            ),
        ],
    );

    let mount_desc = match &s.mounted_id {
        Some(id) => format!("Active mount: {id}"),
        None => "Expose a local directory so Hermes can read, edit and run commands".to_string(),
    };
    let ws_card = settings_card(
        "settings-ws",
        surface_raised,
        border,
        vec![
            setting_row(
                "row-mount-path",
                "Folder Path",
                "Absolute or relative path on this machine",
                fg,
                muted,
                settings_input(
                    "mount-path",
                    &s.mount_input,
                    "~/dev/project",
                    fg,
                    muted,
                    bg,
                    border,
                    false,
                    |s| &mut s.mount_input,
                ),
                wrap_rows,
            ),
            setting_row(
                "row-mount-action",
                "Local Mount",
                &mount_desc,
                fg,
                muted,
                mount_btn,
                wrap_rows,
            ),
        ],
    );

    let agents_msg = if s.agents_loading {
        Some("Loading agents...".to_string())
    } else if !s.agents_error.is_empty() {
        Some(format!(
            "The hub did not list its agents: {}",
            s.agents_error
        ))
    } else if s.agents_supported == Some(false) {
        Some("This hub is too old to list agents. Update Ciel on the Hermes machine.".to_string())
    } else if s.agents.is_empty() {
        Some("Waiting for the hub...".to_string())
    } else {
        None
    };
    let mut agents_rows = agent_rows(s, fg, muted, bg, border);
    agents_rows.push(setting_row(
        "row-agents-refresh",
        "Agent list",
        agents_msg.as_deref().unwrap_or(
            "These are the profiles of your Hermes installation. The ones turned on appear in the composer.",
        ),
        fg,
        muted,
        el().key("agents-refresh")
            .role("button")
            .cursor(Cursor::Pointer)
            .h(30.0)
            .px(12.0)
            .center()
            .radius(6.0)
            .fill(bg)
            .border(1.0, border)
            .hover(hover_bg)
            .on_press(|s: &mut State| s.refresh_agents())
            .child(text("Refresh").font(LABEL_SM).color(fg)),
        wrap_rows,
    ));
    let agents_card = settings_card("settings-agents", surface_raised, border, agents_rows);

    let appearance_card = settings_card(
        "settings-appearance",
        surface_raised,
        border,
        vec![
            setting_row(
                "row-theme",
                "Theme",
                "Choose how Ciel matches your desktop",
                fg,
                muted,
                theme_control,
                wrap_rows,
            ),
            setting_row(
                "row-auto-settle",
                "Auto-settle",
                "Sessions left untouched this long settle themselves into the Settled shelf",
                fg,
                muted,
                auto_settle_control,
                wrap_rows,
            ),
            setting_row(
                "row-confirm-delete",
                "Delete confirmation",
                "Ask before deleting a session and its conversation history",
                fg,
                muted,
                confirm_control,
                wrap_rows,
            ),
        ],
    );

    // OpenCode `features/settings/src/shell.rs`: a rail of pages beside the open page;
    // the whole screen scrolls while the rail holds at its top. 1056 box centred with
    // 24 pt gutters (256 pt rail, 728 pt page column); under 800 pt the rail collapses
    // into a bar with Back and the current page's menu.

    let nav_item = |key: &str, glyph: &'static Icon, label: &str, target: SettingsPage| {
        let on = s.settings_page == target;
        row()
            .key(key)
            .role("tab")
            .cursor(Cursor::Pointer)
            .h(28.0)
            .px(6.0)
            .gap(8.0)
            .center_y()
            .radius(6.0)
            .fill(if on { pressed_bg } else { Color::TRANSPARENT })
            .hover(if on { Color::TRANSPARENT } else { hover_bg })
            .on_press(move |s: &mut State| s.settings_page = target)
            .child(icon(glyph, 16.0).color(if on { fg } else { muted }))
            .child(text(label).font(LABEL).color(if on { fg } else { muted }))
    };
    let back = row()
        .key("settings-back")
        .role("button")
        .cursor(Cursor::Pointer)
        .h(28.0)
        .px(6.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .self_start()
        .hover(hover_bg)
        .on_press(|s: &mut State| s.tab = Tab::Chat)
        .child(icon(&ic::ARROW_LEFT, 16.0).color(muted))
        .child(text("Back to app").font(LABEL).color(muted));

    let (section_title, page_section) = match s.settings_page {
        SettingsPage::Appearance => (
            "Appearance",
            settings_section("Appearance", fg, appearance_card),
        ),
        SettingsPage::Connection => ("Connection", settings_section("Connection", fg, conn_card)),
        SettingsPage::Agents => ("Agents", settings_section("Agents", fg, agents_card)),
        SettingsPage::Workspace => ("Workspace", settings_section("Workspace", fg, ws_card)),
    };

    // `pages/mod.rs`: header band, then the body 32 pt under it, 80 pt of room at the end.
    let page_column = col()
        .key("settings-content")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .max_w(728.0)
        .px(4.0)
        .child(
            col()
                .key("settings-tab-header")
                .w_full()
                .gap(4.0)
                .pt(if compact { 12.0 } else { 48.0 })
                .pb(24.0)
                .child(text("Settings").font(PAGE_TITLE).color(fg))
                .child(
                    text("Manage your settings and preferences.")
                        .font(PAGE_DESC)
                        .color(muted)
                        .wrap(),
                ),
        )
        .child(
            col()
                .key("settings-tab-body")
                .w_full()
                .gap(32.0)
                .pb(80.0)
                .child(page_section),
        );

    let screen =
        if compact {
            let menu = row()
                .key("settings-mobile-menu")
                .role("button")
                .cursor(Cursor::Pointer)
                .h(28.0)
                .px(11.0)
                .gap(6.0)
                .center_y()
                .radius(6.0)
                .fill(bg)
                .border(1.0, border)
                .hover(hover_bg)
                .child(text(section_title).font(LABEL).color(fg))
                .child(icon(&ic::CHEVRON_DOWN, 16.0).color(muted));
            let cycle = |s: &mut State| {
                s.settings_page = match s.settings_page {
                    SettingsPage::Appearance => SettingsPage::Connection,
                    SettingsPage::Connection => SettingsPage::Agents,
                    SettingsPage::Agents => SettingsPage::Workspace,
                    SettingsPage::Workspace => SettingsPage::Appearance,
                };
            };
            col()
                .key("settings-page")
                .w_full()
                .h_full()
                .child(
                    row()
                        .key("settings-mobile-nav")
                        .w_full()
                        .px(8.0)
                        .py(8.0)
                        .center_y()
                        .justify_between()
                        .child(back.clone())
                        .child(menu.on_press(cycle)),
                )
                .child(
                    col()
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .px(12.0)
                        .child(page_column)
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        }),
                )
        } else {
            // `settings.css`: rail 240..256 interpolating over 800..1008, page column 28 pt
            // past the rail and -4 into the end gutter so cards span Home's 720 column.
            let t = ((panel_w - 800.0) / (1008.0 - 800.0)).clamp(0.0, 1.0);
            let rail_w = 240.0 + 16.0 * t;
            let rail =
                col()
                    .key("settings-sidebar")
                    .w(rail_w)
                    .pt(50.0)
                    .pb(48.0)
                    .pr(12.0)
                    .sticky_top(0.0)
                    .child(
                        col()
                            .key("settings-nav")
                            .w_full()
                            .gap(16.0)
                            .child(back)
                            .child(col().key("settings-nav-group-0").w_full().gap(4.0).child(
                                nav_item(
                                    "settings-nav-appearance",
                                    &ic::APPEARANCE,
                                    "Appearance",
                                    SettingsPage::Appearance,
                                ),
                            ))
                            .child(
                                col()
                                    .key("settings-nav-group-1")
                                    .w_full()
                                    .gap(4.0)
                                    .child(nav_item(
                                        "settings-nav-connection",
                                        &ic::SERVER,
                                        "Connection",
                                        SettingsPage::Connection,
                                    ))
                                    .child(nav_item(
                                        "settings-nav-agents",
                                        &ic::CONSOLE,
                                        "Agents",
                                        SettingsPage::Agents,
                                    ))
                                    .child(nav_item(
                                        "settings-nav-workspace",
                                        &ic::FOLDER,
                                        "Workspace",
                                        SettingsPage::Workspace,
                                    )),
                            ),
                    );
            row()
                .key("settings-page")
                .w_full()
                .px(24.0)
                .justify_center()
                .items_start()
                .child(
                    row()
                        .w_full()
                        .max_w(1008.0)
                        .items_start()
                        .child(rail)
                        .child(page_column.ml(12.0 + 16.0 * t).mr(-4.0 * t)),
                )
        };

    col()
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .child(screen)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
}
