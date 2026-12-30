//! Shared folders: mounting, picking, linking and browsing.

use crate::model::{Tab, UiEvent};
use crate::onboarding::check_folder_path;
use crate::state::State;
use ciel_core::client::run_mount_loop;
use ciel_core::executor::Executor;
use ciel_core::protocol::{CallRequest, RegisterRequest, WorkspaceInfo};
use rune::TextEdit;
use serde::Deserialize;
use std::path::PathBuf;
use tokio::sync::watch;

pub(crate) fn run_git(root: &str, args: &[&str]) -> String {
    match std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
    {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).into_owned(),
        Ok(o) => String::from_utf8_lossy(&o.stderr).into_owned(),
        Err(e) => format!("git unavailable: {e}"),
    }
}

/// A repository or folder the mount found under a workspace root.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct RepoRow {
    pub(crate) name: String,
    pub(crate) state: String,
}

/// Deterministic project icon discovery:
/// 1) Explicit root overrides (.ciel.png, icon.png, logo.png)
/// 2) Standard web/mobile/desktop icon paths at root
/// 3) Multi-repo folder (e.g. ~/dev/Mejiro): 1-level scan with priority order
///    (mobile, app, web, landing, frontend, client, desktop, then alphabetical).
pub(crate) fn find_icon_in_dir(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    const CANDIDATES: &[&str] = &[
        ".ciel.png",
        "icon.png",
        "logo.png",
        "favicon.png",
        "favicon.ico",
        "public/favicon.png",
        "public/favicon.ico",
        "public/icon.png",
        "public/logo.png",
        "app/icon.png",
        "app/favicon.ico",
        "src/app/icon.png",
        "src/app/favicon.ico",
        "assets/icon.png",
        "assets/images/icon.png",
        "assets/logo.png",
        "static/favicon.png",
        "android/app/src/main/res/mipmap-xxxhdpi/ic_launcher.png",
        "composeApp/src/androidMain/res/mipmap-xxxhdpi/ic_launcher.png",
        "shared/src/commonMain/resources/icon.png",
    ];
    for rel in CANDIDATES {
        let p = dir.join(rel);
        if p.is_file() {
            return Some(p);
        }
    }
    // iOS AppIcon.appiconset
    for xc in [
        "ios/Runner/Assets.xcassets/AppIcon.appiconset",
        "iosApp/iosApp/Assets.xcassets/AppIcon.appiconset",
        "Assets.xcassets/AppIcon.appiconset",
    ] {
        let appicon = dir.join(xc);
        if let Ok(rd) = std::fs::read_dir(&appicon) {
            let mut pngs: Vec<std::path::PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("png"))
                .collect();
            pngs.sort();
            if let Some(first) = pngs.into_iter().next() {
                return Some(first);
            }
        }
    }
    None
}

pub(crate) fn discover_project_icon(root: &str) -> Option<std::path::PathBuf> {
    let base = std::path::Path::new(root);
    if !base.is_dir() {
        return None;
    }
    if let Some(p) = find_icon_in_dir(base) {
        return Some(p);
    }
    let Ok(rd) = std::fs::read_dir(base) else {
        return None;
    };
    let mut subdirs: Vec<std::path::PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            if !p.is_dir() {
                return false;
            }
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            !name.starts_with('.')
                && !matches!(
                    name,
                    "node_modules" | "target" | "build" | "dist" | "vendor"
                )
        })
        .collect();
    const PRIORITY: &[&str] = &[
        "mobile", "app", "web", "landing", "frontend", "client", "desktop",
    ];
    subdirs.sort_by(|a, b| {
        let na = a
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let nb = b
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let pa = PRIORITY
            .iter()
            .position(|&k| k == na)
            .unwrap_or(PRIORITY.len());
        let pb = PRIORITY
            .iter()
            .position(|&k| k == nb)
            .unwrap_or(PRIORITY.len());
        pa.cmp(&pb).then_with(|| na.cmp(&nb))
    });
    for sub in subdirs {
        if let Some(p) = find_icon_in_dir(&sub) {
            return Some(p);
        }
    }
    None
}

