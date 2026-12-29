use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use hermes_desk_core::client::{run_mount_loop, HubClient};
use hermes_desk_core::config::Config;
use hermes_desk_core::executor::Executor;
use hermes_desk_core::protocol::{CallRequest, ChatEvent, ChatRequest, RegisterRequest, WorkspaceInfo};
use rune::tok::type_;
use rune::{App, AppSpec, Color, Cx, El, ScrollSpec, TextEdit, Tx, Waker, col, el, row, text, text_input};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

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
    DiffLoaded(Result<String, String>),
    ChatDelta(String),
    ChatDone(Option<String>),
    ChatError(String),
}

struct State {
    tab: Tab,
    dark_override: Option<bool>,
    show_diff: bool,
    show_palette: bool,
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
    diff_text: String,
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
            show_diff: false,
            show_palette: false,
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
            diff_text: String::new(),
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
        self.show_palette = false;
        self.status = "New session".to_string();
        self.persist();
    }

    fn refresh_workspaces(&mut self) {
        let Some(client) = self.client() else {
            self.status = "Missing server URL".to_string();
            return;
        };
        self.status = "Syncing workspaces...".to_string();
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

    fn refresh_diff(&mut self) {
        let Some(client) = self.client() else {
            return;
        };
        let Some(wid) = self.active_workspace.clone() else {
            self.diff_text = "No active workspace selected.".to_string();
            return;
        };
        self.status = "Loading git diff...".to_string();
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.rt.spawn(async move {
            let res = client
                .call_workspace(
                    &wid,
                    &CallRequest {
                        op: "git_diff".to_string(),
                        args: serde_json::json!({}),
                        timeout: 30,
                    },
                )
                .await
                .map(|v| {
                    let diff = v.get("diff").and_then(|d| d.as_str()).unwrap_or("").to_string();
                    if diff.trim().is_empty() {
                        "Working tree clean (no uncommitted diff).".to_string()
                    } else {
                        diff
                    }
                })
                .map_err(|e| e.to_string());
            let _ = tx.send(UiEvent::DiffLoaded(res));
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
            self.status = format!("Queued ({} waiting)", self.prompt_queue.len());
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
                Ok(sid) => { let _ = tx.send(UiEvent::ChatDone(sid)); }
                Err(e) => { let _ = tx.send(UiEvent::ChatError(e.to_string())); }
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
                    self.status = format!("{} workspace(s) online", list.len());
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
                UiEvent::DiffLoaded(Ok(diff)) => {
                    self.diff_text = diff;
                    self.status = "Diff updated".to_string();
                }
                UiEvent::DiffLoaded(Err(e)) => {
                    self.diff_text = format!("Diff error: {e}");
                    self.status = "Diff failed".to_string();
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
                        if self.show_diff {
                            self.refresh_diff();
                        }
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

fn render_message_body(content: &str, text_color: Color, muted: Color, code_bg: Color, border: Color) -> El {
    let mut container = col().w_full().gap(6.0);
    let mut in_code = false;
    let mut buf = String::new();

    let flush_text = |container: El, text_buf: &mut String| -> El {
        if text_buf.trim().is_empty() {
            text_buf.clear();
            return container;
        }
        let out = container.child(text(text_buf.trim_end().to_string()).font(type_::BODY).color(text_color).w_full());
        text_buf.clear();
        out
    };

    let flush_code = |container: El, code_buf: &mut String| -> El {
        let block = col()
            .w_full()
            .padding(10.0)
            .radius(6.0)
            .fill(code_bg)
            .border(1.0, border)
            .child(text(code_buf.trim_end().to_string()).font(type_::LABEL).color(muted).w_full());
        code_buf.clear();
        container.child(block)
    };

    for line in content.lines() {
        if line.trim_start().starts_with("```") {
            if in_code {
                container = flush_code(container, &mut buf);
                in_code = false;
            } else {
                container = flush_text(container, &mut buf);
                in_code = true;
            }
        } else {
            buf.push_str(line);
            buf.push('\n');
        }
    }
    if !buf.is_empty() {
        container = if in_code {
            flush_code(container, &mut buf)
        } else {
            flush_text(container, &mut buf)
        };
    }
    container
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = s.dark_override.unwrap_or_else(|| cx.system_dark());
    let k = rune_theme_opencode::kit(dark);
    let brand = rune_theme_opencode::brand(dark);
    let bg = k.c.bg_base;
    let sidebar_bg = k.c.bg_deep;
    let card_bg = k.c.surface_raised;
    let border = k.c.border_base;
    let fg = k.c.text_base;
    let muted = k.c.text_muted;
    let green = rune_theme_opencode::scale("apple", dark, 9);
    let red = rune_theme_opencode::scale("ember", dark, 9);

    // Sidebar: Workspaces
    let mut ws_list = col().key("ws-list").gap(4.0).w_full();
    for ws in &s.workspaces {
        let id = ws.id.clone();
        let selected = s.active_workspace.as_deref() == Some(ws.id.as_str());
        let item = col()
            .key(format!("ws-{}", ws.id))
            .w_full()
            .px(10.0)
            .py(7.0)
            .radius(6.0)
            .fill(if selected { brand.alpha(0.16) } else { bg.alpha(0.0) })
            .border(1.0, if selected { brand.alpha(0.45) } else { border.alpha(0.0) })
            .on_press(move |s: &mut State| {
                s.active_workspace = Some(id.clone());
                s.tab = Tab::Chat;
                if s.show_diff {
                    s.refresh_diff();
                }
            })
            .child(text(ws.name.clone()).font(type_::LABEL).color(fg))
            .child(text(format!("{} · {}", ws.host, ws.os)).font(type_::LABEL).color(muted));
        ws_list = ws_list.child(item);
    }
    if s.workspaces.is_empty() {
        ws_list = ws_list.child(text("No workspaces online").font(type_::LABEL).color(muted));
    }

    // Sidebar: Sessions
    let mut sess_list = col().key("sess-list").gap(3.0).w_full();
    for (idx, sess) in s.sessions.iter().enumerate() {
        let selected = idx == s.active_session && s.tab == Tab::Chat;
        let item = el()
            .key(format!("sess-{}", sess.key))
            .w_full()
            .px(10.0)
            .py(6.0)
            .radius(6.0)
            .fill(if selected { card_bg } else { bg.alpha(0.0) })
            .on_press(move |s: &mut State| {
                s.active_session = idx;
                s.tab = Tab::Chat;
            })
            .child(text(sess.title.clone()).font(type_::LABEL).color(if selected { fg } else { muted }));
        sess_list = sess_list.child(item);
    }

    let sidebar = col()
        .key("sidebar")
        .w(250.0)
        .h_full()
        .padding(14.0)
        .gap(12.0)
        .fill(sidebar_bg)
        .border(1.0, border)
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .child(text("Hermes Desk").font(type_::TITLE).color(fg))
                .child(
                    el().key("btn-new-sess")
                        .px(8.0)
                        .py(4.0)
                        .radius(5.0)
                        .fill(brand.alpha(0.18))
                        .on_press(|s: &mut State| s.create_session())
                        .child(text("+ New").font(type_::LABEL).color(brand)),
                ),
        )
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .child(text("WORKSPACES").font(type_::LABEL).color(muted))
                .child(
                    text("Sync")
                        .key("refresh-ws")
                        .font(type_::LABEL)
                        .color(brand)
                        .on_press(|s: &mut State| s.refresh_workspaces()),
                ),
        )
        .child(ws_list)
        .child(text("SESSIONS").font(type_::LABEL).color(muted))
        .child(sess_list.scroll(ScrollSpec { stick_bottom: false }).grow(1.0).shrink().min_h(0.0))
        .child(
            row()
                .w_full()
                .gap(6.0)
                .child(
                    el().key("nav-settings")
                        .grow(1.0)
                        .h(32.0)
                        .center()
                        .radius(6.0)
                        .fill(if s.tab == Tab::Settings { brand.alpha(0.2) } else { card_bg })
                        .border(1.0, border)
                        .on_press(|s: &mut State| {
                            s.tab = if s.tab == Tab::Settings { Tab::Chat } else { Tab::Settings };
                        })
                        .child(text("Settings").font(type_::LABEL).color(fg)),
                )
                .child(
                    el().key("toggle-theme")
                        .px(10.0)
                        .h(32.0)
                        .center()
                        .radius(6.0)
                        .fill(card_bg)
                        .border(1.0, border)
                        .on_press(move |s: &mut State| {
                            s.dark_override = Some(!dark);
                            s.persist();
                        })
                        .child(text(if dark { "Light" } else { "Dark" }).font(type_::LABEL).color(muted)),
                ),
        );

    let main_pane = match s.tab {
        Tab::Chat => {
            let active_label = s.active_workspace.as_deref().unwrap_or("No workspace selected");
            let header = row()
                .w_full()
                .justify_between()
                .center_y()
                .pb(10.0)
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(text(active_label).font(type_::LABEL).color(fg))
                        .child(text(format!("· {}", s.status)).font(type_::LABEL).color(muted)),
                )
                .child(
                    row()
                        .gap(6.0)
                        .child(
                            el().key("toggle-diff")
                                .px(10.0)
                                .py(5.0)
                                .radius(5.0)
                                .fill(if s.show_diff { brand.alpha(0.2) } else { card_bg })
                                .border(1.0, border)
                                .on_press(|s: &mut State| {
                                    s.show_diff = !s.show_diff;
                                    if s.show_diff {
                                        s.refresh_diff();
                                    }
                                })
                                .child(text("Diff").font(type_::LABEL).color(if s.show_diff { brand } else { fg })),
                        )
                        .child(
                            el().key("open-palette")
                                .px(10.0)
                                .py(5.0)
                                .radius(5.0)
                                .fill(card_bg)
                                .border(1.0, border)
                                .on_press(|s: &mut State| s.show_palette = !s.show_palette)
                                .child(text("Cmd+K").font(type_::LABEL).color(muted)),
                        ),
                );

            let mut msg_list = col().key("messages").w_full().gap(10.0);
            let sess = s.current_session();
            for m in &sess.messages {
                let is_user = m.role == "You";
                let bubble = col()
                    .key(format!("msg-{}-{}", sess.key, m.id))
                    .w_full()
                    .padding(12.0)
                    .gap(6.0)
                    .radius(8.0)
                    .fill(if is_user { brand.alpha(0.10) } else { card_bg })
                    .border(1.0, if is_user { brand.alpha(0.30) } else { border })
                    .child(text(m.role.clone()).font(type_::LABEL).color(if is_user { brand } else { muted }))
                    .child(render_message_body(&m.content, fg, muted, sidebar_bg, border));
                msg_list = msg_list.child(bubble);
            }
            if sess.messages.is_empty() {
                msg_list = msg_list.child(
                    col()
                        .w_full()
                        .padding(24.0)
                        .gap(6.0)
                        .radius(8.0)
                        .fill(card_bg)
                        .border(1.0, border)
                        .child(text("Ready to work remotely").font(type_::TITLE).color(fg))
                        .child(
                            text("Select a mounted workspace in the sidebar and send a prompt.")
                                .font(type_::BODY)
                                .color(muted),
                        ),
                );
            }

            let input = text_input(&s.prompt_input, type_::BODY)
                .key("prompt")
                .label("Message")
                .placeholder("Ask Hermes...", muted)
                .color(fg)
                .grow(1.0)
                .h(44.0)
                .padding(10.0)
                .radius(8.0)
                .fill(card_bg)
                .border(1.0, border)
                .on_edit(|s: &mut State| &mut s.prompt_input)
                .on_submit(|s: &mut State, _| s.send_prompt());
            let send_label = if s.streaming {
                if s.prompt_queue.is_empty() {
                    "Queue".to_string()
                } else {
                    format!("Queue ({})", s.prompt_queue.len())
                }
            } else {
                "Send".to_string()
            };
            let send_btn = el()
                .key("send")
                .h(44.0)
                .px(18.0)
                .center()
                .radius(8.0)
                .fill(brand)
                .on_press(|s: &mut State| s.send_prompt())
                .child(text(send_label).font(type_::LABEL).color(bg));

            let chat_col = col()
                .grow(1.0)
                .h_full()
                .padding(16.0)
                .gap(10.0)
                .child(header)
                .child(
                    msg_list
                        .scroll(ScrollSpec::stick_bottom())
                        .grow(1.0)
                        .shrink()
                        .min_h(0.0),
                )
                .child(row().w_full().gap(8.0).child(input).child(send_btn));

            if s.show_diff {
                let mut diff_lines = col().key("diff-lines").w_full().gap(2.0);
                for (i, line) in s.diff_text.lines().take(200).enumerate() {
                    let line_color = if line.starts_with('+') && !line.starts_with("+++") {
                        green
                    } else if line.starts_with('-') && !line.starts_with("---") {
                        red
                    } else if line.starts_with("@@") {
                        brand
                    } else {
                        muted
                    };
                    diff_lines = diff_lines.child(
                        text(line.to_string())
                            .key(format!("dl-{i}"))
                            .font(type_::LABEL)
                            .color(line_color),
                    );
                }
                let diff_pane = col()
                    .key("diff-pane")
                    .w(360.0)
                    .h_full()
                    .padding(14.0)
                    .gap(10.0)
                    .fill(sidebar_bg)
                    .border(1.0, border)
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .center_y()
                            .child(text("CHANGES (GIT DIFF)").font(type_::LABEL).color(fg))
                            .child(
                                text("Refresh")
                                    .key("refresh-diff")
                                    .font(type_::LABEL)
                                    .color(brand)
                                    .on_press(|s: &mut State| s.refresh_diff()),
                            ),
                    )
                    .child(
                        diff_lines
                            .scroll(ScrollSpec { stick_bottom: false })
                            .grow(1.0)
                            .shrink()
                            .min_h(0.0),
                    );
                row().grow(1.0).h_full().child(chat_col).child(diff_pane)
            } else {
                chat_col
            }
        }
        Tab::Settings => col()
            .grow(1.0)
            .h_full()
            .padding(24.0)
            .gap(14.0)
            .child(text("Connection & Local Mount").font(type_::TITLE).color(fg))
            .child(text("Hub URL").font(type_::LABEL).color(muted))
            .child(
                text_input(&s.server_input, type_::BODY)
                    .key("server-url")
                    .label("Hub URL")
                    .placeholder("https://hub.example.com:7792", muted)
                    .color(fg)
                    .w_full()
                    .h(40.0)
                    .padding(10.0)
                    .radius(6.0)
                    .fill(card_bg)
                    .border(1.0, border)
                    .on_edit(|s: &mut State| &mut s.server_input),
            )
            .child(text("Auth Token").font(type_::LABEL).color(muted))
            .child(
                text_input(&s.token_input, type_::BODY)
                    .key("token")
                    .label("Auth Token")
                    .placeholder("Bearer token", muted)
                    .color(fg)
                    .w_full()
                    .h(40.0)
                    .padding(10.0)
                    .radius(6.0)
                    .fill(card_bg)
                    .border(1.0, border)
                    .on_edit(|s: &mut State| &mut s.token_input),
            )
            .child(text("Local Folder to Mount").font(type_::LABEL).color(muted))
            .child(
                text_input(&s.mount_input, type_::BODY)
                    .key("mount-path")
                    .label("Local Folder")
                    .placeholder("./project", muted)
                    .color(fg)
                    .w_full()
                    .h(40.0)
                    .padding(10.0)
                    .radius(6.0)
                    .fill(card_bg)
                    .border(1.0, border)
                    .on_edit(|s: &mut State| &mut s.mount_input),
            )
            .child(
                row()
                    .gap(10.0)
                    .child(
                        el().key("save-settings")
                            .h(38.0)
                            .px(16.0)
                            .center()
                            .radius(6.0)
                            .fill(brand)
                            .on_press(|s: &mut State| s.save_settings())
                            .child(text("Save & Connect").font(type_::LABEL).color(bg)),
                    )
                    .child(
                        el().key("mount-now")
                            .h(38.0)
                            .px(16.0)
                            .center()
                            .radius(6.0)
                            .fill(card_bg)
                            .border(1.0, border)
                            .on_press(|s: &mut State| s.mount_local())
                            .child(text("Mount Local Folder").font(type_::LABEL).color(fg)),
                    ),
            )
            .child(text(s.status.clone()).font(type_::LABEL).color(muted)),
    };

    row().w_full().h_full().fill(bg).child(sidebar).child(main_pane)
}

fn main() {
    let mut spec = AppSpec::new("Hermes Desk", (1220.0, 760.0), State::new, view);
    spec.scenes = &[
        ("default", |_| {}),
        ("chat", |s: &mut State| {
            s.dark_override = Some(true);
            s.show_diff = true;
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
                        content: "Run the test suite and inspect the diff.".to_string(),
                    },
                    Message {
                        id: 1,
                        role: "Hermes".to_string(),
                        content: "All tests passed on macOS arm64.\n```\n./gradlew :shared:testDebugUnitTest -> BUILD SUCCESSFUL\n```".to_string(),
                    },
                ],
            }];
            s.active_session = 0;
            s.diff_text = "diff --git a/App.kt b/App.kt\n@@ -12,4 +12,5 @@\n-val debug = true\n+val debug = false\n+val version = \"1.2.0\"\n".to_string();
            s.status = "1 workspace online".to_string();
        }),
        ("settings", |s: &mut State| {
            s.dark_override = Some(true);
            s.tab = Tab::Settings;
        }),
    ];
    spec.setup = Some(|s: &mut State, waker: Waker| {
        if let Ok(mut g) = s.waker.lock() {
            *g = Some(waker);
        }
        s.refresh_workspaces();
    });
    spec.poll = Some(|s: &mut State, _, _tx: &mut Tx| s.poll_events());
    App::new(spec).run();
}
