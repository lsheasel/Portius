//! Notices at the bottom right. Several show at once, messages of the same
//! kind merge ("5 connections failed"), and an "Undo" notice keeps its own
//! place until its time is up.

use super::*;

/// At most this many notices at once (besides "Undo"); more wait their turn.
const MAX_SHOWN: usize = 3;
/// Names written out in a merged notice.
const MAX_NAMES: usize = 4;

/// Kinds of notices that merge into one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Group {
    CouldNotConnect,
    Lost,
    LostRetrying,
    ForwardRetrying,
}

impl Group {
    fn one(self, name: &str) -> String {
        match self {
            Group::CouldNotConnect => format!("{name}: Could not connect."),
            Group::Lost => format!("{name}: Connection lost."),
            Group::LostRetrying => format!("{name}: Connection lost, reconnecting."),
            Group::ForwardRetrying => format!("Forward {name} stopped, retrying."),
        }
    }

    fn many(self, n: usize) -> String {
        match self {
            Group::CouldNotConnect => format!("{n} connections failed."),
            Group::Lost => format!("{n} connections lost."),
            Group::LostRetrying => format!("{n} connections lost, reconnecting."),
            Group::ForwardRetrying => format!("{n} forwards stopped, retrying."),
        }
    }
}

pub(super) struct Toast {
    id: u64,
    text: String,
    ok: bool,
    group: Option<Group>,
    /// Who a merged notice is about
    names: Vec<String>,
    /// Offers "Go to tab"
    tab: Option<u64>,
    secs: f64,
    /// When it appeared (None: still waiting for room)
    shown: Option<f64>,
    until: f64,
}

impl Toast {
    fn text(&self) -> String {
        match self.group {
            Some(g) if self.names.len() > 1 => g.many(self.names.len()),
            _ => self.text.clone(),
        }
    }

    /// The names of a merged notice, shortened.
    fn detail(&self) -> Option<String> {
        if self.names.len() < 2 {
            return None;
        }
        let mut text = self
            .names
            .iter()
            .take(MAX_NAMES)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        if self.names.len() > MAX_NAMES {
            text.push_str(&format!(" and {} more", self.names.len() - MAX_NAMES));
        }
        Some(text)
    }
}

/// The notice that offers "Undo" for the last delete or restore.
pub(super) struct UndoNote {
    text: String,
    shown: f64,
    until: f64,
}

#[derive(Default)]
pub(super) struct Toasts {
    list: Vec<Toast>,
    undo: Option<UndoNote>,
    next_id: u64,
}

impl Toasts {
    pub(super) fn push(&mut self, now: f64, text: String, ok: bool, secs: f64, tab: Option<u64>) {
        // The same message again only stays longer
        if let Some(t) = self
            .list
            .iter_mut()
            .find(|t| t.group.is_none() && t.text == text && t.ok == ok)
        {
            t.tab = tab.or(t.tab);
            if t.shown.is_some() {
                t.until = now + secs;
            }
            return;
        }
        self.next_id += 1;
        self.list.push(Toast {
            id: self.next_id,
            text,
            ok,
            group: None,
            names: Vec::new(),
            tab,
            secs,
            shown: None,
            until: 0.0,
        });
    }

    /// A notice of a kind that merges: "5 connections failed".
    pub(super) fn push_group(
        &mut self,
        now: f64,
        group: Group,
        name: String,
        secs: f64,
        tab: Option<u64>,
    ) {
        if let Some(t) = self.list.iter_mut().find(|t| t.group == Some(group)) {
            t.names.push(name);
            t.tab = t.tab.or(tab);
            if t.shown.is_some() {
                t.until = now + secs;
            }
            return;
        }
        self.next_id += 1;
        self.list.push(Toast {
            id: self.next_id,
            text: group.one(&name),
            ok: false,
            group: Some(group),
            names: vec![name],
            tab,
            secs,
            shown: None,
            until: 0.0,
        });
    }

    pub(super) fn undo(&mut self, now: f64, text: String) {
        self.undo = Some(UndoNote {
            text,
            shown: now,
            until: now + UNDO_SECS,
        });
    }

