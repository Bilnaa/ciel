//! Session list: open, close, settle and snooze.

use crate::model::{new_session_record, now_ts, ContextMenuTarget, SessionRecord, Tab, UiEvent};
use crate::state::State;

/// Auto-settle rule: a session untouched for `days` days settles itself, unless auto-settle is
/// off (`days == 0`), the user opted it out, it is already settled or snoozed, or a run in
/// progress protects it.
pub(crate) fn auto_settle_due(sess: &SessionRecord, now: i64, days: u32, protected: bool) -> bool {
    days > 0
        && sess.settled_at.is_none()
        && !sess.auto_settle_disabled
        && sess.snoozed_until.is_none()
        && !protected
        && sess.updated_at <= now - i64::from(days) * 86_400
}

/// How long the sidebar offers to undo a settle or a snooze, in seconds.
pub(crate) const UNDO_WINDOW_S: f64 = 8.0;

/// The last settle or snooze, still undoable: the sessions it moved with their previous
/// settled/snoozed stamps. Mirrors T3 Code's sidebar undo notice.
pub(crate) struct UndoNotice {
    pub(crate) label: String,
    pub(crate) prev: Vec<(String, Option<i64>, Option<i64>)>,
    pub(crate) at: std::time::Instant,
}

/// Snooze choices after T3 Code's default presets: in an hour, in three hours, tonight 18:00
/// (or in an hour when it is already past), tomorrow 09:00, next Monday 09:00.
pub(crate) fn snooze_presets(now: i64) -> Vec<(String, i64)> {
    use chrono::{Datelike, Duration, Local, TimeZone, Weekday};
    let at = Local
        .timestamp_opt(now, 0)
        .single()
        .unwrap_or_else(Local::now);
    let tonight = at.date_naive().and_hms_opt(18, 0, 0).unwrap();
    let tonight = if tonight <= at.naive_local() {
        at + Duration::hours(1)
    } else {
        Local.from_local_datetime(&tonight).single().unwrap_or(at)
    };
    let tomorrow = Local
        .from_local_datetime(
            &(at.date_naive() + Duration::days(1))
                .and_hms_opt(9, 0, 0)
                .unwrap(),
        )
        .single()
        .unwrap_or(at + Duration::hours(24));
    let days_to_monday = i64::from(
        (Weekday::Mon.num_days_from_monday() + 7 - at.weekday().num_days_from_monday()) % 7,
    );
    let days_to_monday = if days_to_monday == 0 {
        7
    } else {
        days_to_monday
    };
    let monday = Local
        .from_local_datetime(
            &(at.date_naive() + Duration::days(days_to_monday))
                .and_hms_opt(9, 0, 0)
                .unwrap(),
        )
        .single()
        .unwrap_or(at + Duration::days(days_to_monday));
    vec![
        (
            "In 1 hour".to_string(),
            (at + Duration::hours(1)).timestamp(),
        ),
        (
            "In 3 hours".to_string(),
            (at + Duration::hours(3)).timestamp(),
        ),
        ("Tonight, 18:00".to_string(), tonight.timestamp()),
        ("Tomorrow, 09:00".to_string(), tomorrow.timestamp()),
        ("Monday, 09:00".to_string(), monday.timestamp()),
    ]
}

impl State {
    pub(crate) fn current_session(&self) -> &SessionRecord {
        &self.sessions[self.active_session]
    }

    pub(crate) fn current_session_mut(&mut self) -> &mut SessionRecord {
        &mut self.sessions[self.active_session]
    }

    /// A session belongs to the active list when neither settled nor still snoozed.
    pub(crate) fn is_active_session(sess: &SessionRecord, now: i64) -> bool {
        sess.settled_at.is_none() && !sess.snoozed_until.is_some_and(|until| until > now)
    }

    /// Snoozes that ran out bring their session back to the active list.
    pub(crate) fn wake_due_snoozes(&mut self, now: i64) -> bool {
        let mut changed = false;
        for sess in &mut self.sessions {
            if sess.snoozed_until.is_some_and(|until| until <= now) {
                sess.snoozed_until = None;
                changed = true;
            }
        }
        changed
    }

    /// Auto-settle, after T3 Code's `sidebarAutoSettleAfterDays`: a session left untouched
    /// that many days settles itself. A run in progress keeps its session, and a session with
    /// auto-settle turned off is left alone.
    pub(crate) fn auto_settle_sessions(&mut self, now: i64) -> bool {
        let busy = self.busy_sessions();
        let mut changed = false;
        for sess in &mut self.sessions {
            let busy = busy.contains(&sess.key);
            if auto_settle_due(sess, now, self.auto_settle_days, busy) {
                sess.settled_at = Some(now);
                changed = true;
            }
        }
        changed
    }

