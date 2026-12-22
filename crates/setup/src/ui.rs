//! Shared UI of the three programs. Motion only through the tokens from
//! `anim` (as in the app): long entrance on the spring, short exit, only
//! opacity and offset.

use eframe::egui::{
    self, Align2, Color32, FontId, Pos2, Rect, Response, Role, Sense, Stroke, TextureHandle, Ui,
    ViewportCommand, WidgetInfo, pos2, vec2,
};

use crate::flow::{Phase, State};
use crate::{anim, logo, theme};

pub const WINDOW: [f32; 2] = [760.0, 500.0];
pub const TITLE_H: f32 = 40.0;
pub const CONTENT_W: f32 = 540.0;
pub const BUTTON_H: f32 = 38.0;
const BUTTON_W: f32 = 46.0;
const CLOSE_RED: Color32 = Color32::from_rgb(0xC4, 0x2B, 0x1C);

/// Window options: no Windows frame, fixed size, with the logo.
/// `PORTIUS_WINDOW_POS=x,y` sets the position (as in the app).
pub fn native_options(title: &str) -> eframe::NativeOptions {
    let mut vp = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(WINDOW)
        .with_resizable(false)
        .with_maximize_button(false)
        .with_decorations(false)
        .with_icon(std::sync::Arc::new(logo::window_icon()));
    if let Some(pos) = std::env::var("PORTIUS_WINDOW_POS")
        .ok()
        .as_deref()
        .and_then(parse_pos)
    {
        vp = vp.with_position(pos);
    }
    eframe::NativeOptions {
        viewport: vp,
        ..Default::default()
    }
}

/// Parses "x,y" as integers.
pub fn parse_pos(s: &str) -> Option<[f32; 2]> {
    let (x, y) = s.trim().split_once(',')?;
    let x: i32 = x.trim().parse().ok()?;
    let y: i32 = y.trim().parse().ok()?;
    let ok = |v: i32| (-20_000..=20_000).contains(&v);
    (ok(x) && ok(y)).then_some([x as f32, y as f32])
}

/// Shown instead of the program while another setup, uninstaller or
/// updater runs.
#[derive(Default)]
pub struct BusyApp {
    since: Option<f64>,
}

impl BusyApp {
    pub fn ui(&mut self, ui: &mut Ui) {
        let now = ui.input(|i| i.time);
        let since = *self.since.get_or_insert(now);
        let area = shell(ui, "Portius", now);
        column(ui, area, 120.0, |ui| {
            Greeting {
                words: &["Already", "running"],
                em: Some(1),
                size: 30.0,
            }
            .show(ui, since);
            line(
                ui,
                "Another Portius setup or uninstaller is already running. Please finish it first, then try again.",
            );
        });
        if footer(ui, area, |ui| button(ui, "Close", 0, true).clicked()) {
            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
        }
    }
}

impl eframe::App for BusyApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        BusyApp::ui(self, ui);
    }
}

/// Takes the setup lock. While another program holds it, shows [`BusyApp`]
/// and returns `Err` with its result: the caller then just ends. Without a
/// lock file (it can't be created) the program runs unguarded.
pub fn guard(
    places: &crate::system::Places,
    wait: std::time::Duration,
) -> Result<Option<crate::system::SetupLock>, eframe::Result> {
    match crate::system::SetupLock::acquire(&places.lock_file, wait) {
        Ok(Some(lock)) => Ok(Some(lock)),
        Ok(None) => Err(eframe::run_native(
            "Portius",
            native_options("Portius"),
            Box::new(|cc| {
                setup_context(&cc.egui_ctx)?;
                Ok(Box::new(BusyApp::default()))
            }),
        )),
        Err(_) => Ok(None),
    }
}

/// Fonts and colors as in the app.
pub fn setup_context(ctx: &egui::Context) -> Result<(), String> {
    theme::install_fonts(ctx)?;
    theme::apply(ctx);
    Ok(())
}

pub fn describe(resp: &Response, role: Role, label: &str) {
    let label = label.to_owned();
    let enabled = resp.enabled();
    resp.widget_info(move || WidgetInfo::labeled(role, enabled, &label));
}

