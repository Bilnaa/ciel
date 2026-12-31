//! Prompts sent to the agent and the answers streamed back.

use crate::activity::tool_running_label;
use crate::model::{
    now_ts, split_media, Approval, MediaState, Message, QueuedPrompt, Round, ToolStep, UiEvent,
};
use crate::state::State;
use ciel_core::client::HubClient;
use ciel_core::config::Config;
use ciel_core::protocol::{ChatEvent, ChatMode, ChatRequest};
use rune::{TextEdit, Waker};
use std::collections::HashSet;
use std::sync::Mutex;

/// How often an answer being written is saved.
const SAVE_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

/// Asks the window for a frame.
fn wake(waker: &Mutex<Option<Waker>>) {
    if let Ok(g) = waker.lock() {
        if let Some(w) = g.as_ref() {
            w();
        }
    }
}

impl State {
    /// Whether a round is running in this session.
    pub(crate) fn is_busy(&self, session: &str) -> bool {
        self.rounds.iter().any(|r| r.session == session)
    }

    /// Whether the agent of this session waits for the user's word.
    pub(crate) fn awaits_approval(&self, session: &str) -> bool {
        self.rounds
            .iter()
            .any(|r| r.session == session && !r.approvals.is_empty())
    }

    pub(crate) fn busy_sessions(&self) -> HashSet<String> {
        self.rounds.iter().map(|r| r.session.clone()).collect()
    }

    /// The round of the open session.
    pub(crate) fn round_here(&self) -> Option<&Round> {
        let key = &self.current_session().key;
        self.rounds.iter().find(|r| r.session == *key)
    }

    pub(crate) fn streaming_here(&self) -> bool {
        self.round_here().is_some()
    }

    /// Prompts the open session has waiting.
    pub(crate) fn queued_here(&self) -> usize {
        let key = &self.current_session().key;
        self.prompt_queue
            .iter()
            .filter(|q| q.session == *key)
            .count()
    }

    /// Whether the open session ends on a plan the user can have carried out.
    pub(crate) fn plan_ready(&self) -> bool {
        !self.streaming_here()
            && self.queued_here() == 0
            && self.current_session().messages.last().is_some_and(|m| {
                m.role == "Hermes"
                    && m.mode == ChatMode::Plan
                    && m.complete
                    && !m.content.trim().is_empty()
            })
    }

    pub(crate) fn run_plan(&mut self) {
        if !self.plan_ready() {
            return;
        }
        let sess = self.current_session_mut();
        sess.mode = ChatMode::Build;
        // The folder the plan is about, whatever else was opened since.
        let item = QueuedPrompt {
            session: sess.key.clone(),
            workspace: sess.workspace_id.clone(),
            agent: sess.agent.clone(),
            prompt: "Carry out the plan above.".to_string(),
            mode: ChatMode::Build,
        };
        self.active_workspace = item.workspace.clone();
        self.submit(item);
    }

    /// Sends a prompt, or queues it behind what its session is already doing.
    pub(crate) fn submit(&mut self, item: QueuedPrompt) {
        let waiting = self.prompt_queue.iter().any(|q| q.session == item.session);
        if waiting || self.is_busy(&item.session) {
            self.prompt_queue.push_back(item);
        } else {
            self.dispatch_prompt(item);
        }
    }

    /// Position of the first prompt that is next in a session free to take it.
    pub(crate) fn next_queued(&self, ok: impl Fn(&QueuedPrompt) -> bool) -> Option<usize> {
        let mut taken = self.busy_sessions();
        self.prompt_queue
            .iter()
            .position(|q| taken.insert(q.session.clone()) && ok(q))
    }

    pub(crate) fn dispatch_queued(&mut self, at: usize) {
        if let Some(item) = self.prompt_queue.remove(at) {
            self.dispatch_prompt(item);
        }
    }

    /// Sends what every free session has queued next, if the hub can take it.
    pub(crate) fn drain_queue(&mut self) {
        // Not known yet: the answer about agents resumes the queue. A definite refusal is
        // written in the session, so it does not hold back the prompts behind it.
        let unknown = self.modes_supported().is_none();
        while let Some(at) = self.next_queued(|q| !(unknown && q.mode.read_only())) {
            self.dispatch_queued(at);
        }
        if unknown && !self.agents_loading && self.next_queued(|_| true).is_some() {
            self.refresh_agents();
        }
    }

