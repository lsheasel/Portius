//! Custom title bar: the window has no frame, the tab bar replaces the title bar.
//! winit keeps the window styles for snapping, shadow and rounded corners; moving,
//! maximizing and resizing are triggered here.

use crate::anim;
use crate::theme;
use eframe::egui::{
    self, Align2, Color32, CursorIcon, Id, Pos2, Rect, ResizeDirection, Sense, Ui, ViewportCommand,
    pos2, vec2,
};

/// Smallest window size. Fits a 1280 x 720 screen at 150 % with the taskbar.
pub const MIN_WINDOW: egui::Vec2 = vec2(760.0, 430.0);

/// Width of a window button (as in Windows 11).
pub const BUTTON_W: f32 = 46.0;
/// macOS draws its own buttons at the top left and handles the edges.
/// The tests check our own bar everywhere.
const NATIVE: bool = cfg!(target_os = "macos") && !cfg!(test);
/// Room for our buttons at the right
pub const CONTROLS_W: f32 = if NATIVE { 0.0 } else { 3.0 * BUTTON_W };
/// Room for the buttons of macOS at the left
pub const LEFT_INSET: f32 = if NATIVE { 68.0 } else { 0.0 };

/// Width of the border where the window can be resized.
pub const RESIZE_BAND: f32 = 5.0;

const CLOSE_RED: Color32 = Color32::from_rgb(0xC4, 0x2B, 0x1C);

pub fn is_maximized(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.viewport().maximized.unwrap_or(false))
}

/// Makes `rect` a drag area: dragging moves, double click maximizes.
/// Call before the controls so they take priority.
pub fn drag_area(ui: &mut Ui, rect: Rect, id: Id) {
    let resp = ui.interact(rect, id, Sense::click_and_drag());
    if resp.double_clicked() {
        let max = is_maximized(ui.ctx());
        ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!max));
    } else if resp.drag_started_by(egui::PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Button {
    Minimize,
    Maximize,
    Close,
}

/// Minimize, maximize/restore, close at the far right.
/// Expects a right-to-left layout.
pub fn window_controls(ui: &mut Ui, height: f32) {
    if NATIVE {
        return;
    }
    let max = is_maximized(ui.ctx());
    for b in [Button::Close, Button::Maximize, Button::Minimize] {
        let (rect, resp) = ui.allocate_exact_size(vec2(BUTTON_W, height), Sense::click());
        let h = anim::hover(ui.ctx(), resp.id, resp.hovered());
        let (hover_bg, hover_fg) = match b {
            Button::Close => (CLOSE_RED, Color32::WHITE),
            _ => (theme::text().gamma_multiply(0.09), theme::text()),
        };
        if h > 0.0 {
            ui.painter().rect_filled(
                rect,
                0.0,
                anim::lerp_color(Color32::TRANSPARENT, hover_bg, h),
            );
        }
        let glyph = match b {
            Button::Minimize => "\u{E921}",
            Button::Maximize if max => "\u{E923}",
            Button::Maximize => "\u{E922}",
            Button::Close => "\u{E8BB}",
        };
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            glyph,
            theme::icon_font(10.0),
            anim::lerp_color(theme::pill_text(), hover_fg, h),
        );
        let tip = match b {
            Button::Minimize => "Minimize",
            Button::Maximize if max => "Restore",
            Button::Maximize => "Maximize",
            Button::Close => "Close",
        };
        crate::widgets::describe(&resp, egui::Role::Button, tip);
        if resp.on_hover_text(tip).clicked() {
            let cmd = match b {
                Button::Minimize => ViewportCommand::Minimized(true),
                Button::Maximize => ViewportCommand::Maximized(!max),
                Button::Close => ViewportCommand::Close,
            };
            ui.ctx().send_viewport_cmd(cmd);
        }
    }
}

/// Which edge or corner is under `pos` (None: none).
pub fn edge_at(pos: Pos2, window: Rect, band: f32) -> Option<ResizeDirection> {
    if !window.contains(pos) {
        return None;
    }
    let left = pos.x < window.min.x + band;
    let right = pos.x > window.max.x - band;
    let top = pos.y < window.min.y + band;
    let bottom = pos.y > window.max.y - band;
    Some(match (left, right, top, bottom) {
        (true, _, true, _) => ResizeDirection::NorthWest,
        (_, true, true, _) => ResizeDirection::NorthEast,
        (true, _, _, true) => ResizeDirection::SouthWest,
        (_, true, _, true) => ResizeDirection::SouthEast,
        (true, ..) => ResizeDirection::West,
        (_, true, ..) => ResizeDirection::East,
        (_, _, true, _) => ResizeDirection::North,
        (_, _, _, true) => ResizeDirection::South,
        _ => return None,
    })
}

fn cursor_for(dir: ResizeDirection) -> CursorIcon {
    match dir {
        ResizeDirection::North | ResizeDirection::South => CursorIcon::ResizeVertical,
        ResizeDirection::East | ResizeDirection::West => CursorIcon::ResizeHorizontal,
        ResizeDirection::NorthWest | ResizeDirection::SouthEast => CursorIcon::ResizeNwSe,
        ResizeDirection::NorthEast | ResizeDirection::SouthWest => CursorIcon::ResizeNeSw,
    }
}