/// Background and title bar. Returns the area for the content.
/// Dragging the empty part of the bar moves the window.
pub fn shell(ui: &mut Ui, title: &str, now: f64) -> Rect {
    let full = ui.max_rect();
    let p = ui.painter().clone();
    p.rect_filled(full, 0.0, theme::topbar());
    // Soft light at the top left that breathes, barely noticeably
    let glow = 0.55 + 0.45 * anim::pulse(now);
    let center = pos2(full.min.x + 110.0, full.min.y + 30.0);
    for i in 0..24 {
        let r = 460.0 - i as f32 * 18.0;
        p.circle_filled(center, r, theme::accent().gamma_multiply(0.0035 * glow));
    }
    let bar = Rect::from_min_size(full.min, vec2(full.width(), TITLE_H));
    let drag = ui.interact(bar, egui::Id::unique("setup-drag"), Sense::click_and_drag());
    if drag.drag_started() {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
    p.text(
        pos2(bar.min.x + 16.0, bar.center().y),
        Align2::LEFT_CENTER,
        title,
        FontId::proportional(12.5),
        theme::pill_text(),
    );
    let mut x = bar.max.x;
    for (glyph, tip, close) in [("\u{E8BB}", "Close", true), ("\u{E921}", "Minimize", false)] {
        x -= BUTTON_W;
        let r = Rect::from_min_size(pos2(x, bar.min.y), vec2(BUTTON_W, TITLE_H));
        let resp = ui.interact(r, egui::Id::unique(("setup-win", tip)), Sense::click());
        let h = anim::hover(ui.ctx(), resp.id, resp.hovered());
        let bg = if close {
            CLOSE_RED
        } else {
            Color32::from_white_alpha(22)
        };
        if h > 0.0 {
            p.rect_filled(r, 0.0, anim::lerp_color(Color32::TRANSPARENT, bg, h));
        }
        p.text(
            r.center(),
            Align2::CENTER_CENTER,
            glyph,
            theme::icon_font(10.0),
            anim::lerp_color(theme::pill_text(), theme::text(), h),
        );
        describe(&resp, Role::Button, tip);
        if resp.clicked() {
            ui.ctx().send_viewport_cmd(if close {
                ViewportCommand::Close
            } else {
                ViewportCommand::Minimized(true)
            });
        }
    }
    Rect::from_min_max(pos2(full.min.x, bar.max.y), full.max)
}

/// Entrance of a screen: 0..1 on the spring (for opacity and rise).
pub fn enter(ctx: &egui::Context, since: f64, delay: f64, duration: f64) -> f32 {
    anim::enter(ctx, since + delay, duration)
}

/// Content at opacity `t`, gliding up from `rise` points below.
pub fn rising<R>(ui: &mut Ui, t: f32, rise: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let off = (1.0 - t) * rise;
    let rect = ui.available_rect_before_wrap().translate(vec2(0.0, off));
    let r = ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        ui.multiply_opacity(t);
        add(ui)
    });
    // Take up space as if there were no offset
    let used = r.response.rect.translate(vec2(0.0, -off));
    ui.advance_cursor_after_rect(used);
    r.inner
}

/// Greeting: words appear one after another; one word is italic and quieter
/// (the app's moment font).
pub struct Greeting<'a> {
    pub words: &'a [&'a str],
    /// Index of the italic word
    pub em: Option<usize>,
    pub size: f32,
}

impl Greeting<'_> {
    pub fn show(&self, ui: &mut Ui, since: f64) -> Response {
        let ctx = ui.ctx().clone();
        let plain = theme::display_font(self.size);
        let italic = theme::display_italic(self.size);
        let space = ui.fonts_mut(|f| {
            f.layout_no_wrap(" ".into(), plain.clone(), theme::text())
                .size()
                .x
        });
        let galleys: Vec<_> = self
            .words
            .iter()
            .enumerate()
            .map(|(i, w)| {
                let (font, color) = if Some(i) == self.em {
                    (italic.clone(), theme::muted())
                } else {
                    (plain.clone(), theme::text())
                };
                ui.fonts_mut(|f| f.layout_no_wrap((*w).into(), font, color))
            })
            .collect();
        let width: f32 = galleys.iter().map(|g| g.size().x).sum::<f32>()
            + space * (galleys.len().saturating_sub(1)) as f32;
        let h = galleys.iter().map(|g| g.size().y).fold(0.0, f32::max);
        let (rect, resp) =
            ui.allocate_exact_size(vec2(ui.available_width(), h + 6.0), Sense::hover());
        let mut x = rect.center().x - width / 2.0;
        for (i, g) in galleys.into_iter().enumerate() {
            let t = anim::enter(&ctx, since + i as f64 * anim::stagger::PART, anim::dur::D4);
            let y = rect.min.y + (1.0 - t) * anim::rise::SMALL;
            let w = g.size().x;
            let mut painter = ui.painter().clone();
            painter.multiply_opacity(t);
            painter.galley(pos2(x, y), g, theme::text());
            x += w + space;
        }
        describe(&resp, Role::Label, &self.words.join(" "));
        resp
    }
}

