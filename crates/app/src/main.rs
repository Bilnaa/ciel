use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use hermes_desk_core::client::{run_mount_loop, HubClient};
use hermes_desk_core::config::Config;
use hermes_desk_core::executor::Executor;
use hermes_desk_core::protocol::{ChatEvent, ChatRequest, RegisterRequest, WorkspaceInfo};
use rune::{
    App, AppSpec, Color, Cx, El, Icon, ScrollSpec, Shadow, TextEdit, TextStyle, Tx, Waker,
    col, el, icon, row, rule, text, text_input,
};
use rune_kit::shell::WindowTitlebar;
use rune_kit::Markdown;
use rune_theme_opencode::icons as ic;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

// OpenCode (Rune) typography & layout constants (opencode-ui/src/widgets.rs, session-view/src/composer/mod.rs, shell/view/sidebar.rs)
const BODY: TextStyle = TextStyle::new(13.0, 440.0).lh(20.0).tracking(-0.04);
const LABEL: TextStyle = TextStyle::new(13.0, 530.0).lh(16.0).tracking(-0.04);
const LABEL_SM: TextStyle = TextStyle::new(12.0, 440.0).lh(16.0).tracking(-0.02);
const TITLE: TextStyle = TextStyle::new(16.0, 560.0).lh(22.0).tracking(-0.04);
const PROMPT: TextStyle = TextStyle::new(13.0, 440.0).lh(20.0);

const SIDEBAR_W: f32 = 240.0;
const DOCK_MAX_W: f32 = 720.0;
const COMPOSER_RADIUS: f32 = 10.0;
const TITLEBAR_H: f32 = 36.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Chat,
    Settings,
}

#[derive(Clone, Serialize, Deserialize)]
struct Message {
    id: usize,
    role: String,
    content: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct SessionRecord {
    key: String,
    title: String,
    session_id: Option<String>,
    workspace_id: Option<String>,
    messages: Vec<Message>,
}

#[derive(Default, Serialize, Deserialize)]
struct PersistedState {
    sessions: Vec<SessionRecord>,
    active_session: usize,
    dark_override: Option<bool>,
}

enum UiEvent {
    Workspaces(Result<Vec<WorkspaceInfo>, String>),
    Mounted(Result<WorkspaceInfo, String>),
    ChatDelta(String),
    ChatDone(Option<String>),
    ChatError(String),
}

struct State {
    tab: Tab,
    dark_override: Option<bool>,
    sidebar_open: bool,
    server_input: TextEdit,
    token_input: TextEdit,
    mount_input: TextEdit,
    prompt_input: TextEdit,
    workspaces: Vec<WorkspaceInfo>,
    active_workspace: Option<String>,
    mounted_id: Option<String>,
    mount_stop: Option<watch::Sender<bool>>,
    sessions: Vec<SessionRecord>,
    active_session: usize,
    prompt_queue: VecDeque<String>,
    streaming: bool,
    status: String,
    rx: Receiver<UiEvent>,
    tx: Sender<UiEvent>,
    waker: Arc<Mutex<Option<Waker>>>,
    rt: Arc<tokio::runtime::Runtime>,
}

fn state_path() -> PathBuf {
    let base = std::env::var("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
            PathBuf::from(home).join(".local/state")
        });
    base.join("hermes-desk").join("state.json")
}

fn new_session_record(workspace_id: Option<String>) -> SessionRecord {
    SessionRecord {
        key: format!("desk-{}", &uuid::Uuid::new_v4().to_string()[..8]),
        title: "New session".to_string(),
        session_id: None,
        workspace_id,
        messages: Vec::new(),
    }
}