    pub(crate) fn send_prompt(&mut self) {
        let prompt = self.prompt_input.text.trim().to_string();
        if prompt.is_empty() {
            return;
        }
        let sess = self.current_session();
        let (session, mode) = (sess.key.clone(), sess.mode);
        if let Some(why) = self.mode_refusal(mode) {
            self.status = format!("Error: {why}");
            self.error_session = Some(session);
            self.refresh_agents();
            return;
        }
        self.prompt_input = TextEdit::new("");
        let agent = self.agent_of(self.current_session());
        self.current_session_mut().agent = agent.clone();
        let item = QueuedPrompt {
            session,
            workspace: self.active_workspace.clone(),
            agent,
            prompt,
            mode,
        };
        self.submit(item);
    }

    /// Stops the round of the open session.
    pub(crate) fn stop_open_session(&mut self) {
        let key = self.current_session().key.clone();
        self.stop_session(&key);
    }

    /// Stops a session's round, in Hermes too, and drops what the session had queued.
    pub(crate) fn stop_session(&mut self, key: &str) {
        self.prompt_queue.retain(|q| q.session != key);
        let Some(at) = self.rounds.iter().position(|r| r.session == key) else {
            return;
        };
        let round = self.rounds.remove(at);
        self.forget_round(key);
        if let Some(abort) = round.abort {
            abort.abort();
        }
        let message = self.answer_of(key).map_or(0, |m| m.id);
        let key = round.session;
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.rt.spawn(async move {
            if let Err(e) = round.client.stop_chat(&key).await {
                let _ = tx.send(UiEvent::StopFailed(key, message, e.to_string()));
                wake(&waker);
            }
        });
        self.persist();
    }

    /// The session's answer is over: a restart has nothing to pick up.
    fn forget_round(&mut self, key: &str) {
        if let Some(sess) = self.sessions.iter_mut().find(|s| s.key == key) {
            sess.round = None;
        }
    }

    /// Picks up the answers the previous process left unfinished: the hub went on without it.
    pub(crate) fn resume_rounds(&mut self) {
        let Some(client) = self.client() else {
            return;
        };
        let left: Vec<(String, String)> = self
            .sessions
            .iter()
            .filter_map(|s| Some((s.key.clone(), s.round.clone()?)))
            .collect();
        for (session, round) in left {
            self.last_round += 1;
            let id = self.last_round;
            let tx = self.tx.clone();
            let waker = self.waker.clone();
            let hub = client.clone();
            let handle = self.rt.spawn(async move {
                let res = hub
                    .resume_chat(&round, |ev| {
                        let _ = tx.send(UiEvent::Round(id, ev));
                        wake(&waker);
                    })
                    .await;
                let _ = tx.send(UiEvent::RoundOver(id, res.map_err(|e| e.to_string())));
                wake(&waker);
            });
            self.rounds.push(Round {
                id,
                session,
                client: client.clone(),
                abort: Some(handle.abort_handle()),
                started: None,
                saved: std::time::Instant::now(),
                status: "Resuming".to_string(),
                approvals: Vec::new(),
            });
        }
    }

    /// Last message of a session, the one its round writes; `None` once it was closed.
    fn answer_of(&mut self, key: &str) -> Option<&mut Message> {
        let sess = self.sessions.iter_mut().find(|s| s.key == key)?;
        sess.messages.last_mut()
    }

