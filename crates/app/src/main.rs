mod activity;
mod agents;
mod approvals;
mod chat;
mod dialogs;
mod menus;
mod model;
mod narrow;
mod onboarding;
mod opencode_style;
mod rounds;
mod sessions;
mod settings;
mod side_panel;
mod sidebar;
mod state;
mod style;
mod terminal;
mod titlebar;
mod view;
mod widgets;
mod workspaces;

use crate::agents::{demo_agents, AGENT_PICKER, MODE_PICKER};
use crate::model::{
    new_session_record, now_ts, Approval, Message, Round, SessionRecord, SettingsPage, SidePanel,
    Tab,
};
use crate::onboarding::Onboarding;
use crate::sessions::UndoNotice;
use crate::state::State;
#[cfg(target_os = "macos")]
use crate::style::TITLEBAR_H;
use crate::terminal::{TERM_COLS, TERM_ROWS};
use crate::view::view;
use ciel_core::client::HubClient;
use ciel_core::config::Config;
use ciel_core::protocol::{ChatMode, WorkspaceInfo};
use rune::{App, AppSpec, KeyEvent, TextEdit, Tx, Waker};

fn main() {
    let mut spec = AppSpec::new("Ciel", (1220.0, 760.0), State::new, view);
    // The setup assistant's tallest screen (step 2 with the iCloud notice and an error) is
    // 436 px high with its margins: keep the window at least that tall so it never clips.
    spec.min_size = Some((420.0, 460.0));
    spec.scenes = &[
        ("default", |_| {}),
        ("chat", |s: &mut State| {
            s.dark_override = Some(true);
            s.workspaces = vec![WorkspaceInfo {
                id: "workstation-mobile".to_string(),
                name: "mobile".to_string(),
                host: "workstation".to_string(),
                os: "macos".to_string(),
                root: "./mobile".to_string(),
                folders: Vec::new(),
                read_only: false,
                no_exec: false,
                last_seen: 0.0,
            }];
            s.active_workspace = Some("workstation-mobile".to_string());
            s.sessions = vec![SessionRecord {
round: None,
                key: "desk-demo".to_string(),
                title: "Run tests & check diff".to_string(),
                session_id: None,
                workspace_id: Some("workstation-mobile".to_string()),
                updated_at: now_ts(),
                settled_at: None,
                snoozed_until: None,
                auto_settle_disabled: false,
                agent: None,
                mode: ChatMode::default(),
                messages: vec![
                    Message {
                        id: 0,
                        role: "You".to_string(),
                        content: "Run the test suite on macOS and summarize.".to_string(),
                        media: Vec::new(),
                        tools: Vec::new(),
                        reasoning: String::new(),
                        duration_s: 0.0,
                        output_tokens: 0,
                        input_tokens: 0,
                        mode: ChatMode::default(),
                        complete: false,
                    },
                    Message {
                        id: 1,
                        role: "Hermes".to_string(),
                        content: "### Test Suite Passed\n\nAll unit tests passed on **macOS arm64**:\n\n```sh\n./gradlew :shared:testDebugUnitTest\n# BUILD SUCCESSFUL in 4s\n```".to_string(),
                        media: Vec::new(),
                        tools: Vec::new(),
                        reasoning: String::new(),
                        duration_s: 2.4,
                        output_tokens: 118,
                        input_tokens: 4200,
                        mode: ChatMode::default(),
                        complete: false,
                    },
                ],
            }];
            s.active_session = 0;
            s.status = "1 workspace".to_string();
        }),
        ("panel", |s: &mut State| {
            s.dark_override = Some(true);
            s.workspaces = vec![WorkspaceInfo {
                id: "mac-3.home-mobile".to_string(),
                name: "mac-3.home-mobile".to_string(),
                host: "Mac".to_string(),
                os: "macos".to_string(),
                root: "/Users/you/mobile".to_string(),
                folders: Vec::new(),
                read_only: false,
                no_exec: false,
                last_seen: 0.0,
            }];
            s.active_workspace = Some("mac-3.home-mobile".to_string());
            s.sessions = vec![new_session_record(Some("mac-3.home-mobile".to_string()))];
            s.active_session = 0;
            s.side_panel = Some(SidePanel::Launcher);
            s.status = "1 workspace".to_string();
        }),
        ("termsh", |s: &mut State| {
            s.dark_override = Some(true);
            s.term_cwd = Some("/tmp".to_string());
            s.side_panel = Some(SidePanel::Terminal);
            s.ensure_term_session();
            s.status = "1 workspace".to_string();
        }),
        ("term", |s: &mut State| {
            s.dark_override = Some(true);
            s.side_panel = Some(SidePanel::Terminal);
            let mut core = ciel_terminal::VtCore::new(
                TERM_COLS,
                TERM_ROWS,
                10_000,
                ciel_terminal::TerminalTheme::opencode_dark(),
            )
            .expect("vt core");
            core.feed(
                b"\x1b[38;5;213mdev\x1b[0m \x1b[38;5;204m\xe3\x83\x84\x1b[0m  \x1b[38;5;81m~/dev/project\x1b[0m \x1b[38;5;246m\xe6\x9e\x9d :main\x1b[0m\r\n\x1b[38;5;204m\xe2\x9d\xaf\x1b[0m \x1b[38;5;114msh\x1b[0m\r\nsh-3.2$ ",
            );
            s.term_screen = Some(core.snapshot());
            s.status = "1 workspace".to_string();
        }),
        ("newws", |s: &mut State| {
            s.dark_override = Some(true);
            s.new_ws_open = true;
            s.new_ws_input = TextEdit::new("~/");
            s.new_ws_error.clear();
            s.status = "1 workspace".to_string();
        }),
        ("settings", |s: &mut State| {
            s.dark_override = Some(true);
            s.tab = Tab::Settings;
            s.server_input = TextEdit::new("https://hub.example.com:7792");
            s.token_input = TextEdit::new("hd_live_••••••••••••••••");
            s.mount_input = TextEdit::new("~/dev/project");
            s.status = "Connected · 1 workspace(s)".to_string();
        }),
        ("agents", |s: &mut State| {
            demo_agents(s);
            s.tab = Tab::Settings;
            s.settings_page = SettingsPage::Agents;
        }),
        ("agent-menu", |s: &mut State| {
            demo_agents(s);
            s.dropdown_anchor = Some(AGENT_PICKER);
        }),
        ("mode-menu", |s: &mut State| {
            demo_agents(s);
            s.dropdown_anchor = Some(MODE_PICKER);
        }),
        ("approval", |s: &mut State| {
            demo_agents(s);
            let session = s.current_session().key.clone();
            let approval = |id: &str, command: &str| Approval {
                id: id.to_string(),
                command: command.to_string(),
                description: "Deletes files recursively".to_string(),
                choices: ["once", "session", "always", "deny"]
                    .map(String::from)
                    .to_vec(),
                sending: false,
                error: None,
            };
            s.rounds = vec![Round {
                id: 1,
                session,
                client: HubClient::new("http://127.0.0.1:9", ""),
                abort: None,
                started: Some(std::time::Instant::now()),
                saved: std::time::Instant::now(),
                status: String::new(),
                approvals: vec![
                    approval("a", "rm -rf target/debug && cargo build --release"),
                    approval("b", "rm -rf dist"),
                ],
            }];
        }),
        ("onboarding-agents", |s: &mut State| {
            demo_agents(s);
            let mut ob = Onboarding::new(&Config::default());
            ob.step = 3;
            s.onboarding = Some(ob);
        }),
        ("settle", |s: &mut State| {
            s.dark_override = Some(true);
            s.workspaces = vec![WorkspaceInfo {
                id: "workstation-mobile".to_string(),
                name: "mobile".to_string(),
                host: "workstation".to_string(),
                os: "macos".to_string(),
                root: "./mobile".to_string(),
                folders: Vec::new(),
                read_only: false,
                no_exec: false,
                last_seen: 0.0,
            }];
            let now = now_ts();
            let mk = |key: &str, title: &str, updated_at: i64| SessionRecord {
                round: None,
                key: key.to_string(),
                title: title.to_string(),
                session_id: None,
                workspace_id: Some("workstation-mobile".to_string()),
                messages: Vec::new(),
                updated_at,
                settled_at: None,
                snoozed_until: None,
                auto_settle_disabled: false,
                agent: None,
                mode: ChatMode::default(),
            };
            let mut snoozed = mk("demo-snoozed", "Review PR #42 diff", now - 3_600);
            snoozed.snoozed_until = Some(now + 2 * 3_600);
            let mut settled = mk("demo-settled", "Fix the tailwind build", now - 3 * 86_400);
            settled.settled_at = Some(now - 3 * 86_400);
            s.sessions = vec![
                mk("demo-active", "Run tests & check diff", now - 600),
                mk("demo-other", "Port the settle workflow", now - 1_800),
                snoozed,
                settled,
            ];
            s.active_session = 0;
            s.active_workspace = Some("workstation-mobile".to_string());
            s.settled_open = true;
            s.snoozed_open = true;
            s.hovered_session = Some(0);
            s.undo_notice = Some(UndoNotice {
                label: "Settled".to_string(),
                prev: Vec::new(),
                at: std::time::Instant::now(),
            });
            s.status = "1 workspace".to_string();
        }),
        ("picker", |s: &mut State| {
            s.dark_override = Some(true);
            s.workspaces = vec![
                WorkspaceInfo {
                    id: "mac-project".to_string(),
                    name: "project".to_string(),
                    host: "MacBook Pro".to_string(),
                    os: "macos".to_string(),
                    root: "/Users/you/dev/project".to_string(),
                    folders: Vec::new(),
                    read_only: false,
                    no_exec: false,
                    last_seen: 0.0,
                },
                WorkspaceInfo {
                    id: "wsl-project".to_string(),
                    name: "project".to_string(),
                    host: "WSL".to_string(),
                    os: "linux".to_string(),
                    root: "/home/someone/dev/project".to_string(),
                    folders: Vec::new(),
                    read_only: false,
                    no_exec: false,
                    last_seen: 0.0,
                },
                WorkspaceInfo {
                    id: "mac-ciel".to_string(),
                    name: "ciel".to_string(),
                    host: "MacBook Pro".to_string(),
                    os: "macos".to_string(),
                    root: "/Users/you/dev/ciel".to_string(),
                    folders: Vec::new(),
                    read_only: false,
                    no_exec: false,
                    last_seen: 0.0,
                },
            ];
            s.active_workspace = Some("mac-project".to_string());
            s.sessions = vec![new_session_record(Some("mac-project".to_string()))];
            s.active_session = 0;
            s.picker_open = true;
            s.status = "3 workspaces".to_string();
        }),
    ];
    spec.setup = Some(|s: &mut State, waker: Waker| {
        if let Ok(mut g) = s.waker.lock() {
            *g = Some(waker);
        }
        s.refresh_workspaces();
    });
    spec.on_key = Some(|s: &mut State, ev: &KeyEvent, _tx: &mut Tx| s.handle_key(ev));
    spec.poll = Some(|s: &mut State, now: f64, tx: &mut Tx| {
        let mut again = s.poll_events();
        if s.viewing_media.is_some() && s.image_zoom.gliding() {
            again |= s.image_zoom.poll(now, tx);
        }
        again
    });
    let app = App::new(spec);
    #[cfg(target_os = "macos")]
    let app = app.titlebar(rune::Titlebar::new(TITLEBAR_H).traffic_lights(14.0, 15.0));
    app.run();
}
