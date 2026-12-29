use hermes_desk_terminal::{GridPoint, SelectionOp, TerminalTheme, VtCore};

fn screen(core: &mut VtCore) -> String {
    let snap = core.snapshot();
    let mut out = String::new();
    for (i, row) in snap.screen_rows.iter().enumerate().take(snap.rows as usize) {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(row.trimmed_text());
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
    assert!(
        !scrolled.contains("line 99"),
        "scroll did not move: {scrolled}"
    );
    core.scroll(hermes_desk_terminal::ScrollOp::Bottom);

    core.select(SelectionOp::Range {
        start: GridPoint::Viewport { col: 0, row: 8 },
        end: GridPoint::Viewport { col: 4, row: 8 },
        rectangular: false,
    });
    let text = core.selected_text().unwrap_or_default();
    assert_eq!(text, "line", "selection: {text:?}");
    let snap = core.snapshot();
    let selected = snap.screen_rows[8]
        .cells
        .iter()
        .filter(|c| c.selected)
        .count();
    assert!((4..=5).contains(&selected), "selected cells: {selected}");

    // New output must not yank a scrolled-up viewport back to the bottom.
    core.scroll(hermes_desk_terminal::ScrollOp::Delta(-50));
    core.feed(b"more output\r\n");
    let after = screen(&mut core);
    assert!(!after.contains("more output"), "viewport jumped: {after}");
    core.scroll(hermes_desk_terminal::ScrollOp::Bottom);
    assert!(screen(&mut core).contains("more output"));

    // Key encoding of a plain typed character (what the panel sends for Key::Text("a")).
    let ki = hermes_desk_terminal::KeyInput {
        key: hermes_desk_terminal::GhosttyKey::A,
        action: hermes_desk_terminal::KeyAction::Press,
        shift: false,
        ctrl: false,
        alt: false,
        cmd: false,
        text: Some("a".to_string()),
        unshifted_codepoint: Some(u32::from('a')),
    };
    assert_eq!(core.encode_key(&ki), b"a");
    let enter = hermes_desk_terminal::KeyInput {
        key: hermes_desk_terminal::GhosttyKey::Enter,
        action: hermes_desk_terminal::KeyAction::Press,
        shift: false,
        ctrl: false,
        alt: false,
        cmd: false,
        text: None,
        unshifted_codepoint: Some(u32::from('\r')),
    };
    assert_eq!(core.encode_key(&enter), b"\r");
    let ctrl_c = hermes_desk_terminal::KeyInput {
        key: hermes_desk_terminal::GhosttyKey::C,
        action: hermes_desk_terminal::KeyAction::Press,
        shift: false,
        ctrl: true,
        alt: false,
        cmd: false,
        text: None,
        unshifted_codepoint: Some(u32::from('c')),
    };
    assert_eq!(core.encode_key(&ctrl_c), vec![0x03]);
}