    pub(crate) fn dispatch_prompt(&mut self, item: QueuedPrompt) {
        let QueuedPrompt {
            session,
            workspace: ws,
            agent,
            prompt,
            mode,
        } = item;
        let Some(client) = self.client() else {
            self.status = "Configure server URL in Settings".to_string();
            return;
        };
        let Some(idx) = self.sessions.iter().position(|s| s.key == session) else {
            return;
        };
        let (session_key, session_id, agent) = {
            let sess = &mut self.sessions[idx];
            // The history belongs to the agent that wrote it.
            let agent = if sess.messages.is_empty() {
                agent
            } else {
                sess.agent.clone()
            };
            sess.agent = agent.clone();
            if sess.messages.is_empty() {
                sess.title = prompt.chars().take(34).collect();
            }
            // Writing in a settled or snoozed session brings it back to the active list.
            sess.settled_at = None;
            sess.snoozed_until = None;
            sess.updated_at = now_ts();
            sess.round = None;
            sess.workspace_id = ws.clone();
            let next_id = sess.messages.len();
            let message = |id: usize, role: &str, content: String| Message {
                id,
                role: role.to_string(),
                content,
                media: Vec::new(),
                tools: Vec::new(),
                reasoning: String::new(),
                duration_s: 0.0,
                output_tokens: 0,
                input_tokens: 0,
                mode,
                complete: false,
            };
            sess.messages.push(message(next_id, "You", prompt.clone()));
            sess.messages
                .push(message(next_id + 1, "Hermes", String::new()));
            (sess.key.clone(), sess.session_id.clone(), agent)
        };
        if let Some(why) = self.mode_refusal(mode) {
            self.push_error(session_key, &why);
            return;
        }
        // A new try replaces the error of the previous one.
        if self.error_session.as_ref() == Some(&session_key) {
            self.error_session = None;
            self.status = "Ready".to_string();
        }
        self.last_round += 1;
        let id = self.last_round;
        self.persist();

        let req = ChatRequest {
            message: prompt,
            workspace_id: ws,
            session_key: Some(session_key.clone()),
            session_id,
            stream: true,
            agent,
            mode,
        };
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        let hub = client.clone();
        let handle = self.rt.spawn(async move {
            let res = hub
                .chat_stream(&req, |ev| {
                    let _ = tx.send(UiEvent::Round(id, ev));
                    wake(&waker);
                })
                .await;
            let _ = tx.send(UiEvent::RoundOver(id, res.map_err(|e| e.to_string())));
            wake(&waker);
        });
        self.rounds.push(Round {
            id,
            session: session_key,
            client,
            abort: Some(handle.abort_handle()),
            started: Some(std::time::Instant::now()),
            saved: std::time::Instant::now(),
            status: "Thinking".to_string(),
            approvals: Vec::new(),
        });
    }

    /// Writes what a round just said in the session it belongs to, wherever the user is now.
    pub(crate) fn round_event(&mut self, id: u64, ev: ChatEvent) {
        let Some(at) = self.rounds.iter().position(|r| r.id == id) else {
            return;
        };
        if let ChatEvent::Error { error } = ev {
            let key = self.rounds[at].session.clone();
            self.forget_round(&key);
            self.round_over(id, Err(error));
            return;
        }
        match ev {
            ChatEvent::Approval {
                id,
                command,
                description,
                choices,
            } => {
                self.rounds[at].approvals.push(Approval {
                    id,
                    command,
                    description,
                    choices,
                    sending: false,
                    error: None,
                });
                return;
            }
            ChatEvent::ApprovalOver { id } => {
                self.rounds[at].approvals.retain(|a| a.id != id);
                return;
            }
            _ => {}
        }
        let key = self.rounds[at].session.clone();
        let status = match &ev {
            ChatEvent::Delta { .. } => "Writing".to_string(),
            ChatEvent::ToolStart { tool, .. } => tool_running_label(tool),
            // The round keeps running on the hub: show that we are picking the stream back up
            // instead of looking stuck on "Thinking".
            ChatEvent::Reconnecting { attempt, max } => {
                format!("Connection lost · resuming ({attempt}/{max})")
            }
            _ => "Thinking".to_string(),
        };
        self.rounds[at].status = status;
        // The answer is also saved as it comes: the hub may restart too.
        let save = matches!(
            ev,
            ChatEvent::Reconnecting { .. } | ChatEvent::Started { .. }
        ) || self.rounds[at].saved.elapsed() >= SAVE_EVERY;
        if save {
            self.rounds[at].saved = std::time::Instant::now();
        }
        if let ChatEvent::Started { round } = &ev {
            if let Some(sess) = self.sessions.iter_mut().find(|s| s.key == key) {
                sess.round = Some(round.clone());
            }
        }
        let Some(last) = self.answer_of(&key) else {
            return;
        };
        match ev {
            // What was saved of this answer is about to be said again.
            ChatEvent::Started { .. } => {
                last.content.clear();
                last.reasoning.clear();
                last.tools.clear();
            }
            ChatEvent::Delta { content } => last.content.push_str(&content),
            ChatEvent::ToolStart {
                call_id,
                tool,
                preview,
            } => last.tools.push(ToolStep {
                call_id,
                tool,
                preview,
                running: true,
                duration: 0.0,
                error: false,
                interrupted: false,
            }),
            ChatEvent::ToolComplete {
                call_id,
                tool,
                duration,
                error,
                preview,
            } => {
                let step = last.tools.iter_mut().rev().find(|t| match &call_id {
                    Some(cid) => t.call_id.as_ref() == Some(cid),
                    None => t.running && t.tool == tool,
                });
                if let Some(step) = step {
                    step.running = false;
                    step.duration = duration;
                    step.error = error;
                    if step.preview.is_empty() {
                        step.preview = preview;
                    }
                }
            }
            ChatEvent::Reasoning { text } => {
                if !last.reasoning.is_empty() {
                    last.reasoning.push('\n');
                }
                last.reasoning.push_str(&text);
            }
            ChatEvent::Done {
                input_tokens,
                output_tokens,
                ..
            } => {
                last.input_tokens = input_tokens;
                last.output_tokens = output_tokens;
            }
            ChatEvent::Error { .. }
            | ChatEvent::Reconnecting { .. }
            | ChatEvent::Approval { .. }
            | ChatEvent::ApprovalOver { .. } => {}
        }
        if save {
            self.persist();
        }
    }

