//! Application state: construction, saving, keyboard and incoming events.

use crate::activity::tool_running_label;
use crate::model::{
    new_session_record, now_ts, split_media, ContextMenuTarget, MediaState, PersistedState,
    QueuedPrompt, SessionRecord, SettingsPage, SidePanel, Tab, ToolStep, UiEvent,
};
use crate::onboarding::Onboarding;
use crate::sessions::{UndoNotice, UNDO_WINDOW_S};
use crate::terminal::{TermSession, TERM_COLS, TERM_ROWS};
use crate::workspaces::{load_project_pixels, run_git, RepoRow};
use ciel_core::client::HubClient;
use ciel_core::config::Config;
use ciel_core::protocol::{AgentInfo, WorkspaceInfo};
use rune::{Key, KeyEvent, TextEdit, Waker};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{mpsc, Arc, Mutex};
use tokio::sync::watch;

pub(crate) struct State {
    pub(crate) onboarding: Option<Onboarding>,
    /// Persisted: whether the setup assistant has been finished or skipped once.
    pub(crate) setup_done: bool,
    pub(crate) tab: Tab,
    pub(crate) settings_page: SettingsPage,
    pub(crate) dark_override: Option<bool>,
    pub(crate) sidebar_open: bool,
    pub(crate) picker_open: bool,
    pub(crate) picker_query: TextEdit,
    pub(crate) picker_index: usize,
    pub(crate) new_ws_open: bool,
    pub(crate) new_ws_input: TextEdit,
    pub(crate) new_ws_error: String,
    pub(crate) rename_open: bool,
    pub(crate) rename_target: Option<String>,
    pub(crate) rename_input: TextEdit,
    pub(crate) rename_error: String,
    pub(crate) folders_open: bool,
    pub(crate) folders_target: Option<String>,
    pub(crate) folders_input: TextEdit,
    pub(crate) folders_error: String,
    pub(crate) folders_draft: Vec<String>,
    /// Repositories found under the workspace root by the mount (T3 Code's folder scan).
    pub(crate) folder_repos: Vec<RepoRow>,
    pub(crate) folder_repos_loading: bool,
    pub(crate) server_input: TextEdit,
    pub(crate) token_input: TextEdit,
    pub(crate) mount_input: TextEdit,
    pub(crate) prompt_input: TextEdit,
    pub(crate) workspaces: Vec<WorkspaceInfo>,
    pub(crate) active_workspace: Option<String>,
    pub(crate) mounted_id: Option<String>,
    pub(crate) mount_stops: Vec<watch::Sender<bool>>,
    pub(crate) sessions: Vec<SessionRecord>,
    pub(crate) active_session: usize,
    pub(crate) prompt_queue: VecDeque<QueuedPrompt>,
    /// Agents of the Hermes installation, as the hub last listed them.
    pub(crate) agents: Vec<AgentInfo>,
    /// Whether the hub knows agents and enforces modes; `None` until it answered.
    pub(crate) agents_supported: Option<bool>,
    /// Hub address the two fields above came from: they say nothing about another one.
    pub(crate) agents_hub: String,
    pub(crate) agents_loading: bool,
    pub(crate) agents_error: String,
    pub(crate) enabled_agents: Option<Vec<String>>,
    pub(crate) last_agent: Option<String>,
    pub(crate) streaming: bool,
    pub(crate) stream_abort: Option<tokio::task::AbortHandle>,
    /// Session the running round belongs to, which need not be the open one.
    pub(crate) stream_key: Option<String>,
    /// Hub the running round was sent to: Settings may name another one since.
    pub(crate) stream_client: Option<HubClient>,
    /// Number of the latest round. Events still in the channel from an earlier one are dropped.
    pub(crate) round: u64,
    /// Session the error in `status` is about.
    pub(crate) error_session: Option<String>,
    /// Hub in use, as saved; the inputs below may hold an edit in progress.
    pub(crate) hub_url: String,
    pub(crate) hub_token: String,
    /// Folders being announced again after a launch: they do not become the active one.
    pub(crate) remounting: std::collections::HashSet<String>,
    pub(crate) stream_started: Option<std::time::Instant>,
    pub(crate) collapsed_tools: std::collections::HashSet<String>,
    pub(crate) project_icons: std::collections::HashMap<String, Option<rune::Pixels>>,
    /// Decoded `MEDIA:` attachments by path.
    pub(crate) media_states: std::collections::HashMap<String, MediaState>,
    /// Session ids whose Hermes title was already requested (avoid a request per frame).
    pub(crate) title_pending: std::collections::HashSet<String>,
    /// Path of the attachment open in the full-window lightbox (`rune_kit::Preview`).
    pub(crate) viewing_media: Option<String>,
    /// rune-kit's `ImageZoom`, the state `Preview` reads and writes (fit, zoom, pan, glide).
    pub(crate) image_zoom: rune_kit::ImageZoom,
    pub(crate) side_panel: Option<SidePanel>,
    pub(crate) panel_body: String,
    pub(crate) panel_files: Vec<String>,
    pub(crate) term_output: String,
    pub(crate) term_screen: Option<Arc<ciel_terminal::TerminalSnapshot>>,
    pub(crate) term_sel_anchor: Option<ciel_terminal::GridPoint>,
    pub(crate) term_scroll_accum: f32,
    pub(crate) term_size: (u16, u16),
    pub(crate) term_pending_paste: Option<String>,
    pub(crate) term_running: bool,
    pub(crate) term_cwd: Option<String>,
    pub(crate) term_session: Option<Arc<TermSession>>,
    pub(crate) context_menu: Option<(f32, f32, ContextMenuTarget)>,
    pub(crate) selected_sessions: std::collections::HashSet<usize>,
    pub(crate) selection_anchor: Option<usize>,
    /// Session row under the pointer (`on_hover_change`), so its Settle/Snooze controls take
    /// the place of the age like T3 Code's sidebar row.
    pub(crate) hovered_session: Option<usize>,
    /// Last settle/snooze, undoable for `UNDO_WINDOW_S` seconds (T3 Code's sidebar undo notice).
    pub(crate) undo_notice: Option<UndoNotice>,
    /// Inactivity after which a session settles itself, in days; 0 = never.
    pub(crate) auto_settle_days: u32,
    /// Shelves of the sidebar: settled and snoozed sessions are listed apart, collapsed.
    pub(crate) settled_open: bool,
    pub(crate) snoozed_open: bool,
    pub(crate) dropdown_anchor: Option<&'static str>,
    pub(crate) panel_menu_open: bool,
    pub(crate) narrow_more_open: bool,
    pub(crate) chat_w: f32,
    pub(crate) chat_drag: Option<f32>,
    pub(crate) chat_eff: std::cell::Cell<f32>,
    pub(crate) status: String,
    pub(crate) rx: Receiver<UiEvent>,
    pub(crate) tx: Sender<UiEvent>,
    pub(crate) waker: Arc<Mutex<Option<Waker>>>,
    pub(crate) rt: Arc<tokio::runtime::Runtime>,
}

