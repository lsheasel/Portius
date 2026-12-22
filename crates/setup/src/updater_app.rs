//! The updater looks in the update folder (the one the app was last installed
//! from) for a newer setup. No server, no internet: new setups sit there locally.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use eframe::egui::{self, RichText, Ui, vec2};
use portius_core::update::{Found, Manifest, newer_setups};

use crate::flow::Os;
use crate::system;
use crate::ui::{self, Greeting, LogoIntro};
use crate::{anim, theme};

/// "Search" for at least this long so the moment stays readable.
const MIN_CHECK: f64 = 0.9;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Screen {
    Checking,
    UpToDate,
    Found(Found),
    /// No update folder known, or it is missing
    NoSource,
    NotInstalled,
    Starting,
    /// The setup did not start (with the reason)
    StartFailed(String),
}

pub struct UpdaterApp {
    os: Arc<dyn Os>,
    /// Folder of the installed app
    dir: PathBuf,
    pub manifest: Option<Manifest>,
    pub screen: Screen,
    since: f64,
    logo: LogoIntro,
    rx: Option<Receiver<Vec<Found>>>,
    result: Option<Vec<Found>>,
    /// Newer setups not tried yet, the newest first
    candidates: Vec<Found>,
    pub source_input: String,
    editing: bool,
    pub error: Option<String>,
}

impl UpdaterApp {
    pub fn new(os: Arc<dyn Os>, dir: PathBuf) -> Self {
        let manifest = Manifest::read(&dir);
        let source_input = manifest
            .as_ref()
            .and_then(|m| m.source.clone())
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let screen = if manifest.is_some() {
            Screen::Checking
        } else {
            Screen::NotInstalled
        };
        Self {
            os,
            dir,
            manifest,
            screen,
            since: 0.0,
            logo: LogoIntro::default(),
            rx: None,
            result: None,
            candidates: Vec::new(),
            source_input,
            editing: false,
            error: None,
        }
    }

    fn go(&mut self, ui: &Ui, s: Screen) {
        self.screen = s;
        self.since = ui.input(|i| i.time);
    }

    fn source(&self) -> Option<PathBuf> {
        self.manifest.as_ref().and_then(|m| m.source.clone())
    }

    fn check(&mut self, ui: &Ui) {
        let Some(m) = &self.manifest else { return };
        let Some(src) = self.source().filter(|s| s.is_dir()) else {
            self.go(ui, Screen::NoSource);
            return;
        };
        let current = m.version.clone();
        let (tx, rx) = channel();
        let ctx = ui.ctx().clone();
        std::thread::spawn(move || {
            let _ = tx.send(newer_setups(&src, &current));
            ctx.request_repaint();
        });
        self.rx = Some(rx);
        self.result = None;
        self.go(ui, Screen::Checking);
    }

    /// Remember a new update folder and search again.
    fn set_source(&mut self, ui: &Ui) {
        let p = PathBuf::from(self.source_input.trim().trim_matches('"'));
        if !p.is_dir() {
            self.error = Some("This folder doesn't exist.".into());
            return;
        }
        self.error = None;
        if let Some(m) = &mut self.manifest {
            m.source = Some(p);
            if let Err(e) = m.write(&self.dir) {
                self.error = Some(format!("Saving failed: {e}"));
                return;
            }
        }
        self.editing = false;
        self.check(ui);
    }

