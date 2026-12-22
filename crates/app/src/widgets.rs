//! Reusable building blocks in the Termius style. Every control reports its role and
//! label to AccessKit: this helps screen readers, and lets the UI tests find buttons
//! by name.

use crate::anim;
use crate::icons::{self, Icon};
use crate::theme;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Rect, Response, Role, Sense, Stroke, StrokeKind,
    Ui, WidgetInfo, pos2, vec2,
};

pub fn text_width(ui: &Ui, text: &str, font: &FontId) -> f32 {
    ui.fonts_mut(|f| {
        f.layout_no_wrap(text.to_owned(), font.clone(), theme::text())
            .size()
            .x
    })
}

fn bold(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Name(theme::BOLD.into()))
}

/// Reports a custom-drawn button to AccessKit.
pub fn describe(resp: &Response, role: Role, label: &str) {
    let label = label.to_owned();
    let enabled = resp.enabled();
    resp.widget_info(move || WidgetInfo::labeled(role, enabled, &label));
}

/// Reports a toggle (on or off) to AccessKit.
pub fn describe_toggle(resp: &Response, label: &str, on: bool) {
    let label = label.to_owned();
    let enabled = resp.enabled();
    resp.widget_info(move || WidgetInfo::selected(Role::Button, enabled, on, &label));
}

/// Reports an item of a list box (for example the command palette) to AccessKit.
pub fn describe_option(resp: &Response, label: &str, selected: bool) {
    let label = label.to_owned();
    let enabled = resp.enabled();
    resp.widget_info(move || WidgetInfo::selected(Role::ListBoxOption, enabled, selected, &label));
}

/// Blue ring when the element has keyboard focus.
pub fn focus_ring(ui: &Ui, resp: &Response, radius: impl Into<CornerRadius>) {
    if resp.has_focus() {
        ui.painter().rect_stroke(
            resp.rect.expand(2.0),
            radius,
            Stroke::new(2.0, theme::accent()),
            StrokeKind::Outside,
        );
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Primary,
    Secondary,
    Danger,
}

pub const BUTTON_H: f32 = 36.0;

/// Button in three variants. Without `width` the width follows the text.
pub fn button(ui: &mut Ui, kind: Kind, text: &str, width: Option<f32>, enabled: bool) -> Response {
    let font = bold(14.0);
    let w = width.unwrap_or_else(|| text_width(ui, text, &font) + 36.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, BUTTON_H), sense);

    let (base, hover, fg) = match kind {
        Kind::Primary => (theme::accent(), theme::accent_hover(), theme::on_accent()),
        Kind::Secondary => (theme::selected(), theme::selected_hover(), theme::text()),
        Kind::Danger => (
            theme::danger_bg(),
            theme::danger_hover(),
            theme::ink_on(theme::danger_bg()),
        ),
    };
    let h = anim::hover(ui.ctx(), resp.id, resp.hovered() && enabled);
    let mut bg = anim::lerp_color(base, hover, h);
    let mut fg = fg;
    if resp.is_pointer_button_down_on() {
        bg = bg.gamma_multiply(0.85);
    }
    if !enabled {
        bg = base.gamma_multiply(0.45);
        fg = fg.gamma_multiply(0.5);
    }

    ui.painter().rect_filled(rect, theme::RADIUS, bg);
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, text, font, fg);
    focus_ring(ui, &resp, theme::RADIUS);
    describe(&resp, Role::Button, text);
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

pub fn primary_button(ui: &mut Ui, text: &str) -> Response {
    button(ui, Kind::Primary, text, None, true)
}

pub fn secondary_button(ui: &mut Ui, text: &str) -> Response {
    button(ui, Kind::Secondary, text, None, true)
}

pub const TOOLBAR_BTN_H: f32 = 28.0;

