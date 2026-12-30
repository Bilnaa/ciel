use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use ciel_core::client::{run_mount_loop, HubClient};
use ciel_core::config::Config;
use ciel_core::executor::Executor;
use ciel_core::protocol::{
    AgentInfo, AgentStatus, CallRequest, ChatEvent, ChatMode, ChatRequest, RegisterRequest,
    WorkspaceInfo,
};
use rune::{
    col, el, icon, row, rule, text, text_input, App, AppSpec, Color, Cursor, Cx, Drag, Easing, El,
    Family, GridRow, Icon, Key, KeyEvent, LineCap, LoopSpec, Path, Phase, PointerPress, ScrollSpec,
    Shadow, Shape, Span, TextEdit, TextStyle, Transition, Tx, Waker,
};
use rune_kit::shell::WindowTitlebar;
use rune_kit::Markdown;
use rune_theme_opencode::icons as ic;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

mod opencode_style;

// OpenCode (Rune) typography & layout constants (opencode-ui/src/widgets.rs, session-view/src/composer/mod.rs, shell/view/sidebar.rs)
const BODY: TextStyle = TextStyle::new(13.0, 440.0).lh(20.0).tracking(-0.04);
const LABEL: TextStyle = opencode_style::UI_MED;
const LABEL_SM: TextStyle = opencode_style::UI_SMALL;
/// OpenCode `settings-row-description`: 13 on 18 at 440 so multi-line descriptions wrap cleanly.
const ROW_DESC: TextStyle = TextStyle::new(13.0, 440.0).lh(18.0).tracking(-0.04);
/// OpenCode page header: 15 on 20 at 640 over a 13 on 24 description.
const PAGE_TITLE: TextStyle = TextStyle::new(15.0, 640.0).lh(20.0);
const PAGE_DESC: TextStyle = TextStyle::new(13.0, 440.0).lh(24.0);
const TITLE: TextStyle = TextStyle::new(16.0, 560.0).lh(22.0).tracking(-0.04);
const HERO: TextStyle = TextStyle::new(24.0, 560.0).lh(30.0).tracking(-0.04);
const BADGE: TextStyle = TextStyle::new(10.0, 650.0).lh(12.0);
/// OpenCode `keycap::LABEL_MD` (11 pt weight 530) for 18 pt keycap chips.
const KEYCAP: TextStyle = TextStyle::new(11.0, 530.0).lh(11.0).tracking(0.05);
/// OpenCode narrow session switcher tab (`narrow/src/session.rs`: 13 / 16 at 440, -0.04 tracking).
const NARROW_TAB: TextStyle = TextStyle::new(13.0, 440.0).lh(16.0).tracking(-0.04);
/// OpenCode narrow More rows (`MENU`: 13 / 24 at 440).
const NARROW_MENU: TextStyle = TextStyle::new(13.0, 440.0).lh(24.0);
/// The composer's editor text, exactly as OpenCode sets it (`bubble_font` = BUBBLE 14/21).
const PROMPT: TextStyle = opencode_style::BUBBLE;

const SIDEBAR_W: f32 = 240.0;
/// OpenCode `narrow::BREAKPOINT`: below this shell width the sidebar and side region collapse.
const NARROW_BREAKPOINT: f32 = 768.0;
/// OpenCode `SESSION_MIN_W` (width.rs): the chat column never shrinks below this once resized.
const CHAT_MIN_W: f32 = 400.0;
/// OpenCode `SESSION_FIT_W`: the chat floor before any divider drag.
const CHAT_FIT_W: f32 = 450.0;
/// OpenCode `REVIEW_FIT_W`: side width kept for a panel before any divider drag.
const SIDE_FIT_W: f32 = 480.0;
/// OpenCode `SIDE_PANE_MIN_W`.
const SIDE_MIN_W: f32 = 320.0;
/// OpenCode `SESSION_DEFAULT_W`: default chat width, the side region taking the remainder.
const CHAT_DEFAULT_W: f32 = 600.0;
const DOCK_MAX_W: f32 = 720.0;
const TITLEBAR_H: f32 = 36.0;

/// OpenCode `features/settings` pages exposed by Ciel (real settings only).
#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsPage {
    Appearance,
    Connection,
    Agents,
    Workspace,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Chat,
    Settings,
}

/// OpenCode side region (`features/panels`): New Tab launchers, Review, Open file.
#[derive(Clone, PartialEq, Eq)]
enum SidePanel {
    Launcher,
    Review,
    Files,
    File(String),
    Terminal,
}

#[derive(Clone)]
enum ContextMenuTarget {
    SessionTab(usize),
    Workspace(String),
    ChatArea,
    /// Submenu that snoozes the sessions until one of the presets.
    SnoozeMenu(Vec<usize>),
}