    pub fn ui(&mut self, ui: &mut Ui) {
        let now = ui.input(|i| i.time);
        if self.since == 0.0 {
            self.since = now;
            if self.screen == Screen::Checking {
                self.check(ui);
            }
        }
        if let Some(rx) = &self.rx
            && let Ok(r) = rx.try_recv()
        {
            self.result = Some(r);
            self.rx = None;
        }
        if self.screen == Screen::Checking
            && let Some(r) = self.result.clone()
            && now - self.since >= MIN_CHECK
        {
            self.candidates = r;
            match self.candidates.first().cloned() {
                Some(f) => self.go(ui, Screen::Found(f)),
                None => self.go(ui, Screen::UpToDate),
            }
        } else if self.screen == Screen::Checking {
            ui.ctx().request_repaint();
        }
        let area = ui::shell(ui, "Portius Updater", now);
        let since = self.since;
        let ctx = ui.ctx().clone();
        let installed = self
            .manifest
            .as_ref()
            .map(|m| m.version.clone())
            .unwrap_or_default();
        let source_shown = self
            .source()
            .map(|p| system::display_path(&p))
            .unwrap_or_else(|| "none".into());
        let screen = self.screen.clone();
        let mut card_rect = egui::Rect::NOTHING;
        ui::column(ui, area, 6.0, |ui| match &screen {
            Screen::Checking => {
                self.logo.show(ui, 72.0, since);
                ui.add_space(8.0);
                Greeting {
                    words: &["Checking", "for", "updates"],
                    em: Some(2),
                    size: 30.0,
                }
                .show(ui, since + 0.3);
                let (r, _) = ui::card(ui, |ui| {
                    ui.label(
                        RichText::new("Update folder")
                            .size(12.5)
                            .color(theme::muted()),
                    );
                    ui.add(egui::Label::new(RichText::new(&source_shown).size(14.0)).truncate());
                });
                card_rect = r;
            }
            Screen::UpToDate | Screen::NoSource => {
                let (rect, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 84.0), egui::Sense::hover());
                if screen == Screen::UpToDate {
                    let t = anim::progress(since, ui.input(|i| i.time), anim::dur::D5);
                    anim::keep_running(&ctx, t);
                    ui::check_mark(ui, rect.center(), 32.0, t, theme::success());
                    Greeting {
                        words: &["You're", "up to date"],
                        em: Some(1),
                        size: 30.0,
                    }
                    .show(ui, since + 0.3);
                    ui::line(
                        ui,
                        &format!("Version {installed} is the newest in the update folder."),
                    );
                } else {
                    Greeting {
                        words: &["No", "update folder"],
                        em: Some(1),
                        size: 30.0,
                    }
                    .show(ui, since);
                    ui::line(ui, "Put new setups in a folder and choose it here.");
                }
                ui.add_space(10.0);
                ui::card(ui, |ui| {
                    ui.label(
                        RichText::new("Update folder")
                            .size(12.5)
                            .color(theme::muted()),
                    );
                    if self.editing || screen == Screen::NoSource {
                        let r = ui::field(ui, &mut self.source_input, "e.g. C:\\Builds\\Portius");
                        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            self.set_source(ui);
                        }
                    } else {
                        ui.allocate_ui_with_layout(
                            vec2(ui.available_width(), 24.0),
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                let r = ui.link("Change");
                                ui::describe(&r, egui::Role::Button, "Change folder");
                                if r.clicked() {
                                    self.editing = true;
                                }
                                ui.with_layout(
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&source_shown).size(14.0),
                                            )
                                            .truncate(),
                                        );
                                    },
                                );
                            },
                        );
                    }
                });
                if let Some(e) = &self.error {
                    ui::banner(ui, e, theme::danger());
                }
            }
            Screen::Found(f) => {
                self.logo.show(ui, 72.0, since - 2.0);
                ui.add_space(6.0);
                Greeting {
                    words: &["Version", &f.version, "is", "here"],
                    em: Some(1),
                    size: 30.0,
                }
                .show(ui, since);
                let t = ui::enter(&ctx, since, 0.4, anim::dur::D4);
                ui::rising(ui, t, anim::rise::SMALL, |ui| {
                    ui::line(
                        ui,
                        &format!("Version {installed} is installed. Your vault and settings stay."),
                    );
                    ui.add_space(10.0);
                    let (r, _) = ui::card(ui, |ui| {
                        ui.label(RichText::new("Setup").size(12.5).color(theme::muted()));
                        let name = f
                            .path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default();
                        ui.label(RichText::new(name).size(14.0));
                        ui.label(
                            RichText::new(system::display_path(f.path.parent().unwrap_or(&f.path)))
                                .size(12.0)
                                .color(theme::muted()),
                        );
                    });
                    card_rect = r;
                });
            }
            Screen::NotInstalled => {
                self.logo.show(ui, 72.0, since);
                Greeting {
                    words: &["Not", "installed"],
                    em: Some(1),
                    size: 30.0,
                }
                .show(ui, since + 0.3);
                ui::line(
                    ui,
                    "The updater belongs in the Portius program folder. Please run the setup first.",
                );
            }
            Screen::StartFailed(e) => {
                Greeting {
                    words: &["Could not", "start", "the update"],
                    em: Some(1),
                    size: 30.0,
                }
                .show(ui, since);
                ui::line(
                    ui,
                    "The setup may be damaged or still being copied. Nothing was changed.",
                );
                ui.add_space(10.0);
                ui::banner(ui, e, theme::danger());
                if let Some(next) = self.candidates.first() {
                    ui.add_space(6.0);
                    ui::line(
                        ui,
                        &format!("Version {} is also in the update folder.", next.version),
                    );
                }
            }
            Screen::Starting => {
                self.logo.show(ui, 72.0, since - 2.0);
                Greeting {
                    words: &["The", "setup", "takes over"],
                    em: Some(1),
                    size: 30.0,
                }
                .show(ui, since);
                ui::line(ui, "It closes the app, updates it and opens it again.");
            }
        });
        match &screen {
            Screen::Checking => {
                let t = ((now - since) / MIN_CHECK.max(0.1)) as f32 * 0.9;
                ui::light_run(ui, card_rect.expand(3.0), t.min(0.99));
            }
            Screen::Found(f) => {
                // The update is waiting for you: a light runs once around the card
                let t = ((now - since - 0.6) / anim::dur::D5) as f32;
                ui::light_run(ui, card_rect.expand(3.0), t);
                if t < 1.0 {
                    ctx.request_repaint();
                }
                let f = f.clone();
                let mut go = false;
                let mut later = false;
                ui::footer(ui, area, |ui| {
                    go = ui::button(ui, "Update now", 0, true).clicked();
                    later = ui::button(ui, "Later", 1, true).clicked();
                });
                if go {
                    match self.os.launch(&f.path, &["--update"]) {
                        Ok(()) => {
                            // Close at once: the setup replaces this program next
                            self.go(ui, Screen::Starting);
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        Err(e) => {
                            self.candidates.retain(|c| *c != f);
                            let name = f.path.file_name().unwrap_or_default().to_string_lossy();
                            self.go(ui, Screen::StartFailed(format!("{name}: {e}")));
                        }
                    }
                }
                if later {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            Screen::UpToDate | Screen::NoSource => {
                let mut again = false;
                let mut close = false;
                let mut apply = false;
                let editing = self.editing || screen == Screen::NoSource;
                ui::footer(ui, area, |ui| {
                    close = ui::button(ui, "Close", if editing { 1 } else { 0 }, true).clicked();
                    if editing {
                        apply = ui::button(ui, "Apply", 0, true).clicked();
                    } else {
                        again = ui::button(ui, "Search again", 1, true).clicked();
                    }
                });
                if apply {
                    self.set_source(ui);
                }
                if again {
                    self.check(ui);
                }
                if close {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            Screen::NotInstalled => {
                let mut close = false;
                ui::footer(ui, area, |ui| {
                    close = ui::button(ui, "Close", 0, true).clicked();
                });
                if close {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            Screen::StartFailed(_) => {
                let next = self.candidates.first().cloned();
                let mut try_next = false;
                let mut again = false;
                let mut close = false;
                ui::footer(ui, area, |ui| {
                    match &next {
                        Some(n) => {
                            try_next =
                                ui::button(ui, &format!("Try {}", n.version), 0, true).clicked();
                        }
                        None => again = ui::button(ui, "Search again", 0, true).clicked(),
                    }
                    close = ui::button(ui, "Close", 1, true).clicked();
                });
                if let Some(n) = next.filter(|_| try_next) {
                    self.go(ui, Screen::Found(n));
                }
                if again {
                    self.check(ui);
                }
                if close {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            Screen::Starting => {}
        }
    }
}

impl eframe::App for UpdaterApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        UpdaterApp::ui(self, ui);
    }
}