pub(crate) fn state_path() -> PathBuf {
    let base = std::env::var("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
            PathBuf::from(home).join(".local/state")
        });
    base.join("ciel").join("state.json")
}

impl State {
    pub(crate) fn new() -> Self {
        let cfg = Config::load().unwrap_or_default();
        let saved: PersistedState = std::fs::read_to_string(state_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let saved_workspaces = saved.workspaces.clone();
        let mut sessions = if saved.sessions.is_empty() {
            vec![new_session_record(None)]
        } else {
            saved.sessions
        };
        // Steps still flagged running belong to a turn that died with the previous process.
        for sess in &mut sessions {
            for m in &mut sess.messages {
                for step in &mut m.tools {
                    if step.running {
                        step.running = false;
                        step.interrupted = true;
                    }
                }
            }
        }
        let active_session = saved.active_session.min(sessions.len().saturating_sub(1));
        let active_workspace = sessions[active_session].workspace_id.clone();
        // A fresh install has no token, and an install where `ciel init` already wrote one
        // still has no folder shared: show the setup assistant until it has been done once.
        // Folders saved by an earlier version mean the setup was done before the flag existed.
        let setup_done = saved.setup_done || !saved.workspaces.is_empty();
        let force_onboarding = std::env::args().any(|a| a == "--onboarding");
        let onboarding = if force_onboarding || cfg.token.trim().is_empty() || !setup_done {
            Some(Onboarding::new(&cfg))
        } else {
            None
        };
        let (tx, rx) = mpsc::channel();
        let rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("tokio runtime"),
        );
        let mut st = Self {
            onboarding,
            tab: Tab::Chat,
            settings_page: SettingsPage::Appearance,
            dark_override: saved.dark_override,
            setup_done,
            sidebar_open: true,
            picker_open: false,
            picker_query: TextEdit::new(""),
            picker_index: 0,
            new_ws_open: false,
            new_ws_input: TextEdit::new(""),
            new_ws_error: String::new(),
            rename_open: false,
            rename_target: None,
            rename_input: TextEdit::new(""),
            rename_error: String::new(),
            folders_open: false,
            folders_target: None,
            folders_input: TextEdit::new(""),
            folders_error: String::new(),
            folders_draft: Vec::new(),
            folder_repos: Vec::new(),
            folder_repos_loading: false,
            server_input: TextEdit::new(&cfg.server_url),
            token_input: TextEdit::new(&cfg.token),
            mount_input: TextEdit::new("."),
            prompt_input: TextEdit::new(""),
            workspaces: saved.workspaces.clone(),
            active_workspace,
            mounted_id: None,
            mount_stops: Vec::new(),
            sessions,
            active_session,
            prompt_queue: VecDeque::new(),
            agents: Vec::new(),
            agents_supported: None,
            agents_hub: String::new(),
            agents_loading: false,
            remounting: std::collections::HashSet::new(),
            stream_key: None,
            stream_client: None,
            round: 0,
            error_session: None,
            hub_url: cfg.server_url.trim().to_string(),
            hub_token: cfg.token.trim().to_string(),
            agents_error: String::new(),
            enabled_agents: saved.enabled_agents,
            last_agent: saved.last_agent,
            streaming: false,
            stream_abort: None,
            stream_started: None,
            collapsed_tools: std::collections::HashSet::new(),
            project_icons: std::collections::HashMap::new(),
            media_states: std::collections::HashMap::new(),
            title_pending: std::collections::HashSet::new(),
            viewing_media: None,
            image_zoom: rune_kit::ImageZoom::new(),
            side_panel: None,
            panel_body: String::new(),
            panel_files: Vec::new(),
            term_output: String::new(),
            term_screen: None,
            term_sel_anchor: None,
            term_scroll_accum: 0.0,
            term_size: (TERM_COLS, TERM_ROWS),
            term_pending_paste: None,
            term_running: false,
            term_cwd: None,
            term_session: None,
            context_menu: None,
            selected_sessions: std::collections::HashSet::new(),
            selection_anchor: None,
            hovered_session: None,
            undo_notice: None,
            auto_settle_days: saved.auto_settle_days,
            settled_open: false,
            snoozed_open: false,
            dropdown_anchor: None,
            panel_menu_open: false,
            narrow_more_open: false,
            chat_w: saved.chat_w,
            chat_drag: None,
            chat_eff: std::cell::Cell::new(600.0),
            status: if cfg.server_url.is_empty() {
                "Configure server URL in Settings".to_string()
            } else {
                "Ready".to_string()
            },
            rx,
            tx,
            waker: Arc::new(Mutex::new(None)),
            rt,
        };
        st.sync_media();
        st.sync_titles();
        st.wake_due_snoozes(now_ts());
        st.auto_settle_sessions(now_ts());
        // Workspace logos are read from disk before the hub answers, so a restart shows the
        // project's logo in the sidebar, the tabs and the session header straight away.
        for ws in &st.workspaces {
            if !st.project_icons.contains_key(&ws.root) {
                if let Some(px) = load_project_pixels(&ws.root) {
                    st.project_icons.insert(ws.root.clone(), Some(px));
                }
            }
        }
        st.remount_saved(&saved_workspaces);
        if !st.token_input.text.trim().is_empty() {
            st.refresh_agents();
        }
        st
    }

