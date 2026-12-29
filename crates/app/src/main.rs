use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use hermes_desk_core::client::{run_mount_loop, HubClient};
use hermes_desk_core::config::Config;
use hermes_desk_core::executor::Executor;
use hermes_desk_core::protocol::{ChatEvent, ChatRequest, RegisterRequest, WorkspaceInfo};
use rune::tok::{self, radius, type_};
use rune::{App, AppSpec, Cx, El, ScrollSpec, TextEdit, Tx, Waker, col, el, row, text, text_input};
use tokio::sync::watch;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Chat,
    Settings,
}

#[derive(Clone)]
struct Message {
    id: usize,
    role: &'static str,
    content: String,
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
    server_input: TextEdit,
    token_input: TextEdit,
    mount_input: TextEdit,
    prompt_input: TextEdit,
    workspaces: Vec<WorkspaceInfo>,
    active_workspace: Option<String>,
    mounted_id: Option<String>,
    mount_stop: Option<watch::Sender<bool>>,
    messages: Vec<Message>,
    session_key: String,
    session_id: Option<String>,
    streaming: bool,
    status: String,
    rx: Receiver<UiEvent>,
    tx: Sender<UiEvent>,
    waker: Arc<Mutex<Option<Waker>>>,
    rt: Arc<tokio::runtime::Runtime>,
}

