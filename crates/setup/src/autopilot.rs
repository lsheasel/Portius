//! Development only: drives a program through its screens without clicks and
//! saves screenshots to `PORTIUS_SETUP_AUTOPILOT=<folder>`. Together with
//! `PORTIUS_SETUP_ROOT` this changes nothing on the system.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use eframe::egui;

/// One step: wait until `ready` holds (and at least `after` seconds have
/// passed since the last step), then take a screenshot or run an action.
pub struct Step<A> {
    pub after: f64,
    pub ready: fn(&A) -> bool,
    pub action: Action<A>,
}

pub enum Action<A> {
    Shot(&'static str),
    Do(fn(&mut A, &egui::Ui)),
    Close,
}

pub struct Auto<A> {
    pub inner: A,
    draw: fn(&mut A, &mut egui::Ui),
    steps: Vec<Step<A>>,
    i: usize,
    last: f64,
    out: PathBuf,
    pending: Option<Arc<AtomicBool>>,
    /// Frames for a GIF (PORTIUS_SETUP_RECORD=<name>)
    clip: Option<String>,
    clip_start: f64,
    clip_frame: u32,
    clock: FixedClock,
}

/// Folder for the screenshots when the autopilot is on.
pub fn out_dir() -> Option<PathBuf> {
    std::env::var_os("PORTIUS_SETUP_AUTOPILOT").map(PathBuf::from)
}

impl<A> Auto<A> {
    pub fn new(
        inner: A,
        draw: fn(&mut A, &mut egui::Ui),
        steps: Vec<Step<A>>,
        out: PathBuf,
    ) -> Self {
        let _ = std::fs::create_dir_all(&out);
        Self {
            inner,
            draw,
            steps,
            i: 0,
            last: 0.0,
            out,
            pending: None,
            clip: std::env::var("PORTIUS_SETUP_RECORD")
                .ok()
                .filter(|c| !c.is_empty()),
            clip_start: -1.0,
            clip_frame: 0,
            clock: FixedClock::default(),
        }
    }
}

/// While recording, time moves in fixed steps of 1/50 s per frame, however
/// long saving a frame takes. That keeps clips smooth.
#[derive(Default)]
pub struct FixedClock {
    offset: f64,
    last: f64,
}

impl FixedClock {
    pub fn apply(&mut self, raw: &mut egui::RawInput, fixed: bool) {
        let Some(real) = raw.time else { return };
        let t = if fixed {
            self.last + 1.0 / 50.0
        } else {
            (real + self.offset).max(self.last)
        };
        self.offset = t - real;
        self.last = t;
        raw.time = Some(t);
        if fixed {
            raw.predicted_dt = 1.0 / 50.0;
        }
    }
}

impl<A> eframe::App for Auto<A> {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.clock.apply(raw, self.clip.is_some());
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        (self.draw)(&mut self.inner, ui);
        let ctx = ui.ctx().clone();
        ctx.request_repaint();
        let now = ui.input(|i| i.time);
        if self.last == 0.0 {
            self.last = now;
        }
        if let Some(name) = &self.clip {
            if self.clip_start < 0.0 {
                self.clip_start = now;
            }
            let path = self.out.join(format!(
                "{name}-{:04}-{:05}ms.bmp",
                self.clip_frame,
                ((now - self.clip_start) * 1000.0) as u32
            ));
            self.clip_frame += 1;
            ctx.request_screenshot(move |img| {
                let _ = write_bmp(&path, &img);
            });
        }
        if let Some(p) = &self.pending {
            if p.load(Ordering::SeqCst) {
                self.pending = None;
                self.i += 1;
                self.last = now;
            }
            return;
        }
        let Some(step) = self.steps.get(self.i) else {
            return;
        };
        if now - self.last < step.after || !(step.ready)(&self.inner) {
            return;
        }
        match &step.action {
            Action::Shot(name) => {
                let path = self.out.join(format!("{name}.bmp"));
                let done = Arc::new(AtomicBool::new(false));
                let flag = done.clone();
                ctx.request_screenshot(move |img| {
                    let _ = write_bmp(&path, &img);
                    flag.store(true, Ordering::SeqCst);
                });
                self.pending = Some(done);
            }
            Action::Do(f) => {
                f(&mut self.inner, ui);
                self.i += 1;
                self.last = now;
            }
            Action::Close => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                self.i += 1;
            }
        }
    }
}

fn write_bmp(path: &std::path::Path, img: &egui::ColorImage) -> std::io::Result<()> {
    let [w, h] = img.resolution();
    let data_len = w * h * 4;
    let mut out = Vec::with_capacity(54 + data_len);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&((54 + data_len) as u32).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    // Negative height: rows from top to bottom, as egui delivers them
    out.extend_from_slice(&(-(h as i32)).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&(data_len as u32).to_le_bytes());
    out.extend_from_slice(&[0; 16]);
    for p in img.pixels() {
        out.extend_from_slice(&[p.b(), p.g(), p.r(), 255]);
    }
    std::fs::write(path, out)
}