    /// Keeps the sessions that just moved for `UNDO_WINDOW_S` seconds, then forgets them.
    pub(crate) fn offer_undo(
        &mut self,
        label: &str,
        prev: Vec<(String, Option<i64>, Option<i64>)>,
    ) {
        if prev.is_empty() {
            return;
        }
        let count = prev.len();
        let text = if count > 1 {
            format!("{label} {count}")
        } else {
            label.to_string()
        };
        self.undo_notice = Some(UndoNotice {
            label: text,
            prev,
            at: std::time::Instant::now(),
        });
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        self.rt.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs_f64(UNDO_WINDOW_S)).await;
            let _ = tx.send(UiEvent::UndoExpired);
            if let Ok(g) = waker.lock() {
                if let Some(w) = g.as_ref() {
                    w();
                }
            }
        });
    }

    pub(crate) fn undo_last(&mut self) {
        let Some(notice) = self.undo_notice.take() else {
            return;
        };
        for (key, settled_at, snoozed_until) in notice.prev {
            if let Some(sess) = self.sessions.iter_mut().find(|s| s.key == key) {
                sess.settled_at = settled_at;
                sess.snoozed_until = snoozed_until;
            }
        }
        self.persist();
    }

    /// Settle sessions (T3 Code's `thread.settle`): they leave the active list for the
    /// Settled shelf. A run in progress keeps its session, and an undo is offered. Settling the
    /// session on screen opens the next active one, or a new one when none is left.
    pub(crate) fn settle_sessions(&mut self, idxs: &[usize], now: i64) {
        let busy = self.busy_sessions();
        let mut prev = Vec::new();
        let mut single = String::new();
        for &idx in idxs {
            let Some(sess) = self.sessions.get_mut(idx) else {
                continue;
            };
            if sess.settled_at.is_some() || busy.contains(&sess.key) {
                continue;
            }
            single = sess.title.clone();
            prev.push((sess.key.clone(), sess.settled_at, sess.snoozed_until));
            sess.settled_at = Some(now);
            sess.snoozed_until = None;
        }
        let label = if prev.len() == 1 {
            format!("Settled \u{201c}{single}\u{201d}")
        } else {
            "Settled".to_string()
        };
        let open = &self.current_session().key;
        let leave = prev.iter().any(|(key, ..)| key == open);
        self.offer_undo(&label, prev);
        if leave {
            self.open_next_session(now);
        }
        self.persist();
    }

    fn open_next_session(&mut self, now: i64) {
        // Indexes move when a session is added.
        self.selected_sessions.clear();
        self.selection_anchor = None;
        let n = self.sessions.len();
        let next = (1..n)
            .map(|step| (self.active_session + step) % n)
            .find(|&idx| Self::is_active_session(&self.sessions[idx], now));
        match next {
            Some(idx) => {
                self.active_session = idx;
                self.active_workspace = self.sessions[idx].workspace_id.clone();
                self.sync_media();
                self.sync_titles();
            }
            None => self.create_session(),
        }
    }

    /// Sessions with a tab in the title bar: all but the settled ones. A settled session opened
    /// from its shelf has one while it is on screen.
    pub(crate) fn tab_indexes(&self) -> Vec<usize> {
        (0..self.sessions.len())
            .filter(|&idx| self.sessions[idx].settled_at.is_none() || idx == self.active_session)
            .collect()
    }

    /// Settle the session open in the chat, then open the next active one. T3 Code's
    /// `settleAndAdvance`.
    pub(crate) fn settle_and_advance(&mut self) {
        self.settle_sessions(&[self.active_session], now_ts());
    }

    pub(crate) fn unsettle_session(&mut self, idx: usize) {
        if let Some(sess) = self.sessions.get_mut(idx) {
            if sess.settled_at.take().is_some() {
                self.persist();
            }
        }
    }

    pub(crate) fn snooze_sessions(&mut self, idxs: &[usize], until: i64) {
        let busy = self.busy_sessions();
        let mut prev = Vec::new();
        let mut single = String::new();
        for &idx in idxs {
            let Some(sess) = self.sessions.get_mut(idx) else {
                continue;
            };
            if sess.settled_at.is_some() || busy.contains(&sess.key) {
                continue;
            }
            single = sess.title.clone();
            prev.push((sess.key.clone(), sess.settled_at, sess.snoozed_until));
            sess.snoozed_until = Some(until);
        }
        let label = if prev.len() == 1 {
            format!("Snoozed \u{201c}{single}\u{201d}")
        } else {
            "Snoozed".to_string()
        };
        self.offer_undo(&label, prev);
        self.persist();
    }

    pub(crate) fn unsnooze_session(&mut self, idx: usize) {
        if let Some(sess) = self.sessions.get_mut(idx) {
            if sess.snoozed_until.take().is_some() {
                self.persist();
            }
        }
    }

    /// Opens the snooze submenu at the current context-menu anchor.
    pub(crate) fn snooze_menu(&mut self, idxs: Vec<usize>) {
        if let Some((x, y, _)) = self.context_menu {
            self.context_menu = Some((x, y, ContextMenuTarget::SnoozeMenu(idxs)));
        }
    }

    pub(crate) fn toggle_auto_settle(&mut self, idx: usize) {
        if let Some(sess) = self.sessions.get_mut(idx) {
            sess.auto_settle_disabled = !sess.auto_settle_disabled;
            self.persist();
        }
    }

    /// Sessions on the two shelves of the sidebar: (snoozed, settled) indexes.
    pub(crate) fn shelf_indexes(&self, now: i64) -> (Vec<usize>, Vec<usize>) {
        let mut snoozed = Vec::new();
        let mut settled = Vec::new();
        for (idx, sess) in self.sessions.iter().enumerate() {
            if sess.settled_at.is_some() {
                settled.push(idx);
            } else if sess.snoozed_until.is_some_and(|until| until > now) {
                snoozed.push(idx);
            }
        }
        (snoozed, settled)
    }

    pub(crate) fn create_session(&mut self) {
        self.create_session_in(self.active_workspace.clone());
    }

    pub(crate) fn create_session_in(&mut self, workspace_id: Option<String>) {
        self.active_workspace = workspace_id.clone();
        let mut rec = new_session_record(workspace_id);
        rec.mode = self.current_session().mode;
        self.sessions.insert(0, rec);
        self.active_session = 0;
        self.tab = Tab::Chat;
        self.picker_open = false;
        self.status = "Ready".to_string();
        self.persist();
    }

    /// Opens a conversation in a workspace: a blank one already there, or a new one. The
    /// conversation on screen keeps its own folder.
    pub(crate) fn open_workspace(&mut self, id: String) {
        let now = now_ts();
        let blank = |s: &SessionRecord| {
            s.messages.is_empty() && s.session_id.is_none() && Self::is_active_session(s, now)
        };
        let at = if blank(self.current_session()) {
            Some(self.active_session)
        } else {
            self.sessions.iter().position(blank)
        };
        match at {
            Some(idx) => {
                self.active_session = idx;
                self.select_workspace(Some(id));
            }
            None => self.create_session_in(Some(id)),
        }
    }

    /// Deletes sessions, asking first unless the setting is off. T3 Code's
    /// `confirmAndDeleteThread`.
    pub(crate) fn request_delete(&mut self, idxs: &[usize]) {
        self.context_menu = None;
        // Keys, not indexes: the list may move while the question is open.
        let sessions = idxs.iter().filter_map(|&i| self.sessions.get(i));
        self.delete_pending = sessions.map(|s| s.key.clone()).collect();
        if !self.confirm_delete {
            self.delete_pending_sessions();
        }
    }

    pub(crate) fn request_delete_selected(&mut self) {
        let mut idxs: Vec<usize> = self.selected_sessions.iter().copied().collect();
        idxs.sort_unstable();
        self.request_delete(&idxs);
    }

    /// Stops and deletes the sessions the question was about. The open one stays open unless it
    /// is among them: then the latest active session of its workspace opens, or a new one.
    pub(crate) fn delete_pending_sessions(&mut self) {
        let keys = std::mem::take(&mut self.delete_pending);
        if keys.is_empty() {
            return;
        }
        for key in &keys {
            self.stop_session(key);
        }
        let mut open = self.current_session().key.clone();
        if keys.contains(&open) {
            let now = now_ts();
            let workspace = self.current_session().workspace_id.clone();
            let next = self
                .sessions
                .iter()
                .filter(|s| !keys.contains(&s.key) && s.workspace_id == workspace)
                .filter(|s| Self::is_active_session(s, now))
                .max_by_key(|s| s.updated_at)
                .map(|s| s.key.clone());
            self.active_workspace = workspace.clone();
            open = next.unwrap_or_else(|| {
                self.create_session_in(workspace);
                self.current_session().key.clone()
            });
        }
        self.sessions.retain(|s| !keys.contains(&s.key));
        self.active_session = self
            .sessions
            .iter()
            .position(|s| s.key == open)
            .unwrap_or(0);
        self.selected_sessions.clear();
        self.selection_anchor = None;
        self.hovered_session = None;
        self.sync_media();
        self.sync_titles();
        self.persist();
    }

    pub(crate) fn click_session(&mut self, idx: usize, shift: bool, cmd: bool) {
        if shift {
            let anchor = self.selection_anchor.unwrap_or(self.active_session);
            let (lo, hi) = if anchor <= idx {
                (anchor, idx)
            } else {
                (idx, anchor)
            };
            self.selected_sessions.clear();
            // Settled sessions are listed apart: a range does not reach across.
            let settled = |i: usize| self.sessions.get(i).map(|s| s.settled_at.is_some());
            for i in lo..=hi {
                if settled(i).is_some() && settled(i) == settled(idx) {
                    self.selected_sessions.insert(i);
                }
            }
            self.selection_anchor = Some(anchor);
        } else if cmd {
            if self.selected_sessions.is_empty() {
                self.selected_sessions.insert(self.active_session);
            }
            if !self.selected_sessions.remove(&idx) {
                self.selected_sessions.insert(idx);
            }
            self.selection_anchor = Some(idx);
        } else {
            self.selected_sessions.clear();
            self.selection_anchor = Some(idx);
            self.active_session = idx;
            self.tab = Tab::Chat;
            self.sync_media();
            self.sync_titles();
            if let Some(wid) = self.sessions[idx].workspace_id.clone() {
                self.active_workspace = Some(wid);
            }
            self.persist();
        }
    }
}

