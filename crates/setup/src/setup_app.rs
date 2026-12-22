//! The setup. With `--update` (from the updater) it starts without asking and
//! the app opens afterwards.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use eframe::egui::{self, RichText, Ui, vec2};

use crate::flow::{self, Event, INSTALL_PHASES, Mode, Os, Payload, Phase, Request, State};
use crate::system::{self, APP_EXE, Entry, Places};
use crate::ui::{self, Greeting, LogoIntro, StepView};
use crate::{anim, theme};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Welcome,
    /// The app is still running and has to close first
    AppOpen,
    Installing,
    Done,
    Failed,
}

pub struct SetupApp {
    payload: Payload,
    places: Places,
    os: Arc<dyn Os>,
    installed: Option<Entry>,
    pub mode: Mode,
    /// An earlier update did not finish: this run repairs it
    pub repair: bool,
    pub dir: String,
    editing_dir: bool,
    pub desktop: bool,
    source: Option<PathBuf>,
    pub screen: Screen,
    since: f64,
    logo: LogoIntro,
    rx: Option<Receiver<Event>>,
    steps: HashMap<Phase, (State, String, f64)>,
    pub error: Option<String>,
    glide: anim::Glide,
    pub open_after: bool,
    /// Started by the updater: install without asking, then open the app
    pub auto: bool,
    /// Since when we have been waiting for the app to close
    closing: Option<f64>,
    done_at: Option<f64>,
    /// Pause after each step (only for autopilot screenshots)
    pub pace: std::time::Duration,
    /// Already finished: after `Close` the window still draws a few frames, and
    /// without this guard the app would be launched more than once.
    finished: bool,
}

impl SetupApp {
    pub fn new(
        payload: Payload,
        places: Places,
        os: Arc<dyn Os>,
        auto: bool,
        source: Option<PathBuf>,
    ) -> Self {
        // A cut-off update can leave the app missing: still the installed one
        let installed = places
            .read_entry()
            .filter(|e| e.dir.join(APP_EXE).is_file() || flow::interrupted(&e.dir));
        let mode = flow::mode_for(payload.version, installed.as_ref());
        let dir = installed
            .as_ref()
            .map(|e| e.dir.clone())
            .unwrap_or_else(|| places.default_dir.clone());
        let repair = flow::interrupted(&dir);
        Self {
            payload,
            places,
            os,
            installed,
            mode,
            repair,
            dir: dir.display().to_string(),
            editing_dir: false,
            // On updates the choice from the first install stays
            desktop: mode == Mode::Install,
            source,
            screen: Screen::Welcome,
            since: 0.0,
            logo: LogoIntro::default(),
            rx: None,
            steps: HashMap::new(),
            error: None,
            glide: anim::Glide::default(),
            open_after: true,
            auto: auto && mode != Mode::Install,
            closing: None,
            done_at: None,
            pace: std::time::Duration::ZERO,
            finished: false,
        }
    }

    fn go(&mut self, ui: &Ui, screen: Screen) {
        self.screen = screen;
        self.since = ui.input(|i| i.time);
    }

    fn app_exe(&self) -> PathBuf {
        PathBuf::from(self.dir.trim()).join(APP_EXE)
    }

    /// Checks the folder and whether the app runs, then starts.
    pub fn start(&mut self, ui: &Ui) {
        let dir = PathBuf::from(self.dir.trim().trim_matches('"'));
        if let Err(e) = flow::check_dir(&dir) {
            self.error = Some(e);
            return;
        }
        self.error = None;
        if !self.os.running(&dir.join(APP_EXE)).is_empty() {
            self.go(ui, Screen::AppOpen);
            return;
        }
        self.steps.clear();
        let (tx, rx) = channel();
        let req = Request {
            dir,
            desktop: self.desktop,
            source: self.source.clone(),
            mode: self.mode,
        };
        let (os, places, payload) = (self.os.clone(), self.places.clone(), self.payload);
        let ctx = ui.ctx().clone();
        let pace = self.pace;
        std::thread::spawn(move || {
            let _ = flow::install(&*os, &places, &payload, &req, &mut |e| {
                let _ = tx.send(e);
                ctx.request_repaint();
                std::thread::sleep(pace);
            });
        });
        self.rx = Some(rx);
        self.glide = anim::Glide::default();
        self.go(ui, Screen::Installing);
    }

