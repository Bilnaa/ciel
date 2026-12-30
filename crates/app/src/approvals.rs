//! The card asking the user before the agent runs a command.

use crate::model::Round;
use crate::opencode_style;
use crate::state::State;
use crate::style::{Look, LABEL, LABEL_SM};
use rune::{col, el, row, text, Color, Cursor, El, Family, ScrollSpec};

/// The answers of Hermes, in the order of the buttons.
const CHOICES: [(&str, &str); 4] = [
    ("once", "Allow once"),
    ("session", "Allow for this session"),
    ("always", "Always allow"),
    ("deny", "Deny"),
];

/// The oldest request of a round.
pub(crate) fn approval_card(round: &Round, look: &Look) -> Option<El> {
    let Look {
        bg,
        surface_raised,
        border,
        fg,
        muted,
        hover_bg,
        ..
    } = *look;
    let mut mono = LABEL_SM;
    mono.family = Family::Mono;
    let a = round.approvals.first()?;
    let mut title = "The agent wants to run a command".to_string();
    if round.approvals.len() > 1 {
        title.push_str(&format!(" (1 of {})", round.approvals.len()));
    }
    let mut buttons = row().w_full().gap(8.0).wrap();
    for (choice, label) in CHOICES {
        if !a.choices.iter().any(|c| c == choice) {
            continue;
        }
        let (id, answer) = (a.id.clone(), choice);
        let main = choice == "once";
        let mut button = el()
            .key(format!("approval-{}-{choice}", a.id))
            .role("button")
            .label(label)
            .h(28.0)
            .px(12.0)
            .center()
            .radius(6.0)
            .border(1.0, border)
            .fill(if main { fg } else { Color::TRANSPARENT });
        if a.sending {
            button = button.opacity(0.5);
        } else {
            button = button
                .cursor(Cursor::Pointer)
                .hover(if main { fg.alpha(0.88) } else { hover_bg })
                .on_press(move |s: &mut State| s.answer_approval(&id, answer));
        }
        buttons = buttons.child(button.child(text(label).font(LABEL_SM).color(if main {
            bg
        } else {
            fg
        })));
    }
    let mut card = col()
        .key(format!("approval-{}", a.id))
        .w_full()
        .max_w(opencode_style::DOCK_W)
        .px(12.0)
        .py(12.0)
        .gap(8.0)
        .radius(opencode_style::COMPOSER_RADIUS)
        .fill(surface_raised)
        .border(1.0, border)
        .child(text(title).font(LABEL).color(fg));
    if !a.description.is_empty() {
        card = card.child(text(a.description.clone()).font(LABEL_SM).color(muted));
    }
    card = card.child(
        col()
            .key(format!("approval-command-{}", a.id))
            .w_full()
            .max_h(160.0)
            .px(8.0)
            .py(8.0)
            .radius(6.0)
            .fill(bg)
            .scroll(ScrollSpec::default())
            .child(text(a.command.clone()).font(mono).color(fg)),
    );
    if let Some(error) = &a.error {
        card = card.child(
            text(format!("The answer did not get through: {error}"))
                .font(LABEL_SM)
                .color(muted),
        );
    }
    Some(card.child(buttons))
}