/// Toolbar button as in Termius: icon and text in capitals.
/// With `split` an arrow for a menu is attached on the right (second response).
pub fn toolbar_button(
    ui: &mut Ui,
    icon: Icon,
    text: &str,
    split: bool,
) -> (Response, Option<Response>) {
    let font = bold(12.5);
    let main_w = 12.0 + 14.0 + 8.0 + text_width(ui, text, &font) + 14.0;
    let arrow_w = if split { 30.0 } else { 0.0 };
    let (rect, _) = ui.allocate_exact_size(vec2(main_w + arrow_w, TOOLBAR_BTN_H), Sense::hover());
    let main_rect = Rect::from_min_size(rect.min, vec2(main_w, TOOLBAR_BTN_H));
    let main = ui.interact(main_rect, egui::Id::unique(("tb", text)), Sense::click());
    let arrow = split.then(|| {
        let r = Rect::from_min_max(pos2(main_rect.max.x, rect.min.y), rect.max);
        ui.interact(r, egui::Id::unique(("tb-arrow", text)), Sense::click())
    });

    let hover_main = anim::hover(ui.ctx(), main.id, main.hovered());
    let hover_arrow = match &arrow {
        Some(a) => anim::hover(ui.ctx(), a.id, a.hovered()),
        None => 0.0,
    };

    let p = ui.painter();
    p.rect_filled(rect, 6.0, theme::selected());
    if hover_main > 0.0 {
        let c = anim::lerp_color(theme::selected(), theme::selected_hover(), hover_main);
        p.rect_filled(main_rect, 6.0, c);
    }
    icons::paint(
        p,
        icons::square(pos2(rect.min.x + 19.0, rect.center().y), 14.0),
        icon,
        theme::text(),
        theme::selected(),
    );
    p.text(
        pos2(rect.min.x + 34.0, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        font,
        theme::text(),
    );

    if let Some(a) = &arrow {
        if hover_arrow > 0.0 {
            let c = anim::lerp_color(theme::selected(), theme::selected_hover(), hover_arrow);
            p.rect_filled(a.rect, 6.0, c);
        }
        let x = a.rect.min.x;
        p.line_segment(
            [pos2(x, rect.min.y + 1.0), pos2(x, rect.max.y - 1.0)],
            Stroke::new(1.5, theme::panel()),
        );
        // The arrow slides down a little on hover
        icons::paint(
            p,
            icons::square(a.rect.center() + vec2(0.0, hover_arrow * 1.5), 14.0),
            Icon::ChevronDown,
            theme::text(),
            theme::selected(),
        );
        focus_ring(ui, a, 6);
        describe(a, Role::Button, &format!("{text}: more actions"));
    }

    focus_ring(ui, &main, 6);
    describe(&main, Role::Button, text);
    let main = main.on_hover_cursor(egui::CursorIcon::PointingHand);
    let arrow = arrow.map(|a| a.on_hover_cursor(egui::CursorIcon::PointingHand));
    (main, arrow)
}

/// Icon button without background (right side of the toolbar, close).
pub fn icon_button(ui: &mut Ui, icon: Icon, size: f32, tooltip: &str) -> Response {
    icon_button_impl(ui, icon, size, tooltip, None)
}

/// Like [`icon_button`], but with a visible "on" state.
pub fn icon_toggle(ui: &mut Ui, icon: Icon, size: f32, tooltip: &str, on: bool) -> Response {
    icon_button_impl(ui, icon, size, tooltip, Some(on))
}

fn icon_button_impl(
    ui: &mut Ui,
    icon: Icon,
    size: f32,
    tooltip: &str,
    on: Option<bool>,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(size + 14.0, size + 14.0), Sense::click());
    let h = anim::hover(ui.ctx(), resp.id, resp.hovered());
    let s = anim::select(ui.ctx(), resp.id, on.unwrap_or(false));

    let idle = anim::lerp_color(Color32::TRANSPARENT, theme::card_hover(), h);
    let bg = anim::lerp_color(idle, theme::selected(), s);
    ui.painter().rect_filled(rect, 6.0, bg);

    let color = anim::lerp_color(theme::text().gamma_multiply(0.75), theme::text(), h.max(s));
    icons::paint(
        ui.painter(),
        icons::square(rect.center(), size),
        icon,
        color,
        theme::panel(),
    );

    focus_ring(ui, &resp, 6);
    match on {
        Some(on) => describe_toggle(&resp, tooltip, on),
        None => describe(&resp, Role::Button, tooltip),
    }
    resp.on_hover_text(tooltip)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub const NAV_ITEM_H: f32 = 44.0;

/// Item of the left navigation. The caller draws the marker of the selected
/// item, because it glides between items.
pub fn nav_item(ui: &mut Ui, icon: Icon, text: &str, selected: bool) -> Response {
    let (rect, resp) =
        ui.allocate_exact_size(vec2(ui.available_width(), NAV_ITEM_H), Sense::click());
    let h = anim::hover(ui.ctx(), resp.id, resp.hovered() && !selected);

    let p = ui.painter();
    if h > 0.0 {
        let c = anim::lerp_color(Color32::TRANSPARENT, theme::card_hover(), h);
        p.rect_filled(rect, theme::RADIUS, c);
    }
    let bg = if selected {
        theme::selected()
    } else {
        anim::lerp_color(theme::panel(), theme::card_hover(), h)
    };
    let fg = if selected {
        theme::text()
    } else {
        anim::lerp_color(theme::nav_text(), theme::text(), h)
    };

    // Icon and text nudge a little to the right on hover
    let nudge = 2.0 * h;
    icons::paint(
        p,
        icons::square(pos2(rect.min.x + 22.0 + nudge, rect.center().y), 18.0),
        icon,
        fg,
        bg,
    );
    p.text(
        pos2(rect.min.x + 46.0 + nudge, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        FontId::proportional(15.0),
        fg,
    );

    focus_ring(ui, &resp, theme::RADIUS);
    describe_toggle(&resp, text, selected);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Widest a menu gets; longer items end in "…".
pub const MENU_MAX_W: f32 = 380.0;

/// Item in context and dropdown menus. Red with `danger`.
pub fn menu_item(ui: &mut Ui, icon: Option<Icon>, text: &str, danger: bool) -> Response {
    let font = FontId::proportional(14.0);
    let text_x = if icon.is_some() { 36.0 } else { 10.0 };
    // The menu gets as wide as its longest item (up to a limit) in its sizing pass
    let w = if ui.is_sizing_pass() {
        text_x + text_width(ui, text, &font) + 14.0
    } else {
        ui.available_width()
    };
    let w = w.clamp(190.0, MENU_MAX_W);
    let label = text;
    let text = elide(ui, text, font.clone(), w - text_x - 10.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 34.0), Sense::click());
    let h = anim::hover(ui.ctx(), resp.id, resp.hovered());

    let hover_bg = if danger {
        theme::danger_bg()
    } else {
        theme::selected()
    };
    let bg = anim::lerp_color(Color32::TRANSPARENT, hover_bg, h);
    ui.painter().rect_filled(rect, 6.0, bg);

    let fg = if danger {
        anim::lerp_color(theme::danger(), theme::ink_on(hover_bg), h)
    } else {
        theme::text()
    };
    let mut x = rect.min.x + 10.0;
    if let Some(ic) = icon {
        let behind = anim::lerp_color(theme::popup(), hover_bg, h);
        icons::paint(
            ui.painter(),
            icons::square(pos2(x + 8.0, rect.center().y), 15.0),
            ic,
            fg,
            behind,
        );
        x += 26.0;
    }
    ui.painter().text(
        pos2(x, rect.center().y),
        Align2::LEFT_CENTER,
        &text,
        font,
        fg,
    );

    focus_ring(ui, &resp, 6);
    describe(&resp, Role::MenuItem, label);
    let resp = if text != label {
        resp.on_hover_text(label)
    } else {
        resp
    };
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Width of a [`chip`] with this text.
pub fn chip_width(ui: &Ui, text: &str) -> f32 {
    text_width(ui, text, &FontId::proportional(CHIP_FONT)) + 24.0
}

/// How many chips of `widths` fit into `rows` rows of `avail` width, leaving
/// room for a last chip of `more_w` ("+3 more") when not all of them fit.
pub fn chips_that_fit(widths: &[f32], avail: f32, gap: f32, rows: usize, more_w: f32) -> usize {
    let place = |widths: &mut dyn Iterator<Item = f32>| {
        let (mut row, mut x, mut n) = (1, 0.0, 0);
        for w in widths {
            let w = w.min(avail);
            if x > 0.0 && x + w > avail {
                row += 1;
                x = 0.0;
            }
            if row > rows {
                break;
            }
            x += w + gap;
            n += 1;
        }
        n
    };
    let fit = place(&mut widths.iter().copied());
    if fit == widths.len() {
        return fit;
    }
    // Most that leave room for "+N more" in the last row
    (0..=fit)
        .rev()
        .find(|&n| place(&mut widths[..n].iter().copied().chain([more_w])) == n + 1)
        .unwrap_or(0)
}

/// Content of a long menu: it scrolls instead of running out of the window.
pub fn scroll_menu(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let room = (ui.ctx().content_rect().max.y - ui.max_rect().min.y - 16.0).max(120.0);
    ui.set_max_height(room);
    egui::ScrollArea::vertical().max_height(room).show(ui, add);
}

const CHIP_FONT: f32 = 12.5;
pub fn chip(ui: &mut Ui, label: &str, on: bool) -> Response {
    let max_w = ui.max_rect().width();
    chip_at_most(ui, label, on, max_w)
}

/// A [`chip`] at most `max_w` wide: a longer label ends in "…".
pub fn chip_at_most(ui: &mut Ui, label: &str, on: bool, max_w: f32) -> Response {
    let font = FontId::proportional(CHIP_FONT);
    let w = chip_width(ui, label).min(max_w.max(40.0));
    let text = elide(ui, label, font.clone(), w - 24.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 28.0), Sense::click());
    let h = anim::hover(ui.ctx(), resp.id, resp.hovered());
    let sel = anim::select(ui.ctx(), resp.id, on);
    let idle = anim::lerp_color(theme::pill(), theme::pill_hover(), h);
    let bg = anim::lerp_color(idle, theme::accent(), sel);
    let idle_fg = anim::lerp_color(theme::pill_text(), theme::text(), h * 0.5);
    let fg = anim::lerp_color(idle_fg, theme::on_accent(), sel);
    ui.painter().rect_filled(rect, 14.0, bg);
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, &text, font, fg);
    focus_ring(ui, &resp, 14);
    describe_toggle(&resp, label, on);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Small pill with a number or a short word ("4", "Planned").
pub fn badge(ui: &mut Ui, text: &str, fill: Color32, fg: Color32) {
    let font = bold(11.5);
    let w = (text_width(ui, text, &font) + 14.0).max(22.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 20.0), Sense::hover());
    ui.painter().rect_filled(rect, 10.0, fill);
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, text, font, fg);
    describe(&resp, Role::Label, text);
}

