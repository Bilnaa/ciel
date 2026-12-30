//! First-run setup assistant.

use crate::agents::agent_rows;
use crate::model::{Tab, UiEvent};
use crate::state::State;
use crate::style::{BADGE, BODY, LABEL_SM, TITLE};
use crate::widgets::settings_card;
use crate::workspaces::expand_home;
use ciel_core::client::HubClient;
use ciel_core::config::Config;
use rune::{col, el, row, text, text_input, Color, Cursor, El, ScrollSpec, TextEdit, Tx};

/// Which onboarding field an edit event belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ObField {
    Url,
    Code,
    Folder,
}

/// First-run onboarding: the screens a fresh install shows instead of the chat.
pub(crate) struct Onboarding {
    /// 1 = hub address + pairing code, 2 = folder to share with Hermes, 3 = agents to use
    /// (only when the Hermes installation has several).
    pub(crate) step: u8,
    /// Workspace mounted at step 2, opened when the assistant closes.
    pub(crate) mounted: Option<String>,
    pub(crate) url: TextEdit,
    pub(crate) code: TextEdit,
    pub(crate) folder: TextEdit,
    pub(crate) error: String,
    pub(crate) busy: bool,
}

impl Onboarding {
    pub(crate) fn new(cfg: &Config) -> Self {
        let url = if cfg.server_url.trim().is_empty() {
            "http://127.0.0.1:7790".to_string()
        } else {
            cfg.server_url.trim().to_string()
        };
        let home = std::env::var("HOME").unwrap_or_default();
        // A token already in config (same machine as the hub, written by `ciel init`) means
        // step 1 is done: go straight to the folder to share.
        let step = if cfg.token.trim().is_empty() { 1 } else { 2 };
        Self {
            step,
            mounted: None,
            url: TextEdit::new(&url),
            code: TextEdit::new(""),
            folder: TextEdit::new(&home),
            error: String::new(),
            busy: false,
        }
    }
}

/// What the user typed in the credential field: a short pairing code, or the hub token itself.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PairCredential {
    Code(String),
    Token(String),
}

pub(crate) fn classify_pair_input(raw: &str) -> Option<PairCredential> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let norm = ciel_core::pairing::normalize_code(trimmed);
    if norm.len() == 8 {
        return Some(PairCredential::Code(norm));
    }
    Some(PairCredential::Token(trimmed.to_string()))
}

/// Cleans a hub address typed by hand: trims, drops trailing slashes, adds http:// if bare.
pub(crate) fn normalize_hub_url(raw: &str) -> String {
    let t = raw.trim().trim_end_matches('/');
    if t.is_empty() {
        return String::new();
    }
    if t.contains("://") {
        t.to_string()
    } else {
        format!("http://{t}")
    }
}

/// Resolves a folder path typed by hand: `~` expanded, symlinks canonicalised, checked to be a
/// directory. The error is the sentence shown under the field.
pub(crate) fn check_folder_path(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("Enter a folder path".to_string());
    }
    let expanded = expand_home(raw);
    let canon = std::fs::canonicalize(&expanded).map_err(|e| format!("{raw}: {e}"))?;
    if !canon.is_dir() {
        return Err(format!("{raw} is not a directory"));
    }
    Ok(canon.to_string_lossy().to_string())
}

/// Turns a `HubClient` error code into a sentence the user can act on.
pub(crate) fn describe_pair_error(code: &str) -> String {
    match code {
        "invalid_code" => "Wrong pairing code. Check the code printed by ciel init.".to_string(),
        "too_many_attempts" => "Too many wrong codes. Wait a minute, then try again.".to_string(),
        "pairing_disabled" => {
            "This hub has no pairing code. Run ciel init on the Hermes machine.".to_string()
        }
        other => format!("Pairing failed ({other})."),
    }
}

pub(crate) fn ob_edit(s: &mut State, field: ObField) -> &mut TextEdit {
    let ob = s
        .onboarding
        .get_or_insert_with(|| Onboarding::new(&Config::default()));
    match field {
        ObField::Url => &mut ob.url,
        ObField::Code => &mut ob.code,
        ObField::Folder => &mut ob.folder,
    }
}