pub(crate) fn load_project_pixels(root: &str) -> Option<rune::Pixels> {
    let path = discover_project_icon(root)?;
    let img = image::open(&path).ok()?;
    let resized = img.resize_to_fill(64, 64, image::imageops::FilterType::Lanczos3);
    let rgba = resized.to_rgba8();
    Some(rune::Pixels::from_rgba(
        rgba.width(),
        rgba.height(),
        rgba.into_raw(),
    ))
}

/// Replace the path field's text with the caret at the end, editing the TextEdit in place so
/// the runtime's focus on the field survives a click in the folder list.
pub(crate) fn set_path_field(field: &mut TextEdit, text: &str) {
    field.text = text.to_string();
    let end = field.text.len();
    field.set_caret(end);
}

/// Expand a leading `~` the way a shell would; everything else is taken as given.
pub(crate) fn expand_home(raw: &str) -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    if raw == "~" {
        return PathBuf::from(home);
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(raw)
}

/// T3 Code's folder browse rules (packages/client-runtime/src/state/projects.ts): a field
/// value that is a path (`/`, `~/`, `./`, `../`) lists its subdirectories. The text up to the
/// last separator is the directory shown, the rest filters the entries by substring.
pub(crate) struct DirBrowse {
    /// Directory shown, with its trailing separator (`~/dev/`).
    pub(crate) dir_text: String,
    /// Parent directory text, `None` at the home or the root.
    pub(crate) parent_text: Option<String>,
    /// Text typed after the last separator.
    pub(crate) filter: String,
    /// Subdirectories, sorted; hidden ones only when the filter starts with a dot.
    pub(crate) entries: Vec<String>,
}

pub(crate) fn dir_browse(input: &str) -> Option<DirBrowse> {
    let trimmed = input.trim();
    let browsing = trimmed.starts_with('/')
        || trimmed.starts_with("~/")
        || trimmed.starts_with("./")
        || trimmed.starts_with("../");
    if !browsing {
        return None;
    }
    let (dir_text, filter) = if trimmed.ends_with('/') {
        (trimmed.to_string(), String::new())
    } else {
        match trimmed.rfind('/') {
            Some(i) => (trimmed[..=i].to_string(), trimmed[i + 1..].to_string()),
            None => (trimmed.to_string(), String::new()),
        }
    };
    let parent_text = if dir_text.starts_with("~/")
        || dir_text.starts_with("./")
        || dir_text.starts_with("../")
    {
        None
    } else {
        let body = dir_text.strip_suffix('/').unwrap_or(&dir_text);
        body.rfind('/').map(|i| body[..=i].to_string())
    };
    let dir = expand_home(&dir_text);
    let show_hidden = filter.starts_with('.');
    let lower = filter.to_lowercase();
    let mut entries: Vec<String> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|n| show_hidden || !n.starts_with('.'))
                .filter(|n| lower.is_empty() || n.to_lowercase().contains(&lower))
                .collect()
        })
        .unwrap_or_default();
    entries.sort_by_key(|a| a.to_lowercase());
    Some(DirBrowse {
        dir_text,
        parent_text,
        filter,
        entries,
    })
}

impl State {
    /// Announces again every workspace the previous run had mounted, keeping its id so the
    /// sessions that point at it stay attached to the same folder.
    pub(crate) fn remount_saved(&mut self, saved: &[WorkspaceInfo]) {
        for ws in saved {
            let path = PathBuf::from(&ws.root);
            if !path.is_dir() {
                continue;
            }
            let executor = match Executor::new(path, ws.read_only, ws.no_exec) {
                Ok(ex) => ex,
                Err(_) => continue,
            };
            let req = RegisterRequest {
                id: Some(ws.id.clone()),
                name: ws.name.clone(),
                host: ws.host.clone(),
                os: ws.os.clone(),
                root: ws.root.clone(),
                read_only: ws.read_only,
                no_exec: ws.no_exec,
                folders: Vec::new(),
            };
            self.remounting.insert(ws.id.clone());
            self.start_mount(req, executor);
        }
    }