    /// Answers a request of the open session.
    pub(crate) fn answer_approval(&mut self, id: &str, choice: &str) {
        let key = self.current_session().key.clone();
        let Some(round) = self.rounds.iter_mut().find(|r| r.session == key) else {
            return;
        };
        let Some(a) = round.approvals.iter_mut().find(|a| a.id == id) else {
            return;
        };
        if a.sending {
            return;
        }
        a.sending = true;
        a.error = None;
        let (round_id, client) = (round.id, round.client.clone());
        let (id, choice) = (id.to_string(), choice.to_string());
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.rt.spawn(async move {
            let res = client.answer_approval(&key, &id, &choice).await;
            let res = res.map(|_| ()).map_err(|e| e.to_string());
            let _ = tx.send(UiEvent::ApprovalSent(round_id, id, res));
            wake(&waker);
        });
    }

    /// Ends a round, then sends what its session has queued.
    pub(crate) fn round_over(&mut self, id: u64, res: Result<Option<String>, String>) {
        let Some(at) = self.rounds.iter().position(|r| r.id == id) else {
            return;
        };
        let round = self.rounds.remove(at);
        match res {
            Err(e) => self.push_error(round.session, &e),
            Ok(sid) => {
                let sess = self.sessions.iter_mut().find(|s| s.key == round.session);
                let mut title_for = None;
                if let Some(sess) = sess {
                    sess.round = None;
                    if sid.is_some() {
                        sess.session_id = sid;
                    }
                    if let Some(last) = sess.messages.last_mut() {
                        last.duration_s = round.started.map_or(0.0, |t| t.elapsed().as_secs_f64());
                        last.complete = true;
                        last.media = split_media(&last.content).1;
                    }
                    // Latest activity keeps the session from settling itself (T3 Code's
                    // settlement date follows the latest message).
                    sess.updated_at = now_ts();
                    title_for = sess.session_id.clone();
                }
                self.sync_media();
                if let Some(sid) = title_for {
                    self.title_pending.remove(&sid);
                    self.spawn_title_fetch(sid);
                }
                self.persist();
                self.auto_settle_sessions(now_ts());
            }
        }
        self.drain_queue();
    }