/// Full-window setup assistant shown on a fresh install (no token yet) and from Settings.
#[allow(clippy::too_many_arguments)]
pub(crate) fn onboarding_screen(
    s: &State,
    ob: &Onboarding,
    bg: Color,
    border: Color,
    fg: Color,
    muted: Color,
    hover_bg: Color,
    top_inset: f32,
) -> El {
    let step = ob.step;
    let title = if step == 1 {
        "Connect to your hub"
    } else if step == 3 {
        "Choose your agents"
    } else {
        "Share a folder with Hermes"
    };
    let desc = if step == 1 {
        "On the machine that runs Hermes Agent, run \"ciel init\" once. It prints a hub address and a pairing code: enter them below. Ciel tests the connection before saving anything."
    } else if step == 3 {
        "Your Hermes installation has several profiles, each with its own model, instructions and memory. The ones you turn on appear in the composer. You can change this later in Settings."
    } else {
        "Choose a folder on this machine for Hermes to work in. The folder stays here; the hub only reaches it through your active mount."
    };

    let mk_field = |key: &str, placeholder: &str, label: &str, which: ObField| {
        let input = match which {
            ObField::Url => &ob.url,
            ObField::Code => &ob.code,
            ObField::Folder => &ob.folder,
        };
        row()
            .w_full()
            .h(36.0)
            .px(11.0)
            .center_y()
            .radius(7.0)
            .fill(bg)
            .border(1.0, border)
            .clip_x()
            .child(
                text_input(input, BODY)
                    .key(key)
                    .label(label)
                    .single_line()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .placeholder(placeholder, muted)
                    .color(fg)
                    .on_edit(move |s: &mut State| ob_edit(s, which))
                    .on_submit(|s: &mut State, _| {
                        s.onboarding_next();
                    }),
            )
            .on_mount({
                let key = key.to_string();
                move |_s: &mut State, tx: &mut Tx| {
                    // Step 2 arrives with the home folder prefilled: select it so typing replaces it.
                    tx.focus_when_shown(&key, which == ObField::Folder);
                }
            })
    };

    let primary_label = match (step, ob.busy) {
        (1, true) => "Connecting...",
        (1, false) => "Connect",
        (3, _) => "Start",
        (_, true) => "Mounting...",
        (_, false) => "Share folder",
    };
    let primary = el()
        .key("ob-primary")
        .role("button")
        .cursor(Cursor::Pointer)
        .h(32.0)
        .px(16.0)
        .center()
        .radius(6.0)
        .fill(fg)
        .hover(fg.alpha(0.88))
        .on_press(|s: &mut State| {
            s.onboarding_next();
        })
        .child(text(primary_label).font(LABEL_SM).color(bg));

    let mut actions = row()
        .key("ob-actions")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(primary);
    if step == 2 {
        actions = actions.child(
            el().key("ob-skip")
                .role("button")
                .cursor(Cursor::Pointer)
                .h(32.0)
                .px(12.0)
                .center()
                .radius(6.0)
                .hover(hover_bg)
                .on_press(|s: &mut State| s.onboarding_after_folder(None))
                .child(text("Skip for now").font(LABEL_SM).color(muted)),
        );
    }

    let mut body = col()
        .w_full()
        .max_w(460.0)
        .gap(14.0)
        .child(
            text(format!("Ciel setup - step {step}"))
                .key("ob-step")
                .font(BADGE)
                .color(muted),
        )
        .child(text(title).key("ob-title").font(TITLE).color(fg))
        .child(text(desc).key("ob-desc").font(LABEL_SM).color(muted).wrap());

    if step == 1 {
        body = body
            .child(
                col()
                    .key("ob-url-block")
                    .w_full()
                    .gap(6.0)
                    .child(text("Hub address").font(LABEL_SM).color(fg))
                    .child(mk_field(
                        "ob-url",
                        "http://100.64.0.1:7790",
                        "Hub address",
                        ObField::Url,
                    ))
                    .child(
                        text("As printed by \"ciel init\" on the Hermes machine.")
                            .font(BADGE)
                            .color(muted)
                            .w_full()
                            .wrap(),
                    ),
            )
            .child(
                col()
                    .key("ob-code-block")
                    .w_full()
                    .gap(6.0)
                    .child(text("Pairing code (or hub token)").font(LABEL_SM).color(fg))
                    .child(mk_field(
                        "ob-code",
                        "XXXX-XXXX",
                        "Pairing code",
                        ObField::Code,
                    ))
                    .child(
                        text("Eight characters, dashes optional. One code works for every device.")
                            .font(BADGE)
                            .color(muted)
                            .w_full()
                            .wrap(),
                    ),
            );
    } else if step == 3 && s.agents.is_empty() {
        let note = if s.agents_loading {
            "Loading agents...".to_string()
        } else {
            format!("The hub did not list its agents: {}. You can start with its own agent and choose later in Settings.", s.agents_error)
        };
        body = body.child(
            text(note)
                .key("ob-agents-note")
                .font(LABEL_SM)
                .color(fg)
                .w_full()
                .wrap(),
        );
        if !s.agents_loading {
            actions = actions.child(
                el().key("ob-retry")
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .h(32.0)
                    .px(12.0)
                    .center()
                    .radius(6.0)
                    .hover(hover_bg)
                    .on_press(|s: &mut State| s.refresh_agents())
                    .child(text("Try again").font(LABEL_SM).color(muted)),
            );
        }
    } else if step == 3 {
        body = body.child(
            settings_card(
                "ob-agents",
                hover_bg,
                border,
                agent_rows(s, fg, muted, bg, border),
            )
            .shrink()
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            }),
        );
    } else {
        let mut folder_block = col()
            .key("ob-folder-block")
            .w_full()
            .gap(6.0)
            .child(text("Folder to share with Hermes").font(LABEL_SM).color(fg))
            .child(mk_field(
                "ob-folder",
                "~/dev/project",
                "Folder to share",
                ObField::Folder,
            ))
            .child(
                text("Absolute path or ~/..., for example ~/dev or ~/code.")
                    .font(BADGE)
                    .color(muted)
                    .w_full()
                    .wrap(),
            );
        if cfg!(target_os = "macos") {
            // Desktop and Documents usually live in iCloud Drive on macOS; two writers on the
            // same folder is how files get duplicated or lost.
            folder_block = folder_block.child(
                el().key("ob-icloud")
                    .w_full()
                    .px(12.0)
                    .py(9.0)
                    .radius(7.0)
                    .fill(hover_bg)
                    .border(1.0, border)
                    .child(
                        text("Avoid folders synced with iCloud Drive (Desktop, Documents, or anything under iCloud Drive in Finder). Two programs writing the same files is how work gets duplicated or lost.")
                            .font(LABEL_SM)
                            .color(fg)
                            .w_full()
                            .wrap(),
                    ),
            );
        }
        body = body.child(folder_block);
    }

    if !ob.error.is_empty() {
        body = body.child(
            el().key("ob-error")
                .w_full()
                .px(12.0)
                .py(9.0)
                .radius(7.0)
                .fill(Color::srgb(0xB83D3D).alpha(0.16))
                .child(text(&ob.error).font(LABEL_SM).color(fg).w_full().wrap()),
        );
    }

    body = body.child(actions);
    if step == 3 {
        // The list gives way and scrolls, so the button stays in a short window.
        let window_h = rune::memo::layout_size("onboarding").map_or(460.0, |z| z[1]);
        body = body.max_h((window_h - 40.0 - top_inset).max(200.0));
    }

    el().key("onboarding")
        .w_full()
        .h_full()
        .fill(bg)
        .px(24.0)
        .pt(20.0 + top_inset)
        .pb(20.0)
        .center()
        .child(body)
}