    pub(crate) fn open_picker(&mut self) {
        self.picker_open = true;
        self.picker_query = TextEdit::new("");
        self.picker_index = 0;
        if self.workspaces.is_empty() {
            self.refresh_workspaces();
        }
    }

    pub(crate) fn close_picker(&mut self) {
        self.picker_open = false;
    }

    pub(crate) fn open_dropdown(&mut self, anchor: &'static str) {
        self.dropdown_anchor = if self.dropdown_anchor == Some(anchor) {
            None
        } else {
            Some(anchor)
        };
    }

    pub(crate) fn select_workspace(&mut self, workspace_id: Option<String>) {
        self.active_workspace = workspace_id.clone();
        self.current_session_mut().workspace_id = workspace_id;
        self.picker_open = false;
        self.dropdown_anchor = None;
        self.tab = Tab::Chat;
        self.persist();
    }

    pub(crate) fn active_workspace_info(&self) -> Option<&WorkspaceInfo> {
        let id = self.active_workspace.as_deref()?;
        self.workspaces.iter().find(|w| w.id == id)
    }

    pub(crate) fn filtered_workspaces(&self) -> Vec<WorkspaceInfo> {
        let q = self.picker_query.text.trim().to_lowercase();
        self.workspaces
            .iter()
            .filter(|w| {
                q.is_empty()
                    || w.name.to_lowercase().contains(&q)
                    || w.host.to_lowercase().contains(&q)
                    || w.os.to_lowercase().contains(&q)
                    || w.root.to_lowercase().contains(&q)
            })
            .cloned()
            .collect()
    }

    pub(crate) fn local_root(&self) -> Option<String> {
        let root = self.active_workspace_info()?.root.clone();
        std::path::Path::new(&root).is_dir().then_some(root)
    }