/// Card for a host or group: colored icon, title, subtitle.
pub struct Card<'a> {
    pub icon: Icon,
    pub icon_bg: Color32,
    pub title: &'a str,
    pub subtitle: &'a str,
    pub selected: bool,
    pub width: f32,
    /// Fade-in from 0 to 1 (staggered when a view opens)
    pub appear: f32,
    /// Colored dot on the icon (for example green: session open)
    pub status: Option<Color32>,
    /// Button that appears on the right on hover (for example "Connect")
    pub action: Option<&'a str>,
}

/// What can be dragged onto a card (a host, for example into a group).
#[derive(Clone, Debug)]
pub struct DragHost(pub Vec<portius_core::model::Id>);

pub const CARD_MIN_W: f32 = 250.0;
pub const CARD_H: f32 = 64.0;
pub const CARD_GAP: f32 = 14.0;

impl Card<'_> {
    pub fn show(self, ui: &mut Ui) -> Response {
        self.show_action(ui).0
    }

    /// Like [`Card::show`], plus: was the hover button clicked?
    pub fn show_action(self, ui: &mut Ui) -> (Response, bool) {
        let (slot, resp) =
            ui.allocate_exact_size(vec2(self.width, CARD_H), Sense::click_and_drag());
        // When a host is dragged over this card, it lights up as on hover
        let drop_target = resp.dnd_hover_payload::<DragHost>().is_some();
        let h = anim::hover(ui.ctx(), resp.id, resp.hovered() || drop_target);
        let s = anim::select(ui.ctx(), resp.id, self.selected);
        let a = anim::spring(self.appear);

        // On fade-in the card settles from below, on hover it lifts by 1 px
        let rect = slot.translate(vec2(0.0, (1.0 - a) * anim::rise::SETTLE - h));
        let mut p = ui.painter().clone();
        p.multiply_opacity(a);

        if h > 0.0 {
            let shadow = egui::epaint::Shadow {
                offset: [0, 6],
                blur: 18,
                spread: 0,
                color: theme::shadow((90.0 * h) as u8),
            };
            p.add(shadow.as_shape(rect, theme::CARD_RADIUS));
        }
        let hovered_bg = anim::lerp_color(theme::card(), theme::card_hover(), h);
        let bg = anim::lerp_color(hovered_bg, theme::selected(), s);
        p.rect_filled(rect, theme::CARD_RADIUS, bg);
        if s > 0.0 {
            let c = anim::lerp_color(Color32::TRANSPARENT, theme::selected_hover(), s);
            p.rect_stroke(
                rect,
                theme::CARD_RADIUS,
                Stroke::new(1.0, c),
                StrokeKind::Inside,
            );
        }

        let icon_rect = Rect::from_min_size(rect.min + vec2(11.0, 11.0), vec2(42.0, 42.0));
        p.rect_filled(icon_rect, 10.0, self.icon_bg);
        icons::paint(
            &p,
            icons::square(icon_rect.center(), 22.0),
            self.icon,
            theme::ink_on(self.icon_bg),
            self.icon_bg,
        );

        let tx = icon_rect.max.x + 14.0;
        let max_w = rect.max.x - tx - 12.0;
        let title_font = FontId::proportional(15.0);
        let sub_font = FontId::proportional(13.0);
        let title = elide(ui, self.title, title_font.clone(), max_w);
        let sub = elide(ui, self.subtitle, sub_font.clone(), max_w);
        p.text(
            pos2(tx, rect.min.y + 13.0),
            Align2::LEFT_TOP,
            title,
            title_font,
            theme::text(),
        );
        p.text(
            pos2(tx, rect.min.y + 35.0),
            Align2::LEFT_TOP,
            sub,
            sub_font,
            theme::muted(),
        );

        if let Some(c) = self.status {
            let at = icon_rect.right_top() + vec2(-2.0, 2.0);
            p.circle_filled(at, 6.0, bg);
            p.circle_filled(at, 4.5, c);
        }
        // Action on the right: shown while the pointer is over the card
        let mut acted = false;
        if let Some(label) = self.action {
            let over = ui.rect_contains_pointer(slot) || resp.has_focus();
            let shown = anim::hover(ui.ctx(), resp.id.with("action"), over);
            if shown > 0.01 {
                let br = icons::square(pos2(rect.max.x - 26.0, rect.center().y), 32.0);
                let b = ui.interact(br, resp.id.with("action-btn"), Sense::click());
                let bh = anim::hover(ui.ctx(), b.id, b.hovered());
                let fill = anim::lerp_color(theme::accent(), theme::accent_hover(), bh)
                    .gamma_multiply(shown);
                p.circle_filled(br.center(), 15.0, fill);
                icons::paint(
                    &p,
                    icons::square(br.center() + vec2(1.0, 0.0), 14.0),
                    Icon::Play,
                    theme::on_accent().gamma_multiply(shown),
                    fill,
                );
                describe(&b, Role::Button, &format!("{label}: {}", self.title));
                acted = b
                    .on_hover_text(label)
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked();
            }
        }
        focus_ring(ui, &resp, theme::CARD_RADIUS);
        describe_toggle(&resp, self.title, self.selected);
        (resp.on_hover_cursor(egui::CursorIcon::PointingHand), acted)
    }
}