    /// Drops what has expired and lets waiting notices in.
    fn tick(&mut self, now: f64) {
        self.list.retain(|t| t.shown.is_none_or(|_| now <= t.until));
        for t in self.list.iter_mut().take(MAX_SHOWN) {
            if t.shown.is_none() {
                t.shown = Some(now);
                t.until = now + t.secs;
            }
        }
        if self.undo.as_ref().is_some_and(|u| now > u.until) {
            self.undo = None;
        }
    }

    #[cfg(test)]
    pub(super) fn texts(&self) -> Vec<String> {
        self.list.iter().map(Toast::text).collect()
    }
}

/// What was clicked in a notice.
enum Clicked {
    Undo,
    GoTo(u64),
}

/// One notice on the screen.
struct Card<'a> {
    text: &'a str,
    detail: Option<&'a str>,
    /// All names, on hover
    hover: Option<String>,
    ok: bool,
    button: Option<&'a str>,
    shown: f64,
    until: f64,
}

/// Draws a notice `bottom` points above the lower edge. Settles in on the
/// spring, leaves at the end shorter and with a soft start. Returns whether
/// its button was clicked and how tall it is.
fn show_card(ctx: &egui::Context, id: egui::Id, bottom: f32, now: f64, c: Card) -> (bool, f32) {
    let out = anim::dur::OUT2;
    let t_in = anim::enter(ctx, c.shown, anim::dur::D2);
    let t_out = if now >= c.until - out {
        anim::leave(ctx, c.until - out, anim::dur::OUT2)
    } else {
        1.0
    };
    let (icon, color) = if c.ok {
        (Icon::Check, theme::success())
    } else {
        (Icon::Warning, theme::danger())
    };
    let mut clicked = false;
    let area = egui::Area::new(id)
        .order(egui::Order::Tooltip)
        .anchor(
            Align2::RIGHT_BOTTOM,
            vec2(-20.0, -20.0 - bottom + (1.0 - t_in) * anim::rise::SETTLE),
        )
        .fade_in(false)
        .show(ctx, |ui| {
            ui.multiply_opacity(t_in.min(t_out));
            egui::Frame::new()
                .fill(theme::popup())
                .stroke(egui::Stroke::new(1.0, theme::border()))
                .corner_radius(10)
                .inner_margin(egui::Margin::symmetric(14, 12))
                .shadow(egui::epaint::Shadow {
                    offset: [0, 8],
                    blur: 24,
                    spread: 0,
                    color: theme::shadow(120),
                })
                .show(ui, |ui| {
                    ui.set_max_width(420.0);
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                        ui.painter().circle_filled(r.center(), 11.0, color);
                        icons::paint(
                            ui.painter(),
                            icons::square(r.center(), 13.0),
                            icon,
                            theme::ink_on(color),
                            color,
                        );
                        ui.add_space(4.0);
                        ui.vertical(|ui| {
                            ui.add(egui::Label::new(c.text).wrap());
                            if let Some(d) = c.detail {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(d).size(12.5).color(theme::muted()),
                                    )
                                    .wrap(),
                                );
                            }
                        });
                        if let Some(b) = c.button {
                            ui.add_space(10.0);
                            clicked = widgets::secondary_button(ui, b).clicked();
                        }
                    });
                });
        });
    let height = area.response.rect.height();
    if let Some(h) = c.hover {
        area.response.on_hover_text(h);
    }
    (clicked, height)
}

impl Workspace {
    pub(super) fn toast(&mut self, ctx: &egui::Context, text: impl Into<String>, ok: bool) {
        let now = ctx.input(|i| i.time);
        self.toasts.push(now, text.into(), ok, TOAST_SECS, None);
    }

    /// Stays longer (e.g. what the auto lock closed).
    pub(super) fn notice(&mut self, ctx: &egui::Context, text: impl Into<String>) {
        let now = ctx.input(|i| i.time);
        self.toasts.push(now, text.into(), false, NOTICE_SECS, None);
    }

    /// A notice that merges with others of its kind.
    pub(super) fn toast_group(
        &mut self,
        ctx: &egui::Context,
        group: Group,
        name: String,
        tab: Option<u64>,
    ) {
        let now = ctx.input(|i| i.time);
        self.toasts.push_group(now, group, name, TOAST_SECS, tab);
    }

    /// Toast with "Undo": takes back the change since `before`.
    pub(super) fn toast_undo(
        &mut self,
        ctx: &egui::Context,
        text: impl Into<String>,
        before: VaultData,
    ) {
        let now = ctx.input(|i| i.time);
        self.toasts.undo(now, text.into());
        self.undo = Some(Box::new((before, self.data.clone())));
    }