impl State {
    fn new() -> Self {
        let cfg = Config::load().unwrap_or_default();
        let (tx, rx) = mpsc::channel();
        let rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("tokio runtime"),
        );
        Self {
            tab: Tab::Chat,
            server_input: TextEdit::new(&cfg.server_url),
            token_input: TextEdit::new(&cfg.token),
            mount_input: TextEdit::new("."),
            prompt_input: TextEdit::new(""),
            workspaces: Vec::new(),
            active_workspace: None,
            mounted_id: None,
            mount_stop: None,
            messages: Vec::new(),
            session_key: format!("desk-{}", &uuid::Uuid::new_v4().to_string()[..8]),
            session_id: None,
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

    fn client(&self) -> Option<HubClient> {
        let server = self.server_input.text.trim();
        let token = self.token_input.text.trim();
        if server.is_empty() {
            return None;
        }
        Some(HubClient::new(server, token))
    }

    fn refresh_workspaces(&mut self) {
        let Some(client) = self.client() else {
            self.status = "Missing server URL".to_string();
            return;
        };
        self.status = "Refreshing workspaces...".to_string();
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
        if self.streaming {
            return;
        }
        let prompt = self.prompt_input.text.trim().to_string();
        if prompt.is_empty() {
            return;
        }
        let Some(client) = self.client() else {
            self.status = "Configure server URL in Settings".to_string();
            return;
        };
        self.prompt_input = TextEdit::new("");
        let next_id = self.messages.len();
        self.messages.push(Message {
            id: next_id,
            role: "You",
            content: prompt.clone(),
        });
        self.messages.push(Message {
            id: next_id + 1,
            role: "Hermes",
            content: String::new(),
        });
        self.streaming = true;
        self.status = "Streaming...".to_string();

        let req = ChatRequest {
            message: prompt,
            workspace_id: self.active_workspace.clone(),
            session_key: Some(self.session_key.clone()),
            session_id: self.session_id.clone(),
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
                    self.status = format!("{} workspace(s) connected", list.len());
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
                    if let Some(last) = self.messages.last_mut() {
                        last.content.push_str(&chunk);
                    }
                }
                UiEvent::ChatDone(sid) => {
                    if sid.is_some() {
                        self.session_id = sid;
                    }
                    self.streaming = false;
                    self.status = "Ready".to_string();
                }
                UiEvent::ChatError(err) => {
                    if let Some(last) = self.messages.last_mut() {
                        if last.content.is_empty() {
                            last.content = format!("[error] {err}");
                        }
                    }
                    self.streaming = false;
                    self.status = format!("Error: {err}");
                }
            }
        }
        changed
    }
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = cx.system_dark();
    let t = tok::theme(dark);
    let accent = tok::accent(0, dark);

    // Sidebar
    let mut ws_list = col().key("ws-list").gap(4.0).w_full();
    for ws in &s.workspaces {
        let id = ws.id.clone();
        let selected = s.active_workspace.as_deref() == Some(ws.id.as_str());
        let item = col()
            .key(format!("ws-{}", ws.id))
            .w_full()
            .px(10.0)
            .py(8.0)
            .radius(radius::SM)
            .fill(if selected { accent.alpha(0.18) } else { t.card })
            .on_press(move |s: &mut State| {
                s.active_workspace = Some(id.clone());
                s.tab = Tab::Chat;
            })
            .child(text(ws.name.clone()).font(type_::LABEL).color(t.text))
            .child(
                text(format!("{} · {}", ws.host, ws.os))
                    .font(type_::LABEL)
                    .color(t.text_secondary),
            );
        ws_list = ws_list.child(item);
    }
    if s.workspaces.is_empty() {
        ws_list = ws_list.child(
            text("No workspaces mounted")
                .font(type_::LABEL)
                .color(t.text_secondary),
        );
    }

    let sidebar = col()
        .key("sidebar")
        .w(240.0)
        .h_full()
        .padding(14.0)
        .gap(12.0)
        .fill(t.card)
        .child(text("Hermes Desk").font(type_::TITLE).color(t.text))
        .child(
            row()
                .w_full()
                .gap(6.0)
                .child(
                    el().key("nav-chat")
                        .grow(1.0)
                        .h(32.0)
                        .center()
                        .radius(radius::SM)
                        .fill(if s.tab == Tab::Chat { accent } else { t.control_off })
                        .on_press(|s: &mut State| s.tab = Tab::Chat)
                        .child(text("Chat").font(type_::LABEL).color(t.text)),
                )
                .child(
                    el().key("nav-settings")
                        .grow(1.0)
                        .h(32.0)
                        .center()
                        .radius(radius::SM)
                        .fill(if s.tab == Tab::Settings { accent } else { t.control_off })
                        .on_press(|s: &mut State| s.tab = Tab::Settings)
                        .child(text("Settings").font(type_::LABEL).color(t.text)),
                ),
        )
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .child(text("Workspaces").font(type_::LABEL).color(t.text_secondary))
                .child(
                    text("Refresh")
                        .key("refresh-ws")
                        .font(type_::LABEL)
                        .color(accent)
                        .on_press(|s: &mut State| s.refresh_workspaces()),
                ),
        )
        .child(ws_list.scroll(ScrollSpec { stick_bottom: false }).grow(1.0).shrink().min_h(0.0))
        .child(
            el().key("new-session")
                .w_full()
                .h(34.0)
                .center()
                .radius(radius::SM)
                .fill(t.control_off)
                .on_press(|s: &mut State| {
                    s.messages.clear();
                    s.session_id = None;
                    s.session_key = format!("desk-{}", &uuid::Uuid::new_v4().to_string()[..8]);
                    s.status = "New session".to_string();
                })
                .child(text("New session").font(type_::LABEL).color(t.text)),
        );

    let main_pane = match s.tab {
        Tab::Chat => {
            let active_label = s
                .active_workspace
                .as_deref()
                .unwrap_or("No active workspace");
            let header = row()
                .w_full()
                .justify_between()
                .center_y()
                .pb(8.0)
                .child(text(active_label).font(type_::LABEL).color(t.text))
                .child(text(s.status.clone()).font(type_::LABEL).color(t.text_secondary));

            let mut msg_list = col().key("messages").w_full().gap(10.0);
            for m in &s.messages {
                let bubble = col()
                    .key(format!("msg-{}", m.id))
                    .w_full()
                    .padding(12.0)
                    .gap(4.0)
                    .radius(radius::SM)
                    .fill(if m.role == "You" { accent.alpha(0.14) } else { t.card })
                    .child(text(m.role).font(type_::LABEL).color(t.text_secondary))
                    .child(text(m.content.clone()).font(type_::BODY).color(t.text).w_full());
                msg_list = msg_list.child(bubble);
            }
            if s.messages.is_empty() {
                msg_list = msg_list.child(
                    text("Select or mount a workspace and send a prompt.")
                        .font(type_::BODY)
                        .color(t.text_secondary),
                );
            }

            let input = text_input(&s.prompt_input, type_::BODY)
                .key("prompt")
                .label("Message")
                .placeholder("Ask Hermes...", t.text_secondary)
                .color(t.text)
                .grow(1.0)
                .h(42.0)
                .padding(10.0)
                .radius(radius::SM)
                .fill(t.card)
                .on_edit(|s: &mut State| &mut s.prompt_input)
                .on_submit(|s: &mut State, _| s.send_prompt());
            let send_btn = el()
                .key("send")
                .h(42.0)
                .px(18.0)
                .center()
                .radius(radius::SM)
                .fill(accent)
                .on_press(|s: &mut State| s.send_prompt())
                .child(text(if s.streaming { "..." } else { "Send" }).font(type_::LABEL).color(t.text));

            col()
                .grow(1.0)
                .h_full()
                .padding(16.0)
                .gap(12.0)
                .child(header)
                .child(
                    msg_list
                        .scroll(ScrollSpec::stick_bottom())
                        .grow(1.0)
                        .shrink()
                        .min_h(0.0),
                )
                .child(row().w_full().gap(8.0).child(input).child(send_btn))
        }
        Tab::Settings => col()
            .grow(1.0)
            .h_full()
            .padding(24.0)
            .gap(14.0)
            .child(text("Connection & Local Mount").font(type_::TITLE).color(t.text))
            .child(text("Hub URL").font(type_::LABEL).color(t.text_secondary))
            .child(
                text_input(&s.server_input, type_::BODY)
                    .key("server-url")
                    .label("Hub URL")
                    .placeholder("https://hub.example.com:7790", t.text_secondary)
                    .color(t.text)
                    .w_full()
                    .h(40.0)
                    .padding(10.0)
                    .radius(radius::SM)
                    .fill(t.card)
                    .on_edit(|s: &mut State| &mut s.server_input),
            )
            .child(text("Auth Token").font(type_::LABEL).color(t.text_secondary))
            .child(
                text_input(&s.token_input, type_::BODY)
                    .key("token")
                    .label("Auth Token")
                    .placeholder("Bearer token", t.text_secondary)
                    .color(t.text)
                    .w_full()
                    .h(40.0)
                    .padding(10.0)
                    .radius(radius::SM)
                    .fill(t.card)
                    .on_edit(|s: &mut State| &mut s.token_input),
            )
            .child(text("Local Folder to Mount").font(type_::LABEL).color(t.text_secondary))
            .child(
                text_input(&s.mount_input, type_::BODY)
                    .key("mount-path")
                    .label("Local Folder")
                    .placeholder("./project", t.text_secondary)
                    .color(t.text)
                    .w_full()
                    .h(40.0)
                    .padding(10.0)
                    .radius(radius::SM)
                    .fill(t.card)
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
                            .radius(radius::SM)
                            .fill(accent)
                            .on_press(|s: &mut State| s.save_settings())
                            .child(text("Save & Connect").font(type_::LABEL).color(t.text)),
                    )
                    .child(
                        el().key("mount-now")
                            .h(38.0)
                            .px(16.0)
                            .center()
                            .radius(radius::SM)
                            .fill(t.control_off)
                            .on_press(|s: &mut State| s.mount_local())
                            .child(text("Mount Local Folder").font(type_::LABEL).color(t.text)),
                    ),
            )
            .child(text(s.status.clone()).font(type_::LABEL).color(t.text_secondary)),
    };

    row().w_full().h_full().fill(t.bg).child(sidebar).child(main_pane)
}

fn main() {
    let mut spec = AppSpec::new("Hermes Desk", (1080.0, 700.0), State::new, view);
    spec.scenes = &[
        ("default", |_| {}),
        ("chat", |s: &mut State| {
            s.workspaces = vec![WorkspaceInfo {
                id: "workstation-app".to_string(),
                name: "my-project".to_string(),
                host: "workstation".to_string(),
                os: "macos".to_string(),
                root: "./my-project".to_string(),
                read_only: false,
                no_exec: false,
                last_seen: 0.0,
            }];
            s.active_workspace = Some("workstation-app".to_string());
            s.messages = vec![
                Message { id: 0, role: "You", content: "Run tests and show git status".to_string() },
                Message { id: 1, role: "Hermes", content: "All 12 tests passed on macOS arm64. Working tree clean.".to_string() },
            ];
            s.status = "1 workspace connected".to_string();
        }),
        ("settings", |s: &mut State| {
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