    pub(crate) fn hub_address(&self) -> &str {
        &self.hub_url
    }

    pub(crate) fn persist(&self) {
        let path = state_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let payload = PersistedState {
            workspaces: self.workspaces.clone(),
            sessions: self.sessions.clone(),
            active_session: self.active_session,
            dark_override: self.dark_override,
            chat_w: self.chat_w,
            auto_settle_days: self.auto_settle_days,
            setup_done: self.setup_done,
            enabled_agents: self.enabled_agents.clone(),
            last_agent: self.last_agent.clone(),
        };
        if let Ok(json) = serde_json::to_string_pretty(&payload) {
            let _ = std::fs::write(path, json);
        }
    }

    pub(crate) fn client(&self) -> Option<HubClient> {
        if self.hub_url.is_empty() {
            return None;
        }
        Some(HubClient::new(&self.hub_url, &self.hub_token))
    }

    pub(crate) fn open_panel(&mut self, panel: SidePanel) {
        let root = self.local_root();
        match (&panel, root) {
            (SidePanel::Launcher, _) => {}
            (SidePanel::Terminal, r) => {
                if self.term_cwd.is_none() {
                    self.term_cwd = r.or_else(|| std::env::var("HOME").ok());
                }
                self.ensure_term_session();
            }
            (_, None) => {
                self.panel_body = "Workspace not available on this machine.".to_string();
                self.panel_files.clear();
            }
            (SidePanel::Review, Some(r)) => {
                let status = run_git(&r, &["status", "--short", "--branch"]);
                let mut diff = run_git(&r, &["diff", "HEAD", "--stat", "--patch"]);
                if diff.len() > 120_000 {
                    diff.truncate(120_000);
                    diff.push_str("\n… (truncated)");
                }
                self.panel_body = if diff.trim().is_empty() {
                    format!("```\n{}\n```\n\nNo changes.", status.trim_end())
                } else {
                    format!(
                        "```\n{}\n```\n\n```diff\n{}\n```",
                        status.trim_end(),
                        diff.trim_end()
                    )
                };
            }
            (SidePanel::Files, Some(r)) => {
                let out = run_git(
                    &r,
                    &["ls-files", "--cached", "--others", "--exclude-standard"],
                );
                self.panel_files = out.lines().take(500).map(str::to_string).collect();
            }
            (SidePanel::File(f), Some(r)) => {
                let path = std::path::Path::new(&r).join(f);
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_string();
                self.panel_body = match std::fs::read(&path) {
                    Ok(b) if b.len() > 400_000 => "File too large to preview.".to_string(),
                    Ok(b) => match String::from_utf8(b) {
                        Ok(t) => format!("```{ext}\n{}\n```", t.trim_end()),
                        Err(_) => "Binary file.".to_string(),
                    },
                    Err(e) => format!("Cannot read file: {e}"),
                };
            }
        }
        self.side_panel = Some(panel);
    }