impl State {
    /// Onboarding step 1: test the hub, exchange the pairing code for the token, save it.
    pub(crate) fn onboarding_connect(&mut self) {
        let Some(ob) = self.onboarding.as_mut() else {
            return;
        };
        if ob.busy {
            return;
        }
        let url = normalize_hub_url(&ob.url.text);
        if url.is_empty() {
            ob.error = "Enter the hub address shown by ciel init.".to_string();
            return;
        }
        let Some(cred) = classify_pair_input(&ob.code.text) else {
            ob.error = "Enter the pairing code or token shown by ciel init.".to_string();
            return;
        };
        ob.busy = true;
        ob.error.clear();
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.rt.spawn(async move {
            let res: Result<(String, String), String> = async {
                let probe = HubClient::new(url.clone(), String::new());
                if probe.health().await.is_err() {
                    return Err(format!(
                        "Cannot reach the hub at {url}. Check the address, and that ciel serve is running there."
                    ));
                }
                let token = match cred {
                    PairCredential::Code(code) => probe
                        .pair(&code)
                        .await
                        .map_err(|e| describe_pair_error(&e.to_string()))?,
                    PairCredential::Token(t) => t,
                };
                let authed = HubClient::new(url.clone(), token.clone());
                authed.list_workspaces().await.map_err(|_| {
                    "The hub refused that token. Use the pairing code or token from ciel init."
                        .to_string()
                })?;
                Ok((url, token))
            }
            .await;
            let _ = tx.send(UiEvent::Paired(res));
            if let Ok(g) = waker.lock() {
                if let Some(w) = g.as_ref() {
                    w();
                }
            }
        });
    }

    /// Onboarding step 2: mount the chosen folder on the hub.
    pub(crate) fn onboarding_mount(&mut self) {
        let Some(ob) = self.onboarding.as_mut() else {
            return;
        };
        if ob.busy {
            return;
        }
        match check_folder_path(&ob.folder.text) {
            Ok(path) => {
                ob.busy = true;
                ob.error.clear();
                self.mount_path(path);
            }
            Err(e) => ob.error = e,
        }
    }

    /// Shows a failed step 2 mount in the assistant and gives its button back.
    pub(crate) fn onboarding_mount_failed(&mut self, error: &str) {
        if let Some(ob) = self.onboarding.as_mut().filter(|o| o.step == 2 && o.busy) {
            ob.busy = false;
            ob.error = error.to_string();
        }
    }