/// Columns of a card grid: as many cards of at least `min_w` as fit,
/// stretched evenly. Returns (columns, card width).
pub fn grid_columns(available: f32, min_w: f32, gap: f32) -> (usize, f32) {
    if available <= min_w {
        return (1, available.max(0.0));
    }
    let n = ((available + gap) / (min_w + gap)).floor().max(1.0) as usize;
    let w = (available - gap * (n as f32 - 1.0)) / n as f32;
    (n, w)
}

/// Longest name or title the UI keeps from outside (a window title from a
/// server, a tab name): longer ones are cut.
pub const MAX_TITLE: usize = 256;

/// The first `max` characters of `text`.
pub fn cap(text: &str, max: usize) -> &str {
    match text.char_indices().nth(max) {
        Some((at, _)) => &text[..at],
        None => text,
    }
}

/// Shortens text with "…" so it fits the width.
pub fn elide(ui: &Ui, text: &str, font: FontId, max_w: f32) -> String {
    elide_with(text, max_w, |s| text_width(ui, s, &font))
}

/// [`elide`] with any way to measure. Measures about log2 of the length
/// times, never once per character, so even very long text stays fast.
fn elide_with(text: &str, max_w: f32, width: impl Fn(&str) -> f32) -> String {
    // No glyph is narrower than about two points: the rest can never fit
    let cap = (max_w.max(0.0) / 2.0) as usize + 2;
    let short = self::cap(text, cap);
    let (text, cut) = (short, short.len() < text.len());
    if !cut && width(text) <= max_w {
        return text.to_owned();
    }
    let starts: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    let with_dots = |n: usize| {
        let end = starts.get(n).copied().unwrap_or(text.len());
        format!("{}…", &text[..end])
    };
    // The most characters that still fit together with "…"
    let (mut lo, mut hi) = (0, starts.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if width(&with_dots(mid)) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    with_dots(lo)
}

pub fn field_label(ui: &mut Ui, label: &str) {
    ui.label(egui::RichText::new(label).size(12.5).color(theme::muted()));
    ui.add_space(2.0);
}

pub fn field(ui: &mut Ui, label: &str, value: &mut String, hint: &str) -> Response {
    field_label(ui, label);
    let edit = egui::TextEdit::singleline(value)
        .hint_text(hint)
        .desired_width(f32::INFINITY)
        .margin(vec2(12.0, 9.0));
    ui.add(edit)
}

/// Password field with an eye to show it. `show` keeps the state.
pub fn password_field(
    ui: &mut Ui,
    label: &str,
    value: &mut String,
    hint: &str,
    show: &mut bool,
) -> Response {
    if !label.is_empty() {
        field_label(ui, label);
    }
    let edit = egui::TextEdit::singleline(value)
        .hint_text(hint)
        .password(!*show)
        .desired_width(f32::INFINITY)
        .margin(egui::Margin {
            left: 12,
            right: 40,
            top: 9,
            bottom: 9,
        });
    let resp = ui.add(edit);

    let eye_rect = Rect::from_center_size(
        pos2(resp.rect.max.x - 20.0, resp.rect.center().y),
        vec2(28.0, 28.0),
    );
    let eye = ui.interact(eye_rect, resp.id.with("eye"), Sense::click());
    let h = anim::hover(ui.ctx(), eye.id, eye.hovered());
    if h > 0.0 {
        let c = anim::lerp_color(Color32::TRANSPARENT, theme::card_hover(), h);
        ui.painter().rect_filled(eye_rect, 6.0, c);
    }
    // Segoe glyphs: eye (E7B3) and crossed-out eye (ED1A)
    let glyph = if *show { "\u{ED1A}" } else { "\u{E7B3}" };
    ui.painter().text(
        eye_rect.center(),
        Align2::CENTER_CENTER,
        glyph,
        theme::icon_font(15.0),
        anim::lerp_color(theme::muted(), theme::text(), h),
    );

    let tip = if *show {
        "Hide password"
    } else {
        "Show password"
    };
    describe_toggle(&eye, tip, *show);
    if eye.on_hover_text(tip).clicked() {
        *show = !*show;
    }
    resp
}

/// Switch with a label on the right. `value` toggles on click.
/// Reports itself to screen readers as a check box (role CheckBox).
pub fn checkbox(ui: &mut Ui, value: &mut bool, label: &str) -> Response {
    let font = FontId::proportional(14.0);
    let w = (SWITCH_W + 12.0 + text_width(ui, label, &font)).min(ui.available_width());
    let (rect, mut resp) = ui.allocate_exact_size(vec2(w, 28.0), Sense::click());
    if resp.clicked() {
        *value = !*value;
        resp.mark_changed();
    }
    let track = Rect::from_min_size(
        pos2(rect.min.x, rect.center().y - SWITCH_H / 2.0),
        vec2(SWITCH_W, SWITCH_H),
    );
    paint_switch(ui, &resp, track, *value);
    let text = elide(
        ui,
        label,
        font.clone(),
        (rect.max.x - track.max.x - 12.0).max(0.0),
    );
    ui.painter().text(
        pos2(track.max.x + 12.0, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        font,
        theme::text(),
    );
    describe_check(&resp, label, *value);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub const SWITCH_W: f32 = 38.0;
pub const SWITCH_H: f32 = 22.0;

/// Just the switch (for settings rows: text left, switch right).
pub fn switch(ui: &mut Ui, value: &mut bool, label: &str) -> Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(SWITCH_W, 28.0), Sense::click());
    if resp.clicked() {
        *value = !*value;
        resp.mark_changed();
    }
    let track = Rect::from_center_size(rect.center(), vec2(SWITCH_W, SWITCH_H));
    paint_switch(ui, &resp, track, *value);
    describe_check(&resp, label, *value);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn describe_check(resp: &Response, label: &str, on: bool) {
    let label = label.to_owned();
    let enabled = resp.enabled();
    resp.widget_info(move || WidgetInfo::selected(Role::CheckBox, enabled, on, &label));
}

/// Track and knob; the knob glides on the slightly bouncy curve.
fn paint_switch(ui: &Ui, resp: &Response, track: Rect, value: bool) {
    let h = anim::hover(ui.ctx(), resp.id, resp.hovered());
    let on = anim::toggle(ui.ctx(), resp.id, value);
    let off_fill = anim::lerp_color(theme::selected(), theme::selected_hover(), h);
    let fill = anim::lerp_color(off_fill, theme::accent(), on.clamp(0.0, 1.0));
    let p = ui.painter();
    p.rect_filled(track, SWITCH_H / 2.0, fill);
    let r = SWITCH_H / 2.0 - 3.0;
    let x = track.min.x + 3.0 + r + (track.width() - 6.0 - 2.0 * r) * on;
    p.circle_filled(
        pos2(x, track.center().y + 0.5),
        r + 0.5,
        Color32::from_black_alpha(40),
    );
    p.circle_filled(pos2(x, track.center().y), r, Color32::WHITE);
    focus_ring(ui, resp, (SWITCH_H / 2.0) as u8);
}

/// Segmented control: a marker glides to the selected item.
/// Returns `true` if the selection changed.
pub fn segmented<T: Clone + PartialEq>(
    ui: &mut Ui,
    salt: &str,
    value: &mut T,
    options: &[(T, &str)],
) -> bool {
    let font = FontId::proportional(13.5);
    let pad = 14.0;
    let widths: Vec<f32> = options
        .iter()
        .map(|(_, l)| text_width(ui, l, &font) + 2.0 * pad)
        .collect();
    let total: f32 = widths.iter().sum::<f32>() + 6.0;
    let (rect, _) = ui.allocate_exact_size(vec2(total, 32.0), Sense::hover());
    ui.painter().rect_filled(rect, 9.0, theme::field());
    let idx = options.iter().position(|(v, _)| v == value).unwrap_or(0);
    let mut x = rect.min.x + 3.0;
    let mut slots = Vec::new();
    for w in &widths {
        slots.push(Rect::from_min_size(
            pos2(x, rect.min.y + 3.0),
            vec2(*w, 26.0),
        ));
        x += w;
    }
    // Gliding marker: position and width follow the spring
    let now = ui.input(|i| i.time);
    let id = egui::Id::unique(("segmented", salt));
    let mut glide_x: anim::Glide = ui.ctx().data_mut(|d| d.get_temp(id).unwrap_or_default());
    let mut glide_w: anim::Glide = ui
        .ctx()
        .data_mut(|d| d.get_temp(id.with("w")).unwrap_or_default());
    let mx = glide_x.value(slots[idx].min.x - rect.min.x, now);
    let mw = glide_w.value(slots[idx].width(), now);
    if glide_x.moving(now) || glide_w.moving(now) {
        ui.ctx().request_repaint();
    }
    ui.ctx().data_mut(|d| {
        d.insert_temp(id, glide_x);
        d.insert_temp(id.with("w"), glide_w);
    });
    let marker = Rect::from_min_size(pos2(rect.min.x + mx, rect.min.y + 3.0), vec2(mw, 26.0));
    ui.painter()
        .rect_filled(marker, 7.0, theme::selected_hover());
    let mut changed = false;
    for (i, ((v, label), slot)) in options.iter().zip(&slots).enumerate() {
        let resp = ui.interact(*slot, id.with(i), Sense::click());
        if resp.clicked() && *value != *v {
            *value = v.clone();
            changed = true;
        }
        let sel = i == idx;
        let h = anim::hover(ui.ctx(), resp.id, resp.hovered());
        let color = if sel {
            theme::text()
        } else {
            anim::lerp_color(theme::muted(), theme::text(), h)
        };
        ui.painter().text(
            slot.center(),
            Align2::CENTER_CENTER,
            *label,
            font.clone(),
            color,
        );
        focus_ring(ui, &resp, 7);
        describe_toggle(&resp, label, sel);
        let _ = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    changed
}

/// Label with a small "?" that explains on hover what is meant.
pub fn field_label_help(ui: &mut Ui, label: &str, help: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(egui::RichText::new(label).size(12.5).color(theme::muted()));
        // Focusable, so the explanation is reachable by keyboard too
        let (r, resp) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::focusable_noninteractive());
        let h = anim::hover(ui.ctx(), resp.id, resp.hovered() || resp.has_focus());
        ui.painter().circle_stroke(
            r.center(),
            6.5,
            Stroke::new(1.0, anim::lerp_color(theme::muted(), theme::accent(), h)),
        );
        ui.painter().text(
            r.center(),
            Align2::CENTER_CENTER,
            "?",
            FontId::proportional(10.5),
            anim::lerp_color(theme::muted(), theme::accent(), h),
        );
        describe(&resp, Role::Label, &format!("What is {label}?"));
        resp.on_hover_text(help);
    });
    ui.add_space(2.0);
}