    pub(crate) fn handle_key(&mut self, ev: &KeyEvent) -> bool {
        if self.onboarding.is_some() {
            if ev.key == Key::Enter {
                self.onboarding_next();
            }
            return true;
        }
        if self.rename_open {
            match &ev.key {
                Key::Escape => {
                    self.rename_open = false;
                    self.rename_target = None;
                    self.rename_error.clear();
                }
                Key::Enter => self.apply_rename(),
                _ => {}
            }
            return true;
        }
        if self.folders_open {
            match &ev.key {
                Key::Escape => {
                    self.folders_open = false;
                    self.folders_target = None;
                    self.folders_error.clear();
                }
                Key::Enter => {
                    let p = self.folders_input.text.clone();
                    self.add_linked_folder(&p);
                }
                _ => {}
            }
            return true;
        }
        if self.new_ws_open {
            match &ev.key {
                Key::Escape => {
                    self.new_ws_open = false;
                    self.new_ws_error.clear();
                }
                Key::Enter => self.create_workspace_from_path(),
                _ => {}
            }
            return true;
        }
        if ev.key == Key::Escape && self.dropdown_anchor.is_some() {
            self.dropdown_anchor = None;
            return true;
        }
        if ev.key == Key::Escape && self.context_menu.is_some() {
            self.context_menu = None;
            return true;
        }
        if ev.key == Key::Escape && !self.selected_sessions.is_empty() {
            self.selected_sessions.clear();
            self.selection_anchor = None;
            return true;
        }
        if ev.mods.ctrl && ev.mods.cmd {
            if let Key::Text(t) = &ev.key {
                let t = t.to_lowercase();
                if t == "r" {
                    self.open_panel(SidePanel::Review);
                    return true;
                }
                if t == "p" {
                    self.open_panel(SidePanel::Files);
                    return true;
                }
            }
        }
        if ev.mods.ctrl && ev.mods.alt {
            if let Key::Text(t) = &ev.key {
                if t.eq_ignore_ascii_case("t") {
                    if matches!(self.side_panel, Some(SidePanel::Terminal)) {
                        self.side_panel = None;
                    } else {
                        self.open_panel(SidePanel::Terminal);
                    }
                    return true;
                }
            }
        }
        let is_cmd_k = ev.key == Key::Command('k')
            || ((ev.mods.cmd || ev.mods.ctrl)
                && matches!(&ev.key, Key::Text(t) if t.eq_ignore_ascii_case("k")));
        if is_cmd_k {
            if self.picker_open {
                self.close_picker();
            } else {
                self.open_picker();
            }
            return true;
        }
        // T3 Code's `thread.settle` binding: settle the session on screen and open the next
        // active one (settleAndAdvance).
        if (ev.mods.cmd || ev.mods.ctrl)
            && ev.mods.shift
            && matches!(&ev.key, Key::Text(t) if t.eq_ignore_ascii_case("s"))
        {
            self.settle_and_advance();
            return true;
        }
        if !self.picker_open {
            if ev.key == Key::Escape && self.streaming_here() {
                self.stop_streaming();
                return true;
            }
            return false;
        }
        let filtered = self.filtered_workspaces();
        let total = filtered.len() + 1; // +1 for "No workspace"
        match &ev.key {
            Key::Escape => {
                self.close_picker();
                true
            }
            Key::Down => {
                self.picker_index = (self.picker_index + 1) % total.max(1);
                true
            }
            Key::Up => {
                self.picker_index = if self.picker_index == 0 {
                    total.saturating_sub(1)
                } else {
                    self.picker_index - 1
                };
                true
            }
            Key::Enter => {
                if self.picker_index < filtered.len() {
                    self.select_workspace(Some(filtered[self.picker_index].id.clone()));
                } else {
                    self.select_workspace(None);
                }
                true
            }
            _ => false,
        }
    }