/// The logo drawing itself: tile, then the chevron, then the cursor.
pub struct LogoIntro {
    tex: Option<TextureHandle>,
    last: f32,
}

impl Default for LogoIntro {
    fn default() -> Self {
        Self {
            tex: None,
            last: -1.0,
        }
    }
}

/// How far the logo is drawn after `t` seconds.
pub fn logo_progress(t: f64) -> logo::Progress {
    let tile = anim::ease_out(anim::progress(0.0, t, anim::dur::D2));
    let chevron = anim::ease_in_out(anim::progress(0.18, t, anim::dur::INTRO_CHEVRON));
    let cursor = anim::ease_out(anim::progress(
        0.18 + anim::dur::INTRO_CHEVRON,
        t,
        anim::dur::INTRO_CURSOR,
    ));
    logo::Progress {
        tile,
        chevron,
        cursor,
    }
}

impl LogoIntro {
    /// Draws the logo centered at `size` points; `since` is the start.
    pub fn show(&mut self, ui: &mut Ui, size: f32, since: f64) -> Response {
        let now = ui.input(|i| i.time);
        let p = if anim::reduced() {
            logo::Progress::DONE
        } else {
            logo_progress(now - since)
        };
        let key = p.tile + p.chevron * 2.0 + p.cursor * 4.0;
        let px = (size * ui.ctx().pixels_per_point()).round() as usize;
        if self.tex.is_none() || (key - self.last).abs() > 0.001 {
            let img = logo::image(px, p);
            match &mut self.tex {
                Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                None => {
                    self.tex = Some(ui.ctx().load_texture(
                        "setup-logo",
                        img,
                        egui::TextureOptions::LINEAR,
                    ))
                }
            }
            self.last = key;
        }
        if key < 7.0 {
            ui.ctx().request_repaint();
        }
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), size), Sense::hover());
        let r = Rect::from_center_size(rect.center(), vec2(size, size));
        if let Some(t) = &self.tex {
            ui.painter().image(
                t.id(),
                r,
                Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        describe(&resp, Role::Image, "Portius logo");
        resp
    }
}