#[cfg(test)]
mod settle_tests {
    use crate::model::SessionRecord;
    use crate::sessions::{auto_settle_due, snooze_presets};
    use ciel_core::protocol::ChatMode;

    fn sess(updated_at: i64) -> SessionRecord {
        SessionRecord {
            key: "k".to_string(),
            title: "t".to_string(),
            session_id: None,
            workspace_id: None,
            messages: Vec::new(),
            updated_at,
            settled_at: None,
            snoozed_until: None,
            auto_settle_disabled: false,
            agent: None,
            mode: ChatMode::default(),
            round: None,
        }
    }

    /// T3 Code's rule (`sidebarAutoSettleAfterDays`, 7 days by default): a session untouched
    /// for that long settles itself; opt-out, snooze, settled state and a live run win.
    #[test]
    fn auto_settle_follows_t3_code() {
        let now = 1_000_000_000;
        let day = 86_400;
        assert!(auto_settle_due(&sess(now - 8 * day), now, 7, false));
        assert!(!auto_settle_due(&sess(now - 6 * day), now, 7, false));
        assert!(!auto_settle_due(&sess(now - 8 * day), now, 0, false));
        let mut s = sess(now - 8 * day);
        s.auto_settle_disabled = true;
        assert!(!auto_settle_due(&s, now, 7, false));
        let mut s = sess(now - 8 * day);
        s.settled_at = Some(now - day);
        assert!(!auto_settle_due(&s, now, 7, false));
        let mut s = sess(now - 8 * day);
        s.snoozed_until = Some(now + day);
        assert!(!auto_settle_due(&s, now, 7, false));
        assert!(!auto_settle_due(&sess(now - 8 * day), now, 7, true));
    }

    /// The snooze presets: in an hour, in three hours, tonight, tomorrow 09:00 and Monday
    /// 09:00, all in the future.
    #[test]
    fn snooze_presets_match_t3_code() {
        use chrono::{Datelike, Local, TimeZone, Timelike, Weekday};
        let now = Local::now().timestamp();
        let presets = snooze_presets(now);
        assert_eq!(presets.len(), 5);
        assert_eq!(presets[0].0, "In 1 hour");
        assert_eq!(presets[0].1, now + 3_600);
        assert_eq!(presets[1].0, "In 3 hours");
        assert_eq!(presets[1].1, now + 3 * 3_600);
        assert!(presets.iter().all(|(_, at)| *at > now));
        let monday = Local.timestamp_opt(presets[4].1, 0).single().unwrap();
        assert_eq!(monday.weekday(), Weekday::Mon);
        assert_eq!(monday.hour(), 9);
        let tomorrow = Local.timestamp_opt(presets[3].1, 0).single().unwrap();
        assert_eq!(tomorrow.hour(), 9);
    }
}
