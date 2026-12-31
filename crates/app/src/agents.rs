//! Choice of agent and mode.

use crate::model::{new_session_record, Message, SessionRecord, UiEvent};
use crate::state::State;
use crate::style::LABEL_SM;
use crate::widgets::setting_row;
use ciel_core::protocol::{AgentInfo, AgentStatus, ChatMode};
use rune::{el, row, text, Color, Cursor, El};

/// Whether the user wants this agent in the composer.
pub(crate) fn agent_enabled(enabled: Option<&[String]>, agent: &AgentInfo) -> bool {
    enabled.map_or(agent.is_default, |ids| ids.contains(&agent.id))
}

/// Agents offered in the composer: the enabled ones that still exist, or the hub's own when
/// none of them does (another hub, a renamed profile).
pub(crate) fn offered_agents<'a>(
    agents: &'a [AgentInfo],
    enabled: Option<&[String]>,
) -> Vec<&'a AgentInfo> {
    let list: Vec<_> = agents
        .iter()
        .filter(|a| agent_enabled(enabled, a))
        .collect();
    if list.is_empty() {
        agents.iter().filter(|a| a.is_default).collect()
    } else {
        list
    }
}

/// What the settings say under an agent's name: its description, or how to make it usable.
pub(crate) fn agent_note(a: &AgentInfo) -> String {
    let id = &a.id;
    match a.status {
        AgentStatus::NoKey => format!(
            "Not available: set API_SERVER_KEY in the .env of the \"{id}\" profile on the Hermes machine, then restart Hermes."
        ),
        AgentStatus::KeyRefused => format!(
            "Not available: Hermes refused the API_SERVER_KEY of the \"{id}\" profile. Restart Hermes if the key just changed."
        ),
        AgentStatus::NotServed => "Not available: Hermes does not serve this profile. Turn on gateway.multiplex_profiles in its configuration, then restart it.".to_string(),
        AgentStatus::Offline => "Not available: Hermes did not answer.".to_string(),
        AgentStatus::Ready if !a.workspace_tools => format!(
            "{}Cannot open your shared folders yet. On the Hermes machine: hermes -p {id} mcp add ciel --command ciel --args mcp",
            if a.description.is_empty() {
                String::new()
            } else {
                format!("{}. ", a.description.trim_end_matches('.'))
            }
        ),
        AgentStatus::Ready if a.description.is_empty() => "No description in this profile.".to_string(),
        AgentStatus::Ready => a.description.clone(),
    }
}

/// Layout keys of the composer menus, also what `dropdown_anchor` holds while one is open.
pub(crate) const MODE_PICKER: &str = "composer-mode-picker";
pub(crate) const AGENT_PICKER: &str = "composer-agent-picker";

pub(crate) fn mode_hint(mode: ChatMode) -> &'static str {
    match mode {
        ChatMode::Ask => "Answers, changes nothing",
        ChatMode::Plan => "Prepares a plan, changes nothing",
        ChatMode::Build => "Edits files and runs commands",
    }
}

/// On/off pill of an agent; a locked one shows its state but does not answer.
pub(crate) fn agent_toggle(
    id: &str,
    on: bool,
    locked: bool,
    fg: Color,
    bg: Color,
    border: Color,
) -> El {
    // A locked pill is faded.
    let fg = if locked { fg.alpha(0.35) } else { fg };
    let pill = row()
        .key(format!("agent-toggle-{id}"))
        .role("switch")
        .label(format!("{id}: {}", if on { "on" } else { "off" }))
        .w(34.0)
        .h(20.0)
        .px(3.0)
        .center_y()
        .radius(10.0)
        .fill(if on { fg } else { bg })
        .border(1.0, border);
    let pill = if on { pill.justify_end() } else { pill };
    let pill =
        pill.child(
            el().size(14.0, 14.0)
                .radius(7.0)
                .fill(if on { bg } else { fg.alpha(0.4) }),
        );
    if locked {
        return pill.disabled(true);
    }
    let id = id.to_string();
    pill.cursor(Cursor::Pointer)
        .on_press(move |s: &mut State| s.toggle_agent(&id))
}