    pub(super) fn toast_overlay(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        self.toasts.tick(now);
        if self.toasts.undo.is_none() {
            self.undo = None;
        }
        let open_tabs: Vec<u64> = self.tabs.iter().map(|t| t.id).collect();
        let mut clicked = None;
        let mut next_change = f64::INFINITY;
        let toasts = &self.toasts;
        // From the bottom up: "Undo" first, then the newest
        let mut bottom = 0.0;
        if let Some(u) = &toasts.undo {
            next_change = next_change.min(u.until);
            let card = Card {
                text: &u.text,
                detail: None,
                hover: None,
                ok: true,
                button: Some("Undo"),
                shown: u.shown,
                until: u.until,
            };
            let (hit, h) = show_card(ctx, egui::Id::unique("toast-undo"), bottom, now, card);
            bottom += h + 8.0;
            if hit {
                clicked = Some(Clicked::Undo);
            }
        }
        for toast in toasts.list.iter().rev() {
            let Some(shown) = toast.shown else { continue };
            next_change = next_change.min(toast.until);
            let go = toast.tab.filter(|id| open_tabs.contains(id));
            let text = toast.text();
            let detail = toast.detail();
            let card = Card {
                text: &text,
                detail: detail.as_deref(),
                hover: (toast.names.len() > 1).then(|| toast.names.join("\n")),
                ok: toast.ok,
                button: go.map(|_| "Go to tab"),
                shown,
                until: toast.until,
            };
            let id = egui::Id::unique("toast").with(toast.id);
            let (hit, h) = show_card(ctx, id, bottom, now, card);
            bottom += h + 8.0;
            if hit && let Some(id) = go {
                clicked = Some(Clicked::GoTo(id));
            }
        }
        let wait = (next_change - anim::dur::OUT2 - now).max(0.0);
        if wait.is_finite() {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait.min(60.0)));
        }
        match clicked {
            Some(Clicked::GoTo(id)) => {
                self.active = Active::Tab(id);
                self.toasts.list.retain(|t| t.tab != Some(id));
            }
            Some(Clicked::Undo) => {
                self.toasts.undo = None;
                if let Some(change) = self.undo.take() {
                    let (before, after) = *change;
                    saving::undo(&mut self.data, &before, &after);
                    self.needs_save = true;
                    self.toast(ctx, "Restored.", true);
                }
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn several_notices_show_and_the_rest_wait() {
        let mut t = Toasts::default();
        for i in 0..5 {
            t.push(0.0, format!("message {i}"), false, 4.0, None);
        }
        t.tick(0.0);
        let shown = t.list.iter().filter(|x| x.shown.is_some()).count();
        assert_eq!(shown, MAX_SHOWN);
        t.tick(4.5);
        assert_eq!(
            t.texts(),
            ["message 3", "message 4"],
            "the waiting ones come"
        );
        assert!(t.list.iter().all(|x| x.shown == Some(4.5)));
    }

    #[test]
    fn the_same_kind_merges_with_the_names() {
        let mut t = Toasts::default();
        t.push(0.0, "Address copied.".into(), true, 4.0, None);
        t.push(0.0, "Address copied.".into(), true, 4.0, None);
        for name in ["a", "b", "c", "d", "e"] {
            t.push_group(0.0, Group::CouldNotConnect, name.into(), 4.0, None);
        }
        t.tick(0.0);
        assert_eq!(t.texts(), ["Address copied.", "5 connections failed."]);
        assert_eq!(t.list[1].detail().as_deref(), Some("a, b, c, d and 1 more"));
        t.push_group(0.0, Group::Lost, "web".into(), 4.0, None);
        t.tick(0.0);
        assert_eq!(t.list[2].text(), "web: Connection lost.");
    }

    #[test]
    fn undo_is_kept_apart_until_its_time_is_up() {
        let mut t = Toasts::default();
        t.undo(0.0, "Deleted.".into());
        t.push(0.0, "Something else.".into(), false, 4.0, None);
        t.tick(1.0);
        assert!(t.undo.is_some());
        t.tick(UNDO_SECS + 0.5);
        assert!(t.undo.is_none());
    }
}