    /// Reports a stop that failed in the answer it was about: a newer one may be under way.
    pub(crate) fn stop_failed(&mut self, key: String, message: usize, err: &str) {
        let sess = self.sessions.iter_mut().find(|s| s.key == key);
        let closed = sess.is_none();
        if let Some(m) = sess.and_then(|s| s.messages.iter_mut().find(|m| m.id == message)) {
            m.append_error(err);
        }
        if !self.is_busy(&key) {
            self.status = format!("Error: {err}");
            // Its session was closed: say it in the open one.
            self.error_session = Some(if closed {
                self.current_session().key.clone()
            } else {
                key
            });
        }
        self.persist();
    }

    /// Ends a session's last answer on an error, shown in that session only.
    pub(crate) fn push_error(&mut self, key: String, err: &str) {
        let last = self
            .sessions
            .iter_mut()
            .find(|s| s.key == key)
            .and_then(|s| s.messages.last_mut());
        if let Some(last) = last {
            last.append_error(err);
        }
        self.status = format!("Error: {err}");
        self.error_session = Some(key);
        self.persist();
    }

    /// Pulls the title Hermes keeps for a session (same label as the Discord thread).
    pub(crate) fn spawn_title_fetch(&mut self, session_id: String) {
        if !self.title_pending.insert(session_id.clone()) {
            return;
        }
        let agent = self
            .sessions
            .iter()
            .find(|r| r.session_id.as_ref() == Some(&session_id))
            .and_then(|r| r.agent.clone());
        let cfg = Config::load().unwrap_or_default();
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.rt.spawn(async move {
            let client = HubClient::new(cfg.server_url, cfg.token);
            if let Ok(Some(title)) = client
                .fetch_session_title(&session_id, agent.as_deref())
                .await
            {
                let _ = tx.send(UiEvent::SessionTitle { session_id, title });
                if let Ok(g) = waker.lock() {
                    if let Some(w) = g.as_ref() {
                        w();
                    }
                }
            }
        });
    }

    /// Refreshes the titles of every session Hermes knows.
    pub(crate) fn sync_titles(&mut self) {
        let ids: Vec<String> = self
            .sessions
            .iter()
            .filter_map(|r| r.session_id.clone())
            .collect();
        for id in ids {
            self.spawn_title_fetch(id);
        }
    }

    /// Resolves a `MEDIA:` attachment through the hub    /// Resolves a `MEDIA:` attachment through the hub: auth and the path allowlist live there,
    /// so the desktop side never needs filesystem access on the hub machine.
    pub(crate) fn spawn_media_fetch(&mut self, path: String) {
        if self.media_states.contains_key(&path) {
            return;
        }
        self.media_states.insert(path.clone(), MediaState::Loading);
        let cfg = Config::load().unwrap_or_default();
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.rt.spawn(async move {
            let client = HubClient::new(cfg.server_url, cfg.token);
            let state = match client.fetch_media(&path).await {
                Ok(bytes) => match image::load_from_memory(&bytes) {
                    Ok(img) => {
                        let img = if img.width() > 1600 {
                            let h =
                                (1600u64 * img.height() as u64 / img.width().max(1) as u64) as u32;
                            img.resize(1600, h.max(1), image::imageops::FilterType::Lanczos3)
                        } else {
                            img
                        };
                        let rgba = img.to_rgba8();
                        MediaState::Image(rune::Pixels::from_rgba(
                            rgba.width(),
                            rgba.height(),
                            rgba.into_raw(),
                        ))
                    }
                    Err(_) => MediaState::Unsupported,
                },
                Err(_) => MediaState::Unsupported,
            };
            let _ = tx.send(UiEvent::MediaLoaded { path, state });
            if let Ok(g) = waker.lock() {
                if let Some(w) = g.as_ref() {
                    w();
                }
            }
        });
    }

    /// Requests every attachment of a session's messages that is not known yet.
    pub(crate) fn sync_media(&mut self) {
        let mut missing: Vec<String> = Vec::new();
        for m in &self.sessions[self.active_session].messages {
            let (_, media) = split_media(&m.content);
            for p in media {
                if !self.media_states.contains_key(&p) {
                    missing.push(p);
                }
            }
        }
        for p in missing {
            self.spawn_media_fetch(p);
        }
    }
}