/// One row per agent of the Hermes installation, for the settings and the setup assistant.
pub(crate) fn agent_rows(s: &State, fg: Color, muted: Color, bg: Color, border: Color) -> Vec<El> {
    let offered: Vec<&str> = s.offered_agents().iter().map(|a| a.id.as_str()).collect();
    s.agents
        .iter()
        .map(|a| {
            let on = offered.contains(&a.id.as_str());
            let unavailable = !on && a.status != AgentStatus::Ready;
            // The last one stays on.
            let locked = on && offered.len() == 1;
            setting_row(
                &format!("row-agent-{}", a.id),
                &a.id,
                &agent_note(a),
                fg,
                muted,
                if unavailable {
                    el().child(text("Unavailable").font(LABEL_SM).color(muted))
                } else {
                    agent_toggle(&a.id, on, locked, fg, bg, border)
                },
                false,
            )
        })
        .collect()
}

/// Agents of an imaginary installation, one per state the interface has to show.
pub(crate) fn demo_agents(s: &mut State) {
    let mk = |id: &str, description: &str, workspace_tools: bool, status: AgentStatus| AgentInfo {
        id: id.to_string(),
        description: description.to_string(),
        is_default: id == "default",
        workspace_tools,
        status,
    };
    s.dark_override = Some(true);
    s.onboarding = None;
    s.agents = vec![
        mk("default", "General assistant", true, AgentStatus::Ready),
        mk("coder", "Writes and reviews code", true, AgentStatus::Ready),
        mk("research", "Reads the web", false, AgentStatus::Ready),
        mk("writer", "", false, AgentStatus::NoKey),
    ];
    s.agents_supported = Some(true);
    s.agents_hub = s.hub_address().to_string();
    s.enabled_agents = Some(vec!["default".to_string(), "coder".to_string()]);
    let mut rec = new_session_record(None);
    rec.mode = ChatMode::Plan;
    rec.messages = vec![Message {
        id: 0,
        role: "Hermes".to_string(),
        content: "1. Add the field to `config.rs`\n2. Read it in `hub.rs`\n3. Run the tests"
            .to_string(),
        media: Vec::new(),
        tools: Vec::new(),
        reasoning: String::new(),
        duration_s: 3.0,
        output_tokens: 40,
        input_tokens: 900,
        mode: ChatMode::Plan,
        complete: true,
    }];
    s.sessions = vec![rec];
    s.active_session = 0;
}

impl State {
    /// Whether the hub now configured enforces modes; `None` until it said so itself.
    pub(crate) fn modes_supported(&self) -> Option<bool> {
        self.agents_supported
            .filter(|_| self.agents_hub == self.hub_address())
    }

    pub(crate) fn refresh_agents(&mut self) {
        let Some(client) = self.client() else {
            return;
        };
        let hub = self.hub_address().to_string();
        self.agents_loading = true;
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.rt.spawn(async move {
            let res = client.list_agents().await.map_err(|e| e.to_string());
            let _ = tx.send(UiEvent::Agents { hub, res });
            if let Ok(g) = waker.lock() {
                if let Some(w) = g.as_ref() {
                    w();
                }
            }
        });
    }

    pub(crate) fn offered_agents(&self) -> Vec<&AgentInfo> {
        offered_agents(&self.agents, self.enabled_agents.as_deref())
    }

    /// Agent a session talks to; `None` = the hub's own. Until its first message a session
    /// follows the user's choice, which may be known only after it was created.
    pub(crate) fn agent_of(&self, sess: &SessionRecord) -> Option<String> {
        if !sess.messages.is_empty() {
            return sess.agent.clone();
        }
        // An older hub ignores the choice and answers with its own agent.
        if self.modes_supported() == Some(false) {
            return None;
        }
        // A choice made before the agent was turned off no longer counts.
        let last = sess.agent.as_deref().or(self.last_agent.as_deref());
        let offered = self.offered_agents();
        if offered.is_empty() {
            return last.map(String::from);
        }
        offered
            .iter()
            .find(|a| Some(a.id.as_str()) == last)
            .or_else(|| offered.iter().find(|a| a.is_default))
            .or_else(|| offered.first())
            .map(|a| a.id.clone())
    }