/// Rough strength of a password from 0 (very weak) to 4 (strong).
/// Counts length and character kinds, without a dictionary.
pub fn password_strength(pw: &str) -> u8 {
    let chars: Vec<char> = pw.chars().collect();

    let mut distinct = chars.clone();
    distinct.sort_unstable();
    distinct.dedup();
    if distinct.len() < 5 {
        return 0;
    }

    let mut score: u8 = match chars.len() {
        0..=9 => 0,
        10..=13 => 1,
        14..=19 => 2,
        _ => 3,
    };

    let has_lower = chars.iter().any(|c| c.is_lowercase());
    let has_upper = chars.iter().any(|c| c.is_uppercase());
    let has_digit = chars.iter().any(|c| c.is_ascii_digit());
    let has_other = chars.iter().any(|c| !c.is_alphanumeric());
    let kinds = [has_lower, has_upper, has_digit, has_other]
        .iter()
        .filter(|&&k| k)
        .count();
    if kinds >= 3 {
        score += 1;
    }
    score.min(4)
}

/// Four bars under the password field, plus a word like "Good".
pub fn strength_meter(ui: &mut Ui, pw: &str) {
    let score = password_strength(pw);
    let (label, color) = match score {
        0 => ("Very weak", theme::danger()),
        1 => ("Weak", theme::warning()),
        2 => ("Fair", theme::warning()),
        3 => ("Good", theme::success()),
        _ => ("Strong", theme::success()),
    };
    // At least one bar lights up once something is typed
    let lit = if pw.is_empty() { 0 } else { score.max(1) };

    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 18.0), Sense::hover());
    let gap = 6.0;
    let label_space = 90.0;
    let seg_w = (width - 3.0 * gap - label_space) / 4.0;
    for i in 0..4u8 {
        let x = rect.min.x + i as f32 * (seg_w + gap);
        let seg = Rect::from_min_size(pos2(x, rect.center().y - 2.0), vec2(seg_w, 4.0));
        let c = if i < lit { color } else { theme::border() };
        ui.painter().rect_filled(seg, 2.0, c);
    }
    if !pw.is_empty() {
        ui.painter().text(
            pos2(rect.max.x, rect.center().y),
            Align2::RIGHT_CENTER,
            label,
            FontId::proportional(12.0),
            color,
        );
    }
}