    pub(crate) fn refresh_workspaces(&mut self) {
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

    pub(crate) fn mount_local(&mut self) {
        let raw = self.mount_input.text.trim().to_string();
        self.mount_path(raw);
    }

    /// Rename a workspace: the label is stored on the hub (like T3's custom project title),
    /// so every client shows it and a reconnect no longer resets it to the folder name.
    pub(crate) fn apply_rename(&mut self) {
        let name = self.rename_input.text.trim().to_string();
        if name.is_empty() {
            self.rename_error = "Enter a name".to_string();
            return;
        }
        let Some(id) = self.rename_target.clone() else {
            self.rename_open = false;
            return;
        };
        let Some(client) = self.client() else {
            self.status = "Missing server URL".to_string();
            return;
        };
        self.rename_open = false;
        self.rename_target = None;
        self.rename_error.clear();
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.rt.spawn(async move {
            let res = client
                .rename_workspace(&id, &name)
                .await
                .map(|_| name)
                .map_err(|e| e.to_string());
            let _ = tx.send(UiEvent::RenameDone(res));
            if let Ok(g) = waker.lock() {
                if let Some(w) = g.as_ref() {
                    w();
                }
            }
        });
        self.refresh_workspaces();
    }

    /// Ask the workspace's mount for the repositories under its root (one level, `.git`
    /// folders), the way T3 Code discovers them without anyone adding them.
    pub(crate) fn load_workspace_repos(&mut self) {
        let Some(id) = self.folders_target.clone() else {
            return;
        };
        let Some(client) = self.client() else {
            return;
        };
        self.folder_repos.clear();
        self.folder_repos_loading = true;
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.rt.spawn(async move {
            let req = CallRequest {
                op: "repos".to_string(),
                args: serde_json::json!({}),
                timeout: 30,
            };
            let res = match client.call_workspace(&id, &req).await {
                Ok(v) => {
                    if v.get("ok").and_then(|o| o.as_bool()) == Some(true) {
                        v.pointer("/data/repositories")
                            .cloned()
                            .and_then(|r| serde_json::from_value::<Vec<RepoRow>>(r).ok())
                            .ok_or_else(|| "unexpected scan reply".to_string())
                    } else {
                        Err(v
                            .get("error")
                            .and_then(|e| e.as_str())
                            .unwrap_or("scan failed")
                            .to_string())
                    }
                }
                Err(e) => Err(e.to_string()),
            };
            let _ = tx.send(UiEvent::ReposDone(res));
            if let Ok(g) = waker.lock() {
                if let Some(w) = g.as_ref() {
                    w();
                }
            }
        });
    }

    /// Push the edited list of linked folders to the hub, which hands it to the workspace's
    /// mount on its next heartbeat.
    pub(crate) fn save_linked_folders(&mut self) {
        let Some(id) = self.folders_target.clone() else {
            return;
        };
        let list = self.folders_draft.clone();
        let Some(client) = self.client() else {
            self.status = "Missing server URL".to_string();
            return;
        };
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.rt.spawn(async move {
            let res = client
                .set_workspace_folders(&id, &list)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(UiEvent::FoldersDone(res));
            if let Ok(g) = waker.lock() {
                if let Some(w) = g.as_ref() {
                    w();
                }
            }
        });
        self.refresh_workspaces();
    }

    pub(crate) fn add_linked_folder(&mut self, raw: &str) {
        let p = raw.trim().trim_end_matches('/').to_string();
        if p.is_empty() {
            return;
        }
        if !p.starts_with('/') {
            self.folders_error = "Enter an absolute folder path".to_string();
            return;
        }
        let root = self
            .workspaces
            .iter()
            .find(|w| Some(&w.id) == self.folders_target.as_ref())
            .map(|w| w.root.trim_end_matches('/').to_string())
            .unwrap_or_default();
        if p == root || root.starts_with(&format!("{p}/")) {
            self.folders_error = "That folder is already inside the workspace root".to_string();
            return;
        }
        if self.folders_draft.contains(&p) {
            self.folders_error = "Already linked".to_string();
            return;
        }
        self.folders_draft.push(p);
        self.folders_error.clear();
        self.folders_input = TextEdit::new("");
        self.save_linked_folders();
    }

    pub(crate) fn remove_linked_folder(&mut self, path: &str) {
        self.folders_draft.retain(|f| f != path);
        self.folders_error.clear();
        self.save_linked_folders();
    }

    /// Create a workspace from any folder path on this machine: the path is resolved (`~`
    /// expanded, symlinks canonicalised), checked to be a directory, then registered with the
    /// hub and served by a mount loop exactly like `ciel connect <dir>`.
    pub(crate) fn create_workspace_from_path(&mut self) {
        match check_folder_path(&self.new_ws_input.text) {
            Ok(path) => {
                self.new_ws_error.clear();
                self.new_ws_open = false;
                self.mount_path(path);
            }
            Err(e) => self.new_ws_error = e,
        }
    }

    pub(crate) fn mount_path(&mut self, raw: String) {
        if raw.is_empty() {
            self.status = "Enter a folder path to mount".to_string();
            return;
        }
        let path = PathBuf::from(&raw);
        let executor = match Executor::new(path.clone(), false, false) {
            Ok(ex) => ex,
            Err(e) => {
                self.status = format!("Mount failed: {e}");
                self.onboarding_mount_failed(&format!("Mount failed: {e}"));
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
            folders: Vec::new(),
        };
        self.start_mount(req, executor);
    }

    /// Announces a mount to the hub and serves it until the app closes. Mounts live side
    /// by side: mounting a second folder never stops the first.
    pub(crate) fn start_mount(&mut self, req: RegisterRequest, executor: Executor) {
        let Some(client) = self.client() else {
            self.status = "Configure server URL first".to_string();
            self.onboarding_mount_failed("Configure server URL first");
            return;
        };
        let (stop_tx, stop_rx) = watch::channel(false);
        self.mount_stops.push(stop_tx);
        self.status = "Mounting folder...".to_string();
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.rt.spawn(async move {
            match client.register(&req).await {
                Ok(ws) => {
                    let ws_id = ws.id.clone();
                    let ws_name = ws.name.clone();
                    let _ = tx.send(UiEvent::Mounted(Ok(ws)));
                    if let Ok(g) = waker.lock() {
                        if let Some(w) = g.as_ref() {
                            w();
                        }
                    }
                    run_mount_loop(client, ws_id, executor, ws_name, stop_rx).await;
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
}