impl State {
    fn new() -> Self {
        let cfg = Config::load().unwrap_or_default();
        let saved: PersistedState = std::fs::read_to_string(state_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let sessions = if saved.sessions.is_empty() {
            vec![new_session_record(None)]
        } else {
            saved.sessions
        };
        let active_session = saved.active_session.min(sessions.len().saturating_sub(1));
        let active_workspace = sessions[active_session].workspace_id.clone();
        let (tx, rx) = mpsc::channel();
        let rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("tokio runtime"),
        );
        Self {
            tab: Tab::Chat,
            dark_override: saved.dark_override,
            sidebar_open: true,
            server_input: TextEdit::new(&cfg.server_url),
            token_input: TextEdit::new(&cfg.token),
            mount_input: TextEdit::new("."),
            prompt_input: TextEdit::new(""),
            workspaces: Vec::new(),
            active_workspace,
            mounted_id: None,
            mount_stop: None,
            sessions,
            active_session,
            prompt_queue: VecDeque::new(),
            streaming: false,
            status: if cfg.server_url.is_empty() {
                "Configure server URL in Settings".to_string()
            } else {
                "Ready".to_string()
            },
            rx,
            tx,
            waker: Arc::new(Mutex::new(None)),
            rt,
        }
    }

    fn persist(&self) {
        let path = state_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let payload = PersistedState {
            sessions: self.sessions.clone(),
            active_session: self.active_session,
            dark_override: self.dark_override,
        };
        if let Ok(json) = serde_json::to_string_pretty(&payload) {
            let _ = std::fs::write(path, json);
        }
    }

    fn current_session(&self) -> &SessionRecord {
        &self.sessions[self.active_session]
    }

    fn current_session_mut(&mut self) -> &mut SessionRecord {
        &mut self.sessions[self.active_session]
    }

    fn client(&self) -> Option<HubClient> {
        let server = self.server_input.text.trim();
        let token = self.token_input.text.trim();
        if server.is_empty() {
            return None;
        }
        Some(HubClient::new(server, token))
    }

    fn create_session(&mut self) {
        let rec = new_session_record(self.active_workspace.clone());
        self.sessions.insert(0, rec);
        self.active_session = 0;
        self.tab = Tab::Chat;
        self.status = "Ready".to_string();
        self.persist();
    }

    fn refresh_workspaces(&mut self) {
        let Some(client) = self.client() else {
            self.status = "Missing server URL".to_string();
            return;
        };
        self.status = "Syncing...".to_string();
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.rt.spawn(async move {
            let res = client.list_workspaces().await.map_err(|e| e.to_string());
            let _ = tx.send(UiEvent::Workspaces(res));
            if let Ok(g) = waker.lock() {
                if let Some(w) = g.as_ref() {
                    w();
                }
            }
        });
    }

    fn mount_local(&mut self) {
        let Some(client) = self.client() else {
            self.status = "Configure server URL first".to_string();
            return;
        };
        let raw = self.mount_input.text.trim().to_string();
        if raw.is_empty() {
            self.status = "Enter a folder path to mount".to_string();
            return;
        }
        if let Some(prev) = self.mount_stop.take() {
            let _ = prev.send(true);
        }
        let path = PathBuf::from(&raw);
        let executor = match Executor::new(path.clone(), false, false) {
            Ok(ex) => ex,
            Err(e) => {
                self.status = format!("Mount failed: {e}");
                return;
            }
        };
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("workspace")
            .to_string();
        let host = hostname::get()
            .ok()
            .and_then(|h| h.into_string().ok())
            .unwrap_or_else(|| "local".to_string());
        let req = RegisterRequest {
            id: None,
            name,
            host,
            os: std::env::consts::OS.to_string(),
            root: executor.root().to_string_lossy().to_string(),
            read_only: false,
            no_exec: false,
        };
        let (stop_tx, stop_rx) = watch::channel(false);
        self.mount_stop = Some(stop_tx);
        self.status = "Mounting folder...".to_string();
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.rt.spawn(async move {
            match client.register(&req).await {
                Ok(ws) => {
                    let ws_id = ws.id.clone();
                    let _ = tx.send(UiEvent::Mounted(Ok(ws)));
                    if let Ok(g) = waker.lock() {
                        if let Some(w) = g.as_ref() {
                            w();
                        }
                    }
                    run_mount_loop(client, ws_id, executor, stop_rx).await;
                }
                Err(e) => {
                    let _ = tx.send(UiEvent::Mounted(Err(e.to_string())));
                    if let Ok(g) = waker.lock() {
                        if let Some(w) = g.as_ref() {
                            w();
                        }
                    }
                }
            }
        });
    }