/// Section title as in Termius: white, semibold, with a count.
pub fn section_title(ui: &mut Ui, text: &str, count: Option<usize>) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(text)
                .font(bold(15.0))
                .color(theme::text()),
        );
        if let Some(n) = count {
            badge(ui, &n.to_string(), theme::selected(), theme::nav_text());
        }
    });
    ui.add_space(8.0);
}

/// Rest of a list row: buttons on the right get their room first, `text`
/// gets what is left (its labels should truncate, they show the whole text
/// on hover).
pub fn row_end<R>(
    ui: &mut Ui,
    text: impl FnOnce(&mut Ui) -> R,
    buttons: impl FnOnce(&mut Ui),
) -> R {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        buttons(ui);
        let w = ui.available_width();
        ui.allocate_ui_with_layout(
            vec2(w, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(w);
                text(ui)
            },
        )
        .inner
    })
    .inner
}

/// One line of text that ends in "…" when it is too long (whole on hover).
pub fn line(ui: &mut Ui, text: impl Into<egui::WidgetText>) -> Response {
    ui.add(egui::Label::new(text).truncate())
}

/// Wrapped text of at most `rows` lines; more ends in "…" (whole on hover).
pub fn lines(ui: &mut Ui, text: &str, font: FontId, color: Color32, rows: usize) -> Response {
    let mut job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::TextFormat::simple(font, color),
    );
    job.wrap.max_rows = rows;
    ui.add(egui::Label::new(job).wrap())
}

/// Notice bar with an icon, for example for errors in the editor.
pub fn banner(ui: &mut Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.14))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.5)))
        .corner_radius(theme::RADIUS)
        .inner_margin(egui::Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                // Segoe glyph "Info" (E946)
                let icon = egui::RichText::new("\u{E946}")
                    .font(theme::icon_font(15.0))
                    .color(color);
                ui.label(icon);
                let text = egui::RichText::new(text).color(theme::text());
                ui.add(egui::Label::new(text).wrap());
            });
        });
}

