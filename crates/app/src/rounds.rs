//! Prompts sent to the agent and the answers streamed back.

use crate::model::{now_ts, split_media, MediaState, Message, QueuedPrompt, RoundTx, UiEvent};
use crate::state::State;
use ciel_core::client::HubClient;
use ciel_core::config::Config;
use ciel_core::protocol::{ChatEvent, ChatMode, ChatRequest};
use rune::TextEdit;

impl State {
    /// Index of the session a round is running in.
    pub(crate) fn streaming_idx(&self) -> Option<usize> {
        let key = self.stream_key.as_deref().filter(|_| self.streaming)?;
        self.sessions.iter().position(|s| s.key == key)
    }

    /// Whether the round in progress is the open session's.
    pub(crate) fn streaming_here(&self) -> bool {
        self.streaming_idx() == Some(self.active_session)
    }

    /// Answer being written, wherever the user is now; `None` once its session was closed.
    pub(crate) fn stream_message(&mut self) -> Option<&mut Message> {
        let idx = self.streaming_idx()?;
        self.sessions[idx].messages.last_mut()
    }

    /// Whether the open session ends on a plan the user can have carried out.
    pub(crate) fn plan_ready(&self) -> bool {
        !self.streaming_here()
            && !self
                .prompt_queue
                .iter()
                .any(|q| q.session == self.current_session().key)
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

    /// Sends a prompt, or queues it behind the round in progress.
    pub(crate) fn submit(&mut self, item: QueuedPrompt) {
        if self.streaming {
            self.prompt_queue.push_back(item);
            self.status = format!("Queued ({})", self.prompt_queue.len());
        } else {
            self.dispatch_prompt(item);
        }
    }

    /// Sends the next queued prompt, if the hub can take it.
    pub(crate) fn drain_queue(&mut self) {
        while !self.streaming {
            let Some(next) = self.prompt_queue.front() else {
                return;
            };
            // Not known yet: the answer about agents resumes the queue. A definite refusal is
            // written in the session, so it does not hold back the prompts behind it.
            if next.mode.read_only() && self.modes_supported().is_none() {
                if !self.agents_loading {
                    self.refresh_agents();
                }
                return;
            }
            if let Some(next) = self.prompt_queue.pop_front() {
                self.dispatch_prompt(next);
            }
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

    /// Stops the round in progress, in Hermes too, and drops what its session had queued.
    pub(crate) fn stop_streaming(&mut self) {
        if let Some(handle) = self.stream_abort.take() {
            handle.abort();
        }
        let message = self.stream_message().map_or(0, |m| m.id);
        if let Some(key) = self.stream_key.take() {
            self.prompt_queue.retain(|q| q.session != key);
            if let Some(client) = self.stream_client.take() {
                let tx = self.tx.clone();
                let waker = self.waker.clone();
                self.rt.spawn(async move {
                    if let Err(e) = client.stop_chat(&key).await {
                        let _ = tx.send(UiEvent::StopFailed(key, message, e.to_string()));
                        if let Ok(g) = waker.lock() {
                            if let Some(w) = g.as_ref() {
                                w();
                            }
                        }
                    }
                });
            }
        }
        self.streaming = false;
        self.status = "Stopped".to_string();
        self.persist();
        self.drain_queue();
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
                sess.updated_at = now_ts();
            }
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
        self.round += 1;
        self.stream_client = Some(client.clone());
        self.stream_key = Some(session_key.clone());
        self.streaming = true;
        self.stream_started = Some(std::time::Instant::now());
        self.status = "Thinking".to_string();
        self.persist();

        let req = ChatRequest {
            message: prompt,
            workspace_id: ws,
            session_key: Some(session_key),
            session_id,
            stream: true,
            agent,
            mode,
        };
        let tx = RoundTx {
            round: self.round,
            tx: self.tx.clone(),
        };
        let waker = self.waker.clone();
        let handle = self.rt.spawn(async move {
            let mut done_in = 0u64;
            let mut done_out = 0u64;
            let mut failed = false;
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
                    ChatEvent::ToolStart {
                        call_id,
                        tool,
                        preview,
                    } => {
                        let _ = tx.send(UiEvent::ToolStart {
                            call_id,
                            tool,
                            preview,
                        });
                        if let Ok(g) = waker.lock() {
                            if let Some(w) = g.as_ref() {
                                w();
                            }
                        }
                    }
                    ChatEvent::ToolComplete {
                        call_id,
                        tool,
                        duration,
                        error,
                        preview,
                    } => {
                        let _ = tx.send(UiEvent::ToolComplete {
                            call_id,
                            tool,
                            duration,
                            error,
                            preview,
                        });
                        if let Ok(g) = waker.lock() {
                            if let Some(w) = g.as_ref() {
                                w();
                            }
                        }
                    }
                    ChatEvent::Reasoning { text } => {
                        let _ = tx.send(UiEvent::Reasoning(text));
                        if let Ok(g) = waker.lock() {
                            if let Some(w) = g.as_ref() {
                                w();
                            }
                        }
                    }
                    ChatEvent::Error { error } => {
                        failed = true;
                        let _ = tx.send(UiEvent::ChatError(error));
                    }
                    ChatEvent::Reconnecting { attempt, max } => {
                        let _ = tx.send(UiEvent::ChatReconnecting { attempt, max });
                        if let Ok(g) = waker.lock() {
                            if let Some(w) = g.as_ref() {
                                w();
                            }
                        }
                    }
                    ChatEvent::Done {
                        input_tokens,
                        output_tokens,
                        ..
                    } => {
                        done_in = input_tokens;
                        done_out = output_tokens;
                    }
                })
                .await;
            match res {
                // Already reported, and over.
                _ if failed => {}
                Ok(sid) => {
                    let _ = tx.send(UiEvent::ChatDone {
                        session_id: sid,
                        input_tokens: done_in,
                        output_tokens: done_out,
                    });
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
        self.stream_abort = Some(handle.abort_handle());
    }

    /// Reports a stop that failed in the answer it was about: a newer one may be under way.
    pub(crate) fn stop_failed(&mut self, key: String, message: usize, err: &str) {
        let sess = self.sessions.iter_mut().find(|s| s.key == key);
        let closed = sess.is_none();
        if let Some(m) = sess.and_then(|s| s.messages.iter_mut().find(|m| m.id == message)) {
            m.append_error(err);
        }
        if !self.streaming {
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