    fn send_prompt(&mut self) {
        let prompt = self.prompt_input.text.trim().to_string();
        if prompt.is_empty() {
            return;
        }
        self.prompt_input = TextEdit::new("");
        if self.streaming {
            self.prompt_queue.push_back(prompt);
            self.status = format!("Queued ({})", self.prompt_queue.len());
            return;
        }
        self.dispatch_prompt(prompt);
    }

    fn dispatch_prompt(&mut self, prompt: String) {
        let Some(client) = self.client() else {
            self.status = "Configure server URL in Settings".to_string();
            return;
        };
        let ws = self.active_workspace.clone();
        let (session_key, session_id) = {
            let sess = self.current_session_mut();
            if sess.messages.is_empty() {
                sess.title = prompt.chars().take(34).collect();
            }
            sess.workspace_id = ws.clone();
            let next_id = sess.messages.len();
            sess.messages.push(Message {
                id: next_id,
                role: "You".to_string(),
                content: prompt.clone(),
            });
            sess.messages.push(Message {
                id: next_id + 1,
                role: "Hermes".to_string(),
                content: String::new(),
            });
            (sess.key.clone(), sess.session_id.clone())
        };
        self.streaming = true;
        self.status = "Streaming...".to_string();
        self.persist();

        let req = ChatRequest {
            message: prompt,
            workspace_id: ws,
            session_key: Some(session_key),
            session_id,
            stream: true,
        };
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.rt.spawn(async move {
            let res = client
                .chat_stream(&req, |ev| match ev {
                    ChatEvent::Delta { content } => {
                        let _ = tx.send(UiEvent::ChatDelta(content));
                        if let Ok(g) = waker.lock() {
                            if let Some(w) = g.as_ref() {
                                w();
                            }
                        }
                    }
                    ChatEvent::Error { error } => {
                        let _ = tx.send(UiEvent::ChatError(error));
                    }
                    ChatEvent::Done { .. } => {}
                })
                .await;
            match res {
                Ok(sid) => {
                    let _ = tx.send(UiEvent::ChatDone(sid));
                }
                Err(e) => {
                    let _ = tx.send(UiEvent::ChatError(e.to_string()));
                }
            }
            if let Ok(g) = waker.lock() {
                if let Some(w) = g.as_ref() {
                    w();
                }
            }
        });
    }

    fn save_settings(&mut self) {
        let mut cfg = Config::load().unwrap_or_default();
        cfg.server_url = self.server_input.text.trim().to_string();
        cfg.token = self.token_input.text.trim().to_string();
        match cfg.save() {
            Ok(_) => {
                self.status = "Settings saved".to_string();
                self.refresh_workspaces();
            }
            Err(e) => self.status = format!("Save failed: {e}"),
        }
    }

    fn poll_events(&mut self) -> bool {
        let mut changed = false;
        while let Ok(ev) = self.rx.try_recv() {
            changed = true;
            match ev {
                UiEvent::Workspaces(Ok(list)) => {
                    if self.active_workspace.is_none() {
                        self.active_workspace = list.first().map(|w| w.id.clone());
                    }
                    self.status = format!("{} workspace(s)", list.len());
                    self.workspaces = list;
                }
                UiEvent::Workspaces(Err(e)) => {
                    self.status = format!("Hub error: {e}");
                }
                UiEvent::Mounted(Ok(ws)) => {
                    self.mounted_id = Some(ws.id.clone());
                    self.active_workspace = Some(ws.id.clone());
                    self.status = format!("Mounted {}", ws.name);
                    if !self.workspaces.iter().any(|w| w.id == ws.id) {
                        self.workspaces.push(ws);
                    }
                }
                UiEvent::Mounted(Err(e)) => {
                    self.status = format!("Mount error: {e}");
                }
                UiEvent::ChatDelta(chunk) => {
                    if let Some(last) = self.current_session_mut().messages.last_mut() {
                        last.content.push_str(&chunk);
                    }
                }
                UiEvent::ChatDone(sid) => {
                    if sid.is_some() {
                        self.current_session_mut().session_id = sid;
                    }
                    self.streaming = false;
                    self.persist();
                    if let Some(next) = self.prompt_queue.pop_front() {
                        self.dispatch_prompt(next);
                    } else {
                        self.status = "Ready".to_string();
                    }
                }
                UiEvent::ChatError(err) => {
                    if let Some(last) = self.current_session_mut().messages.last_mut() {
                        if last.content.is_empty() {
                            last.content = format!("[error] {err}");
                        }
                    }
                    self.streaming = false;
                    self.status = format!("Error: {err}");
                    self.persist();
                }
            }
        }
        changed
    }
}

