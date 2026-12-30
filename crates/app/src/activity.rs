//! How the agent's tool calls read in the conversation.

use crate::model::ToolStep;
use crate::style::LABEL_SM;
use crate::widgets::shimmer_text;
use rune::{el, row, text, Color, El};

pub(crate) fn tool_running_label(tool: &str) -> String {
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

pub(crate) fn tool_verb(tool: &str, running: bool) -> String {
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
pub(crate) fn activity_clauses(steps: &[ToolStep]) -> Vec<(&'static str, String)> {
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
pub(crate) fn render_tool_step(key: &str, step: &ToolStep, fg: Color, muted: Color) -> El {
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