/// Point on the border of a rounded rect at `t` (0..1, clockwise from
/// the top edge, after the top left rounding).
pub fn perimeter_point(r: Rect, radius: f32, t: f32) -> egui::Pos2 {
    let rad = radius.min(r.width() / 2.0).min(r.height() / 2.0).max(0.0);
    let w = r.width() - 2.0 * rad;
    let h = r.height() - 2.0 * rad;
    let arc = std::f32::consts::FRAC_PI_2 * rad;
    let total = 2.0 * (w + h) + 4.0 * arc;
    let mut d = t.rem_euclid(1.0) * total;
    let pi = std::f32::consts::PI;
    let corner = |cx: f32, cy: f32, start: f32, d: f32| {
        let a = start + if rad > 0.0 { d / rad } else { 0.0 };
        pos2(cx + rad * a.cos(), cy + rad * a.sin())
    };
    // Edges and corners in order: top, top right, right, ...
    let segments = [w, arc, h, arc, w, arc, h, arc];
    for (i, len) in segments.iter().enumerate() {
        if d <= *len || i == segments.len() - 1 {
            let d = d.min(*len);
            return match i {
                0 => pos2(r.min.x + rad + d, r.min.y),
                1 => corner(r.max.x - rad, r.min.y + rad, -pi / 2.0, d),
                2 => pos2(r.max.x, r.min.y + rad + d),
                3 => corner(r.max.x - rad, r.max.y - rad, 0.0, d),
                4 => pos2(r.max.x - rad - d, r.max.y),
                5 => corner(r.min.x + rad, r.max.y - rad, pi / 2.0, d),
                6 => pos2(r.min.x, r.max.y - rad - d),
                _ => corner(r.min.x + rad, r.min.y + rad, pi, d),
            };
        }
        d -= len;
    }
    pos2(r.min.x + rad, r.min.y)
}

/// A point of light with a short tail that runs once around the border.
pub fn light_run(p: &egui::Painter, r: Rect, radius: f32, t: f32, color: Color32) {
    // Fade in and out so start and end are not harsh
    let fade = (t * 8.0).min((1.0 - t) * 8.0).clamp(0.0, 1.0);
    for i in 0..14 {
        let pt = perimeter_point(r, radius, t - i as f32 * 0.006);
        let a = fade * (1.0 - i as f32 / 14.0);
        p.circle_filled(pt, 2.6 - i as f32 * 0.12, color.gamma_multiply(a));
    }
    p.circle_filled(
        perimeter_point(r, radius, t),
        6.0,
        color.gamma_multiply(0.18 * fade),
    );
}

/// Frame for all dialogs, so they look the same.
pub fn dialog_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(theme::popup())
        .stroke(Stroke::new(1.0, theme::border()))
        .corner_radius(14)
        .inner_margin(24)
        .shadow(egui::epaint::Shadow {
            offset: [0, 16],
            blur: 40,
            spread: 0,
            color: theme::shadow(150),
        })
}

/// Room a dialog leaves to the edges of the window.
const DIALOG_MARGIN: f32 = 16.0;

/// Inside of a dialog: `width` wide, or narrower in a small window. Content
/// taller than the window scrolls.
pub fn dialog_body<R>(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let screen = ui.ctx().content_rect();
    // Plus the inner margin of the dialog frame on both sides
    let border = 2.0 * DIALOG_MARGIN + 48.0;
    let max_h = (screen.height() - border).max(0.0);
    ui.set_width(width.min(screen.width() - border).max(0.0));
    // Otherwise the dialog keeps the height of its last frame and grows no more
    ui.set_max_height(max_h);
    egui::ScrollArea::vertical()
        .id_salt("dialog-body")
        .max_height(max_h)
        .auto_shrink([false, true])
        .show(ui, add)
        .inner
}

/// Dialog header: icon in a colored tile, and title.
pub fn dialog_header(ui: &mut Ui, icon: Icon, tile: Color32, title: &str) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::hover());
        ui.painter().rect_filled(r, 10.0, tile);
        icons::paint(
            ui.painter(),
            icons::square(r.center(), 22.0),
            icon,
            theme::ink_on(tile),
            tile,
        );
        ui.add_space(6.0);
        ui.label(
            egui::RichText::new(title)
                .font(bold(18.0))
                .color(theme::text()),
        );
    });
    ui.add_space(14.0);
}

/// Right-aligned button row at the end of a dialog.
/// The first button in the closure ends up at the far right. Buttons that
/// do not fit wrap into the next row.
pub fn dialog_buttons<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.add_space(20.0);
    // Fixed row height: otherwise the row takes the full height in a tall area
    let size = vec2(ui.available_width(), BUTTON_H);
    let row = ui.allocate_ui_with_layout(
        size,
        egui::Layout::right_to_left(egui::Align::Center).with_main_wrap(true),
        |ui| {
            ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
            add(ui)
        },
    );
    row.inner
}

/// Empty state as a design moment: a large word in the background
/// (barely visible, never moves), title in the display font, one sentence
/// of explanation and up to three concrete start buttons.
pub struct Empty<'a> {
    pub ghost: Option<&'a str>,
    pub icon: Icon,
    pub title: &'a str,
    /// Appended after the title in muted italics (welcome)
    pub title_soft: Option<&'a str>,
    pub text: &'a str,
    pub actions: &'a [&'a str],
}