/// OpenCode `sidebar::action_row`: 28pt row, `px(8.0)`, `gap(8.0)`, `radius(6.0)`, icon + label.
fn action_row(
    key: &str,
    glyph: &'static Icon,
    label: &str,
    selected: bool,
    fg: Color,
    muted: Color,
    hover_bg: Color,
    pressed_bg: Color,
) -> El {
    let ink = if selected { fg } else { muted };
    let r = row()
        .key(key)
        .role("button")
        .label(label)
        .h(28.0)
        .w_full()
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .hover(if selected { Color::TRANSPARENT } else { hover_bg })
        .press(if selected { Color::TRANSPARENT } else { pressed_bg })
        .child(icon(glyph, 15.0).color(ink))
        .child(text(label).font(LABEL).color(ink));
    if selected { r.fill(pressed_bg) } else { r }
}

/// OpenCode `features/settings/src/rows.rs`: section title 12pt above its card.
fn settings_section(title: &str, fg: Color, card: El) -> El {
    col().w_full().gap(10.0).child(text(title).font(LABEL).color(fg)).child(card)
}

/// OpenCode `features/settings/src/rows.rs`: rounded-8 card with 20pt horizontal inset and 0.5pt dividers.
fn settings_card(key: &str, surface: Color, border: Color, rows: Vec<El>) -> El {
    let n = rows.len();
    rows.into_iter().enumerate().fold(
        col()
            .key(key)
            .w_full()
            .px(20.0)
            .radius(8.0)
            .fill(surface)
            .border(1.0, border),
        |l, (i, r)| l.child(r).children((i + 1 < n).then(|| rule(0.5, border))),
    )
}

/// OpenCode `features/settings/src/rows.rs`: title + description on the left, control vertically centered on the right.
fn setting_row(
    key: &str,
    title: &str,
    description: &str,
    fg: Color,
    muted: Color,
    control: El,
) -> El {
    let copy = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(3.0)
        .child(text(title).font(LABEL).color(fg))
        .child(text(description).font(LABEL_SM).color(muted));
    row()
        .key(key)
        .w_full()
        .gap(20.0)
        .py(16.0)
        .center_y()
        .child(copy)
        .child(control)
}

/// Vertically centered compact input field for Settings rows.
fn settings_input(
    key: &str,
    edit: &TextEdit,
    placeholder: &str,
    fg: Color,
    muted: Color,
    bg: Color,
    border: Color,
    on_edit: fn(&mut State) -> &mut TextEdit,
) -> El {
    row()
        .w(280.0)
        .h(32.0)
        .px(10.0)
        .center_y()
        .radius(6.0)
        .fill(bg)
        .border(1.0, border)
        .child(
            text_input(edit, BODY)
                .key(key)
                .placeholder(placeholder, muted)
                .color(fg)
                .w_full()
                .on_edit(on_edit),
        )
}