    pub(crate) fn save_settings(&mut self) {
        let mut cfg = Config::load().unwrap_or_default();
        cfg.server_url = self.server_input.text.trim().to_string();
        cfg.token = self.token_input.text.trim().to_string();
        match cfg.save() {
            Ok(_) => {
                self.hub_url = cfg.server_url.clone();
                self.hub_token = cfg.token.clone();
                self.status = "Settings saved".to_string();
                self.refresh_workspaces();
                self.refresh_agents();
            }
            Err(e) => self.status = format!("Save failed: {e}"),
        }
    }

    pub(crate) fn poll_events(&mut self) -> bool {
        let mut changed = false;
        while let Ok(ev) = self.rx.try_recv() {
            changed = true;
            let ev = match ev {
                UiEvent::Round(n, ev) if n == self.round && self.streaming => *ev,
                UiEvent::Round(..) => continue,
                ev => ev,
            };
            match ev {
                UiEvent::Round(..) => {}
                UiEvent::StopFailed(key, message, e) => {
                    let err =
                        format!("the agent may still be working, it could not be stopped: {e}");
                    self.stop_failed(key, message, &err);
                }
                UiEvent::Workspaces(Ok(list)) => {
                    // Union: the hub knows live registrations, we also keep ours so a hub
                    // restart never empties the picker before our mounts announce again.
                    for ws in list {
                        match self.workspaces.iter_mut().find(|w| w.id == ws.id) {
                            Some(existing) => *existing = ws,
                            None => self.workspaces.push(ws),
                        }
                    }
                    self.workspaces.sort_by(|a, b| a.id.cmp(&b.id));
                    if self.active_workspace.is_none() {
                        self.active_workspace = self.workspaces.first().map(|w| w.id.clone());
                    }
                    self.status = format!("{} workspace(s)", self.workspaces.len());
                    for ws in &self.workspaces {
                        if !self.project_icons.contains_key(&ws.root) {
                            let px = load_project_pixels(&ws.root);
                            self.project_icons.insert(ws.root.clone(), px);
                        }
                    }
                    self.persist();
                }
                UiEvent::Workspaces(Err(e)) => {
                    self.status = format!("Hub error: {e}");
                }
                // An answer from a hub that is no longer the configured one.
                UiEvent::Agents { hub, .. } if hub != self.hub_address() => {}
                UiEvent::Agents { hub, res } => {
                    self.agents_loading = false;
                    match res {
                        Ok(list) => {
                            self.agents_supported = Some(list.is_some());
                            self.agents = list.unwrap_or_default();
                            self.agents_hub = hub;
                            self.agents_error.clear();
                            // A prompt refused for want of this answer can go now.
                            if !self.streaming && self.status.starts_with("Error:") {
                                self.status = "Ready".to_string();
                            }
                            let waiting = self.onboarding.as_ref().is_some_and(|o| o.step == 3);
                            if waiting && self.agents.len() < 2 {
                                self.onboarding_next();
                            }
                            self.drain_queue();
                        }
                        Err(e) => {
                            if self.agents_hub != hub {
                                self.agents.clear();
                            }
                            self.agents_error = e;
                            // The prompt that was waiting for this answer says why it stays
                            // unanswered, and lets the others go.
                            let stuck = !self.streaming
                                && self.modes_supported().is_none()
                                && self
                                    .prompt_queue
                                    .front()
                                    .is_some_and(|q| q.mode.read_only());
                            if stuck {
                                if let Some(q) = self.prompt_queue.pop_front() {
                                    self.dispatch_prompt(q);
                                }
                                self.drain_queue();
                            }
                        }
                    }
                }
                UiEvent::Paired(Ok((url, token))) => {
                    let mut cfg = Config::load().unwrap_or_default();
                    cfg.server_url = url.clone();
                    cfg.token = token.clone();
                    let saved = cfg.save();
                    self.server_input = TextEdit::new(&url);
                    self.token_input = TextEdit::new(&token);
                    self.hub_url = url.trim().to_string();
                    self.hub_token = token.trim().to_string();
                    if let Some(ob) = self.onboarding.as_mut() {
                        ob.busy = false;
                        match saved {
                            Ok(_) => {
                                ob.step = 2;
                                ob.error.clear();
                            }
                            Err(e) => ob.error = format!("Could not save the configuration: {e}"),
                        }
                    }
                    self.status = "Connected".to_string();
                    self.refresh_workspaces();
                    self.refresh_agents();
                }
                UiEvent::Paired(Err(e)) => {
                    if let Some(ob) = self.onboarding.as_mut() {
                        ob.busy = false;
                        ob.error = e;
                    }
                }
                UiEvent::RenameDone(Ok(name)) => {
                    self.status = format!("Renamed to {name}");
                }
                UiEvent::RenameDone(Err(e)) => {
                    self.status = format!("Rename failed: {e}");
                }
                UiEvent::FoldersDone(Ok(())) => {}
                UiEvent::ReposDone(Ok(rows)) => {
                    self.folder_repos = rows;
                    self.folder_repos_loading = false;
                }
                UiEvent::ReposDone(Err(e)) => {
                    self.folder_repos.clear();
                    self.folder_repos_loading = false;
                    self.status = format!("Repository scan failed: {e}");
                }
                UiEvent::FoldersDone(Err(e)) => {
                    self.folders_error = format!("Hub error: {e}");
                }
                UiEvent::Mounted(Ok(ws)) => {
                    // `busy` tells the assistant's own mount from a saved folder remounting at
                    // launch, which must not close the assistant.
                    let onboard_mount = self
                        .onboarding
                        .as_ref()
                        .is_some_and(|ob| ob.step == 2 && ob.busy);
                    let mounted_ws_id = ws.id.clone();
                    self.mounted_id = Some(ws.id.clone());
                    if !self.remounting.remove(&ws.id) {
                        self.active_workspace = Some(ws.id.clone());
                    }
                    self.status = format!("Mounted {}", ws.name);
                    if !self.project_icons.contains_key(&ws.root) {
                        let px = load_project_pixels(&ws.root);
                        self.project_icons.insert(ws.root.clone(), px);
                    }
                    match self.workspaces.iter_mut().find(|w| w.id == ws.id) {
                        Some(existing) => *existing = ws,
                        None => self.workspaces.push(ws),
                    }
                    self.workspaces.sort_by(|a, b| a.id.cmp(&b.id));
                    self.persist();
                    if onboard_mount {
                        self.onboarding_after_folder(Some(mounted_ws_id));
                    }
                }
                UiEvent::Mounted(Err(e)) => {
                    self.status = format!("Mount error: {e}");
                    self.onboarding_mount_failed(&format!("Mount failed: {e}"));
                    if self.new_ws_open {
                        self.new_ws_error = e;
                    }
                }
                UiEvent::ChatDelta(chunk) => {
                    if let Some(last) = self.stream_message() {
                        last.content.push_str(&chunk);
                    }
                    self.status = "Writing".to_string();
                }
                UiEvent::ToolStart {
                    call_id,
                    tool,
                    preview,
                } => {
                    self.status = tool_running_label(&tool);
                    if let Some(last) = self.stream_message() {
                        last.tools.push(ToolStep {
                            call_id,
                            tool,
                            preview,
                            running: true,
                            duration: 0.0,
                            error: false,
                            interrupted: false,
                        });
                    }
                }
                UiEvent::ToolComplete {
                    call_id,
                    tool,
                    duration,
                    error,
                    preview,
                } => {
                    if let Some(last) = self.stream_message() {
                        let target = if let Some(ref cid) = call_id {
                            last.tools
                                .iter_mut()
                                .rev()
                                .find(|t| t.call_id.as_deref() == Some(cid.as_str()))
                        } else {
                            last.tools
                                .iter_mut()
                                .rev()
                                .find(|t| t.running && t.tool == tool)
                        };
                        if let Some(step) = target {
                            step.running = false;
                            step.duration = duration;
                            step.error = error;
                            if step.preview.is_empty() && !preview.is_empty() {
                                step.preview = preview;
                            }
                        }
                    }
                    self.status = "Thinking".to_string();
                }
                UiEvent::Reasoning(chunk) => {
                    if let Some(last) = self.stream_message() {
                        if !last.reasoning.is_empty() {
                            last.reasoning.push('\n');
                        }
                        last.reasoning.push_str(&chunk);
                    }
                    self.status = "Thinking".to_string();
                }
                UiEvent::ChatDone {
                    session_id: sid,
                    input_tokens,
                    output_tokens,
                } => {
                    let elapsed = self
                        .stream_started
                        .take()
                        .map(|t| t.elapsed().as_secs_f64())
                        .unwrap_or(0.0);
                    let mut title_for = None;
                    if let Some(idx) = self.streaming_idx() {
                        let sess = &mut self.sessions[idx];
                        if sid.is_some() {
                            sess.session_id = sid;
                        }
                        if let Some(last) = sess.messages.last_mut() {
                            last.duration_s = elapsed;
                            last.input_tokens = input_tokens;
                            last.output_tokens = output_tokens;
                            last.complete = true;
                            let (_, media) = split_media(&last.content);
                            last.media = media;
                        }
                        // Latest activity keeps the session from settling itself (T3 Code's
                        // settlement date follows the latest message).
                        sess.updated_at = now_ts();
                        title_for = sess.session_id.clone();
                    }
                    self.streaming = false;
                    self.stream_key = None;
                    self.stream_client = None;
                    self.sync_media();
                    if let Some(sid) = title_for {
                        self.title_pending.remove(&sid);
                        self.spawn_title_fetch(sid);
                    }
                    self.persist();
                    self.auto_settle_sessions(now_ts());
                    self.status = "Ready".to_string();
                    self.drain_queue();
                }
                UiEvent::SessionTitle { session_id, title } => {
                    if let Some(rec) = self
                        .sessions
                        .iter_mut()
                        .find(|r| r.session_id.as_deref() == Some(session_id.as_str()))
                    {
                        if !title.is_empty() && rec.title != title {
                            rec.title = title;
                            self.persist();
                        }
                    }
                }
                UiEvent::MediaLoaded { path, state } => {
                    self.media_states.insert(path, state);
                }
                UiEvent::TermChunk(snap) => {
                    self.term_screen = Some(snap);
                }
                UiEvent::UndoExpired => {
                    if let Some(notice) = &self.undo_notice {
                        if notice.at.elapsed().as_secs_f64() >= UNDO_WINDOW_S - 0.1 {
                            self.undo_notice = None;
                            changed = true;
                        }
                    }
                }
                UiEvent::TermOutput {
                    cmd,
                    output,
                    exit_code,
                } => {
                    self.term_running = false;
                    self.term_output.push_str(&format!(
                        "$ {cmd}
"
                    ));
                    if !output.is_empty() {
                        self.term_output.push_str(&output);
                        if !output.ends_with('\n') {
                            self.term_output.push('\n');
                        }
                    }
                    if exit_code != 0 {
                        self.term_output.push_str(&format!(
                            "[exit {exit_code}]
"
                        ));
                    }
                    if self.term_output.len() > 80_000 {
                        let cut = self.term_output.len() - 60_000;
                        self.term_output = self.term_output[cut..].to_string();
                    }
                }
                UiEvent::ChatError(err) => {
                    self.streaming = false;
                    self.stream_client = None;
                    if let Some(key) = self.stream_key.take() {
                        self.push_error(key, &err);
                    }
                    self.drain_queue();
                }
                UiEvent::ChatReconnecting { attempt, max } => {
                    // The round keeps running on the hub: show that we are picking the stream
                    // back up instead of looking stuck on "Thinking".
                    self.status = format!("Connection lost · resuming ({attempt}/{max})");
                    self.persist();
                }
            }
        }
        changed
    }
}