impl Empty<'_> {
    /// Returns the index of the clicked start button.
    pub fn show(self, ui: &mut Ui) -> Option<usize> {
        let area = ui.max_rect();
        if let Some(word) = self.ghost {
            // Measure the width so the word never wraps and fills the space
            let probe = 100.0;
            let w = text_width(ui, word, &theme::display_font(probe)).max(1.0);
            let size = (probe * area.width() * 0.86 / w).clamp(60.0, 260.0);
            ui.painter().text(
                pos2(area.center().x, area.min.y + area.height() * 0.42),
                Align2::CENTER_CENTER,
                word,
                theme::display_font(size),
                theme::text().gamma_multiply(0.035),
            );
        }
        let mut clicked = None;
        ui.vertical_centered(|ui| {
            ui.add_space((area.height() * 0.16).clamp(40.0, 120.0));
            let (r, _) = ui.allocate_exact_size(vec2(64.0, 64.0), Sense::hover());
            ui.painter().rect_filled(r, 16.0, theme::icon_tile());
            icons::paint(
                ui.painter(),
                icons::square(r.center(), 30.0),
                self.icon,
                theme::text(),
                theme::icon_tile(),
            );
            ui.add_space(18.0);
            let mut job = egui::text::LayoutJob::default();
            job.append(
                self.title,
                0.0,
                egui::TextFormat::simple(theme::display_font(28.0), theme::text()),
            );
            if let Some(soft) = self.title_soft {
                job.append(
                    soft,
                    8.0,
                    egui::TextFormat::simple(theme::display_italic(28.0), theme::muted()),
                );
            }
            ui.label(job);
            ui.add_space(6.0);
            ui.label(egui::RichText::new(self.text).color(theme::muted()));
            if !self.actions.is_empty() {
                ui.add_space(20.0);
                // Buttons side by side, centered
                let widths: f32 = self
                    .actions
                    .iter()
                    .map(|a| text_width(ui, a, &bold(14.0)) + 36.0)
                    .sum::<f32>()
                    + 10.0 * (self.actions.len() as f32 - 1.0);
                ui.horizontal(|ui| {
                    ui.add_space(((ui.available_width() - widths) / 2.0).max(0.0));
                    ui.spacing_mut().item_spacing.x = 10.0;
                    for (i, a) in self.actions.iter().enumerate() {
                        let kind = if i == 0 {
                            Kind::Primary
                        } else {
                            Kind::Secondary
                        };
                        if button(ui, kind, a, None, true).clicked() {
                            clicked = Some(i);
                        }
                    }
                });
            }
        });
        clicked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eliding_long_text_measures_only_a_few_times() {
        // Every character is 7 points wide
        let calls = std::cell::Cell::new(0);
        let width = |s: &str| {
            calls.set(calls.get() + 1);
            s.chars().count() as f32 * 7.0
        };
        let long = "x".repeat(50_000);
        let out = elide_with(&long, 200.0, width);
        assert_eq!(out, format!("{}…", "x".repeat(27)));
        assert!(calls.get() <= 12, "measured {} times", calls.get());

        calls.set(0);
        assert_eq!(elide_with("short", 200.0, width), "short");
        assert_eq!(calls.get(), 1);
        assert_eq!(elide_with("abcdef", 35.0, width), "abcd…");
        assert_eq!(elide_with("abcdef", 3.0, width), "…");
        assert_eq!(
            elide_with("äöüßéè", 21.0, width),
            "äö…",
            "cuts between characters"
        );
    }

    #[test]
    fn eliding_fits_the_real_font() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx).expect("Windows fonts");
        let mut out = String::new();
        let mut frame = ctx.run_ui(Default::default(), |ui| {
            let long = "host-name.example ".repeat(3000);
            out = elide(ui, &long, FontId::proportional(14.0), 150.0);
            let w = text_width(ui, &out, &FontId::proportional(14.0));
            assert!(w <= 150.0 && w > 120.0, "{w}");
        });
        frame.textures_delta.clear();
        assert!(out.ends_with('…'));
    }

    #[test]
    fn chips_fill_two_rows_and_leave_room_for_more() {
        // Rows of 100: two chips of 45 (with a gap of 10) fit in a row
        let widths = [45.0; 10];
        assert_eq!(
            chips_that_fit(&widths[..4], 100.0, 10.0, 2, 45.0),
            4,
            "all fit"
        );
        assert_eq!(
            chips_that_fit(&widths, 100.0, 10.0, 2, 45.0),
            3,
            "\"+7 more\" takes the fourth place"
        );
        assert_eq!(chips_that_fit(&widths, 100.0, 10.0, 1, 45.0), 1);
        // A chip wider than the row still takes a row of its own
        assert_eq!(
            chips_that_fit(&[500.0, 500.0, 500.0], 100.0, 10.0, 2, 45.0),
            1
        );
    }

    #[test]
    fn light_runs_once_along_the_border() {
        let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 100.0));
        for i in 0..=200 {
            let p = perimeter_point(r, 14.0, i as f32 / 200.0);
            assert!(r.expand(0.5).contains(p), "{p:?} is inside the rect");
            assert!(!r.shrink(13.0).contains(p), "{p:?} is on the border");
        }
        let a = perimeter_point(r, 14.0, 0.0);
        let b = perimeter_point(r, 14.0, 0.999);
        assert!((a - b).length() < 2.0, "once all the way around");
    }

    #[test]
    fn grid_fills_width_exactly() {
        let (n, w) = grid_columns(1000.0, CARD_MIN_W, CARD_GAP);
        assert_eq!(n, 3);
        let total = w * n as f32 + CARD_GAP * (n as f32 - 1.0);
        assert!((total - 1000.0).abs() < 0.01);
        assert!(w >= CARD_MIN_W);
    }

    #[test]
    fn grid_never_goes_below_one_column() {
        assert_eq!(grid_columns(100.0, CARD_MIN_W, CARD_GAP), (1, 100.0));
        assert_eq!(grid_columns(0.0, CARD_MIN_W, CARD_GAP), (1, 0.0));
        assert_eq!(grid_columns(-5.0, CARD_MIN_W, CARD_GAP).0, 1);
    }

    #[test]
    fn grid_adds_column_at_exact_boundary() {
        let exact = CARD_MIN_W * 2.0 + CARD_GAP;
        assert_eq!(grid_columns(exact, CARD_MIN_W, CARD_GAP).0, 2);
        assert_eq!(grid_columns(exact - 1.0, CARD_MIN_W, CARD_GAP).0, 1);
    }

    #[test]
    fn password_strength_grows_with_length_and_variety() {
        assert_eq!(password_strength(""), 0);
        assert_eq!(password_strength("short"), 0);
        assert_eq!(password_strength("abcdefghijk"), 1);
        assert_eq!(password_strength("Abcdefghij1k"), 2);
        assert_eq!(password_strength("correct-horse-battery"), 3);
        assert_eq!(password_strength("Correct horse battery 9"), 4);
    }

    #[test]
    fn repeated_characters_are_weak() {
        assert_eq!(password_strength("aaaaaaaaaaaaaaaaaaaaaa"), 0);
        assert_eq!(password_strength("abababababababababab"), 0);
    }

    #[test]
    fn password_strength_never_exceeds_four() {
        let long = "aB3$xY7%".repeat(50);
        assert_eq!(password_strength(&long), 4);
    }
}