    /// Agent of the open session, by name.
    pub(crate) fn current_agent_name(&self) -> String {
        self.agent_of(self.current_session()).unwrap_or_else(|| {
            self.agents
                .iter()
                .find(|a| a.is_default)
                .map_or_else(|| "default".to_string(), |a| a.id.clone())
        })
    }

    /// Adds or removes an agent from the composer; the last one stays.
    pub(crate) fn toggle_agent(&mut self, id: &str) {
        let mut ids: Vec<String> = self.offered_agents().iter().map(|a| a.id.clone()).collect();
        if let Some(pos) = ids.iter().position(|i| i == id) {
            if ids.len() == 1 {
                return;
            }
            ids.remove(pos);
        } else {
            ids.push(id.to_string());
        }
        self.enabled_agents = Some(ids);
        self.persist();
    }

    /// Picks the agent of the open session. A session that already has messages keeps its
    /// agent, whose history it is: the choice then opens a new session in the same folder.
    pub(crate) fn select_agent(&mut self, id: &str) {
        self.dropdown_anchor = None;
        if self.current_agent_name() == id {
            return;
        }
        // A queued prompt counts: it was written for the current agent.
        let sess = self.current_session();
        if !sess.messages.is_empty() || self.prompt_queue.iter().any(|q| q.session == sess.key) {
            self.create_session();
        }
        self.current_session_mut().agent = Some(id.to_string());
        self.last_agent = Some(id.to_string());
        self.persist();
    }

    pub(crate) fn select_mode(&mut self, mode: ChatMode) {
        self.dropdown_anchor = None;
        self.current_session_mut().mode = mode;
        self.persist();
    }

    /// Why a prompt cannot go out in this mode now. An older hub would silently run an Ask or
    /// Plan prompt with every right.
    pub(crate) fn mode_refusal(&self, mode: ChatMode) -> Option<String> {
        if !mode.read_only() || self.modes_supported() == Some(true) {
            return None;
        }
        let label = mode.label();
        Some(if self.modes_supported() == Some(false) {
            format!("this hub is too old for {label} mode. Update Ciel on the Hermes machine, or switch to Build.")
        } else if self.agents_error.is_empty() {
            format!("Checking that the hub supports {label} mode. Send again in a moment.")
        } else {
            format!("the hub did not answer: {}", self.agents_error)
        })
    }
}

#[cfg(test)]
mod agent_tests {
    use crate::agents::{demo_agents, offered_agents};
    use crate::model::{new_session_record, QueuedPrompt, Round, SessionRecord, UiEvent};
    use crate::state::State;
    use ciel_core::config::Config;
    use ciel_core::protocol::{AgentInfo, AgentStatus, ChatEvent, ChatMode};
    use rune::TextEdit;

    fn agent(id: &str, is_default: bool) -> AgentInfo {
        AgentInfo {
            id: id.to_string(),
            description: String::new(),
            is_default,
            workspace_tools: true,
            status: AgentStatus::Ready,
        }
    }

    #[test]
    fn offered_agents_follow_the_choice_and_never_end_up_empty() {
        let all = [agent("main", true), agent("coder", false)];
        let ids = |enabled: Option<&[String]>| -> Vec<String> {
            offered_agents(&all, enabled)
                .iter()
                .map(|a| a.id.clone())
                .collect()
        };
        assert_eq!(ids(None), ["main"]);
        assert_eq!(ids(Some(&["coder".to_string()])), ["coder"]);
        assert_eq!(ids(Some(&["deleted".to_string()])), ["main"]);
    }

    fn round(s: &State, id: u64, session: &str) -> Round {
        Round {
            id,
            session: session.to_string(),
            client: s.client().unwrap(),
            abort: None,
            started: None,
            saved: std::time::Instant::now(),
            status: String::new(),
            approvals: Vec::new(),
        }
    }

