//! Small interface pieces shared by the views.

use crate::model::Message;
use crate::opencode_style;
use crate::state::State;
use crate::style::{BADGE, BODY, LABEL, ROW_DESC};
use rune::{
    col, el, icon, row, rule, text, text_input, Color, Cursor, Easing, El, Icon, LineCap, LoopSpec,
    Path, Shadow, Shape, TextEdit, TextStyle, Transition,
};
use rune_theme_opencode::icons as ic;

/// Clock glyph for snooze, on the same 16 px grid as the OpenCode icon pack (which has none).
pub(crate) static CLOCK: Icon = Icon {
    name: "clock",
    view: 16.0,
    body: r#"<path d="M14.5 8c0 3.5899-2.9101 6.5-6.5 6.5-3.58985 0-6.5-2.9101-6.5-6.5C1.5 4.41015 4.41015 1.5 8 1.5c3.5899 0 6.5 2.91015 6.5 6.5Z" stroke="currentColor"/><path d="M8 4.5V8l2.5 1.5" stroke-linecap="round" stroke-linejoin="round" stroke="currentColor"/>"#,
};

/// OpenCode `working::sweep::shimmer` (session-view/src/working/sweep.rs):
/// light-sweep animation over a status or running tool label.
pub(crate) fn shimmer_text(key: &str, words: &str, font: TextStyle, muted: Color, fg: Color) -> El {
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

pub(crate) fn format_tokens(n: u64) -> String {
    if n >= 1000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        format!("{n}")
    }
}

/// Token total of the last reply that reported usage: what fills the context window, as
/// OpenCode's header ring counts it (`input + output + reasoning + cache`; Hermes reports the
/// prompt and the completion, the rest is absent). Output is estimated when unreported.
pub(crate) fn context_total_tokens(m: &Message) -> u64 {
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
pub(crate) fn session_header_row(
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
pub(crate) fn action_row(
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
pub(crate) fn settings_section(title: &str, fg: Color, card: El) -> El {
    col()
        .w_full()
        .gap(16.0)
        .child(text(title).font(LABEL).color(fg))
        .child(card)
}

/// OpenCode `features/settings/src/rows.rs`: rounded-8 `layer-01` card, 20 pt horizontal
/// inset, rows split by 0.5 pt `border-base` rules.
pub(crate) fn settings_card(key: &str, surface: Color, border: Color, rows: Vec<El>) -> El {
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
pub(crate) fn setting_row(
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

/// Vertically centered compact input field for Settings rows; `secure` masks the value.
#[allow(clippy::too_many_arguments)]
pub(crate) fn settings_input(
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

/// Project icon if discovered on disk, otherwise T3-style 2-letter colored monogram badge.
pub(crate) fn workspace_badge(name: &str, pixels: Option<&rune::Pixels>, dark: bool) -> El {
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
pub(crate) fn kbd_pill(label: &str, bg: Color, border: Color, muted: Color) -> El {
    el().h(20.0)
        .px(6.0)
        .center()
        .radius(4.0)
        .fill(bg)
        .border(1.0, border)
        .child(text(label).font(BADGE).color(muted))
}

/// Open an external URL in the system default browser (http/https/mailto only).
pub(crate) fn open_external_url(url: &str) {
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
pub(crate) fn submit_button(live: bool, dark: bool, fg: Color, bg: Color) -> El {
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
