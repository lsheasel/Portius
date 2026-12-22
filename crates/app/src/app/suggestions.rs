//! Suggested commands at the cursor: the best one in gray (right arrow takes
//! it), all of them in a list with Ctrl+Space.

use super::sessions::{Pane, TermAction, pane_host};
use super::*;
use crate::suggest::Line;

const ROWS: usize = 8;
const ROW_H: f32 = 26.0;
const LIST_W: f32 = 460.0;

/// The open list.
pub(super) struct List {
    /// Typed text it was made for
    line: String,
    marked: usize,
}

/// Before the terminal takes its keys: the gray preview and the keys of the
/// list. Returns the entries of the open list.
pub(super) fn update(
    ui: &mut egui::Ui,
    data: &VaultData,
    pane: &mut Pane,
    input: &mut Vec<u8>,
    actions: &mut Vec<TermAction>,
) -> Vec<String> {
    pane.view.preview = None;
    if !data.settings.suggest_commands || !pane.view.has_focus {
        pane.list = None;
        return Vec::new();
    }
    let line = pane.view.command_line();
    if let Line::Text(l) = &line {
        if pane.list.is_none() && ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Space)) {
            pane.list = Some(List {
                line: l.clone(),
                marked: 0,
            });
        }
        if let Some(list) = pane.list.as_mut().filter(|x| x.line != *l) {
            list.line = l.clone();
            list.marked = 0;
        }
    }
    if line == Line::Unknown {
        pane.list = None;
    }
    let host = pane_host(pane);
    let suggest = |typed: &str, max| data.suggest_commands(typed, host.as_ref(), max);
    let Some(list) = &mut pane.list else {
        if let Line::Text(l) = &line
            && !l.trim().is_empty()
        {
            let best = suggest(l, 1)
                .into_iter()
                .find(|c| c.starts_with(l.as_str()));
            pane.view.preview = best.map(str::to_owned);
        }
        return Vec::new();
    };
    let entries: Vec<String> = suggest(&list.line, ROWS)
        .into_iter()
        .map(str::to_owned)
        .collect();
    let (close, up, down, take, forget) = ui.input_mut(|i| {
        let mut key = |k| !entries.is_empty() && i.consume_key(Modifiers::NONE, k);
        let up = key(Key::ArrowUp);
        let down = key(Key::ArrowDown);
        // No short circuit: both keys belong to the list
        let take = key(Key::Enter) | key(Key::Tab);
        let forget = key(Key::Delete);
        let close = i.consume_key(Modifiers::NONE, Key::Escape)
            | i.consume_key(Modifiers::CTRL, Key::Space);
        (close, up, down, take, forget)
    });
    let n = entries.len();
    if n > 0 {
        list.marked = (list.marked + n + usize::from(down) - usize::from(up)) % n;
    }
    let marked = entries.get(list.marked).cloned();
    if forget && let Some(c) = &marked {
        actions.push(TermAction::ForgetCommand(c.clone()));
    }
    if take && let Some(c) = &marked {
        input.extend(pane.view.complete(c));
    }
    if close || take {
        pane.list = None;
        return Vec::new();
    }
    entries
}

/// Draws the open list next to the cursor.
pub(super) fn show(
    ui: &mut egui::Ui,
    body: egui::Rect,
    pane: &mut Pane,
    entries: &[String],
    input: &mut Vec<u8>,
) {
    let Some(list) = &pane.list else { return };
    let rows = entries.len().max(1) as f32;
    let size = vec2(LIST_W.min(body.width() - 16.0), rows * ROW_H + 40.0);
    let cursor = pane.view.cursor_rect;
    let x = cursor.min.x.clamp(
        body.min.x + 8.0,
        (body.max.x - size.x - 8.0).max(body.min.x + 8.0),
    );
    let below = cursor.max.y + 6.0;
    let y = if below + size.y < body.max.y {
        below
    } else {
        (cursor.min.y - 6.0 - size.y).max(body.min.y + 4.0)
    };
    let mut taken = None;
    egui::Area::new(egui::Id::unique(("suggestions", pane.id)))
        .order(egui::Order::Foreground)
        .fixed_pos(pos2(x, y))
        .show(ui.ctx(), |ui| {
            egui::Frame::new()
                .fill(theme::popup())
                .stroke(egui::Stroke::new(1.0, theme::border()))
                .corner_radius(theme::RADIUS)
                .inner_margin(6)
                .show(ui, |ui| {
                    ui.set_width(size.x - 12.0);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (i, c) in entries.iter().enumerate() {
                        if entry(ui, c, i == list.marked).clicked() {
                            taken = Some(c.clone());
                        }
                    }
                    let help = if entries.is_empty() {
                        "No command in your history goes with this."
                    } else {
                        "Enter: insert   Del: forget   Esc: close"
                    };
                    ui.add_space(4.0);
                    widgets::line(ui, RichText::new(help).size(11.5).color(theme::muted()));
                });
        });
    if let Some(c) = taken {
        input.extend(pane.view.complete(&c));
        pane.list = None;
        pane.focus_next = true;
    }
}

fn entry(ui: &mut egui::Ui, text: &str, marked: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
    if marked || resp.hovered() {
        let fill = if marked {
            theme::selected()
        } else {
            theme::card()
        };
        ui.painter().rect_filled(rect, 6.0, fill);
    }
    let font = FontId::monospace(13.0);
    let shown = widgets::elide(ui, text, font.clone(), rect.width() - 16.0);
    ui.painter().text(
        pos2(rect.min.x + 8.0, rect.center().y),
        Align2::LEFT_CENTER,
        shown,
        font,
        theme::text(),
    );
    widgets::describe_option(&resp, text, marked);
    resp
}