    fn pump(&mut self, ui: &Ui) {
        let now = ui.input(|i| i.time);
        let Some(rx) = &self.rx else { return };
        while let Ok(e) = rx.try_recv() {
            let changed = self
                .steps
                .get(&e.phase)
                .is_none_or(|(s, _, _)| *s != e.state);
            let at = if changed {
                now
            } else {
                self.steps.get(&e.phase).map(|x| x.2).unwrap_or(now)
            };
            if e.state == State::Failed {
                self.error = Some(e.detail.clone());
            }
            self.steps.insert(e.phase, (e.state, e.detail, at));
        }
        if self.steps.values().any(|s| s.0 == State::Failed) {
            self.rx = None;
            self.go(ui, Screen::Failed);
        } else if self
            .steps
            .get(&Phase::Done)
            .is_some_and(|s| s.0 == State::Done)
        {
            self.rx = None;
            // Leave the steps up for a moment, then show "ready"
            if self.done_at.is_none() {
                self.done_at = Some(now);
            }
        }
    }

    fn finish(&mut self, ui: &Ui) {
        if std::mem::replace(&mut self.finished, true) {
            return;
        }
        if self.open_after {
            let _ = self.os.launch(&self.app_exe(), &[]);
        }
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn welcome_text(&self) -> (Vec<&'static str>, Option<usize>, String) {
        let old = self
            .installed
            .as_ref()
            .map(|e| e.version.clone())
            .unwrap_or_default();
        let v = self.payload.version;
        if self.repair {
            return (
                vec!["Let's", "repair", "Portius"],
                Some(1),
                "An earlier update did not finish. The setup puts every file back in place; your vault stays as it is.".into(),
            );
        }
        match self.mode {
            Mode::Install => (
                vec!["Welcome", "to", "Portius"],
                Some(2),
                "Your servers, keys and commands in one place, encrypted on this computer.".into(),
            ),
            Mode::Update => (
                vec!["A", "new", "version", "is", "here"],
                Some(2),
                format!("Version {old} is installed. Your vault and settings stay as they are."),
            ),
            Mode::Reinstall => (
                vec!["Portius", "is", "already", "here"],
                Some(0),
                format!("Version {v} is already installed. Installing it again repairs it."),
            ),
            Mode::Downgrade => (
                vec!["A", "newer", "version", "is", "installed"],
                Some(2),
                format!(
                    "Version {old} is installed; this setup has the older {v}. If {old} saved your vault in a newer format, {v} will refuse to open it."
                ),
            ),
        }
    }

    fn primary_label(&self) -> String {
        if self.repair {
            return "Repair".into();
        }
        match self.mode {
            Mode::Install => "Install".into(),
            Mode::Update => format!("Update to {}", self.payload.version),
            Mode::Reinstall => "Reinstall".into(),
            Mode::Downgrade => format!("Install {} anyway", self.payload.version),
        }
    }

    pub fn ui(&mut self, ui: &mut Ui) {
        let now = ui.input(|i| i.time);
        if self.since == 0.0 {
            self.since = now;
            if self.auto {
                self.start(ui);
            }
        }
        self.pump(ui);
        if let Some(at) = self.done_at
            && self.screen == Screen::Installing
            && now - at > 0.9
        {
            self.go(ui, Screen::Done);
            if self.auto {
                self.open_after = true;
            }
        }
        let area = ui::shell(ui, "Portius Setup", now);
        match self.screen {
            Screen::Welcome => self.welcome(ui, area),
            Screen::AppOpen => self.app_open(ui, area, now),
            Screen::Installing | Screen::Failed => self.installing(ui, area, now),
            Screen::Done => self.done(ui, area, now),
        }
    }

    fn welcome(&mut self, ui: &mut Ui, area: egui::Rect) {
        let ctx = ui.ctx().clone();
        let since = self.since;
        let (words, em, line) = self.welcome_text();
        let fixed_dir = self.mode != Mode::Install;
        let mut start = false;
        ui::column(ui, area, 6.0, |ui| {
            self.logo.show(ui, 72.0, since);
            ui.add_space(6.0);
            Greeting {
                words: &words,
                em,
                size: 30.0,
            }
            .show(ui, since + 0.55);
            let t = ui::enter(&ctx, since, 0.85, anim::dur::D4);
            ui::rising(ui, t, anim::rise::SMALL, |ui| {
                ui::line(ui, &line);
                ui.add_space(14.0);
                ui::card(ui, |ui| {
                    ui.label(RichText::new("Folder").size(12.5).color(theme::muted()));
                    if self.editing_dir && !fixed_dir {
                        let r = ui::field(ui, &mut self.dir, "Target folder");
                        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            self.editing_dir = false;
                        }
                    } else {
                        // The button on the right first, then the path in the rest (shortened if long)
                        ui.allocate_ui_with_layout(
                            vec2(ui.available_width(), 24.0),
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                if !fixed_dir {
                                    let r = ui.link("Change");
                                    ui::describe(&r, egui::Role::Button, "Change folder");
                                    if r.clicked() {
                                        self.editing_dir = true;
                                    }
                                }
                                let shown = system::display_path(&PathBuf::from(&self.dir));
                                ui.with_layout(
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(shown)
                                                    .size(14.0)
                                                    .color(theme::text()),
                                            )
                                            .truncate(),
                                        );
                                    },
                                );
                            },
                        );
                    }
                    ui.add_space(4.0);
                    if self.mode == Mode::Install {
                        ui::switch(ui, &mut self.desktop, "Desktop shortcut");
                    }
                    ui.label(
                        RichText::new(
                            "Just for you, no admin rights needed. Uninstall it under Apps & Features.",
                        )
                        .size(12.0)
                        .color(theme::muted()),
                    );
                });
                if !self.payload.complete() {
                    ui.add_space(6.0);
                    ui::banner(
                        ui,
                        "This setup does not contain the app (development build). Please build it with tools\\build-setup.ps1.",
                        theme::warning(),
                    );
                }
                if let Some(e) = &self.error {
                    ui.add_space(6.0);
                    ui::banner(ui, e, theme::danger());
                }
            });
        });
        let t = ui::enter(&ctx, since, 1.0, anim::dur::D3);
        ui.scope(|ui| {
            ui.multiply_opacity(t);
            ui::footer(ui, area, |ui| {
                let label = self.primary_label();
                let kind = if self.mode == Mode::Downgrade { 2 } else { 0 };
                start = ui::button(ui, &label, kind, self.payload.complete()).clicked();
                if ui::button(ui, "Cancel", 1, true).clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
        });
        if start {
            self.start(ui);
        }
    }

    fn app_open(&mut self, ui: &mut Ui, area: egui::Rect, now: f64) {
        let exe = self.app_exe();
        let pids = self.os.running(&exe);
        if pids.is_empty() && self.closing.is_some() {
            self.closing = None;
            self.start(ui);
            return;
        }
        let since = self.since;
        let ctx = ui.ctx().clone();
        let waiting = self.closing.is_some_and(|c| now - c < 15.0);
        if waiting {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
        ui::column(ui, area, 40.0, |ui| {
            Greeting {
                words: &["Portius", "is", "open"],
                em: Some(0),
                size: 28.0,
            }
            .show(ui, since);
            let t = ui::enter(&ctx, since, 0.3, anim::dur::D3);
            ui::rising(ui, t, anim::rise::SMALL, |ui| {
                ui::line(
                    ui,
                    "To update, the app has to be closed. This ends open connections; the app asks you first.",
                );
                if self.closing.is_some() && !waiting {
                    ui.add_space(8.0);
                    ui::banner(
                        ui,
                        "The app didn't close. Please close it yourself, then try again.",
                        theme::warning(),
                    );
                }
            });
        });
        let mut close = false;
        let mut back = false;
        ui::footer(ui, area, |ui| {
            let label = if waiting {
                "Closing…"
            } else {
                "Close app and continue"
            };
            close = ui::button(ui, label, 0, !waiting).clicked();
            back = ui::button(ui, "Back", 1, true).clicked();
        });
        if close {
            for pid in pids {
                self.os.close(pid);
            }
            self.closing = Some(now);
        }
        if back {
            self.closing = None;
            self.go(ui, Screen::Welcome);
        }
    }

    fn installing(&mut self, ui: &mut Ui, area: egui::Rect, now: f64) {
        let since = self.since;
        let ctx = ui.ctx().clone();
        let failed = self.screen == Screen::Failed;
        let done_count = INSTALL_PHASES
            .iter()
            .filter(|p| self.steps.get(p).is_some_and(|s| s.0 == State::Done))
            .count();
        let target = done_count as f32 / INSTALL_PHASES.len() as f32;
        let title: [&str; 2] = if self.repair {
            ["Portius", "is being repaired"]
        } else if self.mode == Mode::Update {
            ["Portius", "is being updated"]
        } else {
            ["Portius", "is being installed"]
        };
        let title = if failed {
            ["That", "didn't work"]
        } else {
            title
        };
        let steps = &self.steps;
        let lookup = |p: Phase| -> (State, &str, f64) {
            match steps.get(&p) {
                Some((s, d, at)) => (*s, d.as_str(), *at),
                None => (State::Pending, "", 0.0),
            }
        };
        let mut card_rect = egui::Rect::NOTHING;
        ui::column(ui, area, 24.0, |ui| {
            Greeting {
                words: &title,
                em: if failed { None } else { Some(0) },
                size: 28.0,
            }
            .show(ui, since);
            ui.add_space(10.0);
            let t = ui::enter(&ctx, since, 0.2, anim::dur::D4);
            ui::rising(ui, t, anim::rise::SMALL, |ui| {
                let (r, _) = ui::card(ui, |ui| {
                    StepView {
                        phases: &INSTALL_PHASES,
                        states: &lookup,
                        uninstall: false,
                    }
                    .show(ui);
                });
                card_rect = r;
                ui.add_space(10.0);
                ui::progress_bar(ui, &mut self.glide, target, failed);
            });
        });
        // The one element that waits: a light runs once around the steps
        if !failed {
            let t = ((now - since - 0.3) / anim::dur::D5 / 1.6) as f32;
            ui::light_run(ui, card_rect.expand(3.0), t);
            if t < 1.0 {
                ctx.request_repaint();
            }
        }
        if failed {
            let mut retry = false;
            let mut close = false;
            ui::footer(ui, area, |ui| {
                retry = ui::button(ui, "Try again", 0, true).clicked();
                close = ui::button(ui, "Close", 1, true).clicked();
            });
            if retry {
                self.done_at = None;
                self.go(ui, Screen::Welcome);
            }
            if close {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    fn done(&mut self, ui: &mut Ui, area: egui::Rect, now: f64) {
        let since = self.since;
        let ctx = ui.ctx().clone();
        let t = anim::progress(since, now, anim::dur::D5);
        anim::keep_running(&ctx, t);
        ui::column(ui, area, 20.0, |ui| {
            let (rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 96.0), egui::Sense::hover());
            ui::check_mark(ui, rect.center(), 38.0, t, theme::success());
            ui.add_space(6.0);
            Greeting {
                words: &["Portius", "is", "ready."],
                em: Some(0),
                size: 30.0,
            }
            .show(ui, since + 0.35);
            let t = ui::enter(&ctx, since, 0.7, anim::dur::D4);
            ui::rising(ui, t, anim::rise::SMALL, |ui| {
                let line = if self.auto {
                    format!(
                        "Updated to {}. The app opens in a moment.",
                        self.payload.version
                    )
                } else if self.mode == Mode::Update {
                    format!(
                        "Updated to {}. You'll find it in the Start menu under Portius.",
                        self.payload.version
                    )
                } else {
                    "You'll find the app in the Start menu. Enjoy.".to_string()
                };
                ui::line(ui, &line);
                ui.add_space(12.0);
                if !self.auto {
                    ui.vertical_centered(|ui| {
                        ui::switch(ui, &mut self.open_after, "Open now");
                    });
                }
            });
        });
        if self.auto && now - since > 1.8 {
            self.finish(ui);
            return;
        }
        let mut finish = false;
        ui::footer(ui, area, |ui| {
            finish = ui::button(ui, "Done", 0, true).clicked();
        });
        if finish {
            self.finish(ui);
        }
    }
}

impl eframe::App for SetupApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        SetupApp::ui(self, ui);
    }
}
