//! The interactive terminal: key input, screen rendering and shell process.

use crate::model::UiEvent;
use crate::state::State;
use rune::{Color, Drag, El, Family, GridRow, Key, KeyEvent, Phase, Span, TextStyle, Tx, Waker};
use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

/// One interactive shell hosted in a real PTY (`portable-pty`), the way OpenCode's terminal
/// pane keeps a persistent shell per tab instead of running one command at a time.
pub(crate) struct TermSession {
    pub(crate) writer: Mutex<Box<dyn std::io::Write + Send>>,
    pub(crate) master: Mutex<Box<dyn portable_pty::MasterPty + Send>>,
    pub(crate) child: Mutex<Box<dyn portable_pty::Child + Send + Sync>>,
    pub(crate) vt: Arc<Mutex<ciel_terminal::VtCore>>,
}

/// Key translation from Rune events to `KeyInput`, copied from OpenCode
/// `features/terminal-surface/src/input.rs` (`map_key_event` / `char_to_ghostty_key`),
/// with macOS semantics: ⌘ is the logo modifier, Ctrl stays Ctrl.
pub(crate) fn term_key_input(ev: &KeyEvent) -> Option<ciel_terminal::KeyInput> {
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

pub(crate) const TERM_F_KEYS: [ciel_terminal::GhosttyKey; 12] = [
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
pub(crate) const TERM_LETTERS: [ciel_terminal::GhosttyKey; 26] = [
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
pub(crate) const TERM_DIGITS: [ciel_terminal::GhosttyKey; 10] = [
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
pub(crate) const TERM_SHIFTED_DIGITS: &str = ")!@#$%^&*(";

/// The US-layout key `ch` sits on and that key's unshifted codepoint.
pub(crate) fn term_char_to_ghostty_key(ch: char) -> (ciel_terminal::GhosttyKey, u32) {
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
pub(crate) enum TermPaste {
    Send(String),
    Ask,
}

pub(crate) fn term_paste_judge(text: &str, bracketed: bool) -> TermPaste {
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
pub(crate) const TERM_ROWS: u16 = 40;
pub(crate) const TERM_COLS: u16 = 120;

/// Terminal cell metrics, ported from OpenCode `features/terminal-surface/src/grid/metrics.rs`:
/// the monospace advance rounded to whole points is the cell width, the style's line height the
/// cell height, and the tracking bridges the gap between the face's advance and the cell.
pub(crate) struct TermMetrics {
    pub(crate) style: TextStyle,
    pub(crate) cell_w: f32,
    pub(crate) cell_h: f32,
}

pub(crate) fn term_metrics() -> TermMetrics {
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

pub(crate) fn term_color(c: ciel_terminal::Rgb) -> Color {
    Color::srgb_u8(c.r, c.g, c.b)
}

/// Monospace-safe glyphs sit in the shaped line; everything else (wide CJK, emoji, box drawing)
/// is pinned to its column as its own cell so a fallback font cannot shift the columns after it.
pub(crate) fn term_grid_safe_monospaced(ch: Option<char>) -> bool {
    let Some(ch) = ch else { return false };
    ch.is_ascii_graphic() || ch == ' ' || ('\u{00A0}'..='\u{024F}').contains(&ch)
}

/// One terminal row to one `Rune::GridRow`, ported from OpenCode
/// `features/terminal-surface/src/grid/rows.rs` (`grid_row`); vector art (strikethrough, curly
/// underlines) is left out, spans, fills, pinned cells and bold/italic/underline kept.
pub(crate) fn term_grid_row(
    row: &ciel_terminal::TerminalRow,
    m: &TermMetrics,
    sel_color: Color,
) -> GridRow {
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

pub(crate) fn term_rgb(c: Color) -> ciel_terminal::Rgb {
    ciel_terminal::Rgb::new(
        (c.r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (c.g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (c.b.clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

/// The terminal screen as one `rune::grid` element (caret at the snapshot cursor), the same
/// layout OpenCode's terminal pane paints, minus scrollback beyond the viewport.
pub(crate) fn term_view_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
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

pub(crate) fn term_view_wheel(s: &mut State, w: rune::WheelEvent, _tx: &mut Tx) -> bool {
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

pub(crate) fn term_screen_el(snap: &ciel_terminal::TerminalSnapshot, sel_color: Color) -> El {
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
pub(crate) fn app_shell() -> String {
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

pub(crate) fn spawn_term_session(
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

/// Terminal tab label, following OpenCode's (`shell/view/terminal_tab.rs`): `user@host:cwd`
/// with the home directory shortened to `~` and the host cut to its first label.
pub(crate) fn terminal_tab_label(cwd: Option<&str>, user: &str, host: &str, home: &str) -> String {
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
pub(crate) fn terminal_tab_context() -> (String, String, String) {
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

impl State {
    /// One PTY per panel: opened as soon as the Terminal panel shows, so clicks and keys land
    /// in a running shell without typing a first command.
    pub(crate) fn ensure_term_session(&mut self) -> bool {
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
    pub(crate) fn send_term_bytes(&self, bytes: &[u8]) {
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
    pub(crate) fn apply_term_size(&mut self, w: f32, h: f32) {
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
    pub(crate) fn paste_into_term(&mut self, text: String) {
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

    pub(crate) fn confirm_term_paste(&mut self) {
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

    pub(crate) fn close_term_session(&mut self) {
        if let Some(sess) = self.term_session.take() {
            if let Ok(mut c) = sess.child.lock() {
                let _ = c.kill();
            }
        }
    }
}

#[cfg(test)]
mod term_tests {
    use crate::activity::activity_clauses;
    use crate::model::{Message, ToolStep};
    use crate::terminal::{term_paste_judge, term_rgb, terminal_tab_label, TermPaste};
    use crate::widgets::context_total_tokens;
    use ciel_core::protocol::ChatMode;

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