/// OpenCode `widgets::submit_button`: 28x28 rounded-md contrast button inside the composer.
fn submit_button(live: bool, dark: bool, fg: Color, bg: Color) -> El {
    let a = if live { 1.0 } else { 0.38 };
    let fill = fg.alpha(a);
    let ink = bg.alpha(if live { 1.0 } else { 0.7 });
    let shadow = Shadow {
        y: 1.0,
        blur: 2.0,
        spread: 0.0,
        color: Color::BLACK.alpha(if dark { 0.35 * a } else { 0.15 * a }),
        ..Shadow::default()
    };
    el().key("submit")
        .role("button")
        .size(28.0, 28.0)
        .radius(6.0)
        .center()
        .fill(fill)
        .box_shadow(shadow)
        .child(icon(&ic::ARROW_UP, 15.0).color(ink))
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = s.dark_override.unwrap_or_else(|| cx.system_dark());
    let k = rune_theme_opencode::kit(dark);
    let bg = k.c.bg_base;
    let bg_deep = k.c.bg_deep;
    let surface_raised = k.c.surface_raised;
    let border = k.c.border_base;
    let fg = k.c.text_base;
    let muted = k.c.text_muted;
    let hover_bg = fg.alpha(0.06);
    let pressed_bg = fg.alpha(0.10);

    // Top WindowTitlebar (directly from rune_kit::shell::WindowTitlebar + OpenCode's chrome_insets)
    let insets = cx.chrome_insets();
    let sidebar_btn = el()
        .key("toggle-sidebar")
        .role("button")
        .size(26.0, 26.0)
        .radius(6.0)
        .center()
        .hover(hover_bg)
        .press(pressed_bg)
        .on_press(|s: &mut State| s.sidebar_open = !s.sidebar_open)
        .child(icon(&ic::SIDEBAR, 16.0).color(muted));

    let new_btn = el()
        .key("titlebar-new")
        .role("button")
        .size(26.0, 26.0)
        .radius(6.0)
        .center()
        .hover(hover_bg)
        .press(pressed_bg)
        .on_press(|s: &mut State| s.create_session())
        .child(icon(&ic::PLUS, 15.0).color(muted));

    let active_ws_label = s
        .active_workspace
        .as_deref()
        .unwrap_or("No workspace");
    let title_center = row()
        .gap(8.0)
        .center_y()
        .child(text(s.current_session().title.clone()).font(LABEL).color(fg))
        .child(text(format!("· {active_ws_label}")).font(LABEL_SM).color(muted));

    let titlebar = WindowTitlebar::from_insets(insets)
        .key("titlebar")
        .height(TITLEBAR_H)
        .top_padding(if cfg!(target_os = "macos") { 4.0 } else { 0.0 })
        .leading_padding(if cfg!(target_os = "macos") { 10.0 } else { 12.0 })
        .fill(bg_deep)
        .leading(sidebar_btn)
        .leading(new_btn)
        .center(title_center)
        .trailing(text(s.status.clone()).font(LABEL_SM).color(muted))
        .build(k);

    // Sidebar (OpenCode 240pt vertical sidebar, clean inset padding, no theme button clutter)
    let mut ws_list = col().key("ws-list").gap(2.0).w_full();
    for ws in &s.workspaces {
        let id = ws.id.clone();
        let selected = s.active_workspace.as_deref() == Some(ws.id.as_str());
        let item = action_row(
            &format!("ws-{}", ws.id),
            &ic::FOLDER,
            &ws.name,
            selected,
            fg,
            muted,
            hover_bg,
            pressed_bg,
        )
        .on_press(move |s: &mut State| {
            s.active_workspace = Some(id.clone());
            s.tab = Tab::Chat;
        });
        ws_list = ws_list.child(item);
    }
    if s.workspaces.is_empty() {
        ws_list = ws_list.child(el().px(8.0).py(4.0).child(text("No workspaces").font(LABEL_SM).color(muted)));
    }

    let mut sess_list = col().key("sess-list").gap(2.0).w_full();
    for (idx, sess) in s.sessions.iter().enumerate() {
        let selected = idx == s.active_session && s.tab == Tab::Chat;
        let item = row()
            .key(format!("sess-{}", sess.key))
            .role("button")
            .h(28.0)
            .w_full()
            .px(8.0)
            .center_y()
            .radius(6.0)
            .fill(if selected { pressed_bg } else { Color::TRANSPARENT })
            .hover(if selected { Color::TRANSPARENT } else { hover_bg })
            .on_press(move |s: &mut State| {
                s.active_session = idx;
                s.tab = Tab::Chat;
            })
            .child(text(sess.title.clone()).font(LABEL).color(if selected { fg } else { muted }));
        sess_list = sess_list.child(item);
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
                        .size(22.0, 22.0)
                        .radius(5.0)
                        .center()
                        .hover(hover_bg)
                        .on_press(|s: &mut State| s.refresh_workspaces())
                        .child(icon(&ic::REFRESH, 13.0).color(muted)),
                ),
        )
        .child(ws_list)
        .child(el().px(8.0).child(text("Sessions").font(LABEL_SM).color(muted)))
        .child(
            sess_list
                .scroll(ScrollSpec { stick_bottom: false })
                .grow(1.0)
                .shrink()
                .min_h(0.0),
        )
        .child(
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
                s.tab = if s.tab == Tab::Settings { Tab::Chat } else { Tab::Settings };
            }),
        );

    // Main panel (rounded inset card over bg_deep, matching OpenCode Desktop's panel frame)
    let main_content = match s.tab {
        Tab::Chat => {
            let mut msg_list = col().key("messages").w_full().max_w(DOCK_MAX_W).gap(16.0).py(20.0);
            let sess = s.current_session();
            let last_idx = sess.messages.len().saturating_sub(1);
            for (i, m) in sess.messages.iter().enumerate() {
                let is_user = m.role == "You";
                if is_user {
                    let bubble = col()
                        .key(format!("msg-{}-{}", sess.key, m.id))
                        .w_full()
                        .px(14.0)
                        .py(10.0)
                        .radius(8.0)
                        .fill(surface_raised)
                        .border(1.0, border)
                        .child(text(m.content.clone()).font(BODY).color(fg).w_full());
                    msg_list = msg_list.child(bubble);
                } else {
                    let is_streaming = s.streaming && i == last_idx;
                    let md = Markdown::new(m.content.clone())
                        .key(format!("md-{}-{}", sess.key, m.id))
                        .streaming(is_streaming)
                        .selectable(true)
                        .build(k);
                    let block = col()
                        .key(format!("msg-{}-{}", sess.key, m.id))
                        .w_full()
                        .px(4.0)
                        .child(md);
                    msg_list = msg_list.child(block);
                }
            }
            if sess.messages.is_empty() {
                msg_list = msg_list.child(
                    col()
                        .w_full()
                        .pt(64.0)
                        .gap(6.0)
                        .items_center()
                        .child(text("Hermes Desk").font(TITLE).color(fg))
                        .child(
                            text("Select a mounted workspace and ask anything.")
                                .font(BODY)
                                .color(muted),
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

            let queue_badge = if !s.prompt_queue.is_empty() {
                format!(" · {} queued", s.prompt_queue.len())
            } else {
                String::new()
            };

            let composer_toolbar = row()
                .w_full()
                .px(10.0)
                .pb(10.0)
                .center_y()
                .justify_between()
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .px(6.0)
                        .child(icon(&ic::FOLDER, 13.0).color(muted))
                        .child(text(format!("{active_ws_label}{queue_badge}")).font(LABEL_SM).color(muted)),
                )
                .child(
                    submit_button(can_send, dark, fg, bg)
                        .on_press(|s: &mut State| s.send_prompt()),
                );

            let composer_card = col()
                .key("composer")
                .w_full()
                .max_w(DOCK_MAX_W)
                .radius(COMPOSER_RADIUS)
                .fill(surface_raised)
                .border(1.0, border)
                .child(prompt_field)
                .child(composer_toolbar);

            let timeline = col()
                .w_full()
                .items_center()
                .px(20.0)
                .child(msg_list);

            col()
                .grow(1.0)
                .h_full()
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
                        .child(composer_card),
                )
        }
        Tab::Settings => {
            let theme_seg = |key: &str, label: &str, target: Option<bool>| {
                let active = s.dark_override == target;
                el().key(key)
                    .role("button")
                    .h(26.0)
                    .px(10.0)
                    .center()
                    .radius(5.0)
                    .fill(if active { pressed_bg } else { Color::TRANSPARENT })
                    .hover(if active { Color::TRANSPARENT } else { hover_bg })
                    .on_press(move |s: &mut State| {
                        s.dark_override = target;
                        s.persist();
                    })
                    .child(text(label).font(LABEL_SM).color(if active { fg } else { muted }))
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

            let save_btn = el()
                .key("save-settings")
                .role("button")
                .h(30.0)
                .px(12.0)
                .center()
                .radius(6.0)
                .fill(fg)
                .hover(fg.alpha(0.88))
                .on_press(|s: &mut State| s.save_settings())
                .child(text("Save & Connect").font(LABEL_SM).color(bg));

            let mount_btn = el()
                .key("mount-now")
                .role("button")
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
                        "Endpoint of your remote Hermes Desk hub",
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
                            |s| &mut s.server_input,
                        ),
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
                            |s| &mut s.token_input,
                        ),
                    ),
                    setting_row(
                        "row-status",
                        "Connection",
                        &s.status,
                        fg,
                        muted,
                        save_btn,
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
                            |s| &mut s.mount_input,
                        ),
                    ),
                    setting_row(
                        "row-mount-action",
                        "Local Mount",
                        &mount_desc,
                        fg,
                        muted,
                        mount_btn,
                    ),
                ],
            );

            let appearance_card = settings_card(
                "settings-appearance",
                surface_raised,
                border,
                vec![setting_row(
                    "row-theme",
                    "Theme",
                    "Choose how Hermes Desk matches your desktop",
                    fg,
                    muted,
                    theme_control,
                )],
            );

            let page = col()
                .w_full()
                .max_w(680.0)
                .gap(24.0)
                .py(28.0)
                .child(
                    col()
                        .gap(4.0)
                        .child(text("Settings").font(TITLE).color(fg))
                        .child(
                            text("Configure your remote hub connection, local mounts and appearance.")
                                .font(LABEL_SM)
                                .color(muted),
                        ),
                )
                .child(settings_section("Connection", fg, conn_card))
                .child(settings_section("Local Workspace", fg, ws_card))
                .child(settings_section("Appearance", fg, appearance_card));

            col()
                .grow(1.0)
                .h_full()
                .items_center()
                .px(28.0)
                .child(page)
                .scroll(ScrollSpec { stick_bottom: false })
        }
    };

    let panel_frame = el()
        .key("panel-frame")
        .grow(1.0)
        .h_full()
        .radius(10.0)
        .fill(bg)
        .border(1.0, border)
        .child(main_content);

    let mut body = row().w_full().grow(1.0).min_h(0.0).pr(8.0).pb(8.0);
    if s.sidebar_open {
        body = body.child(sidebar);
    } else {
        body = body.pl(8.0);
    }
    body = body.child(panel_frame);

    col()
        .w_full()
        .h_full()
        .fill(bg_deep)
        .child(titlebar)
        .child(body)
}