    /// Going to another session mid-round must not move the answer, or the queue, there.
    #[test]
    fn a_round_stays_in_its_session() {
        let dir = std::env::temp_dir().join(format!("ciel-app-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &dir);
        std::env::set_var("XDG_STATE_HOME", &dir);
        let mut s = State::new();
        let mut a = new_session_record(None);
        a.key = "a".to_string();
        a.agent = Some("coder".to_string());
        demo_agents(&mut s);
        a.messages = s.sessions[0].messages.clone();
        a.messages[0].content.clear();
        a.messages[0].complete = false;
        let mut b = a.clone();
        b.key = "b".to_string();
        b.agent = None;
        s.sessions = vec![a, b];
        s.rounds = vec![round(&s, 1, "a"), round(&s, 2, "b")];
        s.active_session = 1;

        // Two sessions answer at once, each in its own place.
        let delta = |id: u64, text: &str| {
            let content = text.to_string();
            UiEvent::Round(id, ChatEvent::Delta { content })
        };
        s.tx.send(delta(1, "plan")).unwrap();
        s.tx.send(delta(2, "other")).unwrap();
        s.tx.send(UiEvent::RoundOver(1, Err("lost".to_string())))
            .unwrap();
        // What an ended round still had to say goes nowhere.
        s.tx.send(delta(1, "late")).unwrap();
        s.poll_events();
        assert!(s.sessions[0].messages[0].content.starts_with("plan"));
        assert!(!s.sessions[0].messages[0].content.contains("late"));
        assert_eq!(s.sessions[1].messages[0].content, "other");
        assert!(!s.is_busy("a") && s.streaming_here());

        // A request shows on its own session until it is over; a failed answer can be retried.
        let ask = ChatEvent::Approval {
            id: "x".to_string(),
            command: "rm".to_string(),
            description: String::new(),
            choices: vec!["once".to_string()],
        };
        s.tx.send(UiEvent::Round(2, ask)).unwrap();
        s.poll_events();
        assert!(s.awaits_approval("b") && !s.awaits_approval("a"));
        s.answer_approval("x", "once");
        assert!(s.rounds[0].approvals[0].sending);
        let failed = Err("offline".to_string());
        s.tx.send(UiEvent::ApprovalSent(2, "x".to_string(), failed))
            .unwrap();
        s.poll_events();
        assert!(!s.rounds[0].approvals[0].sending);
        let over = ChatEvent::ApprovalOver {
            id: "x".to_string(),
        };
        s.tx.send(UiEvent::Round(2, over)).unwrap();
        s.poll_events();
        assert!(!s.awaits_approval("b"));

        // Stopping one leaves the other alone.
        s.rounds.push(round(&s, 3, "a"));
        s.stop_open_session();
        assert!(s.is_busy("a") && !s.is_busy("b"));
        s.rounds = vec![round(&s, 4, "b")];
        s.sessions[1].messages[0].content.clear();

        // A queued prompt keeps the agent it was written for.
        s.sessions[1].messages.clear();
        s.last_agent = Some("coder".to_string());
        s.sessions[1].mode = ChatMode::Build;
        s.prompt_input = TextEdit::new("go");
        s.send_prompt();
        s.last_agent = Some("default".to_string());
        assert_eq!(s.prompt_queue[0].agent.as_deref(), Some("coder"));
        // Changing agent then opens another session instead of mixing two in this one.
        let count = s.sessions.len();
        s.select_agent("default");
        assert_eq!(s.sessions.len(), count + 1);
        let queued = s.sessions.iter().find(|x| x.key == "b").unwrap();
        assert_eq!(queued.agent.as_deref(), Some("coder"));
        s.sessions.remove(0);
        s.active_session = 0;
        s.prompt_queue.clear();

        // A failed stop is written in the answer it was about, not in the newer one.
        let mut newer = s.sessions[0].messages[0].clone();
        newer.id = 99;
        newer.content.clear();
        s.sessions[0].messages.push(newer);
        let old = s.sessions[0].messages[0].id;
        s.tx.send(UiEvent::StopFailed("a".to_string(), old, "503".to_string()))
            .unwrap();
        s.poll_events();
        assert!(s.sessions[0].messages[0].content.contains("503"));
        assert!(s.sessions[0].messages[1].content.is_empty());
        s.sessions[0].messages.pop();

        // An Ask prompt the hub cannot vouch for reports it and leaves the queue.
        s.rounds.clear();
        let hub = std::mem::replace(&mut s.hub_url, "http://127.0.0.1:9".to_string());
        let agents = s.agents.clone();
        s.prompt_queue.push_back(QueuedPrompt {
            session: "b".to_string(),
            workspace: None,
            agent: None,
            prompt: "q".to_string(),
            mode: ChatMode::Ask,
        });
        s.tx.send(UiEvent::Agents {
            hub: s.hub_url.clone(),
            res: Err("offline".to_string()),
        })
        .unwrap();
        s.poll_events();
        assert!(s.prompt_queue.is_empty() && s.rounds.is_empty());
        let last = s.sessions[1].messages.last().unwrap();
        assert!(last.content.contains("offline"), "{}", last.content);
        s.hub_url = hub;
        s.agents = agents;

        // Half a plan is not offered for execution; a finished one is.
        s.active_session = 0;
        assert!(!s.plan_ready());
        s.sessions[0].messages[0].complete = true;
        assert!(s.plan_ready());

        // What one hub supports says nothing about another.
        assert!(s.mode_refusal(ChatMode::Ask).is_none());
        s.hub_url = "http://other:1".to_string();
        assert!(s.mode_refusal(ChatMode::Ask).is_some());
        assert!(s.mode_refusal(ChatMode::Build).is_none());

        // A new session follows the user's choice, not the hub's default.
        s.enabled_agents = Some(vec!["coder".to_string()]);
        assert_eq!(
            s.agent_of(&new_session_record(None)).as_deref(),
            Some("coder")
        );

        // Opening a workspace leaves the conversation on screen in its own folder.
        s.rounds.clear();
        s.active_session = 0;
        let (key, folder) = (
            s.sessions[0].key.clone(),
            s.sessions[0].workspace_id.clone(),
        );
        let count = s.sessions.len();
        s.open_workspace("ws".to_string());
        assert_eq!(s.sessions.len(), count + 1);
        assert_eq!(s.current_session().workspace_id.as_deref(), Some("ws"));
        assert!(s.current_session().messages.is_empty());
        let before = s.sessions.iter().find(|x| x.key == key).unwrap();
        assert_eq!(before.workspace_id, folder);
        // A blank conversation is reused rather than piling up.
        s.open_workspace("ws2".to_string());
        assert_eq!(s.sessions.len(), count + 1);
        assert_eq!(s.current_session().workspace_id.as_deref(), Some("ws2"));

        // Settling closes the tab. The session on screen gives way to the next active one.
        let tabs = |s: &State| -> Vec<String> {
            let keys = s.tab_indexes().into_iter();
            keys.map(|i| s.sessions[i].key.clone()).collect()
        };
        let all = tabs(&s);
        assert_eq!(all.len(), count + 1);
        let settled = s.current_session().key.clone();
        s.settle_sessions(&[s.active_session], 1);
        assert_ne!(s.current_session().key, settled);
        assert_eq!(s.current_session().settled_at, None);
        assert!(!tabs(&s).contains(&settled));
        // Read from its shelf, it has a tab for as long as it is on screen.
        let at = s.sessions.iter().position(|x| x.key == settled).unwrap();
        s.click_session(at, false, false);
        assert!(tabs(&s).contains(&settled));
        s.undo_last();
        assert_eq!(tabs(&s), all);
        // A range does not pick up settled sessions, which have no tab.
        s.sessions[1].settled_at = Some(1);
        s.click_session(0, false, false);
        s.click_session(2, true, false);
        assert!(!s.selected_sessions.contains(&1));
        assert!(s.selected_sessions.contains(&0) && s.selected_sessions.contains(&2));
        s.sessions[1].settled_at = None;
        // Settling everything leaves a new session on screen.
        let every: Vec<usize> = (0..s.sessions.len()).collect();
        s.settle_sessions(&every, 1);
        assert_eq!(s.sessions.len(), count + 2);
        assert_eq!(tabs(&s), [s.current_session().key.clone()]);
        assert!(s.current_session().messages.is_empty());

        // Deleting asks first. The latest active session of the same workspace takes over.
        let saved = s.sessions.clone();
        for (i, sess) in s.sessions.iter_mut().enumerate() {
            sess.settled_at = None;
            sess.workspace_id = None;
            sess.updated_at = i as i64;
        }
        let last = s.sessions.len() - 1;
        s.sessions[last].settled_at = Some(1);
        s.sessions[last - 1].workspace_id = Some("elsewhere".to_string());
        let heir = s.sessions[last - 2].key.clone();
        s.active_session = 0;
        let gone = s.current_session().key.clone();
        s.request_delete(&[0]);
        assert_eq!(s.sessions.len(), last + 1);
        s.delete_pending.clear();
        s.delete_pending_sessions();
        assert_eq!(s.sessions.len(), last + 1);
        s.request_delete(&[0]);
        s.delete_pending_sessions();
        assert!(s.sessions.iter().all(|x| x.key != gone));
        assert_eq!(s.current_session().key, heir);
        // Without the question it goes at once, and deleting everything leaves a new session.
        s.confirm_delete = false;
        let every: Vec<usize> = (0..s.sessions.len()).collect();
        s.request_delete(&every);
        assert_eq!(s.sessions.len(), 1);
        assert!(s.current_session().messages.is_empty() && s.current_session().key != heir);
        s.confirm_delete = true;
        s.sessions = saved;
        s.active_session = 0;

        // Writing in a settled session brings it back to the list.
        s.current_session_mut().settled_at = Some(1);
        // A hub that never answers: only the events below count.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        s.hub_url = format!("http://{}", silent.local_addr().unwrap());
        let mut cfg = Config::load().unwrap_or_default();
        cfg.server_url = s.hub_url.clone();
        cfg.save().unwrap();
        s.prompt_input = TextEdit::new("hello");
        s.send_prompt();
        assert_eq!(s.current_session().settled_at, None);

        // Quitting mid-answer: the next process has the partial answer and follows the round.
        let id = s.rounds.last().unwrap().id;
        let key = s.current_session().key.clone();
        let started = || ChatEvent::Started {
            round: "r1".to_string(),
        };
        s.tx.send(delta(id, "half")).unwrap();
        s.poll_events();
        s.persist();
        s.tx.send(UiEvent::Round(id, started())).unwrap();
        s.tx.send(delta(id, "half")).unwrap();
        s.poll_events();
        s.persist();
        let mut again = State::new();
        let at = again.sessions.iter().position(|x| x.key == key).unwrap();
        assert_eq!(again.sessions[at].round.as_deref(), Some("r1"));
        assert_eq!(again.sessions[at].messages.last().unwrap().content, "half");
        assert!(again.is_busy(&key));
        // The answer is told again from its beginning, not appended to what was saved.
        let id = again.rounds.iter().find(|r| r.session == key).unwrap().id;
        again.tx.send(UiEvent::Round(id, started())).unwrap();
        again.tx.send(delta(id, "half and the rest")).unwrap();
        again
            .tx
            .send(UiEvent::RoundOver(id, Ok(Some("sid".to_string()))))
            .unwrap();
        again.poll_events();
        let rec = &again.sessions[at];
        assert_eq!(rec.messages.last().unwrap().content, "half and the rest");
        assert_eq!(
            (rec.round.as_deref(), rec.session_id.as_deref()),
            (None, Some("sid"))
        );
        std::fs::remove_dir_all(dir).ok();
    }

    /// A state file written before agents existed still loads.
    #[test]
    fn old_sessions_load_without_agent_or_mode() {
        let raw = r#"{"key":"k","title":"t","session_id":null,"workspace_id":null,"messages":[]}"#;
        let rec: SessionRecord = serde_json::from_str(raw).unwrap();
        assert_eq!(rec.agent, None);
        assert_eq!(rec.mode, ChatMode::Build);
    }
}
