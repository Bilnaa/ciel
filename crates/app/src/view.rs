//! The window.

use crate::chat::chat_page;
use crate::dialogs::{
    delete_sessions_modal, linked_folders_modal, new_workspace_modal, rename_workspace_modal,
    workspace_picker_modal,
};
use crate::menus::{context_menu, dropdown};
use crate::model::{ContextMenuTarget, MediaState, Tab};
use crate::narrow::narrow_body;
use crate::onboarding::onboarding_screen;
use crate::settings::settings_page;
use crate::side_panel::side_panel;
use crate::sidebar::sidebar;
use crate::state::State;
use crate::style::{
    Look, CHAT_DEFAULT_W, CHAT_FIT_W, CHAT_MIN_W, NARROW_BREAKPOINT, SIDEBAR_W, SIDE_FIT_W,
    SIDE_MIN_W,
};
use crate::titlebar::titlebar;
use rune::{col, el, row, Cursor, Cx, El, PointerPress, Tx};
use rune_theme_opencode::icons as ic;

/// OpenCode width rules (features/panels/src/width.rs): the conversation is the reference
/// width (600 default, 450 before a drag, 400 after), the side pane takes what remains
/// (480 reserved before a drag, 320 floor), and the split stays proportional when the window
/// is too narrow for both minimums.
pub(crate) fn chat_split(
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

pub(crate) fn view(s: &State, cx: &mut Cx<State>) -> El {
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

    let look = &Look {
        dark,
        bg,
        bg_deep,
        surface_raised,
        border,
        fg,
        muted,
        faint,
        hover_bg,
        pressed_bg,
        k,
    };
    let titlebar = titlebar(s, look, insets);
    let sidebar = sidebar(s, look);

    // Rounded inset card over bg_deep, as OpenCode Desktop's panel frame.
    let main_content = match s.tab {
        Tab::Chat => chat_page(s, look),
        Tab::Settings => settings_page(s, look),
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

    let [win_w, _] = rune::memo::layout_size("zoom").unwrap_or([1200.0, 800.0]);
    let narrow = win_w < NARROW_BREAKPOINT;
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
        (body, panel_frame, narrow_side) = side_panel(s, look, panel, win_w, body, panel_frame);
    }

    if narrow {
        body = narrow_body(s, look, win_w, body, panel_frame, narrow_side);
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
    if !s.delete_pending.is_empty() {
        layered = layered.child(delete_sessions_modal(s, dark, look));
    }
    if let Some((mx, my, target)) = s.context_menu.clone() {
        layered = context_menu(s, look, mx, my, target, layered);
    }
    if let Some(anchor) = s.dropdown_anchor {
        layered = dropdown(s, look, anchor, layered);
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