    /// After the folder step: choose the agents when there is a choice, else straight to the chat.
    pub(crate) fn onboarding_after_folder(&mut self, mounted: Option<String>) {
        if self.agents.len() > 1 || self.modes_supported().is_none() {
            if let Some(ob) = self.onboarding.as_mut() {
                ob.step = 3;
                ob.busy = false;
                ob.error.clear();
                ob.mounted = mounted;
                return;
            }
        }
        self.finish_onboarding(mounted);
    }

    /// The main button of the current step (also Enter).
    pub(crate) fn onboarding_next(&mut self) {
        match self.onboarding.as_ref().map(|o| o.step) {
            Some(1) => self.onboarding_connect(),
            Some(2) => self.onboarding_mount(),
            Some(_) => {
                let mounted = self.onboarding.as_mut().and_then(|o| o.mounted.take());
                self.finish_onboarding(mounted);
            }
            None => {}
        }
    }

    /// Leaves the setup assistant; after a mounted folder, open a first chat in it.
    pub(crate) fn finish_onboarding(&mut self, mounted: Option<String>) {
        self.onboarding = None;
        self.setup_done = true;
        self.persist();
        self.tab = Tab::Chat;
        if let Some(id) = mounted {
            let sess = self.current_session_mut();
            let empty = sess.session_id.is_none() && sess.messages.is_empty();
            if empty {
                // The fresh "New session" tab becomes the first chat in the shared folder.
                self.select_workspace(Some(id));
            } else {
                self.active_workspace = Some(id);
                self.create_session_in(self.active_workspace.clone());
            }
        }
    }

    /// Re-opens the assistant from Settings, prefilled with the current inputs.
    pub(crate) fn open_onboarding(&mut self) {
        let mut ob = Onboarding::new(&Config::default());
        let url = self.server_input.text.trim();
        if !url.is_empty() {
            ob.url = TextEdit::new(url);
        }
        let token = self.token_input.text.trim();
        if !token.is_empty() {
            ob.code = TextEdit::new(token);
            ob.step = 2;
        }
        self.onboarding = Some(ob);
    }
}

#[cfg(test)]
mod browse_tests {
    use crate::onboarding::{classify_pair_input, normalize_hub_url, PairCredential};
    use crate::workspaces::dir_browse;

    #[test]
    fn browse_lists_subdirectories_and_filters() {
        let base = std::env::temp_dir().join(format!("hd-browse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("Alpha")).unwrap();
        std::fs::create_dir_all(base.join("beta")).unwrap();
        std::fs::create_dir_all(base.join(".hidden")).unwrap();
        std::fs::write(base.join("not-a-dir.txt"), "x").unwrap();
        let root = format!("{}/", base.display());

        let browse = dir_browse(&root).unwrap();
        assert_eq!(browse.dir_text, root);
        assert_eq!(browse.filter, "");
        assert_eq!(
            browse.entries,
            vec!["Alpha".to_string(), "beta".to_string()]
        );

        // A trailing segment filters by substring and keeps the parent link.
        let filtered = dir_browse(&format!("{}al", root)).unwrap();
        assert_eq!(filtered.dir_text, root);
        assert_eq!(filtered.filter, "al");
        assert_eq!(filtered.entries, vec!["Alpha".to_string()]);
        assert_eq!(
            filtered.parent_text.as_deref(),
            base.parent()
                .map(|p| format!("{}/", p.display()))
                .as_deref()
        );

        // Hidden folders only show when the filter starts with a dot.
        let hidden = dir_browse(&format!("{}.", root)).unwrap();
        assert_eq!(hidden.entries, vec![".hidden".to_string()]);

        // The home folder has no parent link, plain text is not a path.
        assert!(dir_browse("~/").unwrap().parent_text.is_none());
        assert!(dir_browse("dev").is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn pairing_input_splits_codes_from_tokens() {
        assert_eq!(
            classify_pair_input("abcd-efgh"),
            Some(PairCredential::Code("ABCDEFGH".to_string()))
        );
        assert_eq!(
            classify_pair_input("  ABCD EFGH "),
            Some(PairCredential::Code("ABCDEFGH".to_string()))
        );
        let token = "L4YyALHaX2bssu6JZyAkozGkmfMY676O";
        assert_eq!(
            classify_pair_input(token),
            Some(PairCredential::Token(token.to_string()))
        );
        assert_eq!(classify_pair_input("   "), None);
    }

    #[test]
    fn hub_urls_are_trimmed_and_get_a_scheme() {
        assert_eq!(
            normalize_hub_url(" 100.64.0.1:7790/ "),
            "http://100.64.0.1:7790"
        );
        assert_eq!(
            normalize_hub_url("https://hub.example.com:7792//"),
            "https://hub.example.com:7792"
        );
        assert_eq!(normalize_hub_url("   "), "");
    }
}