/// Resizing at the window edges. Call at the end of the frame.
pub fn resize_edges(ctx: &egui::Context) {
    if NATIVE {
        return;
    }
    if is_maximized(ctx) {
        return;
    }
    let window = ctx.content_rect();
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
        return;
    };
    let Some(dir) = edge_at(pos, window, RESIZE_BAND) else {
        return;
    };
    ctx.set_cursor_icon(cursor_for(dir));
    if ctx.input(|i| i.pointer.primary_pressed()) {
        ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
    }
}

/// Room the taskbar and window edges take on a monitor (points).
const MONITOR_MARGIN: f32 = 48.0;

/// First frame: a window larger than the monitor it opened on is maximized,
/// so nothing is cut off (eframe only knows the largest monitor at start).
pub fn fit_to_monitor(window: egui::Vec2, monitor: egui::Vec2) -> Option<ViewportCommand> {
    let fits = window.x <= monitor.x && window.y <= monitor.y - MONITOR_MARGIN;
    (!fits).then_some(ViewportCommand::Maximized(true))
}

/// Calls [`fit_to_monitor`] once the window knows its monitor. Returns `true` when done.
pub fn fit_window(ctx: &egui::Context) -> bool {
    let (monitor, inner) = ctx.input(|i| (i.viewport().monitor_size, i.viewport().inner_rect));
    let Some(monitor) = monitor.filter(|m| m.x > 0.0 && m.y > 0.0) else {
        return false;
    };
    let window = inner.unwrap_or_else(|| ctx.content_rect()).size();
    if let Some(cmd) = fit_to_monitor(window, monitor) {
        ctx.send_viewport_cmd(cmd);
    }
    true
}

/// Slim title bar for the lock screen (only name and window buttons).
pub fn simple_bar(ui: &mut Ui, height: f32) {
    let rect = ui.max_rect();
    drag_area(ui, rect, Id::unique("lock-titlebar"));
    ui.painter().text(
        pos2(rect.min.x + 16.0 + LEFT_INSET, rect.center().y),
        Align2::LEFT_CENTER,
        portius_core::APP_NAME,
        egui::FontId::proportional(13.0),
        theme::pill_text(),
    );
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        window_controls(ui, height);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win() -> Rect {
        Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))
    }

    #[test]
    fn edges_and_corners_are_detected() {
        let w = win();
        let b = RESIZE_BAND;
        assert_eq!(edge_at(pos2(2.0, 300.0), w, b), Some(ResizeDirection::West));
        assert_eq!(
            edge_at(pos2(798.0, 300.0), w, b),
            Some(ResizeDirection::East)
        );
        assert_eq!(
            edge_at(pos2(400.0, 1.0), w, b),
            Some(ResizeDirection::North)
        );
        assert_eq!(
            edge_at(pos2(400.0, 599.0), w, b),
            Some(ResizeDirection::South)
        );
        assert_eq!(
            edge_at(pos2(1.0, 1.0), w, b),
            Some(ResizeDirection::NorthWest)
        );
        assert_eq!(
            edge_at(pos2(799.0, 1.0), w, b),
            Some(ResizeDirection::NorthEast)
        );
        assert_eq!(
            edge_at(pos2(1.0, 599.0), w, b),
            Some(ResizeDirection::SouthWest)
        );
        assert_eq!(
            edge_at(pos2(799.0, 599.0), w, b),
            Some(ResizeDirection::SouthEast)
        );
    }

    #[test]
    fn inside_and_outside_are_not_edges() {
        let w = win();
        assert_eq!(edge_at(pos2(400.0, 300.0), w, RESIZE_BAND), None);
        assert_eq!(edge_at(pos2(10.0, 10.0), w, RESIZE_BAND), None);
        assert_eq!(edge_at(pos2(-1.0, 300.0), w, RESIZE_BAND), None);
        assert_eq!(edge_at(pos2(400.0, 601.0), w, RESIZE_BAND), None);
    }

    #[test]
    fn a_window_too_large_for_its_monitor_is_maximized() {
        let start = vec2(1280.0, 800.0);
        assert_eq!(fit_to_monitor(start, vec2(2560.0, 1440.0)), None);
        assert_eq!(fit_to_monitor(start, vec2(1920.0, 1080.0)), None);
        // 1080p laptop at 150 %: 720 points tall
        assert_eq!(
            fit_to_monitor(start, vec2(1280.0, 720.0)),
            Some(ViewportCommand::Maximized(true))
        );
        // 1366 x 768: the taskbar would cover the bottom
        assert_eq!(
            fit_to_monitor(start, vec2(1366.0, 768.0)),
            Some(ViewportCommand::Maximized(true))
        );
        assert_eq!(
            fit_to_monitor(start, vec2(1200.0, 1000.0)),
            Some(ViewportCommand::Maximized(true))
        );
    }

    #[test]
    fn the_minimum_size_fits_small_screens() {
        // 1280 x 720 at 150 %: 853 x 480 points
        let small = vec2(1280.0 / 1.5, 720.0 / 1.5);
        assert_eq!(fit_to_monitor(MIN_WINDOW, small), None);
    }

    #[test]
    fn every_direction_has_a_resize_cursor() {
        for d in [
            ResizeDirection::North,
            ResizeDirection::South,
            ResizeDirection::East,
            ResizeDirection::West,
            ResizeDirection::NorthEast,
            ResizeDirection::NorthWest,
            ResizeDirection::SouthEast,
            ResizeDirection::SouthWest,
        ] {
            assert_ne!(cursor_for(d), CursorIcon::Default);
        }
    }
}
