//! The uninstaller. It runs from a temp folder (see bin/uninstall.rs) so it
//! can empty the program folder completely.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use eframe::egui::{self, RichText, Ui, vec2};

use crate::flow::{self, Event, Os, Phase, Removal, State, UNINSTALL_PHASES};
use crate::system::{self, APP_EXE, Places};
use crate::ui::{self, Greeting, LogoIntro, StepView};
use crate::{anim, theme};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Confirm,
    AppOpen,
    Removing,
    Done,
    Failed,
}

pub struct UninstallApp {
    places: Places,
    os: Arc<dyn Os>,
    pub dir: PathBuf,
    pub remove_data: bool,
    pub screen: Screen,
    since: f64,
    logo: LogoIntro,
    rx: Option<Receiver<Event>>,
    steps: HashMap<Phase, (State, String, f64)>,
    pub error: Option<String>,
    glide: anim::Glide,
    closing: Option<f64>,
    done_at: Option<f64>,
    /// Pause after each step (only for autopilot screenshots)
    pub pace: std::time::Duration,
}

impl UninstallApp {
    pub fn new(places: Places, os: Arc<dyn Os>, dir: PathBuf) -> Self {
        Self {
            places,
            os,
            dir,
            remove_data: false,
            screen: Screen::Confirm,
            since: 0.0,
            logo: LogoIntro::default(),
            rx: None,
            steps: HashMap::new(),
            error: None,
            glide: anim::Glide::default(),
            closing: None,
            done_at: None,
            pace: std::time::Duration::ZERO,
        }
    }

    fn go(&mut self, ui: &Ui, s: Screen) {
        self.screen = s;
        self.since = ui.input(|i| i.time);
    }

    pub fn start(&mut self, ui: &Ui) {
        if !self.os.running(&self.dir.join(APP_EXE)).is_empty() {
            self.go(ui, Screen::AppOpen);
            return;
        }
        self.steps.clear();
        let (tx, rx) = channel();
        let req = Removal {
            dir: self.dir.clone(),
            remove_data: self.remove_data,
        };
        let (os, places) = (self.os.clone(), self.places.clone());
        let ctx = ui.ctx().clone();
        let pace = self.pace;
        std::thread::spawn(move || {
            let _ = flow::uninstall(&*os, &places, &req, &mut |e| {
                let _ = tx.send(e);
                ctx.request_repaint();
                std::thread::sleep(pace);
            });
        });
        self.rx = Some(rx);
        self.glide = anim::Glide::default();
        self.go(ui, Screen::Removing);
    }