/// Large button. `kind`: 0 = primary (accent), 1 = secondary, 2 = danger.
pub fn button(ui: &mut Ui, text: &str, kind: u8, enabled: bool) -> Response {
    let font = egui::FontId::new(14.0, egui::FontFamily::Name(theme::BOLD.into()));
    let w = ui.fonts_mut(|f| {
        f.layout_no_wrap(text.into(), font.clone(), theme::text())
            .size()
            .x
    }) + 36.0;
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(w.max(110.0), BUTTON_H), sense);
    let h = anim::hover(ui.ctx(), resp.id, resp.hovered() && enabled);
    let press = anim::hover(
        ui.ctx(),
        resp.id.with("press"),
        resp.is_pointer_button_down_on(),
    );
    let (base, over) = match kind {
        0 => (theme::accent(), theme::accent_hover()),
        2 => (theme::danger_bg(), theme::danger_hover()),
        _ => (theme::selected(), theme::selected_hover()),
    };
    let fill = anim::lerp_color(base, over, h);
    let fill = if enabled {
        fill
    } else {
        fill.gamma_multiply(0.45)
    };
    let r = rect.shrink(press * 1.0);
    ui.painter().rect_filled(r, theme::RADIUS, fill);
    let fg = match (enabled, kind) {
        (false, _) => theme::muted(),
        (true, 0) => theme::on_accent(),
        _ => theme::text(),
    };
    ui.painter()
        .text(r.center(), Align2::CENTER_CENTER, text, font, fg);
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            theme::RADIUS + 2,
            Stroke::new(2.0, theme::accent_hover()),
            egui::StrokeKind::Outside,
        );
    }
    describe(&resp, Role::Button, text);
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// Switch with text (as in the app's settings).
pub fn switch(ui: &mut Ui, value: &mut bool, text: &str) -> Response {
    let font = FontId::proportional(14.0);
    let tw = ui.fonts_mut(|f| {
        f.layout_no_wrap(text.into(), font.clone(), theme::text())
            .size()
            .x
    });
    let (rect, mut resp) = ui.allocate_exact_size(vec2(40.0 + 12.0 + tw, 28.0), Sense::click());
    if resp.clicked() {
        *value = !*value;
        resp.mark_changed();
    }
    let t = anim::toggle(ui.ctx(), resp.id, *value);
    let track = Rect::from_min_size(pos2(rect.min.x, rect.center().y - 10.0), vec2(40.0, 20.0));
    let p = ui.painter();
    p.rect_filled(
        track,
        10.0,
        anim::lerp_color(theme::selected(), theme::accent(), t),
    );
    let knob = pos2(track.min.x + 10.0 + t * 20.0, track.center().y);
    p.circle_filled(knob, 7.0, Color32::WHITE);
    p.text(
        pos2(track.max.x + 12.0, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        font,
        theme::text(),
    );
    let label = text.to_owned();
    let on = *value;
    resp.widget_info(move || WidgetInfo::selected(Role::CheckBox, true, on, &label));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Text field in the app's style.
pub fn field(ui: &mut Ui, value: &mut String, hint: &str) -> Response {
    ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(hint)
            .desired_width(f32::INFINITY)
            .margin(vec2(12.0, 9.0)),
    )
}

/// Card (floating material) with content; returns its rect.
pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> (Rect, R) {
    let r = egui::Frame::new()
        .fill(theme::panel())
        .stroke(Stroke::new(1.0, theme::border()))
        .corner_radius(theme::CARD_RADIUS)
        .inner_margin(egui::Margin::symmetric(18, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        });
    (r.response.rect, r.inner)
}

/// Light run: a brass light travels exactly once around the edge.
/// `t` is the progress (0..1); nothing is left behind afterwards.
pub fn light_run(ui: &Ui, rect: Rect, t: f32) {
    if !(0.0..1.0).contains(&t) || anim::reduced() {
        return;
    }
    let len = 2.0 * (rect.width() + rect.height());
    let head = t * len;
    for i in 0..26 {
        let d = head - i as f32 * 4.0;
        if d < 0.0 {
            break;
        }
        let a = (1.0 - i as f32 / 26.0) * (1.0 - t).min(1.0);
        let pt = perimeter(rect, d % len);
        ui.painter()
            .circle_filled(pt, 2.2 - i as f32 * 0.06, theme::brass().gamma_multiply(a));
    }
}

/// Point on the edge of a rect, `d` points clockwise from the top left.
pub fn perimeter(r: Rect, d: f32) -> Pos2 {
    let (w, h) = (r.width(), r.height());
    let d = d.rem_euclid(2.0 * (w + h));
    if d < w {
        pos2(r.min.x + d, r.min.y)
    } else if d < w + h {
        pos2(r.max.x, r.min.y + d - w)
    } else if d < 2.0 * w + h {
        pos2(r.max.x - (d - w - h), r.max.y)
    } else {
        pos2(r.min.x, r.max.y - (d - 2.0 * w - h))
    }
}

/// Check mark drawing itself: first the circle, then the tick (`t` from 0 to 1).
pub fn check_mark(ui: &Ui, center: Pos2, radius: f32, t: f32, color: Color32) {
    let p = ui.painter();
    let ring = anim::ease_out((t / 0.6).min(1.0));
    p.circle_filled(center, radius, color.gamma_multiply(0.16 * ring));
    let n = 48;
    let pts: Vec<Pos2> = (0..=((n as f32 * ring) as usize))
        .map(|i| {
            let a = -std::f32::consts::FRAC_PI_2 + i as f32 / n as f32 * std::f32::consts::TAU;
            center + vec2(a.cos(), a.sin()) * radius
        })
        .collect();
    if pts.len() > 1 {
        p.add(egui::Shape::line(pts, Stroke::new(2.5, color)));
    }
    let tick = anim::ease_out(((t - 0.45) / 0.55).clamp(0.0, 1.0));
    if tick > 0.0 {
        let a = center + vec2(-radius * 0.38, radius * 0.02);
        let b = center + vec2(-radius * 0.1, radius * 0.3);
        let c = center + vec2(radius * 0.42, -radius * 0.28);
        let first = (tick / 0.4).min(1.0);
        let mut line = vec![a, a + (b - a) * first];
        if tick > 0.4 {
            let second = (tick - 0.4) / 0.6;
            line.push(b + (c - b) * second);
        }
        p.add(egui::Shape::line(line, Stroke::new(3.0, color)));
    }
}

/// Step list: a dot that pulses while a step runs, a check mark that draws
/// itself when the step is done, a red cross on an error.
pub struct StepView<'a> {
    pub phases: &'a [Phase],
    pub states: &'a dyn Fn(Phase) -> (State, &'a str, f64),
    pub uninstall: bool,
}

