//! Server overview next to the terminal: CPU, memory, disks, network. Asks
//! over the open SSH connection, and only while the panel is visible.

use super::sessions::{Pane, TabState};
use super::*;
use portius_core::stats::{Sample, Usage};
use std::collections::VecDeque;

const PANEL_W: f32 = 270.0;
const EVERY: f64 = 3.0;
/// After an answer that broke off, e.g. because a drive on the server hangs.
const EVERY_SLOW: f64 = 60.0;
/// CPU values in the curve (3 minutes)
const CURVE: usize = 60;
const MAX_DISKS: usize = 8;

/// What is known about the server of a pane.
#[derive(Default)]
pub(super) struct ServerState {
    last: Option<Sample>,
    cpu: VecDeque<f32>,
    /// Bytes per second: (received, sent)
    net: Option<(f64, f64)>,
    waiting: bool,
    next: f64,
    /// The server gives no answer we can read
    silent: bool,
}

impl ServerState {
    fn poll(&mut self, ctx: &egui::Context, now: f64, handle: &SessionHandle) {
        if self.waiting || self.silent {
            return;
        }
        if now >= self.next {
            handle.send(SessionCommand::Stats);
            self.waiting = true;
        } else {
            let wait = std::time::Duration::from_secs_f64(self.next - now);
            ctx.request_repaint_after(wait);
        }
    }

    pub(super) fn receive(&mut self, answer: Option<String>, now: f64) {
        self.waiting = false;
        let whole = answer.as_ref().is_some_and(|t| t.contains("@end"));
        self.next = now + if whole { EVERY } else { EVERY_SLOW };
        let Some(sample) = answer.as_deref().and_then(Sample::parse) else {
            self.silent = self.last.is_none();
            return;
        };
        if let Some(before) = &self.last {
            if let Some(cpu) = sample.cpu_since(before) {
                self.cpu.push_back(cpu);
                while self.cpu.len() > CURVE {
                    self.cpu.pop_front();
                }
            }
            self.net = sample.net_since(before);
        } else {
            // The use comes from two answers: do not wait long for the first value
            self.next = now + 1.0;
        }
        self.last = Some(sample);
    }
}

pub(super) fn panel(ui: &mut egui::Ui, tab_id: u64, pane: &mut Pane, now: f64) {
    let connected = matches!(pane.state, TabState::Connected);
    let ssh = pane.has_server_state();
    if connected && ssh {
        pane.server.poll(ui.ctx(), now, &pane.handle);
    }
    egui::Panel::right(egui::Id::unique(("term-server", tab_id)))
        .exact_size(PANEL_W)
        .resizable(false)
        .show_separator_line(false)
        .frame(
            super::surface()
                .inner_margin(egui::Margin::same(14))
                .outer_margin(egui::Margin {
                    left: theme::GAP,
                    ..Default::default()
                }),
        )
        .show(ui, |ui| {
            ui.label(RichText::new("Server").font(bold_font(15.0)));
            widgets::line(ui, RichText::new(&pane.label).color(theme::muted()));
            ui.add_space(10.0);
            let state = &pane.server;
            let note = match &state.last {
                _ if !ssh => "Only for SSH connections.",
                Some(_) => "",
                None if !connected => "Shown once the connection is up.",
                None if state.silent => {
                    "This server does not tell how busy it is. It works with Linux, and in part with macOS and BSD."
                }
                None => "Asking the server …",
            };
            if !note.is_empty() {
                ui.label(RichText::new(note).color(theme::muted()));
                return;
            }
            let Some(s) = &state.last else { return };
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if !connected {
                        ui.label(
                            RichText::new("Not connected, these are the last values.")
                                .color(theme::warning()),
                        );
                        ui.add_space(8.0);
                    }
                    figures(ui, s, state);
                });
        });
}

fn figures(ui: &mut egui::Ui, s: &Sample, state: &ServerState) {
    if s.cpu.is_some() {
        let now = state.cpu.back().copied();
        let text = now.map_or("…".to_owned(), percent);
        meter(ui, "CPU", &text, now.unwrap_or(0.0));
        curve(ui, &state.cpu);
        if s.cores > 0 {
            let plural = if s.cores == 1 { "" } else { "s" };
            note(ui, &format!("{} core{plural}", s.cores));
        }
        ui.add_space(12.0);
    }
    for (name, usage) in [("Memory", &s.memory), ("Swap", &s.swap)] {
        if let Some(u) = usage {
            of_total(ui, name, u);
        }
    }
    for d in s.disks.iter().take(MAX_DISKS) {
        let name = if d.mount == "/" { "Disk /" } else { &d.mount };
        of_total(ui, name, &d.usage);
    }
    if s.disks.len() > MAX_DISKS {
        note(ui, &format!("and {} more disks", s.disks.len() - MAX_DISKS));
        ui.add_space(12.0);
    }
    let rate = |v: f64| format!("{}/s", super::sftp::human_size(v as u64));
    if let Some((rx, tx)) = state.net {
        row(ui, "Received", &rate(rx));
        row(ui, "Sent", &rate(tx));
    }
    if let Some([a, b, c]) = s.load {
        row(ui, "Load", &format!("{a:.2}  {b:.2}  {c:.2}")).on_hover_text(
            "Programs that run or wait, on average over 1, 5 and 15 minutes. Busy from about the number of cores.",
        );
    }
    if let Some(secs) = s.uptime {
        row(ui, "Running for", &duration(secs as u64));
    }
}