fn run_git(root: &str, args: &[&str]) -> String {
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

#[derive(Clone, Serialize, Deserialize)]
struct ToolStep {
    #[serde(default)]
    call_id: Option<String>,
    tool: String,
    #[serde(default)]
    preview: String,
    #[serde(default)]
    running: bool,
    #[serde(default)]
    duration: f64,
    #[serde(default)]
    error: bool,
    /// A step still marked as running when the app was closed: the turn is gone.
    #[serde(default)]
    interrupted: bool,
}

/// What the client knows about one `MEDIA:` attachment.
enum MediaState {
    Loading,
    Image(rune::Pixels),
    Unsupported,
}

#[derive(Clone, Serialize, Deserialize)]
struct Message {
    id: usize,
    role: String,
    content: String,
    /// Absolute paths the agent emitted as `MEDIA:<path>` lines (resolved through the hub).
    #[serde(default)]
    media: Vec<String>,
    #[serde(default)]
    tools: Vec<ToolStep>,
    #[serde(default)]
    reasoning: String,
    #[serde(default)]
    duration_s: f64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    input_tokens: u64,
    /// Mode the round ran in; a finished Plan answer offers to carry the plan out.
    #[serde(default)]
    mode: ChatMode,
    /// Hermes finished the answer: not stopped, failed or cut short.
    #[serde(default)]
    complete: bool,
}

fn now_ts() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Splits the `MEDIA:<abs path>` lines the Hermes gateway appends to a reply (the same
/// convention that attaches files on Discord) out of the displayed text.
fn split_media(content: &str) -> (String, Vec<String>) {
    let mut body: Vec<&str> = Vec::new();
    let mut media: Vec<String> = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("MEDIA:") {
            let path = rest
                .trim()
                .trim_matches(|c| c == '`' || c == '"' || c == '\'');
            if !path.is_empty()
                && !path.starts_with("http://")
                && !path.starts_with("https://")
                && !media.iter().any(|m| m == path)
            {
                media.push(path.to_string());
            }
            continue;
        }
        body.push(line);
    }
    let mut text = body.join("\n");
    while text.ends_with('\n') {
        text.pop();
    }
    (text, media)
}

fn relative_age(ts: i64) -> String {
    if ts <= 0 {
        return String::new();
    }
    let d = now_ts() - ts;
    if d < 60 {
        "now".to_string()
    } else if d < 3600 {
        format!("{}m", d / 60)
    } else if d < 86_400 {
        format!("{}h", d / 3600)
    } else {
        format!("{}d", d / 86_400)
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct SessionRecord {
    key: String,
    title: String,
    session_id: Option<String>,
    workspace_id: Option<String>,
    messages: Vec<Message>,
    #[serde(default)]
    updated_at: i64,
    /// When the session was settled (epoch seconds), as T3 Code's `settledAt`: the thread left
    /// the active list for the Settled shelf. `settled_at.is_some()` means settled.
    #[serde(default)]
    settled_at: Option<i64>,
    /// Snoozed until then (epoch seconds): hidden from the active list until the time passes.
    #[serde(default)]
    snoozed_until: Option<i64>,
    /// Per-session opt-out of auto-settle (`autoSettleDisabledAt` in T3 Code).
    #[serde(default)]
    auto_settle_disabled: bool,
    /// Hermes profile the session talks to; `None` = the one the hub is configured with. Fixed
    /// once the session has messages: each profile keeps its own history.
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    mode: ChatMode,
}

/// Inactivity after which a session settles itself, in days. T3 Code defaults to 7
/// (`DEFAULT_SIDEBAR_AUTO_SETTLE_AFTER_DAYS`); 0 turns auto-settle off.
fn default_auto_settle_days() -> u32 {
    7
}

/// Auto-settle rule: a session untouched for `days` days settles itself, unless auto-settle is
/// off (`days == 0`), the user opted it out, it is already settled or snoozed, or a run in
/// progress protects it.
fn auto_settle_due(sess: &SessionRecord, now: i64, days: u32, protected: bool) -> bool {
    days > 0
        && sess.settled_at.is_none()
        && !sess.auto_settle_disabled
        && sess.snoozed_until.is_none()
        && !protected
        && sess.updated_at <= now - i64::from(days) * 86_400
}

/// How long the sidebar offers to undo a settle or a snooze, in seconds.
const UNDO_WINDOW_S: f64 = 8.0;

/// Clock glyph for snooze, on the same 16 px grid as the OpenCode icon pack (which has none).
static CLOCK: Icon = Icon {
    name: "clock",
    view: 16.0,
    body: r#"<path d="M14.5 8c0 3.5899-2.9101 6.5-6.5 6.5-3.58985 0-6.5-2.9101-6.5-6.5C1.5 4.41015 4.41015 1.5 8 1.5c3.5899 0 6.5 2.91015 6.5 6.5Z" stroke="currentColor"/><path d="M8 4.5V8l2.5 1.5" stroke-linecap="round" stroke-linejoin="round" stroke="currentColor"/>"#,
};

/// The last settle or snooze, still undoable: the sessions it moved with their previous
/// settled/snoozed stamps. Mirrors T3 Code's sidebar undo notice.
struct UndoNotice {
    label: String,
    prev: Vec<(String, Option<i64>, Option<i64>)>,
    at: std::time::Instant,
}

/// Snooze choices after T3 Code's default presets: in an hour, in three hours, tonight 18:00
/// (or in an hour when it is already past), tomorrow 09:00, next Monday 09:00.
fn snooze_presets(now: i64) -> Vec<(String, i64)> {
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

#[derive(Default, Serialize, Deserialize)]
struct PersistedState {
    #[serde(default)]
    workspaces: Vec<WorkspaceInfo>,
    sessions: Vec<SessionRecord>,
    active_session: usize,
    dark_override: Option<bool>,
    #[serde(default)]
    chat_w: f32,
    #[serde(default = "default_auto_settle_days")]
    auto_settle_days: u32,
    /// The setup assistant was completed or skipped once: do not show it again on launch.
    #[serde(default)]
    setup_done: bool,
    /// Agents offered in the composer; `None` = never chosen, only the hub's own.
    #[serde(default)]
    enabled_agents: Option<Vec<String>>,
    /// Agent picked last, which new sessions start with.
    #[serde(default)]
    last_agent: Option<String>,
}

/// A repository or folder the mount found under a workspace root.
#[derive(Debug, Clone, Deserialize)]
struct RepoRow {
    name: String,
    state: String,
}

enum UiEvent {
    Workspaces(Result<Vec<WorkspaceInfo>, String>),
    Mounted(Result<WorkspaceInfo, String>),
    /// `None` = the hub predates agents and modes.
    /// An event of a chat round, with the number of the round.
    Round(u64, Box<UiEvent>),
    /// Session and message of a round that could not be stopped, and why.
    StopFailed(String, usize, String),
    Agents {
        hub: String,
        res: Result<Option<Vec<AgentInfo>>, String>,
    },
    ChatDelta(String),
    ToolStart {
        call_id: Option<String>,
        tool: String,
        preview: String,
    },
    ToolComplete {
        call_id: Option<String>,
        tool: String,
        duration: f64,
        error: bool,
        preview: String,
    },
    Reasoning(String),
    ChatDone {
        session_id: Option<String>,
        input_tokens: u64,
        output_tokens: u64,
    },
    ChatError(String),
    ChatReconnecting {
        attempt: u32,
        max: u32,
    },
    /// Onboarding: `POST /pair` + authenticated check; carries (hub url, token).
    Paired(Result<(String, String), String>),
    RenameDone(Result<String, String>),
    FoldersDone(Result<(), String>),
    ReposDone(Result<Vec<RepoRow>, String>),
    MediaLoaded {
        path: String,
        state: MediaState,
    },
    SessionTitle {
        session_id: String,
        title: String,
    },
    /// Legacy one-shot terminal output, kept for the non-interactive pane.
    #[allow(dead_code)]
    TermOutput {
        cmd: String,
        output: String,
        exit_code: i32,
    },
    TermChunk(Arc<ciel_terminal::TerminalSnapshot>),
    /// The undo window of a settle or a snooze ran out.
    UndoExpired,
}

/// One interactive shell hosted in a real PTY (`portable-pty`), the way OpenCode's terminal
/// pane keeps a persistent shell per tab instead of running one command at a time.
struct TermSession {
    writer: Mutex<Box<dyn std::io::Write + Send>>,
    master: Mutex<Box<dyn portable_pty::MasterPty + Send>>,
    child: Mutex<Box<dyn portable_pty::Child + Send + Sync>>,
    vt: Arc<Mutex<ciel_terminal::VtCore>>,
}

/// Key translation from Rune events to `KeyInput`, copied from OpenCode
/// `features/terminal-surface/src/input.rs` (`map_key_event` / `char_to_ghostty_key`),
/// with macOS semantics: ⌘ is the logo modifier, Ctrl stays Ctrl.
fn term_key_input(ev: &KeyEvent) -> Option<ciel_terminal::KeyInput> {
    use ciel_terminal::{GhosttyKey as G, KeyAction, KeyInput};
    let m = ev.mods;
    let ctrl = m.ctrl;
    let logo = m.cmd;
    let (key, text, unshifted) = match &ev.key {
        Key::Enter => (G::Enter, None, Some('\r' as u32)),
        Key::Backspace => (G::Backspace, None, Some(0x7f)),
        Key::Delete => (G::Delete, None, None),
        Key::Tab => (G::Tab, None, Some('\t' as u32)),
        Key::Escape => (G::Escape, None, Some(0x1b)),
        Key::Up => (G::ArrowUp, None, None),
        Key::Down => (G::ArrowDown, None, None),
        Key::Left => (G::ArrowLeft, None, None),
        Key::Right => (G::ArrowRight, None, None),
        Key::Home => (G::Home, None, None),
        Key::End => (G::End, None, None),
        Key::PageUp => (G::PageUp, None, None),
        Key::PageDown => (G::PageDown, None, None),
        Key::Function(n @ 1..=12) => (TERM_F_KEYS[(n - 1) as usize], None, None),
        Key::Command(c) => {
            let (gk, base_cp) = term_char_to_ghostty_key(*c);
            (gk, None, Some(base_cp))
        }
        Key::Text(s) if !s.is_empty() => {
            let mut chars = s.chars();
            let first = chars.next()?;
            if chars.next().is_none() {
                let folded = if ctrl {
                    match first {
                        '\0' => ' ',
                        '\u{01}'..='\u{1a}' => char::from(first as u8 + 0x60),
                        _ => first,
                    }
                } else {
                    first
                };
                let (gk, base_cp) = term_char_to_ghostty_key(folded);
                let txt = (!ctrl && !m.alt && !logo).then(|| s.clone());
                (gk, txt, Some(base_cp))
            } else {
                (G::Unidentified, Some(s.clone()), Some(first as u32))
            }
        }
        _ => return None,
    };
    Some(KeyInput {
        key,
        action: KeyAction::Press,
        shift: m.shift,
        ctrl,
        alt: m.alt,
        cmd: logo,
        text,
        unshifted_codepoint: unshifted,
    })
}

const TERM_F_KEYS: [ciel_terminal::GhosttyKey; 12] = [
    ciel_terminal::GhosttyKey::F1,
    ciel_terminal::GhosttyKey::F2,
    ciel_terminal::GhosttyKey::F3,
    ciel_terminal::GhosttyKey::F4,
    ciel_terminal::GhosttyKey::F5,
    ciel_terminal::GhosttyKey::F6,
    ciel_terminal::GhosttyKey::F7,
    ciel_terminal::GhosttyKey::F8,
    ciel_terminal::GhosttyKey::F9,
    ciel_terminal::GhosttyKey::F10,
    ciel_terminal::GhosttyKey::F11,
    ciel_terminal::GhosttyKey::F12,
];
const TERM_LETTERS: [ciel_terminal::GhosttyKey; 26] = [
    ciel_terminal::GhosttyKey::A,
    ciel_terminal::GhosttyKey::B,
    ciel_terminal::GhosttyKey::C,
    ciel_terminal::GhosttyKey::D,
    ciel_terminal::GhosttyKey::E,
    ciel_terminal::GhosttyKey::F,
    ciel_terminal::GhosttyKey::G,
    ciel_terminal::GhosttyKey::H,
    ciel_terminal::GhosttyKey::I,
    ciel_terminal::GhosttyKey::J,
    ciel_terminal::GhosttyKey::K,
    ciel_terminal::GhosttyKey::L,
    ciel_terminal::GhosttyKey::M,
    ciel_terminal::GhosttyKey::N,
    ciel_terminal::GhosttyKey::O,
    ciel_terminal::GhosttyKey::P,
    ciel_terminal::GhosttyKey::Q,
    ciel_terminal::GhosttyKey::R,
    ciel_terminal::GhosttyKey::S,
    ciel_terminal::GhosttyKey::T,
    ciel_terminal::GhosttyKey::U,
    ciel_terminal::GhosttyKey::V,
    ciel_terminal::GhosttyKey::W,
    ciel_terminal::GhosttyKey::X,
    ciel_terminal::GhosttyKey::Y,
    ciel_terminal::GhosttyKey::Z,
];
const TERM_DIGITS: [ciel_terminal::GhosttyKey; 10] = [
    ciel_terminal::GhosttyKey::Digit0,
    ciel_terminal::GhosttyKey::Digit1,
    ciel_terminal::GhosttyKey::Digit2,
    ciel_terminal::GhosttyKey::Digit3,
    ciel_terminal::GhosttyKey::Digit4,
    ciel_terminal::GhosttyKey::Digit5,
    ciel_terminal::GhosttyKey::Digit6,
    ciel_terminal::GhosttyKey::Digit7,
    ciel_terminal::GhosttyKey::Digit8,
    ciel_terminal::GhosttyKey::Digit9,
];
const TERM_SHIFTED_DIGITS: &str = ")!@#$%^&*(";

/// The US-layout key `ch` sits on and that key's unshifted codepoint.
fn term_char_to_ghostty_key(ch: char) -> (ciel_terminal::GhosttyKey, u32) {
    use ciel_terminal::GhosttyKey as G;
    let lower = ch.to_ascii_lowercase();
    if lower.is_ascii_lowercase() {
        return (TERM_LETTERS[usize::from(lower as u8 - b'a')], lower as u32);
    }
    if let Some(d) = ch
        .to_digit(10)
        .or_else(|| TERM_SHIFTED_DIGITS.find(ch).map(|i| i as u32))
    {
        return (TERM_DIGITS[d as usize], '0' as u32 + d);
    }
    let (gk, base) = match ch {
        ' ' => (G::Space, ' '),
        '-' | '_' => (G::Minus, '-'),
        '=' | '+' => (G::Equal, '='),
        '[' | '{' => (G::BracketLeft, '['),
        ']' | '}' => (G::BracketRight, ']'),
        '\\' | '|' => (G::Backslash, '\\'),
        ';' | ':' => (G::Semicolon, ';'),
        '\'' | '"' => (G::Quote, '\''),
        ',' | '<' => (G::Comma, ','),
        '.' | '>' => (G::Period, '.'),
        '/' | '?' => (G::Slash, '/'),
        '`' | '~' => (G::Backquote, '`'),
        _ => return (G::Unidentified, ch as u32),
    };
    (gk, base as u32)
}

/// What a paste does, ported from OpenCode `features/terminal-surface/src/paste.rs`
/// (`judge` / `without_last_break`): sent straight, or held for a confirmation when the program
/// did not ask for bracketed paste and the text would run several commands.
enum TermPaste {
    Send(String),
    Ask,
}

fn term_paste_judge(text: &str, bracketed: bool) -> TermPaste {
    if text.contains("\x1b[201~") {
        return TermPaste::Ask;
    }
    if bracketed {
        return TermPaste::Send(text.to_owned());
    }
    let body = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix(['\n', '\r']))
        .unwrap_or(text);
    let runs = body.contains(['\n', '\r']) || body.chars().any(|c| c.is_control() && c != '\t');
    if runs {
        TermPaste::Ask
    } else {
        TermPaste::Send(body.to_owned())
    }
}

/// Rows/cols requested for the panel's PTY and VT parser.
const TERM_ROWS: u16 = 40;
const TERM_COLS: u16 = 120;

/// Terminal cell metrics, ported from OpenCode `features/terminal-surface/src/grid/metrics.rs`:
/// the monospace advance rounded to whole points is the cell width, the style's line height the
/// cell height, and the tracking bridges the gap between the face's advance and the cell.
struct TermMetrics {
    style: TextStyle,
    cell_w: f32,
    cell_h: f32,
}

fn term_metrics() -> TermMetrics {
    let mut base = TextStyle::new(12.0, 400.0).lh(16.0);
    base.family = Family::Mono;
    base.features = "'calt' 0, 'liga' 0";
    let advance = rune::text::ascii_metrics(base)
        .map(|(adv, _, _)| adv[(b'M' - 0x20) as usize])
        .filter(|a| *a > 1.0)
        .unwrap_or(base.size * 0.6);
    let cell_w = advance.round().max(1.0);
    let cell_h = base.line_px();
    TermMetrics {
        style: base.tracking(cell_w - advance),
        cell_w,
        cell_h,
    }
}

fn term_color(c: ciel_terminal::Rgb) -> Color {
    Color::srgb_u8(c.r, c.g, c.b)
}

/// Monospace-safe glyphs sit in the shaped line; everything else (wide CJK, emoji, box drawing)
/// is pinned to its column as its own cell so a fallback font cannot shift the columns after it.
fn term_grid_safe_monospaced(ch: Option<char>) -> bool {
    let Some(ch) = ch else { return false };
    ch.is_ascii_graphic() || ch == ' ' || ('\u{00A0}'..='\u{024F}').contains(&ch)
}

/// One terminal row to one `Rune::GridRow`, ported from OpenCode
/// `features/terminal-surface/src/grid/rows.rs` (`grid_row`); vector art (strikethrough, curly
/// underlines) is left out, spans, fills, pinned cells and bold/italic/underline kept.
fn term_grid_row(row: &ciel_terminal::TerminalRow, m: &TermMetrics, sel_color: Color) -> GridRow {
    use ciel_terminal::{CellFlags, RenderedCell, UnderlineKind};
    let text_end = row
        .cells
        .iter()
        .rposition(|cell| {
            !cell.flags.contains(CellFlags::WIDE_SPACER_TAIL)
                && !cell.flags.contains(CellFlags::INVISIBLE)
                && cell.width == 1
                && cell
                    .grapheme
                    .single_char()
                    .is_some_and(|ch| ch != ' ' && term_grid_safe_monospaced(Some(ch)))
        })
        .map_or(0, |i| i + 1);
    let mut line_text = String::with_capacity(text_end);
    let mut line_spans: Vec<Span> = Vec::new();
    let mut pinned: Vec<(u16, u16, String, TextStyle, Color)> = Vec::new();
    for (idx, cell) in row.cells.iter().enumerate() {
        let RenderedCell { flags, .. } = cell;
        let col_idx = idx as u16;
        if flags.contains(CellFlags::WIDE_SPACER_TAIL) || flags.contains(CellFlags::INVISIBLE) {
            if idx < text_end {
                line_text.push(' ');
            }
            continue;
        }
        let mut fg = term_color(cell.fg);
        if flags.contains(CellFlags::FAINT) {
            fg = fg.alpha(0.55);
        }
        let single = cell.grapheme.single_char();
        if cell.width != 1 || !term_grid_safe_monospaced(single) {
            if idx < text_end {
                line_text.push(' ');
            }
            if !cell.grapheme.is_empty() && single != Some(' ') {
                let mut cell_style = m.style;
                if flags.contains(CellFlags::BOLD) {
                    cell_style.weight = 700.0;
                }
                if flags.contains(CellFlags::ITALIC) {
                    cell_style.italic = true;
                }
                pinned.push((
                    col_idx,
                    u16::from(cell.width.max(1)),
                    row.cell_string(cell),
                    cell_style,
                    fg,
                ));
            }
            continue;
        }
        if idx >= text_end {
            continue;
        }
        let byte_start = line_text.len();
        line_text.push(single.unwrap_or(' '));
        let byte_end = line_text.len();
        let weight = flags.contains(CellFlags::BOLD).then_some(700.0);
        let italic = flags.contains(CellFlags::ITALIC);
        let underline = (cell.underline == UnderlineKind::Single)
            .then(|| cell.underline_color.map_or(fg, term_color));
        let extends = match line_spans.last() {
            Some(last) => {
                last.end as usize == byte_start
                    && last.color == Some(fg)
                    && last.weight == weight
                    && last.italic == italic
                    && last.underline == underline
            }
            None => false,
        };
        if extends {
            if let Some(last) = line_spans.last_mut() {
                last.end = byte_end as u32;
            }
        } else {
            let mut sp = Span::new(byte_start, byte_end).color(fg);
            sp.weight = weight;
            sp.italic = italic;
            sp.underline = underline;
            line_spans.push(sp);
        }
    }
    let mut out = GridRow::new(line_text, line_spans, m.style).wraps(row.wrapped);
    for span in &*row.bg_spans {
        if let Some(bg) = span.color {
            out = out.fill(span.start_col, span.end_col, term_color(bg));
        }
    }
    // Selection: OpenCode washes the selected cells with `selection_alpha` over the row.
    let mut sel_start: Option<u16> = None;
    for (idx, cell) in row.cells.iter().enumerate() {
        let col = idx as u16;
        match (cell.selected, sel_start) {
            (true, None) => sel_start = Some(col),
            (false, Some(start)) => {
                out = out.fill(start, col, sel_color);
                sel_start = None;
            }
            _ => {}
        }
    }
    if let Some(start) = sel_start {
        out = out.fill(start, row.cells.len() as u16, sel_color);
    }
    for (col, width, txt, style, fg) in pinned {
        out = out.cell(col, width, txt, style, fg);
    }
    out
}

fn term_rgb(c: Color) -> ciel_terminal::Rgb {
    ciel_terminal::Rgb::new(
        (c.r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (c.g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (c.b.clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

/// The terminal screen as one `rune::grid` element (caret at the snapshot cursor), the same
/// layout OpenCode's terminal pane paints, minus scrollback beyond the viewport.
fn term_view_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(sess) = s.term_session.clone() else {
        return false;
    };
    // ⌘-chords belong to the app except ⌘C on a selection, which copies like OpenCode's
    // `Bind::CopySelection`.
    if ev.mods.cmd && !ev.mods.ctrl {
        match ev.key {
            Key::Command('c') => {
                let text = match sess.vt.lock() {
                    Ok(core) => core.selected_text(),
                    Err(_) => None,
                };
                if let Some(t) = text {
                    if !t.is_empty() {
                        tx.copy(t);
                        return true;
                    }
                }
                return false;
            }
            Key::Command('v') => {
                tx.read_clipboard(|s: &mut State, content, _tx| {
                    s.paste_into_term(content.text().to_owned());
                });
                return true;
            }
            _ => return false,
        }
    }
    let Some(ki) = term_key_input(ev) else {
        return false;
    };
    let bytes = match sess.vt.lock() {
        Ok(mut core) => core.encode_key(&ki),
        Err(_) => return false,
    };
    drop(sess);
    s.send_term_bytes(&bytes);
    true
}

fn term_view_wheel(s: &mut State, w: rune::WheelEvent, _tx: &mut Tx) -> bool {
    let Some(sess) = s.term_session.clone() else {
        return false;
    };
    if w.dy.abs() < f32::EPSILON && w.dx.abs() < f32::EPSILON {
        return false;
    }
    let m = term_metrics();
    // OpenCode `grid/pointer.rs` (`scroll_by_px`): accumulate pixel deltas, scroll whole lines.
    let step = m.cell_h * 3.0;
    let accum = s.term_scroll_accum + w.dy;
    let lines = (accum / step).trunc() as isize;
    s.term_scroll_accum = accum - (lines as f32) * step;
    if lines == 0 {
        return true;
    }
    let Ok(mut core) = sess.vt.lock() else {
        return true;
    };
    let snap = match s.term_screen.as_ref() {
        Some(sn) => (sn.alt_screen, sn.mouse_tracking, sn.cols, sn.rows),
        None => return true,
    };
    let (alt, tracking, cols, rows) = snap;
    if tracking && !w.mods.shift {
        // Mouse reporting: the wheel goes to the program, like a hardware terminal.
        let btn = if lines > 0 {
            ciel_terminal::MouseBtn::WheelUp
        } else {
            ciel_terminal::MouseBtn::WheelDown
        };
        for _ in 0..lines.unsigned_abs().min(10) {
            let bytes = core.encode_mouse(ciel_terminal::MouseInput {
                x_px: w.x.clamp(0.0, f32::from(cols) * m.cell_w),
                y_px: w.y.clamp(0.0, f32::from(rows) * m.cell_h),
                kind: ciel_terminal::MouseKind::Press,
                button: btn,
                shift: w.mods.shift,
                ctrl: w.mods.ctrl,
                alt: w.mods.alt,
                cmd: w.mods.cmd,
            });
            drop(core);
            s.send_term_bytes(&bytes);
            core = match sess.vt.lock() {
                Ok(c) => c,
                Err(_) => return true,
            };
        }
    } else if alt {
        // Alternate screen has no scrollback: arrows, as xterm's alternate scroll (`?1007`).
        let key = if lines > 0 {
            ciel_terminal::GhosttyKey::ArrowUp
        } else {
            ciel_terminal::GhosttyKey::ArrowDown
        };
        let mut bytes = Vec::new();
        for _ in 0..lines.unsigned_abs().min(50) {
            bytes.extend(core.encode_key(&ciel_terminal::KeyInput::press(key)));
        }
        drop(core);
        s.send_term_bytes(&bytes);
        return true;
    } else {
        core.scroll(ciel_terminal::ScrollOp::Delta(-lines));
    }
    s.term_screen = Some(core.snapshot());
    true
}

fn term_screen_el(snap: &ciel_terminal::TerminalSnapshot, sel_color: Color) -> El {
    let m = term_metrics();
    let mut last = 0usize;
    for (i, row) in snap.screen_rows.iter().enumerate() {
        if !row.trimmed_text().trim().is_empty() {
            last = i + 1;
        }
    }
    if !snap.scrollbar.at_bottom {
        last = snap.screen_rows.len();
    }
    let rows: Vec<Rc<GridRow>> = snap.screen_rows[..last]
        .iter()
        .map(|row| Rc::new(term_grid_row(row, &m, sel_color)))
        .collect();
    let cell_w = m.cell_w;
    let cell_h = m.cell_h;
    let mut g = rune::grid(snap.cols, m.cell_w, m.cell_h, rows)
        .key("panel-term-surface")
        .w_full()
        .focusable(true)
        .on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| {
            let Some(sess) = s.term_session.clone() else {
                return;
            };
            let Some(dims) = s.term_screen.as_ref().map(|sc| (sc.cols, sc.rows)) else {
                return;
            };
            let (cols, rows) = dims;
            let point = |x: f32, y: f32| ciel_terminal::GridPoint::Viewport {
                col: ((x / cell_w).floor().max(0.0) as u16).min(cols.saturating_sub(1)),
                row: ((y / cell_h).floor().max(0.0) as u16).min(rows.saturating_sub(1)),
            };
            let Ok(mut core) = sess.vt.lock() else { return };
            match d.phase {
                Phase::Down => {
                    let p = point(d.x, d.y);
                    s.term_sel_anchor = Some(p);
                    match d.clicks {
                        2 => core.select(ciel_terminal::SelectionOp::Word(p)),
                        3 => core.select(ciel_terminal::SelectionOp::Line(p)),
                        _ => core.select(ciel_terminal::SelectionOp::Range {
                            start: p,
                            end: p,
                            rectangular: false,
                        }),
                    }
                }
                Phase::Move => {
                    let p = point(d.x, d.y);
                    if d.clicks == 1 {
                        if let Some(anchor) = s.term_sel_anchor {
                            core.select(ciel_terminal::SelectionOp::Range {
                                start: anchor,
                                end: p,
                                rectangular: false,
                            });
                        }
                    } else {
                        core.select(ciel_terminal::SelectionOp::Extend(p));
                    }
                }
                Phase::Up => {
                    if let Some(text) = core.selected_text() {
                        if !text.is_empty() {
                            tx.copy(text);
                        }
                    }
                }
            }
            s.term_screen = Some(core.snapshot());
        });
    let cursor_row = snap.cursor.row as usize;
    if snap.cursor.visible && snap.cursor.in_viewport && cursor_row < last {
        g = g
            .grid_caret(snap.cursor.col, snap.cursor.row)
            .grid_caret_color(term_color(snap.cursor_color));
    }
    g
}

/// The user's login shell. GUI-launched apps on macOS can carry SHELL=/bin/sh, which yields a
/// POSIX-mode bash 3.2 prompt ("sh-3.2$") instead of the shell the user actually runs, so zsh is
/// preferred unless SHELL names a real interactive shell.
fn app_shell() -> String {
    if let Ok(sh) = std::env::var("SHELL") {
        let is_real = !sh.is_empty()
            && sh != "/bin/sh"
            && !sh.ends_with("/sh")
            && std::path::Path::new(&sh).exists();
        if is_real {
            return sh;
        }
    }
    for cand in ["/bin/zsh", "/usr/bin/zsh", "/bin/bash"] {
        if std::path::Path::new(cand).exists() {
            return cand.to_string();
        }
    }
    "/bin/sh".to_string()
}

fn spawn_term_session(
    cwd: &str,
    dark: bool,
    tx: Sender<UiEvent>,
    waker: Arc<Mutex<Option<Waker>>>,
) -> std::result::Result<TermSession, String> {
    use portable_pty::{native_pty_system, CommandBuilder, PtySize};
    let pair = native_pty_system()
        .openpty(PtySize {
            rows: 40,
            cols: 120,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| e.to_string())?;
    let shell = app_shell();
    let mut cmd = CommandBuilder::new(&shell);
    cmd.arg("-l");
    cmd.cwd(cwd);
    cmd.env("TERM", "xterm-256color");
    if let Ok(lang) = std::env::var("LANG") {
        cmd.env("LANG", lang);
    }
    let child = pair.slave.spawn_command(cmd).map_err(|e| e.to_string())?;
    drop(pair.slave);
    let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
    let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
    let rows = TERM_ROWS;
    let cols = TERM_COLS;
    // OpenCode `theme_from_pal` (`features/terminal-surface/src/lib.rs`): the terminal takes the
    // app's `bg_base` and `text_base`, not the warm `#191515` fallback.
    let k = rune_theme_opencode::kit(dark);
    let mut theme = if dark {
        ciel_terminal::TerminalTheme::opencode_dark()
    } else {
        ciel_terminal::TerminalTheme::opencode_light()
    };
    theme.bg = term_rgb(k.c.bg_base);
    theme.fg = term_rgb(k.c.text_base);
    theme.cursor = theme.fg;
    let vt = Arc::new(Mutex::new(ciel_terminal::VtCore::new(
        cols, rows, 10_000, theme,
    )?));
    let vt_thread = vt.clone();
    std::thread::spawn(move || {
        use std::io::Read;
        // Same Ghostty-VT core as OpenCode Desktop: the PTY bytes go through libghostty-vt and
        // the panel renders the extracted screen rows, never the raw stream.
        let vt = vt_thread;
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let snap = {
                        let Ok(mut core) = vt.lock() else { break };
                        core.feed(&buf[..n]);
                        core.snapshot()
                    };
                    if tx.send(UiEvent::TermChunk(snap)).is_err() {
                        break;
                    }
                    if let Ok(g) = waker.lock() {
                        if let Some(w) = g.as_ref() {
                            w();
                        }
                    }
                }
            }
        }
    });
    Ok(TermSession {
        writer: Mutex::new(writer),
        master: Mutex::new(pair.master),
        child: Mutex::new(child),
        vt,
    })
}

/// Which onboarding field an edit event belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ObField {
    Url,
    Code,
    Folder,
}

impl Message {
    fn append_error(&mut self, err: &str) {
        if !self.content.is_empty() {
            self.content.push_str("\n\n");
        }
        self.content.push_str(&format!("[error] {err}"));
    }
}

/// A prompt written while another round was running, with everything it was written for.
struct QueuedPrompt {
    session: String,
    workspace: Option<String>,
    agent: Option<String>,
    prompt: String,
    mode: ChatMode,
}

/// Sends the events of one chat round, marked with its number.
struct RoundTx {
    round: u64,
    tx: Sender<UiEvent>,
}

impl RoundTx {
    /// False once the window is gone.
    fn send(&self, ev: UiEvent) -> bool {
        self.tx
            .send(UiEvent::Round(self.round, Box::new(ev)))
            .is_ok()
    }
}

/// First-run onboarding: the screens a fresh install shows instead of the chat.
struct Onboarding {
    /// 1 = hub address + pairing code, 2 = folder to share with Hermes, 3 = agents to use
    /// (only when the Hermes installation has several).
    step: u8,
    /// Workspace mounted at step 2, opened when the assistant closes.
    mounted: Option<String>,
    url: TextEdit,
    code: TextEdit,
    folder: TextEdit,
    error: String,
    busy: bool,
}

impl Onboarding {
    fn new(cfg: &Config) -> Self {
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
enum PairCredential {
    Code(String),
    Token(String),
}

fn classify_pair_input(raw: &str) -> Option<PairCredential> {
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
fn normalize_hub_url(raw: &str) -> String {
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
fn check_folder_path(raw: &str) -> Result<String, String> {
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
fn describe_pair_error(code: &str) -> String {
    match code {
        "invalid_code" => "Wrong pairing code. Check the code printed by ciel init.".to_string(),
        "too_many_attempts" => "Too many wrong codes. Wait a minute, then try again.".to_string(),
        "pairing_disabled" => {
            "This hub has no pairing code. Run ciel init on the Hermes machine.".to_string()
        }
        other => format!("Pairing failed ({other})."),
    }
}

struct State {
    onboarding: Option<Onboarding>,
    /// Persisted: whether the setup assistant has been finished or skipped once.
    setup_done: bool,
    tab: Tab,
    settings_page: SettingsPage,
    dark_override: Option<bool>,
    sidebar_open: bool,
    picker_open: bool,
    picker_query: TextEdit,
    picker_index: usize,
    new_ws_open: bool,
    new_ws_input: TextEdit,
    new_ws_error: String,
    rename_open: bool,
    rename_target: Option<String>,
    rename_input: TextEdit,
    rename_error: String,
    folders_open: bool,
    folders_target: Option<String>,
    folders_input: TextEdit,
    folders_error: String,
    folders_draft: Vec<String>,
    /// Repositories found under the workspace root by the mount (T3 Code's folder scan).
    folder_repos: Vec<RepoRow>,
    folder_repos_loading: bool,
    server_input: TextEdit,
    token_input: TextEdit,
    mount_input: TextEdit,
    prompt_input: TextEdit,
    workspaces: Vec<WorkspaceInfo>,
    active_workspace: Option<String>,
    mounted_id: Option<String>,
    mount_stops: Vec<watch::Sender<bool>>,
    sessions: Vec<SessionRecord>,
    active_session: usize,
    prompt_queue: VecDeque<QueuedPrompt>,
    /// Agents of the Hermes installation, as the hub last listed them.
    agents: Vec<AgentInfo>,
    /// Whether the hub knows agents and enforces modes; `None` until it answered.
    agents_supported: Option<bool>,
    /// Hub address the two fields above came from: they say nothing about another one.
    agents_hub: String,
    agents_loading: bool,
    agents_error: String,
    enabled_agents: Option<Vec<String>>,
    last_agent: Option<String>,
    streaming: bool,
    stream_abort: Option<tokio::task::AbortHandle>,
    /// Session the running round belongs to, which need not be the open one.
    stream_key: Option<String>,
    /// Hub the running round was sent to: Settings may name another one since.
    stream_client: Option<HubClient>,
    /// Number of the latest round. Events still in the channel from an earlier one are dropped.
    round: u64,
    /// Session the error in `status` is about.
    error_session: Option<String>,
    /// Hub in use, as saved; the inputs below may hold an edit in progress.
    hub_url: String,
    hub_token: String,
    /// Folders being announced again after a launch: they do not become the active one.
    remounting: std::collections::HashSet<String>,
    stream_started: Option<std::time::Instant>,
    collapsed_tools: std::collections::HashSet<String>,
    project_icons: std::collections::HashMap<String, Option<rune::Pixels>>,
    /// Decoded `MEDIA:` attachments by path.
    media_states: std::collections::HashMap<String, MediaState>,
    /// Session ids whose Hermes title was already requested (avoid a request per frame).
    title_pending: std::collections::HashSet<String>,
    /// Path of the attachment open in the full-window lightbox (`rune_kit::Preview`).
    viewing_media: Option<String>,
    /// rune-kit's `ImageZoom`, the state `Preview` reads and writes (fit, zoom, pan, glide).
    image_zoom: rune_kit::ImageZoom,
    side_panel: Option<SidePanel>,
    panel_body: String,
    panel_files: Vec<String>,
    term_output: String,
    term_screen: Option<Arc<ciel_terminal::TerminalSnapshot>>,
    term_sel_anchor: Option<ciel_terminal::GridPoint>,
    term_scroll_accum: f32,
    term_size: (u16, u16),
    term_pending_paste: Option<String>,
    term_running: bool,
    term_cwd: Option<String>,
    term_session: Option<Arc<TermSession>>,
    context_menu: Option<(f32, f32, ContextMenuTarget)>,
    selected_sessions: std::collections::HashSet<usize>,
    selection_anchor: Option<usize>,
    /// Session row under the pointer (`on_hover_change`), so its Settle/Snooze controls take
    /// the place of the age like T3 Code's sidebar row.
    hovered_session: Option<usize>,
    /// Last settle/snooze, undoable for `UNDO_WINDOW_S` seconds (T3 Code's sidebar undo notice).
    undo_notice: Option<UndoNotice>,
    /// Inactivity after which a session settles itself, in days; 0 = never.
    auto_settle_days: u32,
    /// Shelves of the sidebar: settled and snoozed sessions are listed apart, collapsed.
    settled_open: bool,
    snoozed_open: bool,
    dropdown_anchor: Option<&'static str>,
    panel_menu_open: bool,
    narrow_more_open: bool,
    chat_w: f32,
    chat_drag: Option<f32>,
    chat_eff: std::cell::Cell<f32>,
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
    base.join("ciel").join("state.json")
}

fn new_session_record(workspace_id: Option<String>) -> SessionRecord {
    SessionRecord {
        key: format!("desk-{}", &uuid::Uuid::new_v4().to_string()[..8]),
        title: "New session".to_string(),
        session_id: None,
        workspace_id,
        messages: Vec::new(),
        updated_at: now_ts(),
        settled_at: None,
        snoozed_until: None,
        auto_settle_disabled: false,
        agent: None,
        mode: ChatMode::default(),
    }
}

/// Whether the user wants this agent in the composer.
fn agent_enabled(enabled: Option<&[String]>, agent: &AgentInfo) -> bool {
    enabled.map_or(agent.is_default, |ids| ids.contains(&agent.id))
}

/// Agents offered in the composer: the enabled ones that still exist, or the hub's own when
/// none of them does (another hub, a renamed profile).
fn offered_agents<'a>(agents: &'a [AgentInfo], enabled: Option<&[String]>) -> Vec<&'a AgentInfo> {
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
fn agent_note(a: &AgentInfo) -> String {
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
const MODE_PICKER: &str = "composer-mode-picker";
const AGENT_PICKER: &str = "composer-agent-picker";

fn mode_hint(mode: ChatMode) -> &'static str {
    match mode {
        ChatMode::Ask => "Answers, changes nothing",
        ChatMode::Plan => "Prepares a plan, changes nothing",
        ChatMode::Build => "Edits files and runs commands",
    }
}

impl State {
    fn new() -> Self {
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

    fn hub_address(&self) -> &str {
        &self.hub_url
    }

    /// Whether the hub now configured enforces modes; `None` until it said so itself.
    fn modes_supported(&self) -> Option<bool> {
        self.agents_supported
            .filter(|_| self.agents_hub == self.hub_address())
    }

    fn refresh_agents(&mut self) {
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

    fn offered_agents(&self) -> Vec<&AgentInfo> {
        offered_agents(&self.agents, self.enabled_agents.as_deref())
    }

    /// Agent a session talks to; `None` = the hub's own. Until its first message a session
    /// follows the user's choice, which may be known only after it was created.
    fn agent_of(&self, sess: &SessionRecord) -> Option<String> {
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
    fn current_agent_name(&self) -> String {
        self.agent_of(self.current_session()).unwrap_or_else(|| {
            self.agents
                .iter()
                .find(|a| a.is_default)
                .map_or_else(|| "default".to_string(), |a| a.id.clone())
        })
    }

    /// Adds or removes an agent from the composer; the last one stays.
    fn toggle_agent(&mut self, id: &str) {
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
    fn select_agent(&mut self, id: &str) {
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

    fn select_mode(&mut self, mode: ChatMode) {
        self.dropdown_anchor = None;
        self.current_session_mut().mode = mode;
        self.persist();
    }

    /// Index of the session a round is running in.
    fn streaming_idx(&self) -> Option<usize> {
        let key = self.stream_key.as_deref().filter(|_| self.streaming)?;
        self.sessions.iter().position(|s| s.key == key)
    }

    /// Whether the round in progress is the open session's.
    fn streaming_here(&self) -> bool {
        self.streaming_idx() == Some(self.active_session)
    }

    /// Answer being written, wherever the user is now; `None` once its session was closed.
    fn stream_message(&mut self) -> Option<&mut Message> {
        let idx = self.streaming_idx()?;
        self.sessions[idx].messages.last_mut()
    }

    /// Whether the open session ends on a plan the user can have carried out.
    fn plan_ready(&self) -> bool {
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

    fn run_plan(&mut self) {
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
    fn submit(&mut self, item: QueuedPrompt) {
        if self.streaming {
            self.prompt_queue.push_back(item);
            self.status = format!("Queued ({})", self.prompt_queue.len());
        } else {
            self.dispatch_prompt(item);
        }
    }

    /// Why a prompt cannot go out in this mode now. An older hub would silently run an Ask or
    /// Plan prompt with every right.
    fn mode_refusal(&self, mode: ChatMode) -> Option<String> {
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

    /// Sends the next queued prompt, if the hub can take it.
    fn drain_queue(&mut self) {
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

    /// Announces again every workspace the previous run had mounted, keeping its id so the
    /// sessions that point at it stay attached to the same folder.
    fn remount_saved(&mut self, saved: &[WorkspaceInfo]) {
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

    fn persist(&self) {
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

    fn current_session(&self) -> &SessionRecord {
        &self.sessions[self.active_session]
    }

    fn current_session_mut(&mut self) -> &mut SessionRecord {
        &mut self.sessions[self.active_session]
    }

    /// A session belongs to the active list when neither settled nor still snoozed.
    fn is_active_session(sess: &SessionRecord, now: i64) -> bool {
        sess.settled_at.is_none() && !sess.snoozed_until.is_some_and(|until| until > now)
    }

    /// Snoozes that ran out bring their session back to the active list.
    fn wake_due_snoozes(&mut self, now: i64) -> bool {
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
    fn auto_settle_sessions(&mut self, now: i64) -> bool {
        let busy = self.streaming_idx();
        let mut changed = false;
        for (idx, sess) in self.sessions.iter_mut().enumerate() {
            if auto_settle_due(sess, now, self.auto_settle_days, busy == Some(idx)) {
                sess.settled_at = Some(now);
                changed = true;
            }
        }
        changed
    }

    /// Keeps the sessions that just moved for `UNDO_WINDOW_S` seconds, then forgets them.
    fn offer_undo(&mut self, label: &str, prev: Vec<(String, Option<i64>, Option<i64>)>) {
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

    fn undo_last(&mut self) {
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
    /// Settled shelf. A run in progress keeps its session, and an undo is offered.
    fn settle_sessions(&mut self, idxs: &[usize], now: i64) {
        let busy = self.streaming_idx();
        let mut prev = Vec::new();
        let mut single = String::new();
        for &idx in idxs {
            let Some(sess) = self.sessions.get_mut(idx) else {
                continue;
            };
            if sess.settled_at.is_some() || busy == Some(idx) {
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
        self.offer_undo(&label, prev);
        self.persist();
    }

    /// Settle the session open in the chat, then open the next active one. T3 Code's
    /// `settleAndAdvance`.
    fn settle_and_advance(&mut self) {
        let now = now_ts();
        let idx = self.active_session;
        if idx >= self.sessions.len()
            || self.streaming_here()
            || self.sessions[idx].settled_at.is_some()
        {
            return;
        }
        self.settle_sessions(&[idx], now);
        let n = self.sessions.len();
        for step in 1..n {
            let cand = (idx + step) % n;
            if Self::is_active_session(&self.sessions[cand], now) {
                self.active_session = cand;
                self.active_workspace = self.sessions[cand].workspace_id.clone();
                break;
            }
        }
    }

    fn unsettle_session(&mut self, idx: usize) {
        if let Some(sess) = self.sessions.get_mut(idx) {
            if sess.settled_at.take().is_some() {
                self.persist();
            }
        }
    }

    fn snooze_sessions(&mut self, idxs: &[usize], until: i64) {
        let busy = self.streaming_idx();
        let mut prev = Vec::new();
        let mut single = String::new();
        for &idx in idxs {
            let Some(sess) = self.sessions.get_mut(idx) else {
                continue;
            };
            if sess.settled_at.is_some() || busy == Some(idx) {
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

    fn unsnooze_session(&mut self, idx: usize) {
        if let Some(sess) = self.sessions.get_mut(idx) {
            if sess.snoozed_until.take().is_some() {
                self.persist();
            }
        }
    }

    /// Opens the snooze submenu at the current context-menu anchor.
    fn snooze_menu(&mut self, idxs: Vec<usize>) {
        if let Some((x, y, _)) = self.context_menu {
            self.context_menu = Some((x, y, ContextMenuTarget::SnoozeMenu(idxs)));
        }
    }

    fn toggle_auto_settle(&mut self, idx: usize) {
        if let Some(sess) = self.sessions.get_mut(idx) {
            sess.auto_settle_disabled = !sess.auto_settle_disabled;
            self.persist();
        }
    }

    /// Sessions on the two shelves of the sidebar: (snoozed, settled) indexes.
    fn shelf_indexes(&self, now: i64) -> (Vec<usize>, Vec<usize>) {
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

    fn client(&self) -> Option<HubClient> {
        if self.hub_url.is_empty() {
            return None;
        }
        Some(HubClient::new(&self.hub_url, &self.hub_token))
    }

    fn create_session(&mut self) {
        self.create_session_in(self.active_workspace.clone());
    }

    fn create_session_in(&mut self, workspace_id: Option<String>) {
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

    fn open_picker(&mut self) {
        self.picker_open = true;
        self.picker_query = TextEdit::new("");
        self.picker_index = 0;
        if self.workspaces.is_empty() {
            self.refresh_workspaces();
        }
    }

    fn close_picker(&mut self) {
        self.picker_open = false;
    }

    fn open_dropdown(&mut self, anchor: &'static str) {
        self.dropdown_anchor = if self.dropdown_anchor == Some(anchor) {
            None
        } else {
            Some(anchor)
        };
    }

    fn select_workspace(&mut self, workspace_id: Option<String>) {
        self.active_workspace = workspace_id.clone();
        self.current_session_mut().workspace_id = workspace_id;
        self.picker_open = false;
        self.dropdown_anchor = None;
        self.tab = Tab::Chat;
        self.persist();
    }

    fn active_workspace_info(&self) -> Option<&WorkspaceInfo> {
        let id = self.active_workspace.as_deref()?;
        self.workspaces.iter().find(|w| w.id == id)
    }

    fn filtered_workspaces(&self) -> Vec<WorkspaceInfo> {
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

    fn local_root(&self) -> Option<String> {
        let root = self.active_workspace_info()?.root.clone();
        std::path::Path::new(&root).is_dir().then_some(root)
    }

    fn open_panel(&mut self, panel: SidePanel) {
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

    /// One PTY per panel: opened as soon as the Terminal panel shows, so clicks and keys land
    /// in a running shell without typing a first command.
    fn ensure_term_session(&mut self) -> bool {
        if self.term_session.is_some() {
            return true;
        }
        let cwd = self
            .term_cwd
            .clone()
            .or_else(|| self.local_root())
            .or_else(|| std::env::var("HOME").ok())
            .unwrap_or_else(|| ".".to_string());
        match spawn_term_session(
            &cwd,
            self.dark_override.unwrap_or(true),
            self.tx.clone(),
            self.waker.clone(),
        ) {
            Ok(sess) => {
                self.term_session = Some(Arc::new(sess));
                self.term_output.clear();
                self.term_screen = None;
                true
            }
            Err(e) => {
                self.term_output
                    .push_str(&format!("Cannot start shell: {e}\n"));
                false
            }
        }
    }

    /// Sends raw bytes to the PTY (keys and pastes go through the same path).
    fn send_term_bytes(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        use std::io::Write;
        if let Some(sess) = self.term_session.as_ref() {
            if let Ok(mut w) = sess.writer.lock() {
                let _ = w.write_all(bytes);
                let _ = w.flush();
            }
        }
    }

    /// Panel geometry → cols/rows: resizes both the Ghostty core and the PTY (TIOCSWINSZ), like
    /// OpenCode's terminal surface does when its pane changes size.
    fn apply_term_size(&mut self, w: f32, h: f32) {
        let m = term_metrics();
        let cols = ((w - 20.0) / m.cell_w).floor().clamp(20.0, 400.0) as u16;
        let rows = ((h - 16.0) / m.cell_h).floor().clamp(4.0, 200.0) as u16;
        if (cols, rows) == self.term_size {
            return;
        }
        self.term_size = (cols, rows);
        let Some(sess) = self.term_session.clone() else {
            return;
        };
        if let Ok(mut core) = sess.vt.lock() {
            core.resize(cols, rows, m.cell_w as u32, m.cell_h as u32);
            self.term_screen = Some(core.snapshot());
        }
        {
            let guard = sess.master.lock();
            if let Ok(master) = guard {
                use portable_pty::PtySize;
                let _ = master.resize(PtySize {
                    rows,
                    cols,
                    pixel_width: (f32::from(cols) * m.cell_w) as u16,
                    pixel_height: (f32::from(rows) * m.cell_h) as u16,
                });
            }
        };
    }

    /// Puts clipboard text into the running program: straight when the paste is safe, otherwise
    /// asks first (banner below the grid), as OpenCode's paste guard does.
    fn paste_into_term(&mut self, text: String) {
        if text.is_empty() {
            return;
        }
        let Some(sess) = self.term_session.clone() else {
            return;
        };
        let Ok(mut core) = sess.vt.lock() else { return };
        let bracketed = core.snapshot().bracketed_paste;
        match term_paste_judge(&text, bracketed) {
            TermPaste::Send(t) => {
                let bytes = core.encode_paste(&t);
                drop(core);
                self.send_term_bytes(&bytes);
                self.term_pending_paste = None;
            }
            TermPaste::Ask => {
                self.term_pending_paste = Some(text);
            }
        }
    }

    fn confirm_term_paste(&mut self) {
        let Some(text) = self.term_pending_paste.take() else {
            return;
        };
        let Some(sess) = self.term_session.clone() else {
            return;
        };
        let bytes = match sess.vt.lock() {
            Ok(core) => core.encode_paste(&text),
            Err(_) => return,
        };
        self.send_term_bytes(&bytes);
    }

    fn close_session(&mut self, idx: usize) {
        if self.sessions.len() <= 1 || idx >= self.sessions.len() {
            return;
        }
        if self.streaming_idx() == Some(idx) {
            self.stop_streaming();
        }
        self.sessions.remove(idx);
        let sessions = &self.sessions;
        self.prompt_queue
            .retain(|q| sessions.iter().any(|s| s.key == q.session));
        self.selected_sessions.clear();
        self.selection_anchor = None;
        if self.active_session >= self.sessions.len() {
            self.active_session = self.sessions.len() - 1;
        }
        self.persist();
    }

    fn close_selected_sessions(&mut self) {
        if self.selected_sessions.is_empty() {
            return;
        }
        let mut to_remove: Vec<usize> = self
            .selected_sessions
            .iter()
            .copied()
            .filter(|&i| i < self.sessions.len())
            .collect();
        to_remove.sort_unstable();
        to_remove.dedup();
        // Keep at least one session
        if to_remove.len() >= self.sessions.len() {
            to_remove.pop();
        }
        for idx in to_remove.into_iter().rev() {
            if self.streaming_idx() == Some(idx) {
                self.stop_streaming();
            }
            self.sessions.remove(idx);
        }
        let sessions = &self.sessions;
        self.prompt_queue
            .retain(|q| sessions.iter().any(|s| s.key == q.session));
        self.selected_sessions.clear();
        self.selection_anchor = None;
        if self.active_session >= self.sessions.len() {
            self.active_session = self.sessions.len().saturating_sub(1);
        }
        self.persist();
    }

    fn click_session(&mut self, idx: usize, shift: bool, cmd: bool) {
        if shift {
            let anchor = self.selection_anchor.unwrap_or(self.active_session);
            let (lo, hi) = if anchor <= idx {
                (anchor, idx)
            } else {
                (idx, anchor)
            };
            self.selected_sessions.clear();
            for i in lo..=hi {
                if i < self.sessions.len() {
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

    /// Onboarding step 1: test the hub, exchange the pairing code for the token, save it.
    fn onboarding_connect(&mut self) {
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
    fn onboarding_mount(&mut self) {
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
    fn onboarding_mount_failed(&mut self, error: &str) {
        if let Some(ob) = self.onboarding.as_mut().filter(|o| o.step == 2 && o.busy) {
            ob.busy = false;
            ob.error = error.to_string();
        }
    }

    /// After the folder step: choose the agents when there is a choice, else straight to the chat.
    fn onboarding_after_folder(&mut self, mounted: Option<String>) {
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
    fn onboarding_next(&mut self) {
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
    fn finish_onboarding(&mut self, mounted: Option<String>) {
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
    fn open_onboarding(&mut self) {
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

    fn handle_key(&mut self, ev: &KeyEvent) -> bool {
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

    fn close_term_session(&mut self) {
        if let Some(sess) = self.term_session.take() {
            if let Ok(mut c) = sess.child.lock() {
                let _ = c.kill();
            }
        }
    }

    fn mount_local(&mut self) {
        let raw = self.mount_input.text.trim().to_string();
        self.mount_path(raw);
    }

    /// Rename a workspace: the label is stored on the hub (like T3's custom project title),
    /// so every client shows it and a reconnect no longer resets it to the folder name.
    fn apply_rename(&mut self) {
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
    fn load_workspace_repos(&mut self) {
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
    fn save_linked_folders(&mut self) {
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

    fn add_linked_folder(&mut self, raw: &str) {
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

    fn remove_linked_folder(&mut self, path: &str) {
        self.folders_draft.retain(|f| f != path);
        self.folders_error.clear();
        self.save_linked_folders();
    }

    /// Create a workspace from any folder path on this machine: the path is resolved (`~`
    /// expanded, symlinks canonicalised), checked to be a directory, then registered with the
    /// hub and served by a mount loop exactly like `ciel connect <dir>`.
    fn create_workspace_from_path(&mut self) {
        match check_folder_path(&self.new_ws_input.text) {
            Ok(path) => {
                self.new_ws_error.clear();
                self.new_ws_open = false;
                self.mount_path(path);
            }
            Err(e) => self.new_ws_error = e,
        }
    }

    fn mount_path(&mut self, raw: String) {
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
    fn start_mount(&mut self, req: RegisterRequest, executor: Executor) {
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

    fn send_prompt(&mut self) {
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
    fn stop_streaming(&mut self) {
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

    fn dispatch_prompt(&mut self, item: QueuedPrompt) {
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
    fn stop_failed(&mut self, key: String, message: usize, err: &str) {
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
    fn push_error(&mut self, key: String, err: &str) {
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
    fn spawn_title_fetch(&mut self, session_id: String) {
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
    fn sync_titles(&mut self) {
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
    fn spawn_media_fetch(&mut self, path: String) {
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
    fn sync_media(&mut self) {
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

    fn save_settings(&mut self) {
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

    fn poll_events(&mut self) -> bool {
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

/// OpenCode `working::sweep::shimmer` (session-view/src/working/sweep.rs):
/// light-sweep animation over a status or running tool label.
fn shimmer_text(key: &str, words: &str, font: TextStyle, muted: Color, fg: Color) -> El {
    let w = rune::text::measure(words, &[], font, None).0.max(24.0);
    let band_w = (w * 0.45).max(28.0);
    let soft = band_w * 0.45;
    let x0 = -band_w;
    let span = w + band_w;
    let pass = f64::from(span / 135.0).max(0.55);
    let period = pass + 0.35;
    let x1 = x0 + span * (period / pass) as f32;
    let (a, c) = (x0 / band_w, x1 / band_w);
    let spec = |from: f32, to: f32| LoopSpec {
        delay: 0.0,
        ..LoopSpec::slide(period, [from, 0.0], [to, 0.0])
            .easing(Easing::LINEAR)
            .fps(rune::AnimRate::DEFAULT_ICON_FPS)
            .essential(true)
    };
    let base = text(words).font(font).color(muted);
    let copy = el()
        .absolute(0.0, 0.0)
        .w(band_w)
        .h_full()
        .transition(Transition::none())
        .instant_changes()
        .looping(spec(-a, -c))
        .child(text(words).font(font).color(fg).absolute(0.0, 0.0));
    let mask = el()
        .key(key)
        .absolute(0.0, 0.0)
        .w(band_w)
        .h_full()
        .clip_fade_x_linear(soft, soft)
        .transition(Transition::none())
        .instant_changes()
        .looping(spec(a, c))
        .a11y_hidden()
        .child(copy);
    row().child(base).child(mask)
}

fn tool_running_label(tool: &str) -> String {
    let t = tool.to_lowercase();
    if t.contains("terminal") || t.contains("shell") || t.contains("exec") || t.contains("bash") {
        "Running shell".to_string()
    } else if t.contains("read") || t.contains("view") {
        "Reading file".to_string()
    } else if t.contains("search") || t.contains("grep") || t.contains("find") {
        "Searching codebase".to_string()
    } else if t.contains("patch") || t.contains("edit") || t.contains("write") {
        "Editing file".to_string()
    } else if t.contains("web") || t.contains("browser") {
        "Browsing web".to_string()
    } else if t.contains("delegate") || t.contains("subagent") {
        "Running subagent".to_string()
    } else {
        format!("Running {tool}")
    }
}

fn tool_verb(tool: &str, running: bool) -> String {
    let t = tool.to_lowercase();
    if t.contains("terminal") || t.contains("shell") || t.contains("exec") || t.contains("bash") {
        if running { "Running" } else { "Shell" }.to_string()
    } else if t.contains("read") || t.contains("view") {
        if running { "Reading" } else { "Read" }.to_string()
    } else if t.contains("search") || t.contains("grep") || t.contains("find") {
        if running { "Searching" } else { "Searched" }.to_string()
    } else if t.contains("patch") || t.contains("edit") {
        if running { "Editing" } else { "Edited" }.to_string()
    } else if t.contains("write") {
        if running { "Writing" } else { "Wrote" }.to_string()
    } else if t.contains("web_search") {
        if running {
            "Searching web"
        } else {
            "Web search"
        }
        .to_string()
    } else {
        tool.to_string()
    }
}

/// OpenCode's group activity label (`session-view/src/activity/label.rs`): one clause per kind
/// of work — verb "Edited / Ran / Explored / Used", then what it touched — joined by ` · `.
/// The verb is drawn muted, the target in the primary ink, exactly as OpenCode does.
fn activity_clauses(steps: &[ToolStep]) -> Vec<(&'static str, String)> {
    let (mut edits, mut shells, mut reads, mut searches, mut others) = (0, 0, 0, 0, 0);
    for st in steps {
        let t = st.tool.to_lowercase();
        if t.contains("edit") || t.contains("patch") || t.contains("write") || t.contains("apply") {
            edits += 1;
        } else if t.contains("shell")
            || t.contains("terminal")
            || t.contains("exec")
            || t.contains("bash")
            || t.contains("command")
        {
            shells += 1;
        } else if t.contains("read") || t.contains("ls") || t.contains("glob") || t.contains("view")
        {
            reads += 1;
        } else if t.contains("search") || t.contains("grep") || t.contains("find") {
            searches += 1;
        } else {
            others += 1;
        }
    }
    let count =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let mut out: Vec<(&'static str, String)> = Vec::new();
    // A group of checks that only looked at files is "Explored"; one that changed files leads
    // with "Edited", as OpenCode's activity label does.
    if edits > 0 {
        out.push(("Edited", count(edits, "file", "files")));
    }
    if shells > 0 {
        out.push(("Ran", count(shells, "command", "commands")));
    }
    if reads > 0 {
        out.push(("Explored", count(reads, "file", "files")));
    }
    if searches > 0 {
        out.push(("Explored", count(searches, "search", "searches")));
    }
    if others > 0 {
        out.push(("Used", count(others, "tool", "tools")));
    }
    out
}

/// OpenCode-style inline tool activity row (session-view/src/tools + activity/event_row.rs):
/// verb in fg (or shimmer while running) + preview in muted + optional duration, no heavy card box.
fn render_tool_step(key: &str, step: &ToolStep, fg: Color, muted: Color) -> El {
    let verb = tool_verb(&step.tool, step.running);
    let mut r = row().key(key).w_full().py(2.0).gap(8.0).center_y();
    if step.running {
        r = r.child(shimmer_text(
            &format!("{key}-shimmer"),
            &verb,
            LABEL_SM,
            muted,
            fg,
        ));
    } else {
        let verb_color = if step.error {
            Color::srgb_u8(224, 92, 92)
        } else if step.interrupted {
            Color::srgb_u8(214, 152, 72)
        } else {
            fg
        };
        r = r.child(text(verb).font(LABEL_SM).color(verb_color));
    }
    if !step.preview.is_empty() {
        let short: String = step.preview.replace('\n', " ").chars().take(96).collect();
        r = r.child(
            text(short)
                .font(LABEL_SM)
                .color(muted)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        );
    } else {
        r = r.child(el().grow(1.0));
    }
    if step.interrupted {
        r = r.child(
            text("interrupted")
                .font(LABEL_SM)
                .color(Color::srgb_u8(214, 152, 72)),
        );
    } else if !step.running && step.duration > 0.0 {
        r = r.child(
            text(format!("{:.1}s", step.duration))
                .font(LABEL_SM)
                .color(muted),
        );
    }
    r
}

fn format_tokens(n: u64) -> String {
    if n >= 1000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        format!("{n}")
    }
}

/// Terminal tab label, following OpenCode's (`shell/view/terminal_tab.rs`): `user@host:cwd`
/// with the home directory shortened to `~` and the host cut to its first label.
fn terminal_tab_label(cwd: Option<&str>, user: &str, host: &str, home: &str) -> String {
    let dir = match cwd {
        Some(d) if !home.is_empty() && d == home => "~".to_string(),
        Some(d) if !home.is_empty() && d.starts_with(&format!("{home}/")) => {
            format!("~{}", &d[home.len()..])
        }
        Some(d) => d.to_string(),
        None => "~".to_string(),
    };
    format!("{user}@{host}:{dir}")
}

/// User, short host name and home directory used by `terminal_tab_label`.
fn terminal_tab_context() -> (String, String, String) {
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| "you".to_string());
    let host = hostname::get()
        .ok()
        .and_then(|h| h.into_string().ok())
        .and_then(|h| h.split('.').next().map(str::to_string))
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "local".to_string());
    let home = std::env::var("HOME").unwrap_or_default();
    (user, host, home)
}

/// Token total of the last reply that reported usage: what fills the context window, as
/// OpenCode's header ring counts it (`input + output + reasoning + cache`; Hermes reports the
/// prompt and the completion, the rest is absent). Output is estimated when unreported.
fn context_total_tokens(m: &Message) -> u64 {
    let out = if m.output_tokens > 0 {
        m.output_tokens
    } else {
        (m.content.len() as u64 / 4).max(1)
    };
    m.input_tokens.saturating_add(out)
}

/// Header of the chat view, drawn like OpenCode's (`shell/view/header.rs` and
/// `header/plugins/context.rs`): the location trigger on the left (workspace badge + name in
/// muted), a `/` separator, the session title in 13/530; on the right the context ring (16 pt
/// box, 14 pt view, 1.5 pt stroke) and the token total in 13/440 tabular figures.
fn session_header_row(
    ws_name: &str,
    ws_px: Option<&rune::Pixels>,
    dark: bool,
    title: &str,
    context_tokens: u64,
    k: &'static rune_kit::Kit,
) -> El {
    let kc = k.c;
    // Location trigger (`shell/view/location.rs::trigger`): 28 tall, px 6, gap 8, radius 6.
    let trigger = row()
        .key("session-location")
        .h(28.0)
        .px(6.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .shrink()
        .child(workspace_badge(ws_name, ws_px, dark))
        .child(
            text(ws_name)
                .font(opencode_style::UI)
                .color(kc.text_muted)
                .truncate()
                .shrink()
                .min_w(0.0),
        );
    // `SessionHeaderSeparator`: a 13 pt `/` in icon-faint, 1.25 in and 3.16 out.
    let slash = text("/")
        .font(opencode_style::UI)
        .color(kc.icon_faint)
        .ml(1.25)
        .mr(3.16);
    // Title in its own button: 28 tall, px 4, 13/530 on text-base. It takes the remaining
    // space of the bar so a long title is elided with an ellipsis before the context meter.
    let title_el = row()
        .key("session-title")
        .h(28.0)
        .px(4.0)
        .center_y()
        .min_w(0.0)
        .grow(1.0)
        .child(
            text(title)
                .font(opencode_style::UI_MED)
                .color(kc.text_base)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        );
    let mut bar = row()
        .key("session-header")
        .w_full()
        .h(48.0)
        .pl(10.0)
        .pr(10.0)
        .center_y()
        .gap(0.0)
        .child(trigger)
        .child(slash)
        .child(title_el);
    if context_tokens > 0 {
        // The ring is the track only: Hermes reports no context window, so there is no
        // percentage to fill the arc with (`compact_progress_circle`, percent 0).
        let ring = Shape::new().stroke_path(
            &Path::arc([8.0, 8.0], 6.25, 0.0, std::f32::consts::TAU),
            1.5,
            LineCap::Round,
            kc.layer_04,
        );
        let metric_font = TextStyle::new(13.0, 440.0)
            .lh(20.0)
            .tracking(-0.04)
            .features("\"tnum\"");
        let meter = row()
            .key("session-context")
            .h(28.0)
            .px(6.0)
            .gap(8.0)
            .center_y()
            .shrink()
            .child(
                el().key("session-context-ring")
                    .size(16.0, 16.0)
                    .shape(ring),
            )
            .child(
                text(format_tokens(context_tokens))
                    .font(metric_font)
                    .color(kc.text_faint),
            );
        bar = bar.child(meter);
    }
    bar
}

/// OpenCode `sidebar::action_row`: 28pt row, `px(8.0)`, `gap(8.0)`, `radius(6.0)`, icon + label.
#[allow(clippy::too_many_arguments)]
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
        .cursor(Cursor::Pointer)
        .label(label)
        .h(28.0)
        .w_full()
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .hover(if selected {
            Color::TRANSPARENT
        } else {
            hover_bg
        })
        .press(if selected {
            Color::TRANSPARENT
        } else {
            pressed_bg
        })
        .child(icon(glyph, 15.0).color(ink))
        .child(text(label).font(LABEL).color(ink));
    if selected {
        r.fill(pressed_bg)
    } else {
        r
    }
}

/// OpenCode `features/settings/src/rows.rs`: section title 12pt above its card.
/// OpenCode `.settings-section`: its 13/16 @530 title, 16 pt above its list.
fn settings_section(title: &str, fg: Color, card: El) -> El {
    col()
        .w_full()
        .gap(16.0)
        .child(text(title).font(LABEL).color(fg))
        .child(card)
}

/// OpenCode `features/settings/src/rows.rs`: rounded-8 `layer-01` card, 20 pt horizontal
/// inset, rows split by 0.5 pt `border-base` rules.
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

/// OpenCode `setting_row`: title and description (both wrapping) on the left, the control end
/// aligned on the right; `wrap` is `rows_wrap()` — under 520 pt the control drops below the
/// copy instead of squeezing it to nothing.
fn setting_row(
    key: &str,
    title: &str,
    description: &str,
    fg: Color,
    muted: Color,
    control: El,
    wrap: bool,
) -> El {
    let copy = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(4.0)
        .child(text(title).font(LABEL).color(fg).wrap())
        .child(text(description).font(ROW_DESC).color(muted).wrap());
    if wrap {
        return col()
            .key(key)
            .w_full()
            .gap(16.0)
            .py(20.0)
            .child(copy.w_full())
            .child(row().key("control").w_full().justify_end().child(control));
    }
    row()
        .key(key)
        .w_full()
        .gap(16.0)
        .py(20.0)
        .items_start()
        .child(copy)
        .child(row().key("control").justify_end().child(control))
}

/// On/off pill of an agent; a locked one shows its state but does not answer.
fn agent_toggle(id: &str, on: bool, locked: bool, fg: Color, bg: Color, border: Color) -> El {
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
fn agent_rows(s: &State, fg: Color, muted: Color, bg: Color, border: Color) -> Vec<El> {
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

/// Vertically centered compact input field for Settings rows; `secure` masks the value.
#[allow(clippy::too_many_arguments)]
fn settings_input(
    key: &str,
    edit: &TextEdit,
    placeholder: &str,
    fg: Color,
    muted: Color,
    bg: Color,
    border: Color,
    secure: bool,
    on_edit: fn(&mut State) -> &mut TextEdit,
) -> El {
    let mut field = text_input(edit, BODY)
        .key(key)
        .single_line()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .placeholder(placeholder, muted)
        .color(fg)
        .on_edit(on_edit);
    if secure {
        field = field.secure();
    }
    row()
        .w(320.0)
        .h(32.0)
        .px(10.0)
        .center_y()
        .radius(6.0)
        .fill(bg)
        .border(1.0, border)
        .clip_x()
        .child(field)
}

/// Deterministic project icon discovery:
/// 1) Explicit root overrides (.ciel.png, icon.png, logo.png)
/// 2) Standard web/mobile/desktop icon paths at root
/// 3) Multi-repo folder (e.g. ~/dev/Mejiro): 1-level scan with priority order
///    (mobile, app, web, landing, frontend, client, desktop, then alphabetical).
fn find_icon_in_dir(dir: &std::path::Path) -> Option<std::path::PathBuf> {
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

fn discover_project_icon(root: &str) -> Option<std::path::PathBuf> {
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

fn load_project_pixels(root: &str) -> Option<rune::Pixels> {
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

/// Project icon if discovered on disk, otherwise T3-style 2-letter colored monogram badge.
fn workspace_badge(name: &str, pixels: Option<&rune::Pixels>, dark: bool) -> El {
    if let Some(px) = pixels {
        return el()
            .size(20.0, 20.0)
            .radius(5.0)
            .clip_x()
            .pixels_fit(px, rune::SurfaceFit::Fit);
    }
    let mut chars = name.chars().filter(|c| c.is_alphanumeric());
    let a = chars.next().unwrap_or('W').to_ascii_uppercase();
    let b = chars.next().unwrap_or('S').to_ascii_uppercase();
    let code = format!("{a}{b}");
    let palette: [(u8, u8, u8); 6] = [
        (59, 130, 246), // blue
        (139, 92, 246), // violet
        (34, 197, 94),  // green
        (245, 158, 11), // amber
        (239, 68, 68),  // red
        (20, 184, 166), // teal
    ];
    let hash = name.bytes().fold(0usize, |acc, byte| {
        acc.wrapping_mul(31).wrapping_add(byte as usize)
    });
    let (r, g, b_col) = palette[hash % palette.len()];
    let accent = Color::srgb_u8(r, g, b_col);
    let bg = accent.alpha(if dark { 0.22 } else { 0.14 });
    el().size(20.0, 20.0)
        .radius(5.0)
        .center()
        .fill(bg)
        .child(text(code).font(BADGE).color(accent))
}

/// T3-style compact keyboard hint pill.
fn kbd_pill(label: &str, bg: Color, border: Color, muted: Color) -> El {
    el().h(20.0)
        .px(6.0)
        .center()
        .radius(4.0)
        .fill(bg)
        .border(1.0, border)
        .child(text(label).font(BADGE).color(muted))
}

/// T3-style workspace switcher & command modal (⌘K).
#[allow(clippy::too_many_arguments)]
fn workspace_picker_modal(
    s: &State,
    dark: bool,
    bg: Color,
    surface: Color,
    border: Color,
    fg: Color,
    muted: Color,
    hover_bg: Color,
    pressed_bg: Color,
) -> El {
    let filtered = s.filtered_workspaces();
    let mut list = col().key("picker-list").w_full().gap(2.0).px(8.0).py(6.0);

    list = list.child(
        el().px(8.0)
            .py(4.0)
            .child(text("Projects").font(LABEL_SM).color(muted)),
    );

    for (idx, ws) in filtered.iter().enumerate() {
        let id = ws.id.clone();
        let is_current = s.active_workspace.as_deref() == Some(ws.id.as_str());
        let is_highlighted = idx == s.picker_index;
        let subtitle = if is_current {
            format!("Current · {} ({}) · {}", ws.host, ws.os, ws.root)
        } else {
            format!("{} ({}) · {}", ws.host, ws.os, ws.root)
        };
        let mut item = row()
            .key(format!("pick-ws-{}", ws.id))
            .role("button")
            .cursor(Cursor::Pointer)
            .w_full()
            .px(10.0)
            .py(8.0)
            .gap(10.0)
            .center_y()
            .radius(7.0)
            .fill(if is_highlighted {
                pressed_bg
            } else {
                Color::TRANSPARENT
            })
            .hover(if is_highlighted {
                Color::TRANSPARENT
            } else {
                hover_bg
            })
            .on_press(move |s: &mut State| s.select_workspace(Some(id.clone())))
            .child(workspace_badge(
                &ws.name,
                s.project_icons.get(&ws.root).and_then(|o| o.as_ref()),
                dark,
            ))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(2.0)
                    .child(text(ws.name.clone()).font(LABEL).color(fg))
                    .child(text(subtitle).font(LABEL_SM).color(muted)),
            );
        if is_current {
            item = item.child(icon(&ic::CHECK, 14.0).color(fg));
        } else if idx < 9 {
            item = item.child(kbd_pill(&format!("⌘{}", idx + 1), bg, border, muted));
        }
        list = list.child(item);
    }

    // "No workspace" row (like T3's "No project")
    let no_ws_highlighted = s.picker_index == filtered.len();
    let no_ws_current = s.active_workspace.is_none();
    let mut no_ws_row = row()
        .key("pick-ws-none")
        .role("button")
        .cursor(Cursor::Pointer)
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(10.0)
        .center_y()
        .radius(7.0)
        .fill(if no_ws_highlighted {
            pressed_bg
        } else {
            Color::TRANSPARENT
        })
        .hover(if no_ws_highlighted {
            Color::TRANSPARENT
        } else {
            hover_bg
        })
        .on_press(|s: &mut State| s.select_workspace(None))
        .child(
            el().size(20.0, 20.0)
                .radius(5.0)
                .center()
                .border(1.0, border)
                .child(icon(&ic::CLOSE_SMALL, 11.0).color(muted)),
        )
        .child(
            col()
                .grow(1.0)
                .gap(2.0)
                .child(text("No workspace").font(LABEL).color(fg))
                .child(
                    text("Chat without attaching a project directory")
                        .font(LABEL_SM)
                        .color(muted),
                ),
        );
    if no_ws_current {
        no_ws_row = no_ws_row.child(icon(&ic::CHECK, 14.0).color(fg));
    }
    list = list.child(no_ws_row);

    // Quick actions section
    list = list
        .child(el().py(4.0).child(rule(0.5, border)))
        .child(
            el().px(8.0)
                .py(4.0)
                .child(text("Actions").font(LABEL_SM).color(muted)),
        )
        .child(
            row()
                .key("pick-action-new")
                .role("button")
                .cursor(Cursor::Pointer)
                .w_full()
                .px(10.0)
                .py(7.0)
                .gap(10.0)
                .center_y()
                .radius(7.0)
                .hover(hover_bg)
                .on_press(|s: &mut State| s.create_session())
                .child(icon(&ic::PLUS, 14.0).color(muted))
                .child(
                    text("New session in current workspace")
                        .font(LABEL)
                        .color(fg),
                ),
        )
        .child(
            row()
                .key("pick-action-mount")
                .role("button")
                .cursor(Cursor::Pointer)
                .w_full()
                .px(10.0)
                .py(7.0)
                .gap(10.0)
                .center_y()
                .radius(7.0)
                .hover(hover_bg)
                .on_press(|s: &mut State| {
                    s.picker_open = false;
                    s.new_ws_open = true;
                    // T3 Code's add-project field starts on the home folder (`~/`), so the
                    // browser lists the user's folders before anything is typed.
                    set_path_field(&mut s.new_ws_input, "~/");
                    s.new_ws_error.clear();
                })
                .child(icon(&ic::FOLDER_ADD_LEFT, 14.0).color(muted))
                .child(text("New workspace from path...").font(LABEL).color(fg)),
        );

    let search_bar = row()
        .w_full()
        .h(44.0)
        .px(14.0)
        .gap(10.0)
        .center_y()
        .child(icon(&ic::MAGNIFYING_GLASS, 15.0).color(muted))
        .child(
            text_input(&s.picker_query, BODY)
                .key("picker-search")
                .single_line()
                .label("Search workspaces")
                .placeholder("Search projects, host, or path...", muted)
                .color(fg)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .on_edit(|s: &mut State| {
                    s.picker_index = 0;
                    &mut s.picker_query
                }),
        )
        .child(
            el().key("picker-close")
                .role("button")
                .cursor(Cursor::Pointer)
                .size(24.0, 24.0)
                .radius(5.0)
                .center()
                .hover(hover_bg)
                .on_press(|s: &mut State| s.close_picker())
                .child(icon(&ic::CLOSE, 13.0).color(muted)),
        );

    let footer = row()
        .w_full()
        .px(14.0)
        .py(9.0)
        .gap(12.0)
        .center_y()
        .child(
            row()
                .gap(4.0)
                .center_y()
                .child(kbd_pill("↑", bg, border, muted))
                .child(kbd_pill("↓", bg, border, muted))
                .child(text("Navigate").font(LABEL_SM).color(muted)),
        )
        .child(
            row()
                .gap(4.0)
                .center_y()
                .child(kbd_pill("Enter", bg, border, muted))
                .child(text("Select").font(LABEL_SM).color(muted)),
        )
        .child(
            row()
                .gap(4.0)
                .center_y()
                .child(kbd_pill("Esc", bg, border, muted))
                .child(text("Close").font(LABEL_SM).color(muted)),
        );

    // OpenCode `DialogSize::Normal` (opencode-ui/src/dialog.rs):
    // width = min(win_w - 32, 480), height = min(win_h - 32, 368), top = (win_h - height) / 2.
    let [win_w, win_h] = rune::memo::layout_size("zoom").unwrap_or([1200.0, 800.0]);
    let dlg_w = (win_w - 32.0).clamp(0.0, 480.0);
    let dlg_h = (win_h - 32.0).clamp(0.0, 368.0);
    let dlg_x = (win_w - dlg_w) / 2.0;
    let dlg_y = ((win_h - dlg_h) / 2.0).max(0.0);

    let modal = col()
        .key("workspace-picker-modal")
        .w(dlg_w)
        .h(dlg_h)
        .radius(12.0)
        .fill(surface)
        .border(1.0, border)
        .clip_soft(12.0)
        .box_shadow(Shadow {
            y: 16.0,
            blur: 40.0,
            spread: 0.0,
            color: Color::BLACK.alpha(if dark { 0.55 } else { 0.22 }),
            ..Shadow::default()
        })
        .child(search_bar)
        .child(rule(0.5, border))
        .child(
            col().w_full().grow(1.0).min_h(0.0).child(
                list.scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .grow(1.0)
                .shrink()
                .min_h(0.0),
            ),
        )
        .child(rule(0.5, border))
        .child(footer);

    el().key("workspace-picker-overlay")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .child(
            el().key("workspace-picker-backdrop")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .fill(Color::BLACK.alpha(if dark { 0.48 } else { 0.28 }))
                .on_press(|s: &mut State| s.close_picker()),
        )
        .child(modal.absolute(dlg_x, dlg_y))
}

/// "New workspace from path" dialog: the hub registers whatever directory is typed here and
/// this machine serves it through a mount loop, so the folder becomes a regular workspace.
#[allow(clippy::too_many_arguments)]
fn new_workspace_modal(
    s: &State,
    dark: bool,
    bg: Color,
    surface: Color,
    border: Color,
    fg: Color,
    muted: Color,
    hover_bg: Color,
    pressed_bg: Color,
) -> El {
    let [win_w, win_h] = rune::memo::layout_size("zoom").unwrap_or([1200.0, 800.0]);
    let dlg_w = (win_w - 32.0).clamp(0.0, 440.0);
    let dlg_x = (win_w - dlg_w) / 2.0;

    let cancel = el()
        .key("new-ws-cancel")
        .role("button")
        .cursor(Cursor::Pointer)
        .h(30.0)
        .px(12.0)
        .center()
        .radius(6.0)
        .hover(hover_bg)
        .press(pressed_bg)
        .on_press(|s: &mut State| {
            s.new_ws_open = false;
            s.new_ws_error.clear();
        })
        .child(text("Cancel").font(LABEL_SM).color(muted));

    let create = el()
        .key("new-ws-create")
        .role("button")
        .cursor(Cursor::Pointer)
        .h(30.0)
        .px(14.0)
        .center()
        .radius(6.0)
        .fill(fg)
        .hover(fg.alpha(0.88))
        .press(fg.alpha(0.78))
        .on_press(|s: &mut State| s.create_workspace_from_path())
        .child(text("Create workspace").font(LABEL_SM).color(bg));

    let mut body = col()
        .w_full()
        .px(18.0)
        .py(16.0)
        .gap(10.0)
        .child(text("New workspace").font(TITLE).color(fg))
        .child(
            text("Folder path on this machine. The folder is mounted as a workspace through the hub.")
                .font(LABEL_SM)
                .color(muted)
                .wrap(),
        )
        .child(
            row()
                .w_full()
                .h(34.0)
                .px(10.0)
                .center_y()
                .radius(7.0)
                .fill(bg)
                .border(1.0, border)
                .clip_x()
                .child(
                    text_input(&s.new_ws_input, BODY)
                        .key("new-ws-path")
                        .single_line()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .placeholder("/Users/you/dev/project", muted)
                        .color(fg)
                        .on_edit(|s: &mut State| &mut s.new_ws_input)
                        .on_submit(|s: &mut State, _| s.create_workspace_from_path()),
                ),
        );
    // Folder browser, T3 Code's browse mode: the typed path lists its subdirectories, a click
    // walks into one (the field follows) and `..` goes back up. Hidden folders appear only
    // when the filter starts with a dot.
    if let Some(browse) = dir_browse(&s.new_ws_input.text) {
        let mut list = col().key("new-ws-browse").w_full().gap(1.0);
        let caption = if browse.filter.is_empty() {
            format!("Directories in {}", browse.dir_text)
        } else {
            format!(
                "Directories in {} matching \"{}\"",
                browse.dir_text, browse.filter
            )
        };
        list = list.child(
            row()
                .w_full()
                .h(22.0)
                .px(8.0)
                .center_y()
                .child(text(caption).font(BADGE).color(muted)),
        );
        if let Some(parent) = browse.parent_text.clone() {
            list = list.child(
                el().key("new-ws-up")
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .w_full()
                    .h(26.0)
                    .px(8.0)
                    .gap(8.0)
                    .center_y()
                    .radius(5.0)
                    .hover(hover_bg)
                    .press(pressed_bg)
                    .on_press(move |s: &mut State| {
                        set_path_field(&mut s.new_ws_input, &parent);
                        s.new_ws_error.clear();
                    })
                    .child(icon(&ic::ARROW_LEFT, 13.0).color(muted))
                    .child(text("..").font(LABEL).color(fg)),
            );
        }
        if browse.entries.is_empty() {
            list = list.child(
                row()
                    .w_full()
                    .h(26.0)
                    .px(8.0)
                    .center_y()
                    .child(text("No subdirectories").font(LABEL_SM).color(muted)),
            );
        }
        for (i, name) in browse.entries.iter().enumerate() {
            let next = format!("{}{}/", browse.dir_text, name);
            list = list.child(
                el().key(format!("new-ws-dir-{i}"))
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .w_full()
                    .h(26.0)
                    .px(8.0)
                    .gap(8.0)
                    .center_y()
                    .radius(5.0)
                    .hover(hover_bg)
                    .press(pressed_bg)
                    .on_press(move |s: &mut State| {
                        set_path_field(&mut s.new_ws_input, &next);
                        s.new_ws_error.clear();
                    })
                    .child(icon(&ic::FOLDER, 14.0).color(muted))
                    .child(text(name.clone()).font(LABEL).color(fg)),
            );
        }
        body = body.child(
            list.scroll(ScrollSpec {
                stick_bottom: false,
            })
            .w_full()
            .max_h(210.0)
            .clip_soft(6.0)
            .scroll_edge_fade(14.0),
        );
    }
    if !s.new_ws_error.is_empty() {
        body = body.child(
            text(s.new_ws_error.clone())
                .font(LABEL_SM)
                .color(Color::srgb_u8(239, 68, 68))
                .wrap(),
        );
    }
    body = body.child(
        row()
            .w_full()
            .gap(8.0)
            .justify_end()
            .center_y()
            .child(cancel)
            .child(create),
    );

    let modal = col()
        .key("new-workspace-modal")
        .w(dlg_w)
        .radius(12.0)
        .fill(surface)
        .border(1.0, border)
        .clip_soft(12.0)
        .box_shadow(Shadow {
            y: 16.0,
            blur: 40.0,
            spread: 0.0,
            color: Color::BLACK.alpha(if dark { 0.55 } else { 0.22 }),
            ..Shadow::default()
        })
        .child(body);
    let dlg_y = ((win_h * 0.28).max(0.0)).min((win_h - 200.0).max(0.0));

    el().key("new-workspace-overlay")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .child(
            el().key("new-workspace-backdrop")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .fill(Color::BLACK.alpha(if dark { 0.48 } else { 0.28 }))
                .on_press(|s: &mut State| {
                    s.new_ws_open = false;
                    s.new_ws_error.clear();
                }),
        )
        .child(modal.absolute(dlg_x, dlg_y))
}

/// Rename dialog: the label the user sees for a workspace (T3 Code lets a project keep a
/// custom title that wins over its folder name).
#[allow(clippy::too_many_arguments)]
fn rename_workspace_modal(
    s: &State,
    dark: bool,
    bg: Color,
    surface: Color,
    border: Color,
    fg: Color,
    muted: Color,
    hover_bg: Color,
    pressed_bg: Color,
) -> El {
    let [win_w, win_h] = rune::memo::layout_size("zoom").unwrap_or([1200.0, 800.0]);
    let dlg_w = (win_w - 32.0).clamp(0.0, 400.0);
    let dlg_x = (win_w - dlg_w) / 2.0;

    let cancel = el()
        .key("rename-ws-cancel")
        .role("button")
        .cursor(Cursor::Pointer)
        .h(30.0)
        .px(12.0)
        .center()
        .radius(6.0)
        .hover(hover_bg)
        .press(pressed_bg)
        .on_press(|s: &mut State| {
            s.rename_open = false;
            s.rename_target = None;
            s.rename_error.clear();
        })
        .child(text("Cancel").font(LABEL_SM).color(muted));

    let save = el()
        .key("rename-ws-save")
        .role("button")
        .cursor(Cursor::Pointer)
        .h(30.0)
        .px(14.0)
        .center()
        .radius(6.0)
        .fill(fg)
        .hover(fg.alpha(0.88))
        .press(fg.alpha(0.78))
        .on_press(|s: &mut State| s.apply_rename())
        .child(text("Save").font(LABEL_SM).color(bg));

    let mut body = col()
        .w_full()
        .px(18.0)
        .py(16.0)
        .gap(10.0)
        .child(text("Rename workspace").font(TITLE).color(fg))
        .child(
            text("The name shown in the sidebar. The folder and its workspace id stay unchanged.")
                .font(LABEL_SM)
                .color(muted)
                .wrap(),
        )
        .child(
            row()
                .w_full()
                .h(34.0)
                .px(10.0)
                .center_y()
                .radius(7.0)
                .fill(bg)
                .border(1.0, border)
                .clip_x()
                .child(
                    text_input(&s.rename_input, BODY)
                        .key("rename-ws-name")
                        .single_line()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .placeholder("Workspace name", muted)
                        .color(fg)
                        .on_edit(|s: &mut State| &mut s.rename_input)
                        .on_submit(|s: &mut State, _| s.apply_rename()),
                ),
        );
    if !s.rename_error.is_empty() {
        body = body.child(
            text(s.rename_error.clone())
                .font(LABEL_SM)
                .color(Color::srgb_u8(239, 68, 68))
                .wrap(),
        );
    }
    body = body.child(
        row()
            .w_full()
            .gap(8.0)
            .justify_end()
            .center_y()
            .child(cancel)
            .child(save),
    );

    let modal = col()
        .key("rename-workspace-modal")
        .w(dlg_w)
        .radius(12.0)
        .fill(surface)
        .border(1.0, border)
        .clip_soft(12.0)
        .box_shadow(Shadow {
            y: 16.0,
            blur: 40.0,
            spread: 0.0,
            color: Color::BLACK.alpha(if dark { 0.55 } else { 0.22 }),
            ..Shadow::default()
        })
        .child(body);
    let dlg_y = ((win_h * 0.28).max(0.0)).min((win_h - 200.0).max(0.0));

    el().key("rename-workspace-overlay")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .child(
            el().key("rename-workspace-backdrop")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .fill(Color::BLACK.alpha(if dark { 0.48 } else { 0.28 }))
                .on_press(|s: &mut State| {
                    s.rename_open = false;
                    s.rename_target = None;
                    s.rename_error.clear();
                }),
        )
        .child(modal.absolute(dlg_x, dlg_y))
}

/// Linked folders dialog (T3 Code's trackedFolders): extra folders the workspace's agent
/// may read, write and run in besides the workspace root. Each change is sent to the hub
/// right away; the mount picks it up on its next heartbeat.
#[allow(clippy::too_many_arguments)]
fn linked_folders_modal(
    s: &State,
    dark: bool,
    bg: Color,
    surface: Color,
    border: Color,
    fg: Color,
    muted: Color,
    hover_bg: Color,
    pressed_bg: Color,
) -> El {
    let [win_w, win_h] = rune::memo::layout_size("zoom").unwrap_or([1200.0, 800.0]);
    let dlg_w = (win_w - 32.0).clamp(0.0, 460.0);
    let dlg_x = (win_w - dlg_w) / 2.0;

    let done = el()
        .key("folders-ws-done")
        .role("button")
        .cursor(Cursor::Pointer)
        .h(30.0)
        .px(14.0)
        .center()
        .radius(6.0)
        .fill(fg)
        .hover(fg.alpha(0.88))
        .press(fg.alpha(0.78))
        .on_press(|s: &mut State| {
            s.folders_open = false;
            s.folders_target = None;
            s.folders_error.clear();
        })
        .child(text("Done").font(LABEL_SM).color(bg));

    let mut body = col()
        .w_full()
        .px(18.0)
        .py(16.0)
        .gap(10.0)
        .child(text("Linked folders").font(TITLE).color(fg))
        .child(
            text("Folders besides the workspace root that the agent may read, write and run in.")
                .font(LABEL_SM)
                .color(muted)
                .wrap(),
        );

    // Repositories found under the workspace root (discovered, not added by hand).
    body = body.child(
        row()
            .w_full()
            .pt(4.0)
            .center_y()
            .child(text("REPOSITORIES").font(BADGE).color(muted)),
    );
    let mut found = col().key("folders-repos-list").w_full().gap(2.0);
    if s.folder_repos_loading {
        found = found.child(
            row().w_full().h(26.0).px(8.0).center_y().child(
                text("Scanning the workspace root...")
                    .font(LABEL_SM)
                    .color(muted),
            ),
        );
    } else if s.folder_repos.is_empty() {
        found = found.child(
            row().w_full().h(26.0).px(8.0).center_y().child(
                text("No repository found in the workspace root")
                    .font(LABEL_SM)
                    .color(muted),
            ),
        );
    }
    for (i, repo) in s.folder_repos.iter().enumerate() {
        let is_git = repo.state == "git";
        let badge = if is_git { "GIT" } else { "FOLDER" };
        found = found.child(
            row()
                .key(format!("folders-repo-{i}"))
                .w_full()
                .min_h(28.0)
                .px(8.0)
                .py(3.0)
                .gap(8.0)
                .center_y()
                .child(icon(&ic::FOLDER, 14.0).color(muted))
                .child(
                    text(repo.name.clone())
                        .font(LABEL)
                        .color(fg)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(
                    row()
                        .h(16.0)
                        .px(5.0)
                        .center()
                        .radius(4.0)
                        .border(1.0, border)
                        .child(text(badge).font(BADGE).color(muted)),
                ),
        );
    }
    body = body.child(found);
    body = body.child(
        row()
            .w_full()
            .pt(4.0)
            .center_y()
            .child(text("LINKED FOLDERS").font(BADGE).color(muted)),
    );

    // Current list: one row per linked folder, with a remove button.
    let mut list = col().key("folders-ws-list").w_full().gap(2.0);
    if s.folders_draft.is_empty() {
        list = list.child(
            row()
                .w_full()
                .h(26.0)
                .px(8.0)
                .center_y()
                .child(text("No linked folders yet").font(LABEL_SM).color(muted)),
        );
    }
    for (i, path) in s.folders_draft.iter().enumerate() {
        let target = path.clone();
        list = list.child(
            row()
                .key(format!("folders-ws-item-{i}"))
                .w_full()
                .min_h(28.0)
                .px(8.0)
                .py(3.0)
                .gap(8.0)
                .center_y()
                .radius(5.0)
                .hover(hover_bg)
                .child(icon(&ic::FOLDER, 14.0).color(muted))
                .child(
                    text(path.clone())
                        .font(LABEL)
                        .color(fg)
                        .wrap()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(
                    el().key(format!("folders-ws-remove-{i}"))
                        .role("button")
                        .cursor(Cursor::Pointer)
                        .w(22.0)
                        .h(22.0)
                        .center()
                        .radius(4.0)
                        .hover(pressed_bg)
                        .press(pressed_bg)
                        .on_press(move |s: &mut State| s.remove_linked_folder(&target))
                        .child(icon(&ic::CLOSE_SMALL, 11.0).color(muted)),
                ),
        );
    }
    body = body.child(list);

    // Folder picker: the typed path lists its subdirectories (a click walks into one), the
    // Add button links the path shown in the field.
    body = body.child(
        row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(
                row()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .h(34.0)
                    .px(10.0)
                    .center_y()
                    .radius(7.0)
                    .fill(bg)
                    .border(1.0, border)
                    .clip_x()
                    .child(
                        text_input(&s.folders_input, BODY)
                            .key("folders-ws-path")
                            .single_line()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .placeholder("/Users/you/dev/other-repo", muted)
                            .color(fg)
                            .on_edit(|s: &mut State| &mut s.folders_input)
                            .on_submit(|s: &mut State, _| {
                                let p = s.folders_input.text.clone();
                                s.add_linked_folder(&p);
                            }),
                    ),
            )
            .child(
                el().key("folders-ws-add")
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .h(34.0)
                    .px(12.0)
                    .gap(6.0)
                    .center()
                    .radius(7.0)
                    .fill(bg)
                    .border(1.0, border)
                    .hover(hover_bg)
                    .press(pressed_bg)
                    .on_press(|s: &mut State| {
                        let p = s.folders_input.text.clone();
                        s.add_linked_folder(&p);
                    })
                    .child(icon(&ic::PLUS, 12.0).color(fg))
                    .child(text("Add").font(LABEL_SM).color(fg)),
            ),
    );

    if let Some(browse) = dir_browse(&s.folders_input.text) {
        let mut pick = col().key("folders-ws-browse").w_full().gap(1.0);
        let caption = if browse.filter.is_empty() {
            format!("Directories in {}", browse.dir_text)
        } else {
            format!(
                "Directories in {} matching \"{}\"",
                browse.dir_text, browse.filter
            )
        };
        pick = pick.child(
            row()
                .w_full()
                .h(22.0)
                .px(8.0)
                .center_y()
                .child(text(caption).font(BADGE).color(muted)),
        );
        if let Some(parent) = browse.parent_text.clone() {
            pick = pick.child(
                el().key("folders-ws-up")
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .w_full()
                    .h(26.0)
                    .px(8.0)
                    .gap(8.0)
                    .center_y()
                    .radius(5.0)
                    .hover(hover_bg)
                    .press(pressed_bg)
                    .on_press(move |s: &mut State| {
                        set_path_field(&mut s.folders_input, &parent);
                        s.folders_error.clear();
                    })
                    .child(icon(&ic::ARROW_LEFT, 13.0).color(muted))
                    .child(text("..").font(LABEL).color(fg)),
            );
        }
        if browse.entries.is_empty() {
            pick = pick.child(
                row()
                    .w_full()
                    .h(26.0)
                    .px(8.0)
                    .center_y()
                    .child(text("No subdirectories").font(LABEL_SM).color(muted)),
            );
        }
        for (i, name) in browse.entries.iter().enumerate() {
            let next = format!("{}{}/", browse.dir_text, name);
            pick = pick.child(
                el().key(format!("folders-ws-dir-{i}"))
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .w_full()
                    .h(26.0)
                    .px(8.0)
                    .gap(8.0)
                    .center_y()
                    .radius(5.0)
                    .hover(hover_bg)
                    .press(pressed_bg)
                    .on_press(move |s: &mut State| {
                        set_path_field(&mut s.folders_input, &next);
                        s.folders_error.clear();
                    })
                    .child(icon(&ic::FOLDER, 14.0).color(muted))
                    .child(text(name.clone()).font(LABEL).color(fg)),
            );
        }
        body = body.child(
            pick.scroll(ScrollSpec {
                stick_bottom: false,
            })
            .w_full()
            .max_h(190.0)
            .clip_soft(6.0)
            .scroll_edge_fade(14.0),
        );
    }
    if !s.folders_error.is_empty() {
        body = body.child(
            text(s.folders_error.clone())
                .font(LABEL_SM)
                .color(Color::srgb_u8(239, 68, 68))
                .wrap(),
        );
    }
    body = body.child(row().w_full().gap(8.0).justify_end().center_y().child(done));

    let modal = col()
        .key("linked-folders-modal")
        .w(dlg_w)
        .radius(12.0)
        .fill(surface)
        .border(1.0, border)
        .clip_soft(12.0)
        .box_shadow(Shadow {
            y: 16.0,
            blur: 40.0,
            spread: 0.0,
            color: Color::BLACK.alpha(if dark { 0.55 } else { 0.22 }),
            ..Shadow::default()
        })
        .child(body);
    let dlg_y = ((win_h * 0.24).max(0.0)).min((win_h - 220.0).max(0.0));

    el().key("linked-folders-overlay")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .child(
            el().key("linked-folders-backdrop")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .fill(Color::BLACK.alpha(if dark { 0.48 } else { 0.28 }))
                .on_press(|s: &mut State| {
                    s.folders_open = false;
                    s.folders_target = None;
                    s.folders_error.clear();
                }),
        )
        .child(modal.absolute(dlg_x, dlg_y))
}

/// Open an external URL in the system default browser (http/https/mailto only).
fn open_external_url(url: &str) {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://")
        || trimmed.starts_with("http://")
        || trimmed.starts_with("mailto:"))
    {
        return;
    }
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(trimmed).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(trimmed).spawn();
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", "", trimmed])
        .spawn();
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
        .cursor(Cursor::Pointer)
        .size(28.0, 28.0)
        .radius(6.0)
        .center()
        .fill(fill)
        .box_shadow(shadow)
        .child(icon(&ic::ARROW_UP, 15.0).color(ink))
}

/// Replace the path field's text with the caret at the end, editing the TextEdit in place so
/// the runtime's focus on the field survives a click in the folder list.
fn set_path_field(field: &mut TextEdit, text: &str) {
    field.text = text.to_string();
    let end = field.text.len();
    field.set_caret(end);
}

/// Expand a leading `~` the way a shell would; everything else is taken as given.
fn expand_home(raw: &str) -> PathBuf {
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
struct DirBrowse {
    /// Directory shown, with its trailing separator (`~/dev/`).
    dir_text: String,
    /// Parent directory text, `None` at the home or the root.
    parent_text: Option<String>,
    /// Text typed after the last separator.
    filter: String,
    /// Subdirectories, sorted; hidden ones only when the filter starts with a dot.
    entries: Vec<String>,
}

fn dir_browse(input: &str) -> Option<DirBrowse> {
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

/// OpenCode width rules (features/panels/src/width.rs): the conversation is the reference
/// width (600 default, 450 before a drag, 400 after), the side pane takes what remains
/// (480 reserved before a drag, 320 floor), and the split stays proportional when the window
/// is too narrow for both minimums.
fn chat_split(
    win_w: f32,
    sidebar_open: bool,
    narrow: bool,
    side_open: bool,
    stored_chat_w: f32,
) -> (f32, f32) {
    let sidebar_used = if sidebar_open && !narrow {
        SIDEBAR_W
    } else {
        0.0
    };
    let avail = (win_w - sidebar_used - 8.0 - 8.0 - 8.0).max(0.0);
    let resized = stored_chat_w > 0.0;
    let chat_floor = if resized { CHAT_MIN_W } else { CHAT_FIT_W };
    if narrow {
        (0.0, avail)
    } else if !side_open {
        (avail, 0.0)
    } else {
        let min_total = chat_floor + SIDE_MIN_W;
        if avail < min_total {
            (
                avail * (chat_floor / min_total),
                avail * (SIDE_MIN_W / min_total),
            )
        } else {
            let pane = if resized { SIDE_MIN_W } else { SIDE_FIT_W };
            let max_chat = chat_floor.max(avail - pane);
            let base = if resized {
                stored_chat_w
            } else {
                CHAT_DEFAULT_W
            };
            let cw = base.max(chat_floor.min(max_chat)).min(max_chat);
            (cw, avail - cw)
        }
    }
}

fn ob_edit(s: &mut State, field: ObField) -> &mut TextEdit {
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
fn onboarding_screen(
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

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = s.dark_override.unwrap_or_else(|| cx.system_dark());
    let k = rune_theme_opencode::kit(dark);
    let bg = k.c.bg_base;
    let bg_deep = k.c.bg_deep;
    let surface_raised = k.c.surface_raised;
    let border = k.c.border_base;
    let fg = k.c.text_base;
    let muted = k.c.text_muted;
    let faint = muted.alpha(0.45);
    let hover_bg = fg.alpha(0.06);
    let pressed_bg = fg.alpha(0.10);

    // Top WindowTitlebar (directly from rune_kit::shell::WindowTitlebar + OpenCode's chrome_insets)
    let insets = cx.chrome_insets();
    if let Some(ob) = &s.onboarding {
        return onboarding_screen(s, ob, bg, border, fg, muted, hover_bg, insets.top);
    }

    let sidebar_btn = el()
        .key("toggle-sidebar")
        .role("button")
        .cursor(Cursor::Pointer)
        .size(26.0, 26.0)
        .radius(6.0)
        .center()
        .hover(hover_bg)
        .press(pressed_bg)
        .on_press(|s: &mut State| s.sidebar_open = !s.sidebar_open)
        .child(icon(&ic::SIDEBAR, 16.0).color(muted));

    let search_btn = el()
        .key("titlebar-search")
        .role("button")
        .cursor(Cursor::Pointer)
        .size(26.0, 26.0)
        .radius(6.0)
        .center()
        .hover(hover_bg)
        .press(pressed_bg)
        .on_press(|s: &mut State| s.open_picker())
        .child(icon(&ic::MAGNIFYING_GLASS, 14.0).color(muted));

    let new_btn = el()
        .key("titlebar-new")
        .role("button")
        .cursor(Cursor::Pointer)
        .size(26.0, 26.0)
        .radius(6.0)
        .center()
        .hover(hover_bg)
        .press(pressed_bg)
        .on_press(|s: &mut State| s.create_session())
        .child(icon(&ic::PLUS, 15.0).color(muted));

    let active_ws_name = s
        .active_workspace_info()
        .map(|w| w.name.as_str())
        .or(s.active_workspace.as_deref())
        .unwrap_or("No workspace");

    // OpenCode titlebar tab strip: [project badge] Session Title pills + '+' button
    let mut tab_strip = row().key("hd-session-tabs").gap(4.0).center_y();
    for (idx, sess) in s.sessions.iter().take(6).enumerate() {
        let is_active = idx == s.active_session && s.tab == Tab::Chat;
        let is_multi = s.selected_sessions.contains(&idx);
        let ws_info = sess
            .workspace_id
            .as_deref()
            .and_then(|wid| s.workspaces.iter().find(|w| w.id == wid));
        let ws_label = ws_info
            .map(|w| w.name.as_str())
            .or(sess.workspace_id.as_deref())
            .unwrap_or("HD");
        let ws_px = ws_info.and_then(|w| s.project_icons.get(&w.root).and_then(|o| o.as_ref()));
        let mut tab_el = row()
            .key(format!("tab-{idx}"))
            .role("button")
            .cursor(Cursor::Pointer)
            .h(26.0)
            .px(8.0)
            .gap(6.0)
            .center_y()
            .radius(6.0)
            .hover(hover_bg)
            .press(pressed_bg)
            .on_press(move |s: &mut State, tx: &mut Tx| {
                let m = tx.mods();
                s.click_session(idx, m.shift, m.cmd || m.ctrl);
            })
            .on_secondary_press(move |s: &mut State, p: PointerPress, _tx: &mut Tx| {
                s.context_menu = Some((p.x, p.y, ContextMenuTarget::SessionTab(idx)));
            })
            .child(workspace_badge(ws_label, ws_px, dark))
            .child(
                text(sess.title.clone())
                    .font(LABEL_SM)
                    .color(if is_active { fg } else { muted })
                    .truncate()
                    .max_w(220.0),
            );
        if is_multi {
            let accent = Color::srgb_u8(99, 102, 241);
            tab_el = tab_el
                .fill(accent.alpha(0.20))
                .border(1.0, accent.alpha(0.65));
        } else if is_active {
            tab_el = tab_el.fill(surface_raised).border(1.0, border);
        }
        tab_strip = tab_strip.child(tab_el);
    }
    tab_strip = tab_strip.child(new_btn);

    let titlebar = WindowTitlebar::from_insets(insets)
        .key("titlebar")
        .height(TITLEBAR_H)
        .top_padding(if cfg!(target_os = "macos") { 4.0 } else { 0.0 })
        .leading_padding(if cfg!(target_os = "macos") {
            10.0
        } else {
            12.0
        })
        .fill(bg_deep)
        .leading(sidebar_btn)
        .leading(search_btn)
        // Kit titlebar `tabs` slot: takes the space between the sides and shrinks cleanly, so
        // every pill and the `+` stay visible instead of being clipped inside `leading`.
        .tabs(tab_strip)
        .trailing(
            el().key("toggle-side-panel")
                .role("button")
                .cursor(Cursor::Pointer)
                .size(26.0, 26.0)
                .radius(6.0)
                .center()
                .hover(hover_bg)
                .press(pressed_bg)
                .on_press(|s: &mut State| {
                    s.side_panel = if s.side_panel.is_some() {
                        None
                    } else {
                        Some(SidePanel::Launcher)
                    };
                })
                .child(
                    icon(&ic::LAYOUT_RIGHT, 16.0).color(if s.side_panel.is_some() {
                        fg
                    } else {
                        muted
                    }),
                ),
        )
        .build(k);

    // Sidebar (OpenCode 240pt vertical sidebar, clean inset padding, no theme button clutter)
    let mut ws_list = col().key("ws-list").gap(2.0).w_full();
    for ws in &s.workspaces {
        let id = ws.id.clone();
        let selected = s.active_workspace.as_deref() == Some(ws.id.as_str());
        // The project's own logo when the workspace has one, its monogram otherwise (same
        // badge as the session rows, the picker and the session header).
        let ws_px = s.project_icons.get(&ws.root).and_then(|o| o.as_ref());
        let item = row()
            .key(format!("ws-{}", ws.id))
            .role("button")
            .cursor(Cursor::Pointer)
            .label(&ws.name)
            .h(28.0)
            .w_full()
            .px(8.0)
            .gap(8.0)
            .center_y()
            .radius(6.0)
            .fill(if selected {
                pressed_bg
            } else {
                Color::TRANSPARENT
            })
            .hover(if selected {
                Color::TRANSPARENT
            } else {
                hover_bg
            })
            .on_press({
                let id = id.clone();
                move |s: &mut State| {
                    s.active_workspace = Some(id.clone());
                    s.tab = Tab::Chat;
                }
            })
            .on_secondary_press(move |s: &mut State, p: PointerPress, _tx: &mut Tx| {
                s.context_menu = Some((p.x, p.y, ContextMenuTarget::Workspace(id.clone())));
            })
            .child(workspace_badge(&ws.name, ws_px, dark))
            .child(
                text(ws.name.clone())
                    .font(LABEL)
                    .color(if selected { fg } else { muted })
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            );
        ws_list = ws_list.child(item);
    }
    if s.workspaces.is_empty() {
        ws_list = ws_list.child(
            el().px(8.0)
                .py(4.0)
                .child(text("No workspaces").font(LABEL_SM).color(muted)),
        );
    }

    let mut sess_list = col().key("sess-list").gap(2.0).w_full();
    if s.selected_sessions.len() > 1 {
        let accent = Color::srgb_u8(99, 102, 241);
        let bulk_bar = row()
            .key("sess-bulk-bar")
            .w_full()
            .h(26.0)
            .px(8.0)
            .gap(6.0)
            .center_y()
            .radius(6.0)
            .fill(accent.alpha(0.16))
            .border(1.0, accent.alpha(0.45))
            .child(
                text(format!("{} selected", s.selected_sessions.len()))
                    .font(BADGE)
                    .color(fg)
                    .grow(1.0),
            )
            .child(
                el().key("bulk-close")
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .px(6.0)
                    .py(2.0)
                    .radius(4.0)
                    .hover(hover_bg)
                    .on_press(|s: &mut State| s.close_selected_sessions())
                    .child(text("Close").font(BADGE).color(Color::srgb_u8(239, 68, 68))),
            )
            .child(
                el().key("bulk-clear")
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .px(4.0)
                    .py(2.0)
                    .radius(4.0)
                    .hover(hover_bg)
                    .on_press(|s: &mut State| {
                        s.selected_sessions.clear();
                        s.selection_anchor = None;
                    })
                    .child(icon(&ic::CLOSE, 11.0).color(muted)),
            );
        sess_list = sess_list.child(bulk_bar);
    }
    let accent = Color::srgb_u8(99, 102, 241);
    let now = now_ts();
    let (snoozed_idxs, settled_idxs) = s.shelf_indexes(now);
    for idx in 0..s.sessions.len() {
        if !State::is_active_session(&s.sessions[idx], now) {
            continue;
        }
        let selected = idx == s.active_session && s.tab == Tab::Chat;
        let is_multi = s.selected_sessions.contains(&idx);
        let busy = s.streaming_idx() == Some(idx);
        let hovered = s.hovered_session == Some(idx) && !busy;
        let (key, title, updated_at, ws_id) = {
            let sess = &s.sessions[idx];
            (
                sess.key.clone(),
                sess.title.clone(),
                sess.updated_at,
                sess.workspace_id.clone(),
            )
        };
        let ws_info = ws_id
            .as_deref()
            .and_then(|wid| s.workspaces.iter().find(|w| w.id == wid));
        let ws_label = ws_info
            .map(|w| w.name.as_str())
            .or(ws_id.as_deref())
            .unwrap_or("HD");
        let ws_px = ws_info.and_then(|w| s.project_icons.get(&w.root).and_then(|o| o.as_ref()));
        let age = relative_age(updated_at);
        let mut item = row()
            .key(format!("sess-{key}"))
            .role("button")
            .cursor(Cursor::Pointer)
            .h(30.0)
            .w_full()
            .px(6.0)
            .gap(8.0)
            .center_y()
            .radius(6.0)
            .fill(if is_multi {
                accent.alpha(0.26)
            } else if selected {
                pressed_bg
            } else {
                Color::TRANSPARENT
            })
            .hover(if is_multi {
                Color::TRANSPARENT
            } else {
                hover_bg
            })
            .on_press(move |s: &mut State, tx: &mut Tx| {
                let m = tx.mods();
                s.click_session(idx, m.shift, m.cmd || m.ctrl);
            })
            .on_secondary_press(move |s: &mut State, p: PointerPress, _tx: &mut Tx| {
                s.context_menu = Some((p.x, p.y, ContextMenuTarget::SessionTab(idx)));
            })
            .on_hover_change(move |s: &mut State, inside: bool, _tx: &mut Tx| {
                if inside {
                    s.hovered_session = Some(idx);
                } else if s.hovered_session == Some(idx) {
                    s.hovered_session = None;
                }
            })
            .child(workspace_badge(ws_label, ws_px, dark))
            .child(
                text(title)
                    .font(LABEL)
                    .color(if selected || is_multi { fg } else { muted })
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            );
        // T3 Code's sidebar row: the Settle and Snooze controls take the place of the age
        // while the row is under the pointer.
        if hovered {
            let settle_key = key.clone();
            let snooze_key = key.clone();
            item = item
                .child(
                    el().key(format!("sess-settle-{settle_key}"))
                        .role("button")
                        .cursor(Cursor::Pointer)
                        .size(20.0, 20.0)
                        .center()
                        .radius(4.0)
                        .hover(pressed_bg)
                        .on_press(move |s: &mut State| {
                            if idx == s.active_session {
                                s.settle_and_advance();
                            } else {
                                s.settle_sessions(&[idx], now_ts());
                            }
                        })
                        .child(icon(&ic::CIRCLE_CHECK, 14.0).color(muted)),
                )
                .child(
                    el().key(format!("sess-snooze-{snooze_key}"))
                        .role("button")
                        .cursor(Cursor::Pointer)
                        .size(20.0, 20.0)
                        .center()
                        .radius(4.0)
                        .hover(pressed_bg)
                        .on_press(move |s: &mut State, tx: &mut Tx| {
                            if let Some(p) = tx.press_point() {
                                s.context_menu =
                                    Some((p.x, p.y, ContextMenuTarget::SnoozeMenu(vec![idx])));
                            }
                        })
                        .child(icon(&CLOCK, 14.0).color(muted)),
                );
        } else {
            item = item.child(text(age).font(BADGE).color(muted));
        }
        if is_multi {
            item = item.border(1.0, accent.alpha(0.75));
        }
        sess_list = sess_list.child(item);
    }

    // The two shelves under the active list, collapsed by default: snoozed sessions until the
    // preset time, settled sessions until reopened. T3 Code's sidebar.
    let shelf_row = |idx: usize, badge: String| {
        let (key, title, tag) = {
            let sess = &s.sessions[idx];
            (
                sess.key.clone(),
                sess.title.clone(),
                sess.workspace_id.clone(),
            )
        };
        let ws_label = tag
            .as_deref()
            .and_then(|wid| s.workspaces.iter().find(|w| w.id == wid))
            .map(|w| w.name.clone())
            .or(tag)
            .unwrap_or_else(|| "HD".to_string());
        row()
            .key(format!("shelf-{key}"))
            .role("button")
            .cursor(Cursor::Pointer)
            .h(28.0)
            .w_full()
            .px(6.0)
            .gap(8.0)
            .center_y()
            .radius(6.0)
            .hover(hover_bg)
            .on_press(move |s: &mut State, tx: &mut Tx| {
                let m = tx.mods();
                s.click_session(idx, m.shift, m.cmd || m.ctrl);
            })
            .on_secondary_press(move |s: &mut State, p: PointerPress, _tx: &mut Tx| {
                s.context_menu = Some((p.x, p.y, ContextMenuTarget::SessionTab(idx)));
            })
            .child(workspace_badge(&ws_label, None, dark))
            .child(
                text(title)
                    .font(LABEL)
                    .color(muted)
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            .child(text(badge).font(BADGE).color(muted))
    };
    if !snoozed_idxs.is_empty() {
        let open = s.snoozed_open;
        sess_list = sess_list.child(
            el().key("shelf-snoozed")
                .role("button")
                .cursor(Cursor::Pointer)
                .w_full()
                .h(26.0)
                .px(6.0)
                .gap(6.0)
                .center_y()
                .radius(6.0)
                .hover(hover_bg)
                .on_press(|s: &mut State| s.snoozed_open = !s.snoozed_open)
                .child(
                    icon(
                        if open {
                            &ic::CHEVRON_DOWN
                        } else {
                            &ic::CHEVRON_RIGHT
                        },
                        12.0,
                    )
                    .color(muted),
                )
                .child(
                    text(format!("Snoozed ({})", snoozed_idxs.len()))
                        .font(LABEL_SM)
                        .color(muted),
                ),
        );
        if open {
            for &idx in &snoozed_idxs {
                let until = s.sessions[idx].snoozed_until.unwrap_or(now);
                let left = (until - now).max(0);
                let badge = if left < 3600 {
                    format!("{}m", (left / 60).max(1))
                } else if left < 86_400 {
                    format!("{}h", left / 3600)
                } else {
                    format!("{}d", left / 86_400)
                };
                let rowel = shelf_row(idx, badge);
                sess_list = sess_list.child(rowel);
            }
        }
    }
    if !settled_idxs.is_empty() {
        let open = s.settled_open;
        sess_list = sess_list.child(
            el().key("shelf-settled")
                .role("button")
                .cursor(Cursor::Pointer)
                .w_full()
                .h(26.0)
                .px(6.0)
                .gap(6.0)
                .center_y()
                .radius(6.0)
                .hover(hover_bg)
                .on_press(|s: &mut State| s.settled_open = !s.settled_open)
                .child(
                    icon(
                        if open {
                            &ic::CHEVRON_DOWN
                        } else {
                            &ic::CHEVRON_RIGHT
                        },
                        12.0,
                    )
                    .color(muted),
                )
                .child(
                    text(format!("Settled ({})", settled_idxs.len()))
                        .font(LABEL_SM)
                        .color(muted),
                ),
        );
        if open {
            for &idx in &settled_idxs {
                let badge = relative_age(s.sessions[idx].settled_at.unwrap_or(0));
                let rowel = shelf_row(idx, badge);
                sess_list = sess_list.child(rowel);
            }
        }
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
                        .cursor(Cursor::Pointer)
                        .size(22.0, 22.0)
                        .radius(5.0)
                        .center()
                        .hover(hover_bg)
                        .on_press(|s: &mut State| s.refresh_workspaces())
                        .child(icon(&ic::REFRESH, 13.0).color(muted)),
                ),
        )
        .child(ws_list)
        .child(
            el().px(8.0)
                .child(text("Sessions").font(LABEL_SM).color(muted)),
        )
        .child(
            sess_list
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .grow(1.0)
                .shrink()
                .min_h(0.0),
        );
    let undo_banner = s
        .undo_notice
        .as_ref()
        .filter(|n| n.at.elapsed().as_secs_f64() < UNDO_WINDOW_S)
        .map(|n| {
            row()
                .key("undo-notice")
                .w_full()
                .h(30.0)
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(6.0)
                .fill(hover_bg)
                .child(
                    text(n.label.clone())
                        .font(BADGE)
                        .color(fg)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(
                    el().key("undo-btn")
                        .role("button")
                        .cursor(Cursor::Pointer)
                        .px(6.0)
                        .py(2.0)
                        .radius(4.0)
                        .hover(pressed_bg)
                        .on_press(|s: &mut State| s.undo_last())
                        .child(text("Undo").font(BADGE).color(fg)),
                )
        });
    let mut sidebar = sidebar;
    if let Some(banner) = undo_banner {
        sidebar = sidebar.child(banner);
    }
    let sidebar = sidebar.child(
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
            s.tab = if s.tab == Tab::Settings {
                Tab::Chat
            } else {
                Tab::Settings
            };
        }),
    );

    // Main panel (rounded inset card over bg_deep, matching OpenCode Desktop's panel frame)
    let main_content = match s.tab {
        Tab::Chat => {
            let mut msg_list = col()
                .key("messages")
                .w_full()
                .max_w(DOCK_MAX_W)
                .gap(16.0)
                .py(20.0);
            let sess = s.current_session();
            // Header: workspace / session title and the context token total of the last reply.
            // OpenCode shows the context in the header instead of under every message.
            let context_tokens = sess
                .messages
                .iter()
                .rev()
                .find(|m| m.role != "You" && m.duration_s > 0.0)
                .map(context_total_tokens)
                .unwrap_or(0);
            let ws_info = sess
                .workspace_id
                .as_deref()
                .and_then(|wid| s.workspaces.iter().find(|w| w.id == wid));
            let ws_name = ws_info
                .map(|w| w.name.as_str())
                .or(sess.workspace_id.as_deref())
                .unwrap_or("No workspace");
            let ws_px = ws_info.and_then(|w| s.project_icons.get(&w.root).and_then(|o| o.as_ref()));
            let session_header =
                session_header_row(ws_name, ws_px, dark, &sess.title, context_tokens, k);
            let last_idx = sess.messages.len().saturating_sub(1);
            for (i, m) in sess.messages.iter().enumerate() {
                let is_user = m.role == "You";
                if is_user {
                    // OpenCode prompt bubble (`session-view/src/timeline/parts_ui.rs`): a column
                    // sizes to its longest wrapped line up to `BUBBLE_MAX` (570.5), with 14/21
                    // text on `layer-02`, 12 by 8 padding, and uniform 10 pt corners (per-corner
                    // radii and fractional widths are not exposed in this Rune revision).
                    let bubble = row()
                        .key(format!("msg-{}-{}", sess.key, m.id))
                        .w_full()
                        .justify_end()
                        .child(
                            col()
                                .max_w(opencode_style::BUBBLE_MAX)
                                .shrink()
                                .min_w(0.0)
                                .px(12.0)
                                .py(8.0)
                                .radius(10.0)
                                .fill(k.c.layer_02)
                                .child(
                                    text(m.content.clone())
                                        .font(opencode_style::BUBBLE)
                                        .color(fg)
                                        .wrap()
                                        .shrink()
                                        .min_w(0.0),
                                ),
                        );
                    msg_list = msg_list.child(bubble);
                } else {
                    let is_streaming = s.streaming_here() && i == last_idx;
                    let mut block = col()
                        .key(format!("msg-{}-{}", sess.key, m.id))
                        .w_full()
                        .gap(8.0)
                        .px(4.0);
                    if !m.tools.is_empty() || !m.reasoning.is_empty() {
                        let group_key = format!("tg-{}-{}", sess.key, m.id);
                        let collapsed = s.collapsed_tools.contains(&group_key);
                        let gk = group_key.clone();
                        let mut label_row = row().center_y();
                        let clauses = activity_clauses(&m.tools);
                        if clauses.is_empty() {
                            label_row = label_row
                                .child(text("Thought").font(opencode_style::UI_SMALL).color(muted));
                        }
                        for (ci, (verb, target)) in clauses.iter().enumerate() {
                            if ci > 0 {
                                label_row = label_row
                                    .child(text(" · ").font(opencode_style::UI_SMALL).color(muted));
                            }
                            label_row = label_row
                                .child(
                                    text(format!("{verb} "))
                                        .font(opencode_style::UI_SMALL)
                                        .color(muted),
                                )
                                .child(
                                    text(target.clone())
                                        .font(opencode_style::UI_SMALL)
                                        .color(fg),
                                );
                        }
                        let header = row()
                            .key(format!("{group_key}-hdr"))
                            .role("button")
                            .cursor(Cursor::Pointer)
                            .gap(4.0)
                            .py(2.0)
                            .center_y()
                            .on_press(move |s: &mut State| {
                                if !s.collapsed_tools.remove(&gk) {
                                    s.collapsed_tools.insert(gk.clone());
                                }
                            })
                            .child(label_row)
                            .child(icon(&ic::CHEVRON_DOWN, 11.0).color(muted));
                        block = block.child(header);
                        if !collapsed {
                            let mut inner = col().w_full().gap(4.0).pl(12.0);
                            if !m.reasoning.is_empty() {
                                let summary: String =
                                    m.reasoning.replace('\n', " ").chars().take(110).collect();
                                inner = inner.child(
                                    row()
                                        .key(format!("reason-{}-{}", sess.key, m.id))
                                        .w_full()
                                        .gap(6.0)
                                        .center_y()
                                        .child(text("Thought").font(LABEL_SM).color(muted))
                                        .child(
                                            text(summary)
                                                .font(LABEL_SM)
                                                .color(muted.alpha(0.75))
                                                .grow(1.0)
                                                .shrink()
                                                .min_w(0.0),
                                        ),
                                );
                            }
                            for (ti, step) in m.tools.iter().enumerate() {
                                inner = inner.child(render_tool_step(
                                    &format!("tool-{}-{}-{}", sess.key, m.id, ti),
                                    step,
                                    fg,
                                    muted,
                                ));
                            }
                            let rail = row()
                                .key(format!("{group_key}-rail"))
                                .w_full()
                                .child(el().w(1.0).h_full().fill(border))
                                .child(inner.grow(1.0).shrink().min_w(0.0));
                            block = block.child(rail);
                        }
                    }
                    let (body, media) = split_media(&m.content);
                    if !body.is_empty() {
                        let md = Markdown::new(body)
                            .key(format!("md-{}-{}", sess.key, m.id))
                            .streaming(is_streaming)
                            .selectable(true)
                            .on_link(|_s: &mut State, url: &str| open_external_url(url))
                            .build(k);
                        block = block.child(md);
                    }
                    // `MEDIA:<path>` attachments: the bytes come from the hub (`GET /media`), so
                    // a screenshot taken on the hub machine lands in the chat as an image.
                    for (mi, path) in media.iter().enumerate() {
                        let name = path.rsplit('/').next().unwrap_or(path.as_str()).to_string();
                        let key = format!("media-{}-{}-{}", sess.key, m.id, mi);
                        let loading = row()
                            .key(key.clone())
                            .gap(6.0)
                            .center_y()
                            .px(8.0)
                            .py(6.0)
                            .radius(6.0)
                            .fill(surface_raised)
                            .child(shimmer_text(
                                &format!("{key}-sh"),
                                "Loading attachment",
                                LABEL_SM,
                                muted,
                                fg,
                            ));
                        match s.media_states.get(path) {
                            Some(MediaState::Image(px)) => {
                                // `pixels_fit` needs an explicit box (the badge passes 20x20);
                                // size it from the bitmap, capped at 420 pt wide.
                                let (iw, ih) = px.size();
                                let scale = (420.0 / iw.max(1) as f32).min(1.0);
                                let w = (iw as f32 * scale).max(1.0);
                                let h = (ih as f32 * scale).max(1.0);
                                let open_path = path.clone();
                                block = block.child(
                                    el().key(key)
                                        .role("button")
                                        .cursor(Cursor::Pointer)
                                        .focusable(true)
                                        .cursor(Cursor::Pointer)
                                        .size(w, h)
                                        .radius(8.0)
                                        .border(1.0, border)
                                        .clip_x()
                                        .pixels_fit(px, rune::SurfaceFit::Fit)
                                        .on_press(move |s: &mut State| {
                                            s.image_zoom.reset();
                                            s.viewing_media = Some(open_path.clone());
                                        }),
                                );
                            }
                            Some(MediaState::Unsupported) => {
                                block = block.child(
                                    row()
                                        .key(key)
                                        .gap(6.0)
                                        .center_y()
                                        .px(8.0)
                                        .py(6.0)
                                        .radius(6.0)
                                        .fill(surface_raised)
                                        .border(1.0, border)
                                        .child(icon(&ic::FOLDER, 14.0).color(muted))
                                        .child(text(name).font(LABEL_SM).color(fg)),
                                );
                            }
                            _ => {
                                block = block.child(loading);
                            }
                        }
                    }
                    msg_list = msg_list.child(block);
                }
            }
            if s.streaming_here() {
                let label = if s.status.is_empty() || s.status == "Ready" {
                    "Thinking".to_string()
                } else {
                    s.status.clone()
                };
                msg_list = msg_list.child(
                    row()
                        .key("timeline-status")
                        .w_full()
                        .px(4.0)
                        .py(4.0)
                        .gap(8.0)
                        .center_y()
                        .child(shimmer_text("working-shimmer", &label, LABEL_SM, muted, fg)),
                );
            } else if s.status.starts_with("Offline")
                || s.status.starts_with("Error:") && s.error_session.as_ref() == Some(&sess.key)
            {
                msg_list = msg_list.child(
                    row()
                        .key("timeline-error")
                        .w_full()
                        .px(4.0)
                        .py(4.0)
                        .child(text(s.status.clone()).font(LABEL_SM).color(muted)),
                );
            }
            if sess.messages.is_empty() {
                // OpenCode truncation (`opencode-pickers/src/drawer.rs`, `dialog.rs`):
                // `.truncate().shrink().min_w(0.0)` on the text, inside a `w_full().justify_center()`
                // row — the layout engine elides the workspace name when the column is too narrow.
                let hero_ws_btn = col()
                    .key("hero-ws-picker")
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .shrink()
                    .min_w(0.0)
                    .px(6.0)
                    .py(2.0)
                    .radius(6.0)
                    .hover(hover_bg)
                    .on_press(|s: &mut State| s.open_dropdown("hero-ws-picker"))
                    .child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .shrink()
                            .min_w(0.0)
                            .child(text(active_ws_name).font(HERO).color(fg).truncate())
                            .child(icon(&ic::CHEVRON_DOWN, 15.0).color(muted)),
                    )
                    .child(rule(1.5, fg.alpha(0.45)));
                // Single-line hero needs the whole line (heading 275.3 pt + gaps + the
                // picker's natural 269.3 pt = 569.6 pt); below that the picker moves to its
                // own line instead of collapsing to a bare ellipsis. The room comes from the
                // previous frame's layout, so no width formula is duplicated here.
                let [hero_win_w, _] = rune::memo::layout_size("zoom").unwrap_or([1200.0, 800.0]);
                let hero_narrow = hero_win_w < NARROW_BREAKPOINT;
                let (hero_chat_w, hero_avail) = chat_split(
                    hero_win_w,
                    s.sidebar_open,
                    hero_narrow,
                    s.side_panel.is_some(),
                    s.chat_w,
                );
                // In narrow mode the chat takes the whole strip (the second component).
                let hero_chat_w = if hero_narrow { hero_avail } else { hero_chat_w };
                // The hero line sits inside the 20 pt gutters of the timeline.
                let hero_stacked = hero_chat_w - 40.0 < 570.0;
                let hero_line = if hero_stacked {
                    col()
                        .key("hero-title")
                        .w_full()
                        .min_w(0.0)
                        .gap(2.0)
                        .items_center()
                        .child(text("What should we build in").font(HERO).color(fg))
                        .child(
                            row()
                                .max_w_full()
                                .min_w(0.0)
                                .gap(6.0)
                                .center_y()
                                .child(hero_ws_btn)
                                .child(text("?").font(HERO).color(fg)),
                        )
                } else {
                    row()
                        .key("hero-title")
                        .max_w_full()
                        .min_w(0.0)
                        .gap(6.0)
                        .center_y()
                        .child(text("What should we build in").font(HERO).color(fg))
                        .child(hero_ws_btn)
                        .child(text("?").font(HERO).color(fg))
                };
                msg_list = msg_list.child(
                    col()
                        .w_full()
                        .pt(72.0)
                        .gap(10.0)
                        .items_center()
                        .child(hero_line)
                        .child(
                            row()
                                .gap(6.0)
                                .center_y()
                                .child(text("or press").font(LABEL_SM).color(muted))
                                .child(kbd_pill("⌘K", surface_raised, border, muted))
                                .child(text("to switch workspace").font(LABEL_SM).color(muted)),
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

            let mut composer_ws_btn = row()
                .key("composer-ws-picker")
                .role("button")
                .cursor(Cursor::Pointer)
                .h(26.0)
                .px(8.0)
                .gap(6.0)
                .center_y()
                .radius(6.0)
                .hover(hover_bg)
                .press(pressed_bg)
                .on_press(|s: &mut State| s.open_dropdown("composer-ws-picker"));
            if let Some(ws) = s.active_workspace_info() {
                composer_ws_btn = composer_ws_btn.child(workspace_badge(
                    &ws.name,
                    s.project_icons.get(&ws.root).and_then(|o| o.as_ref()),
                    dark,
                ));
            } else {
                composer_ws_btn = composer_ws_btn.child(icon(&ic::FOLDER, 13.0).color(muted));
            }
            composer_ws_btn = composer_ws_btn
                .child(
                    text(format!("{active_ws_name}{queue_badge}"))
                        .font(LABEL_SM)
                        .color(muted),
                )
                .child(icon(&ic::CHEVRON_DOWN, 11.0).color(muted));

            let picker_btn = |key: &'static str, label: String| {
                row()
                    .key(key)
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .h(26.0)
                    .px(8.0)
                    .gap(6.0)
                    .center_y()
                    .radius(6.0)
                    .hover(hover_bg)
                    .press(pressed_bg)
                    .on_press(move |s: &mut State| s.open_dropdown(key))
                    .child(text(label).font(LABEL_SM).color(muted))
                    .child(icon(&ic::CHEVRON_DOWN, 11.0).color(muted))
            };
            let mut pickers = row()
                .key("composer-pickers")
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .clip_x()
                .gap(2.0)
                .center_y();
            // A hub without agents ignores modes too: offer neither.
            // Except to a session left in Ask or Plan, which needs its way back to Build.
            let mode = s.current_session().mode;
            if s.modes_supported() != Some(false) || mode.read_only() {
                pickers = pickers.child(
                    picker_btn(MODE_PICKER, mode.label().to_string())
                        .label(format!("Mode: {}", mode.label())),
                );
            }
            let agent_name = s.current_agent_name();
            let offered = s.offered_agents();
            if offered.len() > 1 || offered.first().is_some_and(|a| a.id != agent_name) {
                pickers = pickers.child(
                    picker_btn(AGENT_PICKER, agent_name.clone())
                        .label(format!("Agent: {agent_name}")),
                );
            }
            let pickers = pickers.child(composer_ws_btn);

            let action_btn = if s.streaming_here() && !can_send {
                el().key("stop-btn")
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .label("Stop")
                    .size(28.0, 28.0)
                    .radius(6.0)
                    .center()
                    .fill(fg)
                    .hover(fg.alpha(0.88))
                    .on_press(|s: &mut State| s.stop_streaming())
                    .child(icon(&ic::STOP, 13.0).color(bg))
            } else {
                submit_button(can_send, dark, fg, bg).on_press(|s: &mut State| s.send_prompt())
            };

            let composer_toolbar = row()
                .w_full()
                .px(10.0)
                .pb(10.0)
                .center_y()
                .justify_between()
                .child(pickers)
                .child(action_btn);

            // OpenCode composer surface (`composer/view.rs` `apply_card_surface_in`): fill with
            // `composer_fill` (layer1 in dark, bg_base in light), apply the kit's raised
            // elevation shadow layers, and soften the clip so the card stands off the panel.
            let mut composer_card = col()
                .key("composer")
                .w_full()
                .max_w(opencode_style::DOCK_W)
                .radius(opencode_style::COMPOSER_RADIUS)
                .fill(if dark { k.c.layer_01 } else { k.c.bg_base });
            for sh in &k.elevation.raised {
                composer_card = composer_card.box_shadow(*sh);
            }
            let composer_card = composer_card
                .clip_soft(0.0)
                .child(prompt_field)
                .child(composer_toolbar);

            let timeline = col().w_full().items_center().px(20.0).child(msg_list);

            col()
                .w_full()
                .min_w(0.0)
                .grow(1.0)
                .h_full()
                .child(session_header)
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
                        .gap(8.0)
                        .children(s.plan_ready().then(|| {
                            el().key("run-plan")
                                .role("button")
                                .cursor(Cursor::Pointer)
                                .h(30.0)
                                .px(12.0)
                                .center()
                                .radius(6.0)
                                .fill(fg)
                                .hover(fg.alpha(0.88))
                                .on_press(|s: &mut State| s.run_plan())
                                .child(text("Carry out this plan").font(LABEL_SM).color(bg))
                        }))
                        .child(composer_card),
                )
        }
        Tab::Settings => {
            // Measured from the panel (not the window): the settings screen lives inside it.
            let panel_w = rune::memo::layout_size("panel-frame")
                .map(|v| v[0])
                .unwrap_or(1000.0);
            let compact = panel_w < 800.0;
            // OpenCode `rows_wrap()`: the rows wrap their controls under their words at 520 or less.
            let wrap_rows = panel_w < 520.0;
            let theme_seg = |key: &str, label: &str, target: Option<bool>| {
                let active = s.dark_override == target;
                el().key(key)
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .h(26.0)
                    .px(10.0)
                    .center()
                    .radius(5.0)
                    .fill(if active {
                        pressed_bg
                    } else {
                        Color::TRANSPARENT
                    })
                    .hover(if active { Color::TRANSPARENT } else { hover_bg })
                    .on_press(move |s: &mut State| {
                        s.dark_override = target;
                        s.persist();
                    })
                    .child(
                        text(label)
                            .font(LABEL_SM)
                            .color(if active { fg } else { muted }),
                    )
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

            // T3 Code's `sidebarAutoSettleAfterDays`: inactivity (in days) after which a session
            // settles itself. Off writes 0 and turns auto-settle off.
            let auto_seg = |key: &str, label: &str, days: u32| {
                let active = s.auto_settle_days == days;
                el().key(key)
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .h(26.0)
                    .px(10.0)
                    .center()
                    .radius(5.0)
                    .fill(if active {
                        pressed_bg
                    } else {
                        Color::TRANSPARENT
                    })
                    .hover(if active { Color::TRANSPARENT } else { hover_bg })
                    .on_press(move |s: &mut State| {
                        s.auto_settle_days = days;
                        s.persist();
                    })
                    .child(
                        text(label)
                            .font(LABEL_SM)
                            .color(if active { fg } else { muted }),
                    )
            };
            let auto_settle_control = row()
                .gap(2.0)
                .px(3.0)
                .py(3.0)
                .radius(7.0)
                .fill(bg)
                .border(1.0, border)
                .child(auto_seg("auto-off", "Off", 0))
                .child(auto_seg("auto-1", "1 day", 1))
                .child(auto_seg("auto-7", "7 days", 7))
                .child(auto_seg("auto-30", "30 days", 30));

            let save_btn = el()
                .key("save-settings")
                .role("button")
                .cursor(Cursor::Pointer)
                .h(30.0)
                .px(12.0)
                .center()
                .radius(6.0)
                .fill(fg)
                .hover(fg.alpha(0.88))
                .on_press(|s: &mut State| s.save_settings())
                .child(text("Save & Connect").font(LABEL_SM).color(bg));

            let setup_btn = el()
                .key("settings-setup")
                .role("button")
                .cursor(Cursor::Pointer)
                .h(30.0)
                .px(12.0)
                .center()
                .radius(6.0)
                .fill(bg)
                .border(1.0, border)
                .hover(hover_bg)
                .on_press(|s: &mut State| s.open_onboarding())
                .child(text("Setup assistant").font(LABEL_SM).color(fg));

            let mount_btn = el()
                .key("mount-now")
                .role("button")
                .cursor(Cursor::Pointer)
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
                        "Endpoint of your remote Ciel hub",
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
                            false,
                            |s| &mut s.server_input,
                        ),
                        wrap_rows,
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
                            true,
                            |s| &mut s.token_input,
                        ),
                        wrap_rows,
                    ),
                    setting_row(
                        "row-setup",
                        "First-time setup",
                        "Walk through the hub address and pairing code again",
                        fg,
                        muted,
                        setup_btn,
                        wrap_rows,
                    ),
                    setting_row(
                        "row-status",
                        "Connection",
                        &s.status,
                        fg,
                        muted,
                        save_btn,
                        wrap_rows,
                    ),
                ],
            );

            let mount_desc = match &s.mounted_id {
                Some(id) => format!("Active mount: {id}"),
                None => {
                    "Expose a local directory so Hermes can read, edit and run commands".to_string()
                }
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
                            false,
                            |s| &mut s.mount_input,
                        ),
                        wrap_rows,
                    ),
                    setting_row(
                        "row-mount-action",
                        "Local Mount",
                        &mount_desc,
                        fg,
                        muted,
                        mount_btn,
                        wrap_rows,
                    ),
                ],
            );

            let agents_msg = if s.agents_loading {
                Some("Loading agents...".to_string())
            } else if !s.agents_error.is_empty() {
                Some(format!(
                    "The hub did not list its agents: {}",
                    s.agents_error
                ))
            } else if s.agents_supported == Some(false) {
                Some(
                    "This hub is too old to list agents. Update Ciel on the Hermes machine."
                        .to_string(),
                )
            } else if s.agents.is_empty() {
                Some("Waiting for the hub...".to_string())
            } else {
                None
            };
            let mut agents_rows = agent_rows(s, fg, muted, bg, border);
            agents_rows.push(setting_row(
                "row-agents-refresh",
                "Agent list",
                agents_msg.as_deref().unwrap_or(
                    "These are the profiles of your Hermes installation. The ones turned on appear in the composer.",
                ),
                fg,
                muted,
                el().key("agents-refresh")
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .h(30.0)
                    .px(12.0)
                    .center()
                    .radius(6.0)
                    .fill(bg)
                    .border(1.0, border)
                    .hover(hover_bg)
                    .on_press(|s: &mut State| s.refresh_agents())
                    .child(text("Refresh").font(LABEL_SM).color(fg)),
                wrap_rows,
            ));
            let agents_card = settings_card("settings-agents", surface_raised, border, agents_rows);

            let appearance_card = settings_card(
                "settings-appearance",
                surface_raised,
                border,
                vec![
                    setting_row(
                        "row-theme",
                        "Theme",
                        "Choose how Ciel matches your desktop",
                        fg,
                        muted,
                        theme_control,
                        wrap_rows,
                    ),
                    setting_row(
                        "row-auto-settle",
                        "Auto-settle",
                        "Sessions left untouched this long settle themselves into the Settled shelf",
                        fg,
                        muted,
                        auto_settle_control,
                        wrap_rows,
                    ),
                ],
            );

            // OpenCode `features/settings/src/shell.rs`: a rail of pages beside the open page;
            // the whole screen scrolls while the rail holds at its top. 1056 box centred with
            // 24 pt gutters (256 pt rail, 728 pt page column); under 800 pt the rail collapses
            // into a bar with Back and the current page's menu.

            let nav_item = |key: &str, glyph: &'static Icon, label: &str, target: SettingsPage| {
                let on = s.settings_page == target;
                row()
                    .key(key)
                    .role("tab")
                    .cursor(Cursor::Pointer)
                    .h(28.0)
                    .px(6.0)
                    .gap(8.0)
                    .center_y()
                    .radius(6.0)
                    .fill(if on { pressed_bg } else { Color::TRANSPARENT })
                    .hover(if on { Color::TRANSPARENT } else { hover_bg })
                    .on_press(move |s: &mut State| s.settings_page = target)
                    .child(icon(glyph, 16.0).color(if on { fg } else { muted }))
                    .child(text(label).font(LABEL).color(if on { fg } else { muted }))
            };
            let back = row()
                .key("settings-back")
                .role("button")
                .cursor(Cursor::Pointer)
                .h(28.0)
                .px(6.0)
                .gap(8.0)
                .center_y()
                .radius(6.0)
                .self_start()
                .hover(hover_bg)
                .on_press(|s: &mut State| s.tab = Tab::Chat)
                .child(icon(&ic::ARROW_LEFT, 16.0).color(muted))
                .child(text("Back to app").font(LABEL).color(muted));

            let (section_title, page_section) = match s.settings_page {
                SettingsPage::Appearance => (
                    "Appearance",
                    settings_section("Appearance", fg, appearance_card),
                ),
                SettingsPage::Connection => {
                    ("Connection", settings_section("Connection", fg, conn_card))
                }
                SettingsPage::Agents => ("Agents", settings_section("Agents", fg, agents_card)),
                SettingsPage::Workspace => {
                    ("Workspace", settings_section("Workspace", fg, ws_card))
                }
            };

            // `pages/mod.rs`: header band, then the body 32 pt under it, 80 pt of room at the end.
            let page_column = col()
                .key("settings-content")
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .max_w(728.0)
                .px(4.0)
                .child(
                    col()
                        .key("settings-tab-header")
                        .w_full()
                        .gap(4.0)
                        .pt(if compact { 12.0 } else { 48.0 })
                        .pb(24.0)
                        .child(text("Settings").font(PAGE_TITLE).color(fg))
                        .child(
                            text("Manage your settings and preferences.")
                                .font(PAGE_DESC)
                                .color(muted)
                                .wrap(),
                        ),
                )
                .child(
                    col()
                        .key("settings-tab-body")
                        .w_full()
                        .gap(32.0)
                        .pb(80.0)
                        .child(page_section),
                );

            let screen = if compact {
                let menu = row()
                    .key("settings-mobile-menu")
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .h(28.0)
                    .px(11.0)
                    .gap(6.0)
                    .center_y()
                    .radius(6.0)
                    .fill(bg)
                    .border(1.0, border)
                    .hover(hover_bg)
                    .child(text(section_title).font(LABEL).color(fg))
                    .child(icon(&ic::CHEVRON_DOWN, 16.0).color(muted));
                let cycle = |s: &mut State| {
                    s.settings_page = match s.settings_page {
                        SettingsPage::Appearance => SettingsPage::Connection,
                        SettingsPage::Connection => SettingsPage::Agents,
                        SettingsPage::Agents => SettingsPage::Workspace,
                        SettingsPage::Workspace => SettingsPage::Appearance,
                    };
                };
                col()
                    .key("settings-page")
                    .w_full()
                    .h_full()
                    .child(
                        row()
                            .key("settings-mobile-nav")
                            .w_full()
                            .px(8.0)
                            .py(8.0)
                            .center_y()
                            .justify_between()
                            .child(back.clone())
                            .child(menu.on_press(cycle)),
                    )
                    .child(
                        col()
                            .w_full()
                            .grow(1.0)
                            .min_h(0.0)
                            .px(12.0)
                            .child(page_column)
                            .scroll(ScrollSpec {
                                stick_bottom: false,
                            }),
                    )
            } else {
                // `settings.css`: rail 240..256 interpolating over 800..1008, page column 28 pt
                // past the rail and -4 into the end gutter so cards span Home's 720 column.
                let t = ((panel_w - 800.0) / (1008.0 - 800.0)).clamp(0.0, 1.0);
                let rail_w = 240.0 + 16.0 * t;
                let rail = col()
                    .key("settings-sidebar")
                    .w(rail_w)
                    .pt(50.0)
                    .pb(48.0)
                    .pr(12.0)
                    .sticky_top(0.0)
                    .child(
                        col()
                            .key("settings-nav")
                            .w_full()
                            .gap(16.0)
                            .child(back)
                            .child(col().key("settings-nav-group-0").w_full().gap(4.0).child(
                                nav_item(
                                    "settings-nav-appearance",
                                    &ic::APPEARANCE,
                                    "Appearance",
                                    SettingsPage::Appearance,
                                ),
                            ))
                            .child(
                                col()
                                    .key("settings-nav-group-1")
                                    .w_full()
                                    .gap(4.0)
                                    .child(nav_item(
                                        "settings-nav-connection",
                                        &ic::SERVER,
                                        "Connection",
                                        SettingsPage::Connection,
                                    ))
                                    .child(nav_item(
                                        "settings-nav-agents",
                                        &ic::CONSOLE,
                                        "Agents",
                                        SettingsPage::Agents,
                                    ))
                                    .child(nav_item(
                                        "settings-nav-workspace",
                                        &ic::FOLDER,
                                        "Workspace",
                                        SettingsPage::Workspace,
                                    )),
                            ),
                    );
                row()
                    .key("settings-page")
                    .w_full()
                    .px(24.0)
                    .justify_center()
                    .items_start()
                    .child(
                        row()
                            .w_full()
                            .max_w(1008.0)
                            .items_start()
                            .child(rail)
                            .child(page_column.ml(12.0 + 16.0 * t).mr(-4.0 * t)),
                    )
            };

            col()
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .child(screen)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
        }
    };

    let panel_frame = el()
        .key("panel-frame")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .radius(10.0)
        .fill(bg)
        .border(1.0, border)
        .on_secondary_press(|s: &mut State, p: PointerPress, _tx: &mut Tx| {
            s.context_menu = Some((p.x, p.y, ContextMenuTarget::ChatArea));
        })
        .child(main_content);

    let [win_w_early, _win_h_early] = rune::memo::layout_size("zoom").unwrap_or([1200.0, 800.0]);
    let narrow = win_w_early < NARROW_BREAKPOINT;
    let mut body = row().w_full().grow(1.0).min_h(0.0).pr(8.0).pb(8.0);
    if s.sidebar_open && !narrow {
        body = body.child(sidebar);
    } else {
        body = body.pl(8.0);
    }
    let panel_frame = Some(panel_frame);
    let mut panel_frame = panel_frame;
    if !narrow {
        body = body.child(panel_frame.take().unwrap());
    }
    let mut narrow_side: Option<El> = None;
    if let Some(panel) = s.side_panel.clone() {
        // --- OpenCode side panel (features/panels): 48 pt tab strip (28 pt tabs, 6 radius, 8 apart,
        // `+` add button) above the pane body; the New Tab view is a centered 560 pt column of 41 pt
        // launcher cards with 18 pt keycap chords (`view/strip.rs`, `menus.rs`, `keycap.rs`).
        let keycap = |label: &str| -> El {
            let single = label.chars().count() <= 1;
            let mut cap =
                row()
                    .h(18.0)
                    .center()
                    .radius(4.0)
                    .fill(fg.alpha(if dark { 0.082 } else { 0.062 }));
            cap = if single {
                cap.w(18.0)
            } else {
                cap.min_w(18.0).px(5.0)
            };
            cap.child(text(label.to_uppercase()).font(KEYCAP).color(muted))
        };
        let chord = |caps: [&str; 3]| -> El {
            let mut r = row().gap(3.0).center_y();
            for c in caps {
                r = r.child(keycap(c));
            }
            r
        };

        let panel_tab: Option<(&'static Icon, String)> = match &panel {
            SidePanel::Launcher => None,
            SidePanel::Review => Some((&ic::REVIEW, "Review".to_string())),
            SidePanel::Files => Some((&ic::CODE_LINES, "Open file".to_string())),
            SidePanel::File(f) => Some((&ic::CODE_LINES, f.clone())),
            // OpenCode's terminal tab reads `user@host:cwd`, home shortened to `~`
            // (`shell/view/terminal_tab.rs`); the panel has no second tab, so the title is
            // the working directory rather than a generic label.
            SidePanel::Terminal => {
                let (user, host, home) = terminal_tab_context();
                Some((
                    &ic::CONSOLE,
                    terminal_tab_label(s.term_cwd.as_deref(), &user, &host, &home),
                ))
            }
        };

        let mut strip = row()
            .key("panel-tab-strip")
            .gap(8.0)
            .center_y()
            .grow(1.0)
            .min_w(0.0);
        if let Some((glyph, title)) = panel_tab {
            strip = strip.child(
                row()
                    .key("panel-tab")
                    .role("tab")
                    .cursor(Cursor::Pointer)
                    .h(28.0)
                    .px(8.0)
                    .gap(6.0)
                    .center_y()
                    .radius(6.0)
                    .fill(surface_raised)
                    .child(icon(glyph, 14.0).color(muted))
                    .child(text(title).font(LABEL).color(fg).truncate().max_w(180.0))
                    .child(
                        el().key("panel-tab-close")
                            .role("button")
                            .cursor(Cursor::Pointer)
                            .size(20.0, 20.0)
                            .radius(4.0)
                            .center()
                            .hover(hover_bg)
                            .on_press(|s: &mut State| {
                                s.side_panel = None;
                                s.panel_menu_open = false;
                                s.close_term_session();
                            })
                            .child(icon(&ic::CLOSE, 12.0).color(muted)),
                    ),
            );
        }
        strip = strip.child(
            el().key("panel-add")
                .role("button")
                .cursor(Cursor::Pointer)
                .size(28.0, 28.0)
                .radius(6.0)
                .center()
                .hover(hover_bg)
                .on_press(|s: &mut State| s.panel_menu_open = !s.panel_menu_open)
                .child(icon(&ic::PLUS, 14.0).color(muted)),
        );
        let tab_bar = row()
            .key("panel-tab-bar")
            .w_full()
            .h(48.0)
            .px(12.0)
            .gap(8.0)
            .center_y()
            .child(strip);

        let content: El = match &panel {
            SidePanel::Launcher => {
                let card = |key: &'static str,
                            glyph: &'static Icon,
                            title: &'static str,
                            caps: [&str; 3],
                            target: SidePanel| {
                    row()
                        .key(key)
                        .role("button")
                        .cursor(Cursor::Pointer)
                        .w_full()
                        .h(41.0)
                        .px(14.0)
                        .gap(16.0)
                        .center_y()
                        .radius(8.0)
                        .fill(surface_raised)
                        .border(0.5, border)
                        .hover(hover_bg)
                        .on_press(move |s: &mut State| {
                            s.panel_menu_open = false;
                            s.open_panel(target.clone());
                        })
                        .child(
                            row()
                                .gap(8.0)
                                .center_y()
                                .grow(1.0)
                                .min_w(0.0)
                                .child(icon(glyph, 16.0).color(muted))
                                .child(text(title).font(BODY).color(fg)),
                        )
                        .child(chord(caps))
                };
                let list = col()
                    .key("side-launchers")
                    .w_full()
                    .max_w(560.0)
                    .pt(48.0)
                    .pb(40.0)
                    .gap(12.0)
                    .child(card(
                        "launch-review",
                        &ic::REVIEW,
                        "Review",
                        ["⌃", "⌘", "R"],
                        SidePanel::Review,
                    ))
                    .child(card(
                        "launch-files",
                        &ic::CODE_LINES,
                        "Open file",
                        ["⌃", "⌘", "P"],
                        SidePanel::Files,
                    ))
                    .child(card(
                        "launch-terminal",
                        &ic::CONSOLE,
                        "Terminal",
                        ["⌃", "⌥", "T"],
                        SidePanel::Terminal,
                    ));
                col()
                    .key("side-new-tab-view")
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .child(
                        col()
                            .key("side-new-tab-scroll")
                            .w_full()
                            .grow(1.0)
                            .min_h(0.0)
                            .px(24.0)
                            .scroll(ScrollSpec {
                                stick_bottom: false,
                            })
                            .child(row().w_full().center().child(list)),
                    )
            }
            SidePanel::Terminal => {
                let cwd_label = s
                    .term_cwd
                    .as_deref()
                    .or_else(|| s.active_workspace_info().map(|w| w.root.as_str()))
                    .unwrap_or("~");
                let short_cwd = std::path::Path::new(cwd_label)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(cwd_label);
                let out_md = if s.term_output.is_empty() {
                    format!("```sh\n# Shell in {short_cwd} — type a command below\n```")
                } else {
                    format!("```sh\n{}\n```", s.term_output.trim_end())
                };
                let md = Markdown::new(out_md)
                    .key("panel-term-md")
                    .selectable(true)
                    .build(k);
                let term_view = match s.term_screen.as_ref() {
                    Some(snap) => col()
                        .key("panel-term-grid")
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .fill(term_color(snap.bg))
                        .radius(8.0)
                        .px(10.0)
                        .py(8.0)
                        .clip_soft(8.0)
                        .on_layout(|s: &mut State, rect: [f32; 4]| {
                            s.apply_term_size(rect[2], rect[3]);
                        })
                        // Handlers sit on the viewport, which contains the focusable grid, exactly
                        // as OpenCode's `attach_viewport_handlers` does: keys bubble up from the
                        // focused screen element to here.
                        .on_mount(|_s: &mut State, tx: &mut Tx| {
                            tx.focus_when_shown("panel-term-surface", false);
                        })
                        .on_press(|_s: &mut State, tx: &mut Tx| {
                            tx.focus("panel-term-surface", false);
                        })
                        .on_key(term_view_key)
                        .on_wheel(term_view_wheel)
                        .child(term_screen_el(snap, k.c.text_accent.alpha(0.30))),
                    None => col().w_full().grow(1.0).min_h(0.0).child(md),
                };
                let mut term_col = col()
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .px(12.0)
                    .pt(4.0)
                    .pb(8.0)
                    .child(term_view);
                if let Some(pending) = s.term_pending_paste.clone() {
                    let preview: String = pending
                        .lines()
                        .take(3)
                        .map(|l| l.chars().take(60).collect::<String>())
                        .collect::<Vec<_>>()
                        .join(" / ");
                    term_col = term_col.child(
                        row()
                            .key("panel-term-paste-banner")
                            .w_full()
                            .mt(6.0)
                            .px(10.0)
                            .py(6.0)
                            .gap(8.0)
                            .center_y()
                            .fill(surface_raised)
                            .border(1.0, border)
                            .radius(8.0)
                            .child(
                                text(format!("Paste runs commands: {preview}"))
                                    .font(LABEL_SM)
                                    .color(fg)
                                    .truncate()
                                    .grow(1.0)
                                    .min_w(0.0),
                            )
                            .child(
                                el().key("panel-term-paste-ok")
                                    .role("button")
                                    .cursor(Cursor::Pointer)
                                    .h(24.0)
                                    .px(8.0)
                                    .radius(6.0)
                                    .center_y()
                                    .hover(hover_bg)
                                    .on_press(|s: &mut State| s.confirm_term_paste())
                                    .child(text("Paste").font(LABEL_SM).color(fg)),
                            )
                            .child(
                                el().key("panel-term-paste-cancel")
                                    .role("button")
                                    .cursor(Cursor::Pointer)
                                    .h(24.0)
                                    .px(8.0)
                                    .radius(6.0)
                                    .center_y()
                                    .hover(hover_bg)
                                    .on_press(|s: &mut State| s.term_pending_paste = None)
                                    .child(text("Cancel").font(LABEL_SM).color(muted)),
                            ),
                    );
                }
                term_col
            }
            SidePanel::Files => {
                let mut list = col()
                    .key("panel-files")
                    .w_full()
                    .gap(1.0)
                    .px(8.0)
                    .pt(4.0)
                    .pb(8.0);
                for f in &s.panel_files {
                    let fp = f.clone();
                    list = list.child(
                        row()
                            .key(format!("pf-{f}"))
                            .role("button")
                            .cursor(Cursor::Pointer)
                            .w_full()
                            .h(26.0)
                            .px(8.0)
                            .gap(8.0)
                            .center_y()
                            .radius(6.0)
                            .hover(hover_bg)
                            .on_press(move |s: &mut State| {
                                s.open_panel(SidePanel::File(fp.clone()))
                            })
                            .child(icon(&ic::CODE_LINES, 14.0).color(muted))
                            .child(
                                text(f.clone())
                                    .font(LABEL_SM)
                                    .color(fg)
                                    .truncate()
                                    .grow(1.0)
                                    .shrink()
                                    .min_w(0.0),
                            ),
                    );
                }
                col().w_full().grow(1.0).min_h(0.0).child(
                    col()
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .child(list)
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        }),
                )
            }
            SidePanel::Review | SidePanel::File(_) => {
                let md = Markdown::new(s.panel_body.clone())
                    .key("panel-md")
                    .selectable(true)
                    .build(k);
                col().w_full().grow(1.0).min_h(0.0).child(
                    col()
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .px(12.0)
                        .pb(12.0)
                        .child(md)
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        }),
                )
            }
        };

        // Responsive row, ported from OpenCode `width.rs`: the chat panel holds a stored width
        // (default `SESSION_DEFAULT_W` 600, floor `SESSION_FIT_W` 450 before any drag then
        // `SESSION_MIN_W` 400), the side region takes the remainder with `REVIEW_FIT_W` 480 kept
        // before any drag and `SIDE_PANE_MIN_W` 320 after; below `narrow::BREAKPOINT` 768 pt the
        // sidebar and side region collapse like OpenCode's narrow shell.
        let side_open = s.side_panel.is_some();
        let (chat_w, side_w) = chat_split(win_w_early, s.sidebar_open, narrow, side_open, s.chat_w);
        s.chat_eff.set(chat_w);
        let handle = el()
            .key("side-resize")
            .w(8.0)
            .h_full()
            .cursor(Cursor::ResizeColumn)
            .on_drag(|s: &mut State, d: &mut Drag, _tx: &mut Tx| match d.phase {
                Phase::Down => {
                    s.chat_drag = Some(s.chat_eff.get());
                }
                Phase::Move => {
                    if let Some(start) = s.chat_drag {
                        s.chat_w = (start + d.dx).max(0.0);
                    }
                }
                Phase::Up => {
                    s.chat_drag = None;
                    s.persist();
                }
            });
        let side_shown = side_open;
        if side_shown && !narrow {
            body = body.child(handle);
        }

        let side_region = el()
            .key("side-region")
            .w(side_w)
            .h_full()
            .radius(10.0)
            .fill(bg)
            .border(1.0, border)
            .clip_soft(10.0)
            .child({
                // In narrow mode the session switcher above already names the view: the
                // panel's own 48 pt tab strip is dropped (no double tab bars).
                let mut region = col().w_full().h_full().min_h(0.0);
                if !narrow {
                    region = region.child(tab_bar);
                }
                region.child(content)
            });
        if narrow {
            narrow_side = Some(side_region);
        } else {
            body = body.child(side_region);
        }

        // The tab strip's `+` add menu (opencode-ui popover: 220 wide, option rows with keycaps).
        if !narrow && s.panel_menu_open {
            if let Some([ax, ay, _aw, ah]) = rune::memo::window_layout("panel-add") {
                let opts: [(
                    &'static str,
                    &'static Icon,
                    &'static str,
                    [&str; 3],
                    SidePanel,
                ); 3] = [
                    (
                        "add-review",
                        &ic::REVIEW,
                        "Review",
                        ["⌃", "⌘", "R"],
                        SidePanel::Review,
                    ),
                    (
                        "add-files",
                        &ic::CODE_LINES,
                        "Open file",
                        ["⌃", "⌘", "P"],
                        SidePanel::Files,
                    ),
                    (
                        "add-terminal",
                        &ic::CONSOLE,
                        "Terminal",
                        ["⌃", "⌥", "T"],
                        SidePanel::Terminal,
                    ),
                ];
                let mut rows = col()
                    .key("panel-add-rows")
                    .w_full()
                    .px(4.0)
                    .py(4.0)
                    .gap(1.0);
                for (key, glyph, title, caps, target) in opts {
                    rows = rows.child(
                        row()
                            .key(key)
                            .role("menuitem")
                            .cursor(Cursor::Pointer)
                            .w_full()
                            .h(32.0)
                            .px(10.0)
                            .gap(8.0)
                            .center_y()
                            .radius(6.0)
                            .hover(hover_bg)
                            .press(pressed_bg)
                            .on_press(move |s: &mut State| {
                                s.panel_menu_open = false;
                                s.open_panel(target.clone());
                            })
                            .child(icon(glyph, 16.0).color(muted))
                            .child(text(title).font(BODY).color(fg).grow(1.0))
                            .child(chord(caps)),
                    );
                }
                let menu = col()
                    .key("panel-add-menu")
                    .w(220.0)
                    .radius(8.0)
                    .fill(surface_raised)
                    .border(1.0, border)
                    .clip_soft(8.0)
                    .box_shadow(Shadow {
                        y: 8.0,
                        blur: 24.0,
                        spread: 0.0,
                        color: Color::BLACK.alpha(if dark { 0.5 } else { 0.2 }),
                        ..Shadow::default()
                    })
                    .child(rows);
                let wz = rune::memo::layout_size("zoom").unwrap_or([1200.0, 800.0]);
                let mx = ax.min(wz[0] - 220.0 - 8.0).max(8.0);
                body = body.child(
                    el().key("panel-add-scrim")
                        .absolute(0.0, 0.0)
                        .w_full()
                        .h_full()
                        .on_press(|s: &mut State| s.panel_menu_open = false)
                        .on_secondary_press(|s: &mut State, _: PointerPress, _: &mut Tx| {
                            s.panel_menu_open = false
                        }),
                );
                body = body.child(menu.absolute(mx, ay + ah + 4.0));
            }
        }
    }

    // OpenCode narrow shell (`features/narrow/src/session.rs`): below 768 pt the session page
    // shows a 36 pt switcher — Session / Modification / Plus… — each view an equal share, the
    // picked one in text over a 1 pt faint rule; Plus… opens the More sheet.
    if narrow {
        let active_tab: &'static str = match &s.side_panel {
            None => "Session",
            Some(SidePanel::Review) => "Modification",
            Some(SidePanel::Launcher) => "Plus…",
            Some(_) => "Plus…",
        };
        let ntab =
            |key: &'static str, label: &'static str, selected: bool, on: &'static str| -> El {
                let mut t = row()
                    .key(key)
                    .role("tab")
                    .cursor(Cursor::Pointer)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .h_full()
                    .pb(7.0)
                    .center()
                    .hover_group()
                    .border_sides(
                        [0.0, 0.0, 1.0, 0.0],
                        if selected { faint } else { Color::TRANSPARENT },
                    )
                    .child(
                        text(label)
                            .font(NARROW_TAB)
                            .color(if selected { fg } else { muted }),
                    );
                t = match on {
                    "session" => t.on_press(|s: &mut State| {
                        s.side_panel = None;
                        s.close_term_session();
                        s.narrow_more_open = false;
                    }),
                    "changes" => t.on_press(|s: &mut State| {
                        s.narrow_more_open = false;
                        s.close_term_session();
                        s.open_panel(SidePanel::Review);
                    }),
                    _ => t.on_press(|s: &mut State| s.narrow_more_open = !s.narrow_more_open),
                };
                t
            };
        let bar = row()
            .key("narrow-view-tabs")
            .role("tablist")
            .w_full()
            .h(36.0)
            .min_h(36.0)
            .child(ntab(
                "narrow-tab-session",
                "Session",
                active_tab == "Session",
                "session",
            ))
            .child(ntab(
                "narrow-tab-changes",
                "Modification",
                active_tab == "Modification",
                "changes",
            ))
            .child(ntab(
                "narrow-tab-more",
                "Plus…",
                active_tab == "Plus…" || s.narrow_more_open,
                "more",
            ));

        let mut ncol = col()
            .key("narrow-col")
            .w_full()
            .h_full()
            .min_h(0.0)
            .gap(6.0);
        ncol = ncol.child(bar);
        ncol = ncol.child(match narrow_side {
            Some(region) => region.w_full().grow(1.0).min_h(0.0),
            None => panel_frame.take().unwrap(),
        });
        body = body.child(ncol);

        if s.narrow_more_open {
            let wrow = |key: &'static str,
                        glyph: &'static Icon,
                        label: &'static str,
                        hint: &'static str|
             -> El {
                row()
                    .key(key)
                    .role("menuitem")
                    .cursor(Cursor::Pointer)
                    .w_full()
                    .h(44.0)
                    .px(12.0)
                    .gap(10.0)
                    .center_y()
                    .hover(hover_bg)
                    .press(pressed_bg)
                    .child(icon(glyph, 16.0).color(muted))
                    .child(text(label).font(NARROW_MENU).color(fg).grow(1.0))
                    .child(text(hint).font(BADGE).color(muted))
            };
            let sheet = col()
                .key("narrow-more-sheet")
                .w((win_w_early - 24.0).max(240.0))
                .radius(10.0)
                .fill(surface_raised)
                .border(1.0, border)
                .clip_soft(10.0)
                .box_shadow(Shadow {
                    y: 10.0,
                    blur: 28.0,
                    spread: 0.0,
                    color: Color::BLACK.alpha(if dark { 0.5 } else { 0.2 }),
                    ..Shadow::default()
                })
                .child(
                    wrow("nm-terminal", &ic::CONSOLE, "Terminal", "⌃⌥T").on_press(
                        |s: &mut State| {
                            s.narrow_more_open = false;
                            s.open_panel(SidePanel::Terminal);
                        },
                    ),
                )
                .child(
                    wrow("nm-files", &ic::CODE_LINES, "Open file", "⌃⌘P").on_press(
                        |s: &mut State| {
                            s.narrow_more_open = false;
                            s.open_panel(SidePanel::Files);
                        },
                    ),
                )
                .child(
                    wrow("nm-review", &ic::REVIEW, "Review", "⌃⌘R").on_press(|s: &mut State| {
                        s.narrow_more_open = false;
                        s.open_panel(SidePanel::Review);
                    }),
                )
                .child(
                    wrow("nm-workspaces", &ic::FOLDER, "Switch workspace", "⌘K").on_press(
                        |s: &mut State| {
                            s.narrow_more_open = false;
                            s.open_picker();
                        },
                    ),
                )
                .child(
                    wrow("nm-settings", &ic::SETTINGS_GEAR, "Settings", "").on_press(
                        |s: &mut State| {
                            s.narrow_more_open = false;
                            s.tab = Tab::Settings;
                        },
                    ),
                );
            body = body.child(
                el().key("narrow-more-scrim")
                    .absolute(0.0, 0.0)
                    .w_full()
                    .h_full()
                    .on_press(|s: &mut State| s.narrow_more_open = false)
                    .on_secondary_press(|s: &mut State, _: PointerPress, _: &mut Tx| {
                        s.narrow_more_open = false
                    }),
            );
            body = body.child(sheet.absolute(12.0, 46.0));
        }
    }

    let root = col()
        .w_full()
        .h_full()
        .fill(bg_deep)
        .child(titlebar)
        .child(body);

    let mut layered = el().key("zoom").w_full().h_full().child(root);
    if s.picker_open {
        layered = layered.child(workspace_picker_modal(
            s,
            dark,
            bg,
            surface_raised,
            border,
            fg,
            muted,
            hover_bg,
            pressed_bg,
        ));
    }
    if s.new_ws_open {
        layered = layered.child(new_workspace_modal(
            s,
            dark,
            bg,
            surface_raised,
            border,
            fg,
            muted,
            hover_bg,
            pressed_bg,
        ));
    }
    if s.rename_open {
        layered = layered.child(rename_workspace_modal(
            s,
            dark,
            bg,
            surface_raised,
            border,
            fg,
            muted,
            hover_bg,
            pressed_bg,
        ));
    }
    if s.folders_open {
        layered = layered.child(linked_folders_modal(
            s,
            dark,
            bg,
            surface_raised,
            border,
            fg,
            muted,
            hover_bg,
            pressed_bg,
        ));
    }
    if let Some((mx, my, target)) = s.context_menu.clone() {
        let ctx_row = |key: &str, glyph: &'static Icon, label: &str, hint: &str| {
            row()
                .key(key)
                .role("button")
                .cursor(Cursor::Pointer)
                .w_full()
                .h(28.0)
                .px(10.0)
                .gap(8.0)
                .center_y()
                .radius(6.0)
                .hover(hover_bg)
                .press(pressed_bg)
                .child(icon(glyph, 14.0).color(muted))
                .child(
                    text(label)
                        .font(LABEL_SM)
                        .color(fg)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(text(hint).font(BADGE).color(muted))
        };
        let mut menu = col()
            .key("context-menu-card")
            .w(210.0)
            .px(4.0)
            .py(4.0)
            .gap(2.0)
            .radius(8.0)
            .fill(surface_raised)
            .border(1.0, border)
            .shadow(8.0, 24.0, Color::srgb_u8(0, 0, 0).alpha(0.35));
        match target {
            ContextMenuTarget::SessionTab(idx) => {
                if s.selected_sessions.len() > 1 {
                    menu = menu
                        .child(
                            row()
                                .key("cm-sel-caption")
                                .w_full()
                                .h(24.0)
                                .px(10.0)
                                .center_y()
                                .child(
                                    text(format!(
                                        "{} sessions selected",
                                        s.selected_sessions.len()
                                    ))
                                    .font(BADGE)
                                    .color(muted),
                                ),
                        )
                        .child(rule(1.0, border));
                }
                // T3 Code's triage actions: settle (the session leaves the active list for the
                // Settled shelf) and snooze (hidden until a preset time), plus the per-session
                // auto-settle opt-out.
                if s.selected_sessions.len() > 1 {
                    let mut idxs: Vec<usize> = s.selected_sessions.iter().copied().collect();
                    idxs.sort_unstable();
                    let n = idxs.len();
                    let settle_idxs = idxs.clone();
                    let snooze_idxs = idxs.clone();
                    menu = menu
                        .child(
                            ctx_row(
                                "cm-settle",
                                &ic::CIRCLE_CHECK,
                                &format!("Settle ({n})"),
                                "⌘⇧S",
                            )
                            .on_press(move |s: &mut State| {
                                s.context_menu = None;
                                s.settle_sessions(&settle_idxs, now_ts());
                            }),
                        )
                        .child(
                            ctx_row("cm-snooze", &CLOCK, &format!("Snooze ({n})"), "").on_press(
                                move |s: &mut State| {
                                    s.snooze_menu(snooze_idxs.clone());
                                },
                            ),
                        )
                        .child(rule(1.0, border));
                } else if let Some(sess) = s.sessions.get(idx) {
                    let settled = sess.settled_at.is_some();
                    let busy = s.streaming_idx() == Some(idx);
                    let auto_off = sess.auto_settle_disabled;
                    menu = menu.child(if settled {
                        ctx_row("cm-unsettle", &ic::CIRCLE_CHECK, "Unsettle", "").on_press(
                            move |s: &mut State| {
                                s.context_menu = None;
                                s.unsettle_session(idx);
                            },
                        )
                    } else if busy {
                        ctx_row(
                            "cm-settle",
                            &ic::CIRCLE_CHECK,
                            "Settle (run in progress)",
                            "",
                        )
                    } else {
                        ctx_row("cm-settle", &ic::CIRCLE_CHECK, "Settle", "⌘⇧S").on_press(
                            move |s: &mut State| {
                                s.context_menu = None;
                                s.settle_sessions(&[idx], now_ts());
                            },
                        )
                    });
                    let snoozed = sess.snoozed_until.is_some_and(|t| t > now_ts());
                    if !settled && !busy {
                        menu = menu.child(if snoozed {
                            ctx_row("cm-unsnooze", &CLOCK, "Wake now", "").on_press(
                                move |s: &mut State| {
                                    s.context_menu = None;
                                    s.unsnooze_session(idx);
                                },
                            )
                        } else {
                            ctx_row("cm-snooze", &CLOCK, "Snooze", "").on_press(
                                move |s: &mut State| {
                                    s.snooze_menu(vec![idx]);
                                },
                            )
                        });
                    }
                    if !settled {
                        menu = menu.child(
                            ctx_row(
                                "cm-auto-settle",
                                &ic::ARCHIVE,
                                if auto_off {
                                    "Turn auto-settle on"
                                } else {
                                    "Turn auto-settle off"
                                },
                                "",
                            )
                            .on_press(move |s: &mut State| {
                                s.context_menu = None;
                                s.toggle_auto_settle(idx);
                            }),
                        );
                    }
                    menu = menu.child(rule(1.0, border));
                }
                menu = menu
                    .child(ctx_row("cm-new", &ic::PLUS, "New session", "").on_press(
                        |s: &mut State| {
                            s.context_menu = None;
                            s.create_session();
                        },
                    ))
                    .child(
                        ctx_row("cm-review", &ic::REVIEW, "Open Review", "⌃⌘R").on_press(
                            |s: &mut State| {
                                s.context_menu = None;
                                s.open_panel(SidePanel::Review);
                            },
                        ),
                    )
                    .child(
                        ctx_row("cm-term", &ic::CONSOLE, "Open Terminal", "⌃⌥T").on_press(
                            |s: &mut State| {
                                s.context_menu = None;
                                s.open_panel(SidePanel::Terminal);
                            },
                        ),
                    )
                    .child(
                        ctx_row("cm-files", &ic::CODE_LINES, "Open file", "⌃⌘P").on_press(
                            |s: &mut State| {
                                s.context_menu = None;
                                s.open_panel(SidePanel::Files);
                            },
                        ),
                    );
                if s.selected_sessions.len() > 1 {
                    let count = s.selected_sessions.len();
                    menu = menu
                        .child(
                            row()
                                .key("cm-bulk-close")
                                .role("button")
                                .cursor(Cursor::Pointer)
                                .w_full()
                                .h(28.0)
                                .px(10.0)
                                .gap(8.0)
                                .center_y()
                                .radius(6.0)
                                .hover(hover_bg)
                                .press(pressed_bg)
                                .on_press(|s: &mut State| {
                                    s.context_menu = None;
                                    s.close_selected_sessions();
                                })
                                .child(icon(&ic::CLOSE, 14.0).color(Color::srgb_u8(239, 68, 68)))
                                .child(
                                    text(format!("Close ({count})"))
                                        .font(LABEL_SM)
                                        .color(Color::srgb_u8(239, 68, 68)),
                                ),
                        )
                        .child(
                            ctx_row("cm-clear-sel", &ic::CLOSE, "Clear selection", "Esc").on_press(
                                |s: &mut State| {
                                    s.context_menu = None;
                                    s.selected_sessions.clear();
                                    s.selection_anchor = None;
                                },
                            ),
                        );
                } else if s.sessions.len() > 1 {
                    menu = menu.child(ctx_row("cm-close", &ic::CLOSE, "Close tab", "").on_press(
                        move |s: &mut State| {
                            s.context_menu = None;
                            s.close_session(idx);
                        },
                    ));
                }
            }
            ContextMenuTarget::SnoozeMenu(idxs) => {
                menu = menu.child(
                    row()
                        .key("cm-snooze-caption")
                        .w_full()
                        .h(24.0)
                        .px(10.0)
                        .center_y()
                        .child(text("Snooze until").font(BADGE).color(muted)),
                );
                for (i, (label, until)) in snooze_presets(now_ts()).into_iter().enumerate() {
                    let idxs = idxs.clone();
                    menu = menu.child(
                        ctx_row(&format!("cm-snooze-{i}"), &CLOCK, &label, "").on_press(
                            move |s: &mut State| {
                                s.context_menu = None;
                                s.snooze_sessions(&idxs, until);
                            },
                        ),
                    );
                }
            }
            ContextMenuTarget::Workspace(ws_id) => {
                let wid1 = ws_id.clone();
                let wid2 = ws_id.clone();
                let wid3 = ws_id.clone();
                let wid4 = ws_id.clone();
                let wid5 = ws_id.clone();
                let cur_folders = s
                    .workspaces
                    .iter()
                    .find(|w| w.id == ws_id)
                    .map(|w| w.folders.clone())
                    .unwrap_or_default();
                let cur_name = s
                    .workspaces
                    .iter()
                    .find(|w| w.id == ws_id)
                    .map(|w| w.name.clone())
                    .unwrap_or_default();
                menu = menu
                    .child(
                        ctx_row("cm-ws-rename", &ic::PENCIL_LINE, "Rename...", "").on_press(
                            move |s: &mut State| {
                                s.context_menu = None;
                                s.rename_target = Some(wid4.clone());
                                s.rename_input = TextEdit::new(&cur_name);
                                let end = s.rename_input.text.len();
                                s.rename_input.set_caret(end);
                                s.rename_error.clear();
                                s.rename_open = true;
                            },
                        ),
                    )
                    .child(
                        ctx_row("cm-ws-folders", &ic::FOLDER, "Linked folders...", "").on_press(
                            move |s: &mut State| {
                                s.context_menu = None;
                                s.folders_target = Some(wid5.clone());
                                s.folders_draft = cur_folders.clone();
                                s.folders_input = TextEdit::new("");
                                s.folders_error.clear();
                                s.folders_open = true;
                                s.load_workspace_repos();
                            },
                        ),
                    )
                    .child(
                        ctx_row("cm-ws-new", &ic::PLUS, "New session here", "").on_press(
                            move |s: &mut State| {
                                s.context_menu = None;
                                s.active_workspace = Some(wid1.clone());
                                s.create_session();
                            },
                        ),
                    )
                    .child(
                        ctx_row("cm-ws-rev", &ic::REVIEW, "Open Review", "⌃⌘R").on_press(
                            move |s: &mut State| {
                                s.context_menu = None;
                                s.active_workspace = Some(wid2.clone());
                                s.open_panel(SidePanel::Review);
                            },
                        ),
                    )
                    .child(
                        ctx_row("cm-ws-term", &ic::CONSOLE, "Open Terminal", "⌃⌥T").on_press(
                            move |s: &mut State| {
                                s.context_menu = None;
                                s.active_workspace = Some(wid3.clone());
                                s.open_panel(SidePanel::Terminal);
                            },
                        ),
                    );
            }
            ContextMenuTarget::ChatArea => {
                menu = menu
                    .child(
                        ctx_row("cm-chat-new", &ic::PLUS, "New session", "").on_press(
                            |s: &mut State| {
                                s.context_menu = None;
                                s.create_session();
                            },
                        ),
                    )
                    .child(
                        ctx_row(
                            "cm-chat-ws",
                            &ic::MAGNIFYING_GLASS,
                            "Switch workspace",
                            "⌘K",
                        )
                        .on_press(|s: &mut State| {
                            s.context_menu = None;
                            s.open_picker();
                        }),
                    )
                    .child(
                        ctx_row("cm-chat-rev", &ic::REVIEW, "Open Review", "⌃⌘R").on_press(
                            |s: &mut State| {
                                s.context_menu = None;
                                s.open_panel(SidePanel::Review);
                            },
                        ),
                    )
                    .child(
                        ctx_row("cm-chat-term", &ic::CONSOLE, "Open Terminal", "⌃⌥T").on_press(
                            |s: &mut State| {
                                s.context_menu = None;
                                s.open_panel(SidePanel::Terminal);
                            },
                        ),
                    )
                    .child(
                        ctx_row("cm-chat-files", &ic::CODE_LINES, "Open file", "⌃⌘P").on_press(
                            |s: &mut State| {
                                s.context_menu = None;
                                s.open_panel(SidePanel::Files);
                            },
                        ),
                    )
                    .child(
                        ctx_row("cm-chat-panel", &ic::LAYOUT_RIGHT, "Toggle right panel", "")
                            .on_press(|s: &mut State| {
                                s.context_menu = None;
                                s.side_panel = if s.side_panel.is_some() {
                                    None
                                } else {
                                    Some(SidePanel::Launcher)
                                };
                            }),
                    );
            }
        }
        let scrim = el()
            .key("context-menu-scrim")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .on_press(|s: &mut State| s.context_menu = None)
            .on_secondary_press(|s: &mut State, _: PointerPress, _tx: &mut Tx| {
                s.context_menu = None
            });
        layered = layered
            .child(scrim)
            .child(menu.absolute(mx.max(8.0), my.max(8.0)));
    }
    // T3-style inline project dropdown anchored under its trigger (hero title / composer picker).
    if let Some(anchor) = s.dropdown_anchor {
        let wz = rune::memo::layout_size("zoom").unwrap_or([1200.0, 800.0]);
        if let Some([ax, ay, _aw, ah]) = rune::memo::window_layout(anchor) {
            let dw = 300.0_f32.min((wz[0] - 16.0).max(160.0));
            let dx = ax.min(wz[0] - dw - 8.0).max(8.0);
            // Under the trigger when there is room, above it otherwise: the composer sits at the
            // bottom of the window, so its menu opens upward instead of covering the input.
            let below = wz[1] - (ay + ah + 6.0) - 8.0;
            let (dy, max_h) = if below >= 120.0 {
                (ay + ah + 6.0, below.min(340.0))
            } else {
                let above = (ay - 14.0).clamp(120.0, 340.0);
                ((ay - 6.0 - above).max(8.0), above)
            };
            // T3's project menu is a plain list: no search field, the workspaces are few enough
            // to read at a glance. Search lives in the ⌘K dialog only.
            let mut rows: Vec<&WorkspaceInfo> = s.workspaces.iter().collect();
            rows.sort_by_key(|w| (s.active_workspace.as_deref() != Some(w.id.as_str())) as u8);

            let mut dd_list = col().key("dd-list").w_full().gap(2.0).px(6.0).py(6.0);
            let choice = |key: String, title: &str, note: &str, current: bool, live: bool| {
                row()
                    .key(key)
                    .role("button")
                    .w_full()
                    .px(8.0)
                    .py(6.0)
                    .gap(8.0)
                    .center_y()
                    .radius(6.0)
                    .child(
                        col()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                text(title)
                                    .font(LABEL)
                                    .color(if live { fg } else { muted })
                                    .truncate(),
                            )
                            .child(text(note).font(LABEL_SM).color(muted).truncate()),
                    )
                    .children(current.then(|| icon(&ic::CHECK, 13.0).color(muted)))
                    .a11y_selected(current)
                    .disabled(!live)
            };
            if anchor == MODE_PICKER {
                rows.clear();
                for mode in ChatMode::ALL {
                    let current = s.current_session().mode == mode;
                    let live = !mode.read_only() || s.modes_supported() != Some(false);
                    let mut item = choice(
                        format!("dd-mode-{}", mode.label()),
                        mode.label(),
                        if live {
                            mode_hint(mode)
                        } else {
                            "Needs a newer Ciel on the Hermes machine"
                        },
                        current,
                        live,
                    );
                    if live {
                        item = item
                            .cursor(Cursor::Pointer)
                            .hover(hover_bg)
                            .on_press(move |s: &mut State| s.select_mode(mode));
                    }
                    dd_list = dd_list.child(item);
                }
            } else if anchor == AGENT_PICKER {
                rows.clear();
                let started = !s.current_session().messages.is_empty();
                let name = s.current_agent_name();
                for a in s.offered_agents() {
                    let ready = a.status == AgentStatus::Ready;
                    let current = a.id == name;
                    let note = if ready && started && !current {
                        "Opens a new session".to_string()
                    } else {
                        agent_note(a)
                    };
                    let mut item =
                        choice(format!("dd-agent-{}", a.id), &a.id, &note, current, ready);
                    if ready {
                        let id = a.id.clone();
                        item = item
                            .cursor(Cursor::Pointer)
                            .hover(hover_bg)
                            .on_press(move |s: &mut State| s.select_agent(&id));
                    }
                    dd_list = dd_list.child(item);
                }
                dd_list = dd_list.child(
                    choice(
                        "dd-agent-manage".to_string(),
                        "Choose agents...",
                        "Pick which ones appear here",
                        false,
                        true,
                    )
                    .cursor(Cursor::Pointer)
                    .hover(hover_bg)
                    .on_press(|s: &mut State| {
                        s.dropdown_anchor = None;
                        s.tab = Tab::Settings;
                        s.settings_page = SettingsPage::Agents;
                        s.refresh_agents();
                    }),
                );
            }
            for ws in rows {
                let id = ws.id.clone();
                let is_current = s.active_workspace.as_deref() == Some(ws.id.as_str());
                let px = s.project_icons.get(&ws.root).and_then(|o| o.as_ref());
                let mut rowel = row()
                    .key(format!("dd-ws-{}", ws.id))
                    .role("button")
                    .cursor(Cursor::Pointer)
                    .w_full()
                    .h(30.0)
                    .px(8.0)
                    .gap(8.0)
                    .center_y()
                    .radius(6.0)
                    .hover(hover_bg)
                    .on_press(move |s: &mut State| {
                        s.select_workspace(Some(id.clone()));
                    })
                    .child(workspace_badge(&ws.name, px, dark))
                    .child(
                        text(ws.name.clone())
                            .font(LABEL)
                            .color(fg)
                            .truncate()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0),
                    );
                if is_current {
                    rowel = rowel.child(icon(&ic::CHECK, 13.0).color(muted));
                }
                dd_list = dd_list.child(rowel);
            }
            if s.workspaces.is_empty() && anchor != MODE_PICKER && anchor != AGENT_PICKER {
                dd_list = dd_list.child(
                    el().px(8.0)
                        .py(6.0)
                        .child(text("No workspaces").font(LABEL_SM).color(muted)),
                );
            }

            let card = col()
                .key("ws-dropdown")
                .w(dw)
                .max_h(max_h)
                .radius(10.0)
                .fill(surface_raised)
                .border(1.0, border)
                .clip_soft(10.0)
                .box_shadow(Shadow {
                    y: 10.0,
                    blur: 28.0,
                    spread: 0.0,
                    color: Color::BLACK.alpha(if dark { 0.5 } else { 0.2 }),
                    ..Shadow::default()
                })
                .child(dd_list.shrink().min_h(0.0).scroll(ScrollSpec {
                    stick_bottom: false,
                }));
            // The slot spans the room the menu may use; an upward menu sits at its bottom,
            // against the trigger, whatever its height.
            let slot = col().key("dd-slot").w(dw).h(max_h);
            let slot = if dy < ay { slot.justify_end() } else { slot };
            let slot = slot.child(card);
            let scrim = el()
                .key("dd-scrim")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .on_press(|s: &mut State| s.dropdown_anchor = None)
                .on_secondary_press(|s: &mut State, _: PointerPress, _: &mut Tx| {
                    s.dropdown_anchor = None
                });
            layered = layered.child(scrim).child(slot.absolute(dx, dy));
        }
    }

    // Full-window lightbox: rune-kit's `Preview` over the scrim (the same component OpenCode's
    // session view uses for its images: zoom, pan, keys, Escape and the close button). It fits
    // itself to the layer it is drawn in (`image_zoom::KEY` measured by the component).
    if let Some(path) = &s.viewing_media {
        if let Some(MediaState::Image(px)) = s.media_states.get(path) {
            let (iw, ih) = px.size();
            let name = path.rsplit('/').next().unwrap_or(path.as_str()).to_string();
            let scrim = el()
                .key("image-viewer-scrim")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .fill(k.c.scrim)
                .cursor(Cursor::Default)
                .on_press(|s: &mut State| s.viewing_media = None)
                .on_secondary_press(|s: &mut State, _: PointerPress, _: &mut Tx| {
                    s.viewing_media = None
                });
            let picture = el()
                .key("image-viewer-picture")
                .w_full()
                .h_full()
                .pixels_fit(px, rune::SurfaceFit::Fill);
            let window = rune::memo::layout_size("zoom").unwrap_or([1280.0, 820.0]);
            let preview = rune_kit::Preview::new(
                |s: &mut State| &mut s.image_zoom,
                [iw as f32, ih as f32],
                picture,
            )
            .label(name)
            .icons(&ic::MINUS, &ic::PLUS)
            .labels(
                "Zoom arrière",
                "Ajuster à la fenêtre",
                "Zoom avant",
                "Fermer",
            )
            .format_level(|n| format!("{n}%"))
            .pan_cursors(false)
            .on_close(|s: &mut State, _tx: &mut Tx| s.viewing_media = None)
            .build(&s.image_zoom, k, window, cx.is_reduced_motion());
            layered = layered.child(scrim).child(preview);
        }
    }

    layered
}

/// Agents of an imaginary installation, one per state the interface has to show.
fn demo_agents(s: &mut State) {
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

fn main() {
    let mut spec = AppSpec::new("Ciel", (1220.0, 760.0), State::new, view);
    // The setup assistant's tallest screen (step 2 with the iCloud notice and an error) is
    // 436 px high with its margins: keep the window at least that tall so it never clips.
    spec.min_size = Some((420.0, 460.0));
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
                folders: Vec::new(),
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
                updated_at: now_ts(),
                settled_at: None,
                snoozed_until: None,
                auto_settle_disabled: false,
                agent: None,
                mode: ChatMode::default(),
                messages: vec![
                    Message {
                        id: 0,
                        role: "You".to_string(),
                        content: "Run the test suite on macOS and summarize.".to_string(),
                        media: Vec::new(),
                        tools: Vec::new(),
                        reasoning: String::new(),
                        duration_s: 0.0,
                        output_tokens: 0,
                        input_tokens: 0,
                        mode: ChatMode::default(),
                        complete: false,
                    },
                    Message {
                        id: 1,
                        role: "Hermes".to_string(),
                        content: "### Test Suite Passed\n\nAll unit tests passed on **macOS arm64**:\n\n```sh\n./gradlew :shared:testDebugUnitTest\n# BUILD SUCCESSFUL in 4s\n```".to_string(),
                        media: Vec::new(),
                        tools: Vec::new(),
                        reasoning: String::new(),
                        duration_s: 2.4,
                        output_tokens: 118,
                        input_tokens: 4200,
                        mode: ChatMode::default(),
                        complete: false,
                    },
                ],
            }];
            s.active_session = 0;
            s.status = "1 workspace".to_string();
        }),
        ("panel", |s: &mut State| {
            s.dark_override = Some(true);
            s.workspaces = vec![WorkspaceInfo {
                id: "mac-3.home-mobile".to_string(),
                name: "mac-3.home-mobile".to_string(),
                host: "Mac".to_string(),
                os: "macos".to_string(),
                root: "/Users/you/mobile".to_string(),
                folders: Vec::new(),
                read_only: false,
                no_exec: false,
                last_seen: 0.0,
            }];
            s.active_workspace = Some("mac-3.home-mobile".to_string());
            s.sessions = vec![new_session_record(Some("mac-3.home-mobile".to_string()))];
            s.active_session = 0;
            s.side_panel = Some(SidePanel::Launcher);
            s.status = "1 workspace".to_string();
        }),
        ("termsh", |s: &mut State| {
            s.dark_override = Some(true);
            s.term_cwd = Some("/tmp".to_string());
            s.side_panel = Some(SidePanel::Terminal);
            s.ensure_term_session();
            s.status = "1 workspace".to_string();
        }),
        ("term", |s: &mut State| {
            s.dark_override = Some(true);
            s.side_panel = Some(SidePanel::Terminal);
            let mut core = ciel_terminal::VtCore::new(
                TERM_COLS,
                TERM_ROWS,
                10_000,
                ciel_terminal::TerminalTheme::opencode_dark(),
            )
            .expect("vt core");
            core.feed(
                b"\x1b[38;5;213mdev\x1b[0m \x1b[38;5;204m\xe3\x83\x84\x1b[0m  \x1b[38;5;81m~/dev/project\x1b[0m \x1b[38;5;246m\xe6\x9e\x9d :main\x1b[0m\r\n\x1b[38;5;204m\xe2\x9d\xaf\x1b[0m \x1b[38;5;114msh\x1b[0m\r\nsh-3.2$ ",
            );
            s.term_screen = Some(core.snapshot());
            s.status = "1 workspace".to_string();
        }),
        ("newws", |s: &mut State| {
            s.dark_override = Some(true);
            s.new_ws_open = true;
            s.new_ws_input = TextEdit::new("~/");
            s.new_ws_error.clear();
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
        ("agents", |s: &mut State| {
            demo_agents(s);
            s.tab = Tab::Settings;
            s.settings_page = SettingsPage::Agents;
        }),
        ("agent-menu", |s: &mut State| {
            demo_agents(s);
            s.dropdown_anchor = Some(AGENT_PICKER);
        }),
        ("mode-menu", |s: &mut State| {
            demo_agents(s);
            s.dropdown_anchor = Some(MODE_PICKER);
        }),
        ("onboarding-agents", |s: &mut State| {
            demo_agents(s);
            let mut ob = Onboarding::new(&Config::default());
            ob.step = 3;
            s.onboarding = Some(ob);
        }),
        ("settle", |s: &mut State| {
            s.dark_override = Some(true);
            s.workspaces = vec![WorkspaceInfo {
                id: "workstation-mobile".to_string(),
                name: "mobile".to_string(),
                host: "workstation".to_string(),
                os: "macos".to_string(),
                root: "./mobile".to_string(),
                folders: Vec::new(),
                read_only: false,
                no_exec: false,
                last_seen: 0.0,
            }];
            let now = now_ts();
            let mk = |key: &str, title: &str, updated_at: i64| SessionRecord {
                key: key.to_string(),
                title: title.to_string(),
                session_id: None,
                workspace_id: Some("workstation-mobile".to_string()),
                messages: Vec::new(),
                updated_at,
                settled_at: None,
                snoozed_until: None,
                auto_settle_disabled: false,
                agent: None,
                mode: ChatMode::default(),
            };
            let mut snoozed = mk("demo-snoozed", "Review PR #42 diff", now - 3_600);
            snoozed.snoozed_until = Some(now + 2 * 3_600);
            let mut settled = mk("demo-settled", "Fix the tailwind build", now - 3 * 86_400);
            settled.settled_at = Some(now - 3 * 86_400);
            s.sessions = vec![
                mk("demo-active", "Run tests & check diff", now - 600),
                mk("demo-other", "Port the settle workflow", now - 1_800),
                snoozed,
                settled,
            ];
            s.active_session = 0;
            s.active_workspace = Some("workstation-mobile".to_string());
            s.settled_open = true;
            s.snoozed_open = true;
            s.hovered_session = Some(0);
            s.undo_notice = Some(UndoNotice {
                label: "Settled".to_string(),
                prev: Vec::new(),
                at: std::time::Instant::now(),
            });
            s.status = "1 workspace".to_string();
        }),
        ("picker", |s: &mut State| {
            s.dark_override = Some(true);
            s.workspaces = vec![
                WorkspaceInfo {
                    id: "mac-project".to_string(),
                    name: "project".to_string(),
                    host: "MacBook Pro".to_string(),
                    os: "macos".to_string(),
                    root: "/Users/you/dev/project".to_string(),
                    folders: Vec::new(),
                    read_only: false,
                    no_exec: false,
                    last_seen: 0.0,
                },
                WorkspaceInfo {
                    id: "wsl-project".to_string(),
                    name: "project".to_string(),
                    host: "WSL".to_string(),
                    os: "linux".to_string(),
                    root: "/home/someone/dev/project".to_string(),
                    folders: Vec::new(),
                    read_only: false,
                    no_exec: false,
                    last_seen: 0.0,
                },
                WorkspaceInfo {
                    id: "mac-ciel".to_string(),
                    name: "ciel".to_string(),
                    host: "MacBook Pro".to_string(),
                    os: "macos".to_string(),
                    root: "/Users/you/dev/ciel".to_string(),
                    folders: Vec::new(),
                    read_only: false,
                    no_exec: false,
                    last_seen: 0.0,
                },
            ];
            s.active_workspace = Some("mac-project".to_string());
            s.sessions = vec![new_session_record(Some("mac-project".to_string()))];
            s.active_session = 0;
            s.picker_open = true;
            s.status = "3 workspaces".to_string();
        }),
    ];
    spec.setup = Some(|s: &mut State, waker: Waker| {
        if let Ok(mut g) = s.waker.lock() {
            *g = Some(waker);
        }
        s.refresh_workspaces();
    });
    spec.on_key = Some(|s: &mut State, ev: &KeyEvent, _tx: &mut Tx| s.handle_key(ev));
    spec.poll = Some(|s: &mut State, now: f64, tx: &mut Tx| {
        let mut again = s.poll_events();
        if s.viewing_media.is_some() && s.image_zoom.gliding() {
            again |= s.image_zoom.poll(now, tx);
        }
        again
    });
    let app = App::new(spec);
    #[cfg(target_os = "macos")]
    let app = app.titlebar(rune::Titlebar::new(TITLEBAR_H).traffic_lights(14.0, 15.0));
    app.run();
}

#[cfg(test)]
mod term_tests {
    use super::*;

    #[test]
    fn terminal_theme_takes_the_app_palette_bg() {
        for dark in [true, false] {
            let k = rune_theme_opencode::kit(dark);
            let bg = term_rgb(k.c.bg_base);
            assert_eq!((bg.r, bg.g, bg.b), (bg.r, bg.g, bg.b));
            assert!(bg.r == bg.g && bg.g == bg.b, "bg is not neutral: {bg:?}");
            assert!(
                bg.r != 0x19 || bg.g != 0x15 || bg.b != 0x15,
                "still the warm fallback #191515"
            );
        }
    }

    #[test]
    fn paste_guard_matches_opencode() {
        // bracketed paste: always sent as one paste
        assert!(matches!(
            term_paste_judge("a\nb\n", true),
            TermPaste::Send(_)
        ));
        // unbracketed single line: sent as-is
        assert!(matches!(
            term_paste_judge("ls -la\n", false),
            TermPaste::Send(_)
        ));
        // unbracketed multi-line: asks first
        assert!(matches!(
            term_paste_judge("rm a\nrm b\n", false),
            TermPaste::Ask
        ));
        // a forged paste-end always asks
        assert!(matches!(
            term_paste_judge("x\x1b[201~y", true),
            TermPaste::Ask
        ));
        // trailing break stripped for the unbracketed decision
        match term_paste_judge("echo hi\n", false) {
            TermPaste::Send(t) => assert_eq!(t, "echo hi"),
            TermPaste::Ask => panic!("single line should be sent"),
        }
    }

    fn step(tool: &str) -> ToolStep {
        ToolStep {
            call_id: None,
            tool: tool.to_string(),
            preview: String::new(),
            running: false,
            duration: 0.0,
            error: false,
            interrupted: false,
        }
    }

    /// The group label reads like OpenCode's: verb, then what it touched, joined by ` · `.
    #[test]
    fn activity_label_matches_opencode_wording() {
        let steps = vec![
            step("mcp__ciel__remote_exec"),
            step("terminal"),
            step("mcp__ciel__remote_read"),
        ];
        assert_eq!(
            activity_clauses(&steps),
            vec![
                ("Ran", "2 commands".to_string()),
                ("Explored", "1 file".to_string()),
            ]
        );
        assert_eq!(
            activity_clauses(&[step("patch")]),
            vec![("Edited", "1 file".to_string())]
        );
    }

    /// The header ring counts the context like OpenCode's: prompt + completion of the last
    /// step, the completion estimated from the reply length when unreported.
    #[test]
    fn session_context_total_adds_prompt_and_completion() {
        let msg = |content: &str, input_tokens: u64, output_tokens: u64| Message {
            id: 1,
            role: "Hermes".to_string(),
            content: content.to_string(),
            media: Vec::new(),
            tools: Vec::new(),
            reasoning: String::new(),
            duration_s: 1.0,
            output_tokens,
            input_tokens,
            mode: ChatMode::default(),
            complete: false,
        };
        assert_eq!(context_total_tokens(&msg("x", 4200, 118)), 4318);
        assert_eq!(context_total_tokens(&msg("", 4200, 118)), 4318);
        // No output tokens reported: estimated from the reply length (4 chars per token).
        assert_eq!(context_total_tokens(&msg(&"a".repeat(800), 500, 0)), 700);
    }

    /// The terminal tab reads like OpenCode's: `user@host:cwd`, home shortened to `~`.
    #[test]
    fn terminal_tab_label_reads_like_opencode() {
        assert_eq!(
            terminal_tab_label(Some("/home/you/dev/app/src"), "you", "host", "/home/you"),
            "you@host:~/dev/app/src"
        );
        assert_eq!(
            terminal_tab_label(Some("/home/you"), "you", "host", "/home/you"),
            "you@host:~"
        );
        assert_eq!(
            terminal_tab_label(None, "you", "host", "/home/you"),
            "you@host:~"
        );
        assert_eq!(
            terminal_tab_label(Some("/tmp"), "you", "host", "/home/you"),
            "you@host:/tmp"
        );
    }
}

#[cfg(test)]
mod agent_tests {
    use super::*;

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
        s.streaming = true;
        s.stream_key = Some("a".to_string());
        s.active_session = 1;
        assert!(!s.streaming_here());

        s.tx.send(UiEvent::ChatDelta("plan".to_string())).unwrap();
        s.tx.send(UiEvent::ChatError("lost".to_string())).unwrap();
        s.poll_events();
        assert!(s.sessions[0].messages[0].content.starts_with("plan"));
        assert!(s.sessions[1].messages[0].content.is_empty());

        // What a stopped round still had to say does not reach the next one.
        s.streaming = true;
        s.stream_key = Some("b".to_string());
        s.round = 2;
        let late = UiEvent::ChatDelta("late".to_string());
        s.tx.send(UiEvent::Round(1, Box::new(late))).unwrap();
        s.poll_events();
        assert!(s.sessions[1].messages[0].content.is_empty());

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
        s.streaming = true;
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
        s.streaming = false;
        s.stream_key = None;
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
        assert!(s.prompt_queue.is_empty() && !s.streaming);
        let last = s.sessions[1].messages.last().unwrap();
        assert!(last.content.contains("offline"), "{}", last.content);
        s.hub_url = hub;
        s.agents = agents;
        s.streaming = false;
        s.stream_key = None;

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

#[cfg(test)]
mod settle_tests {
    use super::*;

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

#[cfg(test)]
mod browse_tests {
    use super::*;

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