    fn pump(&mut self, ui: &Ui) {
        let now = ui.input(|i| i.time);
        let Some(rx) = &self.rx else { return };
        while let Ok(e) = rx.try_recv() {
            let at = match self.steps.get(&e.phase) {
                Some((s, _, at)) if *s == e.state => *at,
                _ => now,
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
            self.done_at.get_or_insert(now);
        }
    }

    pub fn ui(&mut self, ui: &mut Ui) {
        let now = ui.input(|i| i.time);
        if self.since == 0.0 {
            self.since = now;
        }
        self.pump(ui);
        if let Some(at) = self.done_at
            && self.screen == Screen::Removing
            && now - at > 0.9
        {
            self.go(ui, Screen::Done);
        }
        let area = ui::shell(ui, "Uninstall Portius", now);
        match self.screen {
            Screen::Confirm => self.confirm(ui, area),
            Screen::AppOpen => self.app_open(ui, area, now),
            Screen::Removing | Screen::Failed => self.removing(ui, area, now),
            Screen::Done => self.done(ui, area, now),
        }
    }

    fn confirm(&mut self, ui: &mut Ui, area: egui::Rect) {
        let since = self.since;
        let ctx = ui.ctx().clone();
        ui::column(ui, area, 6.0, |ui| {
            self.logo.show(ui, 72.0, since);
            ui.add_space(6.0);
            Greeting {
                words: &["Uninstall", "Portius?"],
                em: Some(1),
                size: 30.0,
            }
            .show(ui, since + 0.55);
            let t = ui::enter(&ctx, since, 0.85, anim::dur::D4);
            ui::rising(ui, t, anim::rise::SMALL, |ui| {
                ui::line(
                    ui,
                    "The app, its shortcuts and its entry under Apps & Features will be removed.",
                );
                ui.add_space(14.0);
                ui::card(ui, |ui| {
                    ui.label(
                        RichText::new("Installed in")
                            .size(12.5)
                            .color(theme::muted()),
                    );
                    ui.add(
                        egui::Label::new(RichText::new(system::display_path(&self.dir)).size(14.0))
                            .truncate(),
                    );
                    ui.add_space(4.0);
                    ui::switch(
                        ui,
                        &mut self.remove_data,
                        "Also delete vault, logs and settings",
                    );
                    let (text, color) = if self.remove_data {
                        (
                            "All hosts, keys and passwords will be gone. This can't be undone.",
                            theme::danger(),
                        )
                    } else {
                        (
                            "Your data stays. If you install again later, everything will still be there.",
                            theme::muted(),
                        )
                    };
                    ui.label(RichText::new(text).size(12.0).color(color));
                });
            });
        });
        let mut go = false;
        let t = ui::enter(&ctx, since, 1.0, anim::dur::D3);
        ui.scope(|ui| {
            ui.multiply_opacity(t);
            ui::footer(ui, area, |ui| {
                go = ui::button(ui, "Uninstall", 2, true).clicked();
                if ui::button(ui, "Cancel", 1, true).clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
        });
        if go {
            self.start(ui);
        }
    }

    fn app_open(&mut self, ui: &mut Ui, area: egui::Rect, now: f64) {
        let pids = self.os.running(&self.dir.join(APP_EXE));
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
            ui::line(ui, "To uninstall, the app has to be closed.");
            if self.closing.is_some() && !waiting {
                ui::banner(
                    ui,
                    "The app didn't close. Please close it yourself, then try again.",
                    theme::warning(),
                );
            }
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
            self.go(ui, Screen::Confirm);
        }
    }

    fn removing(&mut self, ui: &mut Ui, area: egui::Rect, now: f64) {
        let since = self.since;
        let ctx = ui.ctx().clone();
        let failed = self.screen == Screen::Failed;
        let done = UNINSTALL_PHASES
            .iter()
            .filter(|p| self.steps.get(p).is_some_and(|s| s.0 == State::Done))
            .count();
        let target = done as f32 / UNINSTALL_PHASES.len() as f32;
        let steps = &self.steps;
        let lookup = |p: Phase| -> (State, &str, f64) {
            match steps.get(&p) {
                Some((s, d, at)) => (*s, d.as_str(), *at),
                None => (State::Pending, "", 0.0),
            }
        };
        let title: [&str; 2] = if failed {
            ["That", "didn't work"]
        } else {
            ["Portius", "is being uninstalled"]
        };
        let mut card_rect = egui::Rect::NOTHING;
        ui::column(ui, area, 14.0, |ui| {
            Greeting {
                words: &title,
                em: if failed { None } else { Some(0) },
                size: 28.0,
            }
            .show(ui, since);
            ui.add_space(8.0);
            let t = ui::enter(&ctx, since, 0.2, anim::dur::D4);
            ui::rising(ui, t, anim::rise::SMALL, |ui| {
                let (r, _) = ui::card(ui, |ui| {
                    StepView {
                        phases: &UNINSTALL_PHASES,
                        states: &lookup,
                        uninstall: true,
                    }
                    .show(ui);
                });
                card_rect = r;
                ui.add_space(8.0);
                ui::progress_bar(ui, &mut self.glide, target, failed);
            });
        });
        if !failed {
            let t = ((now - since - 0.3) / anim::dur::D5 / 1.6) as f32;
            ui::light_run(ui, card_rect.expand(3.0), t);
            if t < 1.0 {
                ctx.request_repaint();
            }
        } else {
            let mut retry = false;
            let mut close = false;
            ui::footer(ui, area, |ui| {
                retry = ui::button(ui, "Try again", 0, true).clicked();
                close = ui::button(ui, "Close", 1, true).clicked();
            });
            if retry {
                self.done_at = None;
                self.go(ui, Screen::Confirm);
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
        ui::column(ui, area, 30.0, |ui| {
            let (rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 96.0), egui::Sense::hover());
            ui::check_mark(ui, rect.center(), 38.0, t, theme::success());
            ui.add_space(6.0);
            Greeting {
                words: &["Portius", "is", "uninstalled."],
                em: Some(0),
                size: 30.0,
            }
            .show(ui, since + 0.35);
            let t = ui::enter(&ctx, since, 0.7, anim::dur::D4);
            ui::rising(ui, t, anim::rise::SMALL, |ui| {
                let line = if self.remove_data {
                    "The program and your data are gone. Thanks for using Portius."
                } else {
                    "Your data is still here in case you come back. Thanks for using Portius."
                };
                ui::line(ui, line);
            });
        });
        let mut close = false;
        ui::footer(ui, area, |ui| {
            close = ui::button(ui, "Close", 0, true).clicked();
        });
        if close {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

impl eframe::App for UninstallApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        UninstallApp::ui(self, ui);
    }
}