fn percent(share: f32) -> String {
    format!("{:.0} %", share * 100.0)
}

fn duration(secs: u64) -> String {
    let (d, h, m) = (secs / 86_400, secs / 3600 % 24, secs / 60 % 60);
    match (d, h) {
        (0, 0) => format!("{m} min"),
        (0, _) => format!("{h} h {m} min"),
        (1, _) => format!("1 day {h} h"),
        _ => format!("{d} days {h} h"),
    }
}

fn note(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(12.0).color(theme::muted()));
}

/// Name on the left (shortened if needed), value on the right.
fn row(ui: &mut egui::Ui, name: &str, value: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
    let font = FontId::proportional(13.0);
    let value_w = widgets::text_width(ui, value, &font);
    let shown = widgets::elide(ui, name, font.clone(), rect.width() - value_w - 12.0);
    let p = ui.painter();
    p.text(
        rect.left_center(),
        Align2::LEFT_CENTER,
        &shown,
        font.clone(),
        theme::muted(),
    );
    p.text(
        rect.right_center(),
        Align2::RIGHT_CENTER,
        value,
        font,
        theme::text(),
    );
    widgets::describe(&resp, egui::Role::Label, &format!("{name}: {value}"));
    if shown == name {
        resp
    } else {
        resp.on_hover_text(name)
    }
}

fn meter(ui: &mut egui::Ui, name: &str, value: &str, share: f32) {
    row(ui, name, value);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
    // The value is written next to it, so the color only underlines it
    let color = match share {
        s if s >= 0.9 => theme::danger(),
        s if s >= 0.75 => theme::warning(),
        _ => theme::accent(),
    };
    ui.painter().rect_filled(rect, 3.0, theme::card());
    let mut fill = rect;
    fill.set_width(rect.width() * share.clamp(0.0, 1.0));
    ui.painter().rect_filled(fill, 3.0, color);
}

fn of_total(ui: &mut egui::Ui, name: &str, u: &Usage) {
    meter(ui, name, &percent(u.share()), u.share());
    let size = super::sftp::human_size;
    note(ui, &format!("{} of {}", size(u.used), size(u.total)));
    ui.add_space(12.0);
}

/// CPU over the last minutes, from 0 to 100 %.
fn curve(ui: &mut egui::Ui, values: &VecDeque<f32>) {
    ui.add_space(4.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::hover());
    let base = egui::Stroke::new(1.0, theme::border());
    ui.painter().hline(rect.x_range(), rect.max.y, base);
    let step = rect.width() / (CURVE - 1) as f32;
    // The newest value is at the right edge
    let x = |i: usize| rect.max.x - (values.len() - 1 - i) as f32 * step;
    let points: Vec<egui::Pos2> = values
        .iter()
        .enumerate()
        .map(|(i, v)| pos2(x(i), rect.max.y - 1.0 - v * (rect.height() - 3.0)))
        .collect();
    if points.len() > 1 {
        let line = egui::Stroke::new(2.0, theme::accent());
        ui.painter().add(egui::Shape::line(points.clone(), line));
    }
    if let Some(p) = resp.hover_pos() {
        let nearest = (0..points.len()).min_by(|a, b| {
            (points[*a].x - p.x)
                .abs()
                .total_cmp(&(points[*b].x - p.x).abs())
        });
        if let Some(i) = nearest {
            ui.painter().circle_filled(points[i], 4.0, theme::accent());
            let ago = (values.len() - 1 - i) as f64 * EVERY;
            resp.on_hover_text(format!("{}, {ago:.0} s ago", percent(values[i])));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_become_values_and_pauses() {
        let mut s = ServerState::default();
        s.receive(Some("@cpu\ncpu  0 0 0 100\n@end\n".into()), 10.0);
        assert!(s.cpu.is_empty() && !s.silent);
        assert_eq!(s.next, 11.0);
        s.receive(Some("@cpu\ncpu  50 0 0 150\n@end\n".into()), 11.0);
        assert_eq!(s.cpu, [0.5]);
        assert_eq!(s.next, 14.0);
        // Broken off: ask less often, keep what was there
        s.receive(None, 20.0);
        assert!(s.last.is_some() && !s.silent);
        assert_eq!(s.next, 80.0);

        let mut windows = ServerState::default();
        windows.receive(Some("'sh' is not recognized".into()), 1.0);
        assert!(windows.silent);
    }

    #[test]
    fn times_read_well() {
        assert_eq!(duration(59), "0 min");
        assert_eq!(duration(3_700), "1 h 1 min");
        assert_eq!(duration(90_000), "1 day 1 h");
        assert_eq!(duration(400_000), "4 days 15 h");
    }
}