impl StepView<'_> {
    pub fn show(&self, ui: &mut Ui) {
        let now = ui.input(|i| i.time);
        let ctx = ui.ctx().clone();
        for (i, phase) in self.phases.iter().enumerate() {
            let (state, detail, changed) = (self.states)(*phase);
            let (rect, resp) =
                ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::hover());
            let c = pos2(rect.min.x + 14.0, rect.min.y + 13.0);
            let p = ui.painter();
            if i + 1 < self.phases.len() {
                let done = matches!(state, State::Done);
                p.line_segment(
                    [c + vec2(0.0, 11.0), pos2(c.x, rect.max.y + 2.0)],
                    Stroke::new(
                        1.5,
                        if done {
                            theme::success().gamma_multiply(0.5)
                        } else {
                            theme::border()
                        },
                    ),
                );
            }
            match state {
                State::Pending => {
                    p.circle_stroke(c, 7.0, Stroke::new(1.5, theme::border()));
                }
                State::Running => {
                    ctx.request_repaint();
                    p.circle_filled(c, 9.0, theme::accent().gamma_multiply(0.22));
                    p.circle_filled(
                        c,
                        4.5,
                        theme::accent().gamma_multiply(0.4 + 0.6 * anim::pulse(now)),
                    );
                }
                State::Done => {
                    let t = anim::progress(changed, now, anim::dur::D3);
                    anim::keep_running(&ctx, t);
                    check_mark(ui, c, 9.0, t, theme::success());
                }
                State::Failed => {
                    p.circle_filled(c, 9.0, theme::danger().gamma_multiply(0.2));
                    let s = 3.6;
                    for (a, b) in [(vec2(-s, -s), vec2(s, s)), (vec2(-s, s), vec2(s, -s))] {
                        p.line_segment([c + a, c + b], Stroke::new(2.0, theme::danger()));
                    }
                }
            }
            let title_color = match state {
                State::Pending => theme::muted(),
                State::Failed => theme::danger(),
                _ => theme::text(),
            };
            let title = phase.title(self.uninstall);
            p.text(
                pos2(rect.min.x + 36.0, rect.min.y + 13.0),
                Align2::LEFT_CENTER,
                title,
                FontId::proportional(14.0),
                title_color,
            );
            if !detail.is_empty() && state != State::Pending {
                let font = FontId::proportional(12.0);
                let shown = elide(ui, detail, &font, rect.width() - 40.0);
                p.text(
                    pos2(rect.min.x + 36.0, rect.min.y + 30.0),
                    Align2::LEFT_CENTER,
                    shown,
                    font,
                    if state == State::Failed {
                        theme::danger()
                    } else {
                        theme::muted()
                    },
                );
            }
            let s = match state {
                State::Pending => "pending",
                State::Running => "running",
                State::Done => "done",
                State::Failed => "failed",
            };
            describe(&resp, Role::Label, &format!("{title}: {s}"));
        }
    }
}

