use hermes_desk_terminal::{GridPoint, SelectionOp, TerminalTheme, VtCore};

fn screen(core: &mut VtCore) -> String {
    let snap = core.snapshot();
    let mut out = String::new();
    for i in 0..snap.rows as usize {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(snap.screen_rows[i].trimmed_text());
    }
    out
}

#[test]
fn scrollback_and_selection() {
    let mut core = VtCore::new(40, 10, 1_000, TerminalTheme::opencode_dark()).expect("core");
    let mut input = String::new();
    for i in 0..100 {
        input.push_str(&format!("line {i}\r\n"));
    }
    core.feed(input.as_bytes());
    let bottom = screen(&mut core);
    assert!(bottom.contains("line 99"), "bottom: {bottom}");
    core.scroll(hermes_desk_terminal::ScrollOp::Delta(-50));
    let scrolled = screen(&mut core);
    assert!(!scrolled.contains("line 99"), "scroll did not move: {scrolled}");
    core.scroll(hermes_desk_terminal::ScrollOp::Bottom);

    core.select(SelectionOp::Range {
        start: GridPoint::Viewport { col: 0, row: 8 },
        end: GridPoint::Viewport { col: 4, row: 8 },
        rectangular: false,
    });
    let text = core.selected_text().unwrap_or_default();
    assert_eq!(text, "line", "selection: {text:?}");
    let snap = core.snapshot();
    let selected = snap.screen_rows[8].cells.iter().filter(|c| c.selected).count();
    assert!((4..=5).contains(&selected), "selected cells: {selected}");

    // New output must not yank a scrolled-up viewport back to the bottom.
    core.scroll(hermes_desk_terminal::ScrollOp::Delta(-50));
    core.feed(b"more output\r\n");
    let after = screen(&mut core);
    assert!(!after.contains("more output"), "viewport jumped: {after}");
    core.scroll(hermes_desk_terminal::ScrollOp::Bottom);
    assert!(screen(&mut core).contains("more output"));
}