fn main() {
    let mut spec = AppSpec::new("Hermes Desk", (1220.0, 760.0), State::new, view);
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
                read_only: false,
                no_exec: false,
                last_seen: 0.0,
            }];
            s.active_workspace = Some("workstation-mobile".to_string());
            s.sessions = vec![SessionRecord {
                key: "desk-demo".to_string(),
                title: "Run tests & check diff".to_string(),
                session_id: None,
                workspace_id: Some("workstation-mobile".to_string()),
                messages: vec![
                    Message {
                        id: 0,
                        role: "You".to_string(),
                        content: "Run the test suite on macOS and summarize.".to_string(),
                    },
                    Message {
                        id: 1,
                        role: "Hermes".to_string(),
                        content: "### Test Suite Passed\n\nAll unit tests passed on **macOS arm64**:\n\n```sh\n./gradlew :shared:testDebugUnitTest\n# BUILD SUCCESSFUL in 4s\n```".to_string(),
                    },
                ],
            }];
            s.active_session = 0;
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
    ];
    spec.setup = Some(|s: &mut State, waker: Waker| {
        if let Ok(mut g) = s.waker.lock() {
            *g = Some(waker);
        }
        s.refresh_workspaces();
    });
    spec.poll = Some(|s: &mut State, _, _tx: &mut Tx| s.poll_events());
    let app = App::new(spec);
    #[cfg(target_os = "macos")]
    let app = app.titlebar(rune::Titlebar::new(TITLEBAR_H).traffic_lights(14.0, 15.0));
    app.run();
}