/// Shortens text with "…" in the middle so it fits in `max` points
/// (for paths, start and end stay readable).
pub fn elide(ui: &Ui, text: &str, font: &FontId, max: f32) -> String {
    let width = |t: &str| {
        ui.fonts_mut(|f| {
            f.layout_no_wrap(t.to_string(), font.clone(), theme::text())
                .size()
                .x
        })
    };
    if width(text) <= max {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut keep = chars.len();
    while keep > 4 {
        keep -= 1;
        let head = keep / 2;
        let tail = keep - head;
        let t: String = chars[..head]
            .iter()
            .chain(['…'].iter())
            .chain(chars[chars.len() - tail..].iter())
            .collect();
        if width(&t) <= max {
            return t;
        }
    }
    "…".into()
}

/// Progress bar that glides to its target.
pub fn progress_bar(ui: &mut Ui, glide: &mut anim::Glide, target: f32, failed: bool) {
    let now = ui.input(|i| i.time);
    let v = glide.value(target, now).clamp(0.0, 1.0);
    if glide.moving(now) {
        ui.ctx().request_repaint();
    }
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 4.0), Sense::hover());
    ui.painter().rect_filled(rect, 2.0, theme::selected());
    let fill = Rect::from_min_size(rect.min, vec2(rect.width() * v, rect.height()));
    let color = if failed {
        theme::danger()
    } else {
        theme::accent()
    };
    ui.painter().rect_filled(fill, 2.0, color);
}

/// Row of right-aligned buttons at the bottom of the content.
pub fn footer<R>(ui: &mut Ui, area: Rect, add: impl FnOnce(&mut Ui) -> R) -> R {
    let row = Rect::from_min_max(
        pos2(area.min.x, area.max.y - BUTTON_H - 22.0),
        pos2(area.max.x - 26.0, area.max.y - 22.0),
    );
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(row)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            add(ui)
        },
    )
    .inner
}

/// Content centered at a fixed width.
pub fn column<R>(ui: &mut Ui, area: Rect, top: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let w = CONTENT_W.min(area.width() - 48.0);
    let r = Rect::from_min_max(
        pos2(area.center().x - w / 2.0, area.min.y + top),
        pos2(area.center().x + w / 2.0, area.max.y - BUTTON_H - 40.0),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| {
        ui.spacing_mut().item_spacing.y = 8.0;
        add(ui)
    })
    .inner
}

/// Notice in a color (error, warning).
pub fn banner(ui: &mut Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.14))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.5)))
        .corner_radius(theme::RADIUS)
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(
                egui::Label::new(egui::RichText::new(text).color(theme::text()).size(13.0)).wrap(),
            );
        });
}

/// One centered sentence in a muted color.
pub fn line(ui: &mut Ui, text: &str) {
    ui.vertical_centered(|ui| {
        ui.add(egui::Label::new(egui::RichText::new(text).size(14.0).color(theme::muted())).wrap());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_are_parsed_strictly() {
        assert_eq!(parse_pos("-1600,140"), Some([-1600.0, 140.0]));
        assert!(parse_pos("1,2,3").is_none() && parse_pos("x,1").is_none());
    }

    #[test]
    fn the_light_runs_along_the_border() {
        let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(100.0, 50.0));
        assert_eq!(perimeter(r, 0.0), pos2(0.0, 0.0));
        assert_eq!(perimeter(r, 100.0), pos2(100.0, 0.0));
        assert_eq!(perimeter(r, 150.0), pos2(100.0, 50.0));
        assert_eq!(perimeter(r, 250.0), pos2(0.0, 50.0));
        assert_eq!(perimeter(r, 300.0), pos2(0.0, 0.0), "once around");
    }

    #[test]
    fn the_logo_draws_its_parts_one_after_another() {
        let a = logo_progress(0.0);
        assert_eq!((a.tile, a.chevron, a.cursor), (0.0, 0.0, 0.0));
        let b = logo_progress(0.4);
        assert!(b.tile > 0.9 && b.chevron > 0.0 && b.cursor == 0.0);
        let c = logo_progress(3.0);
        assert_eq!((c.tile, c.chevron, c.cursor), (1.0, 1.0, 1.0));
    }
}
