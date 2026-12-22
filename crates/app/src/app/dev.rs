//! Autopilot for screenshots (feature `dev-tools`). Only starts when
//! `PORTIUS_DATA_DIR` points to its own folder, so a real vault is never
//! touched. Images go to `PORTIUS_AUTOPILOT`, optional `TEST_SSH_PASSWORD`
//! and `PORTIUS_DESIGN` (name of an app design).

use super::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

const DEMO_PASSWORD: &str = "only-for-the-autopilot";

pub struct Autopilot {
    out_dir: PathBuf,
    step: usize,
    wait_frames: u32,
    deadline: Option<f64>,
    shot_done: Option<Arc<AtomicBool>>,
    test_password: Option<String>,
    test_host: Option<Id>,
    web01: Option<Id>,
    hold_secs: Option<f64>,
    held: bool,
    /// Record the start animation frame by frame (PORTIUS_RECORD_INTRO)
    record_intro: bool,
    intro_frame: u32,
    /// Frames for GIFs (PORTIUS_RECORD_CLIPS): name of the running clip
    clip: Option<&'static str>,
    clip_start: f64,
    clip_frame: u32,
    record_clips: bool,
    /// Keys for the next frame, as if typed
    pub typing: Vec<egui::Event>,
    pub clock: FixedClock,
}

impl Autopilot {
    pub fn from_env() -> Option<Self> {
        let out = std::env::var_os("PORTIUS_AUTOPILOT")?;
        if std::env::var_os(portius_core::store::DATA_DIR_ENV).is_none() {
            eprintln!("Autopilot refused: PORTIUS_DATA_DIR is not set.");
            return None;
        }
        let out_dir = PathBuf::from(out);
        std::fs::create_dir_all(&out_dir).ok()?;
        Some(Self {
            out_dir,
            step: 0,
            wait_frames: 45,
            deadline: None,
            shot_done: None,
            test_password: std::env::var("TEST_SSH_PASSWORD")
                .ok()
                .filter(|p| !p.is_empty()),
            test_host: None,
            web01: None,
            hold_secs: std::env::var("PORTIUS_AUTOPILOT_HOLD")
                .ok()
                .and_then(|v| v.parse().ok()),
            held: false,
            record_intro: std::env::var_os("PORTIUS_RECORD_INTRO").is_some(),
            intro_frame: 0,
            clip: None,
            clip_start: 0.0,
            clip_frame: 0,
            record_clips: std::env::var_os("PORTIUS_RECORD_CLIPS").is_some(),
            typing: Vec::new(),
            clock: FixedClock::default(),
        })
    }
}

fn shot(ctx: &egui::Context, ap: &mut Autopilot, name: &str) {
    let path = ap.out_dir.join(format!("{name}.bmp"));
    let done = Arc::new(AtomicBool::new(false));
    let flag = done.clone();
    ctx.request_screenshot(move |img| {
        if let Err(e) = write_bmp(&path, &img) {
            eprintln!("Screenshot {path:?} failed: {e}");
        }
        flag.store(true, Ordering::SeqCst);
    });
    ap.shot_done = Some(done);
}

/// About 15 frames per second, named with the time since the clip started.
/// While recording, time moves in fixed steps of 1/50 s per frame, no matter
/// how long saving a frame takes. That keeps clips smooth.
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

/// Is a recording with fixed time steps running right now?
pub fn recording(ap: &Autopilot) -> bool {
    ap.clip.is_some() || (ap.record_intro && ap.step == 0)
}

fn record_clip(ctx: &egui::Context, ap: &mut Autopilot, now: f64) {
    let Some(name) = ap.clip else { return };
    ctx.request_repaint();
    let path = ap.out_dir.join(format!(
        "{name}-{:04}-{:05}ms.bmp",
        ap.clip_frame,
        ((now - ap.clip_start) * 1000.0) as u32
    ));
    ap.clip_frame += 1;
    ctx.request_screenshot(move |img| {
        let _ = write_bmp(&path, &img);
    });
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
    out.extend_from_slice(&(-(h as i32)).to_le_bytes()); // top to bottom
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

fn seed(data: &mut VaultData, test_password: Option<&str>) -> (Id, Option<Id>) {
    let mut prod = Group {
        id: Id::new(),
        name: "Production".into(),
        parent: None,
        settings: Default::default(),
    };
    prod.settings.username = Some("admin".into());
    let customers = Group {
        id: Id::new(),
        name: "Customers".into(),
        parent: None,
        settings: Default::default(),
    };
    let mk = |label: &str, addr: &str, os: OsHint, group: Option<Id>, tags: &[&str]| Host {
        id: Id::new(),
        label: label.into(),
        address: addr.into(),
        group,
        tags: tags.iter().map(|t| t.to_string()).collect(),
        os,
        settings: Default::default(),
        notes: String::new(),
        protocol: Default::default(),
        serial: None,
    };
    let mut web01 = mk(
        "web01",
        "10.10.0.11",
        OsHint::Ubuntu,
        None,
        &["prod", "nginx"],
    );
    web01.settings.username = Some("deploy".into());
    let web_id = web01.id.clone();
    let mut hosts = vec![
        web01,
        mk(
            "db01",
            "10.10.0.21",
            OsHint::Debian,
            None,
            &["prod", "postgres"],
        ),
        mk("backup", "10.10.0.40", OsHint::Alpine, None, &["backup"]),
        mk(
            "app-01",
            "192.168.50.10",
            OsHint::Centos,
            Some(prod.id.clone()),
            &["app"],
        ),
        mk(
            "app-02",
            "192.168.50.11",
            OsHint::Redhat,
            Some(prod.id.clone()),
            &["app"],
        ),
        mk(
            "miller-co",
            "miller.example.com",
            OsHint::Linux,
            Some(customers.id.clone()),
            &["customer"],
        ),
    ];
    for h in hosts.iter_mut().skip(1).take(2) {
        h.settings.username = Some("root".into());
    }
    let mut test_id = None;
    if let Some(pw) = test_password {
        let mut t = mk(
            "Test-SSH-Server",
            "127.0.0.1",
            OsHint::Unknown,
            None,
            &["docker", "test"],
        );
        t.settings.port = Some(2222);
        t.settings.username = Some("tester".into());
        t.settings.password = Some(Secret::new(pw));
        test_id = Some(t.id.clone());
        hosts.insert(0, t);
    }
    data.groups = vec![prod, customers];
    data.hosts = hosts;
    seed_extras(data, test_id.as_ref().unwrap_or(&web_id));
    (web_id, test_id)
}

/// Host on 127.0.0.1 just for one screenshot (not saved).
fn demo_host(ws: &mut Workspace, label: &str, port: u16, user: &str) -> Id {
    let mut h = Host {
        id: Id::new(),
        label: label.into(),
        address: "127.0.0.1".into(),
        group: None,
        tags: Vec::new(),
        os: OsHint::Debian,
        settings: Default::default(),
        notes: String::new(),
        protocol: Default::default(),
        serial: None,
    };
    h.settings.port = Some(port);
    h.settings.username = Some(user.into());
    h.settings.password = Some(Secret::new("only-for-the-screenshot"));
    let id = h.id.clone();
    ws.data.hosts.push(h);
    id
}

/// Keys, identity, snippets, forwards and history for the screenshots.
fn seed_extras(data: &mut VaultData, forward_host: &Id) {
    use portius_core::model::{
        ForwardKind, HistoryEntry, HistoryOutcome, Identity, PortForward, Snippet, SshKey,
    };
    use portius_ssh::keys::{KeyKind, generate};
    for (label, kind) in [
        ("Laptop", KeyKind::Ed25519),
        ("Deploy CI", KeyKind::EcdsaP256),
    ] {
        if let Ok(k) = generate(kind, "demo@shease", None) {
            data.keys.push(SshKey {
                id: Id::new(),
                label: label.into(),
                private_openssh: k.private_openssh,
                public_openssh: k.public_openssh,
                passphrase: None,
                certificate: None,
            });
        }
    }
    data.identities.push(Identity {
        id: Id::new(),
        label: "Deploy".into(),
        username: "deploy".into(),
        password: None,
        key: data.keys.first().map(|k| k.id.clone()),
    });
    for (label, script) in [
        ("Disk space", "df -h"),
        ("Reload services", "sudo systemctl reload nginx"),
        ("Recent logins", "last -n 10"),
        ("Follow logs", "journalctl -f -n 50"),
    ] {
        data.snippets.push(Snippet {
            id: Id::new(),
            label: label.into(),
            script: script.into(),
            package: String::new(),
            targets: Vec::new(),
        });
    }
    data.port_forwards.push(PortForward {
        id: Id::new(),
        label: "SOCKS-Proxy".into(),
        host: forward_host.clone(),
        kind: ForwardKind::Dynamic,
        bind_address: "127.0.0.1".into(),
        bind_port: 11080,
        destination_host: String::new(),
        destination_port: 0,
    });
    data.port_forwards.push(PortForward {
        id: Id::new(),
        label: "Postgres".into(),
        host: forward_host.clone(),
        kind: ForwardKind::Local,
        bind_address: "127.0.0.1".into(),
        bind_port: 15432,
        destination_host: "localhost".into(),
        destination_port: 5432,
    });
    let now = now_unix();
    for (label, ago, ok) in [
        ("web01", 7200, true),
        ("db01", 600, false),
        ("backup", 90_000, true),
    ] {
        data.push_history(HistoryEntry {
            id: Id::new(),
            host: data
                .hosts
                .iter()
                .find(|h| h.label == label)
                .map(|h| h.id.clone()),
            label: label.into(),
            address: data
                .hosts
                .iter()
                .find(|h| h.label == label)
                .map(|h| h.address.clone())
                .unwrap_or_default(),
            port: 22,
            username: "root".into(),
            kind: "ssh".into(),
            started_unix: now - ago,
            ended_unix: Some(now - ago + 1260),
            outcome: if ok {
                HistoryOutcome::Ok
            } else {
                HistoryOutcome::Failed
            },
            error: (!ok).then(|| "Login failed: wrong user, password or key.".into()),
        });
    }
}

/// One step per frame. Called after the normal frame is built.
pub fn step(app: &mut App, ctx: &egui::Context) {
    let Some(ap) = app.dev.as_mut() else { return };
    // Start animation: record it or skip it for the screenshots
    if ap.step == 0
        && let State::Locked(l) = &mut app.state
    {
        if !ap.record_intro {
            l.intro = false;
        } else if l.intro {
            let elapsed = l.shown_at.map(|s| ctx.input(|i| i.time) - s).unwrap_or(0.0);
            if elapsed <= intro::end() + 0.2 {
                let path = ap.out_dir.join(format!(
                    "intro-{:04}-{:04}ms.bmp",
                    ap.intro_frame,
                    (elapsed * 1000.0) as u32
                ));
                ap.intro_frame += 1;
                ctx.request_screenshot(move |img| {
                    let _ = write_bmp(&path, &img);
                });
                ctx.request_repaint();
                return;
            }
            l.intro = false;
        }
    }
    let now = ctx.input(|i| i.time);
    record_clip(ctx, ap, now);
    // Debugging: who asks for new frames during the hold phase?
    if ap.step == 12 && ap.deadline.is_some() && std::env::var_os("PORTIUS_DEBUG_REPAINT").is_some()
    {
        for c in ctx.repaint_causes() {
            println!("Repaint {now:.2}: {}:{} {}", c.file, c.line, c.reason);
        }
    }
    // Hold phase for measuring: do not request repaints, wake up only once at the end
    if ap.step == 12
        && !ap.held
        && let Some(secs) = ap.hold_secs
    {
        match ap.deadline {
            None => {
                println!("Hold phase {secs} s");
                // Measuring aid: size of the font atlas (lives in memory and on the GPU)
                let [w, h] = ctx.fonts(|f| f.font_image_resolution());
                println!("Font atlas: {w} x {h} pixels");
                ap.deadline = Some(now + secs);
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(secs));
                return;
            }
            Some(d) if now < d => {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(d - now));
                return;
            }
            Some(_) => {
                ap.held = true;
                ap.deadline = None;
            }
        }
    }
    ctx.request_repaint();
    if let Some(done) = &ap.shot_done {
        if done.load(Ordering::SeqCst) {
            ap.shot_done = None;
            ap.step += 1;
            ap.wait_frames = 30;
        }
        return;
    }
    if ap.wait_frames > 0 {
        ap.wait_frames -= 1;
        return;
    }
    let timed_out = ap.deadline.is_some_and(|d| now > d);
    let ws = match &mut app.state {
        State::Unlocked(ws) => Some(ws.as_mut()),
        State::Locked(_) => None,
    };
    let next = |ap: &mut Autopilot, frames: u32| {
        ap.step += 1;
        ap.wait_frames = frames;
        ap.deadline = None;
    };

    match (ap.step, ws) {
        (0, None) => shot(ctx, ap, "01-create-vault"),
        (1, None) => {
            let (key, data) = app
                .store
                .create(DEMO_PASSWORD.as_bytes(), KdfParams::MINIMUM)
                .expect("create demo vault (folder must be empty)");
            app.state = State::Unlocked(Box::new(Workspace::new(key, data)));
            // First the empty vault (welcome), then the sample data
            ap.step = 150;
            ap.wait_frames = 60;
        }
        (150, Some(_)) => shot(ctx, ap, "18-welcome"),
        (151, Some(ws)) => {
            let (web, test) = seed(&mut ws.data, ap.test_password.as_deref());
            ws.data.settings.design = std::env::var("PORTIUS_DESIGN").unwrap_or_default();
            ws.data.toggle_favorite(&web);
            if let Some(t) = &test {
                ws.data.toggle_favorite(t);
            }
            ws.save(ctx, &app.store);
            ap.web01 = Some(web);
            ap.test_host = test;
            ap.step = 2;
            ap.wait_frames = 45;
        }
        (2, Some(_)) => shot(ctx, ap, "02-hosts"),
        (3, Some(ws)) => {
            ws.selected = ap.web01.clone();
            ws.open_editor(ap.web01.clone());
            next(ap, 40);
        }
        (4, Some(_)) => shot(ctx, ap, "03-edit-host"),
        (5, Some(ws)) => {
            ws.editor = None;
            ws.palette = Some("app".into());
            // The editor still has to slide out first
            next(ap, 90);
        }
        (6, Some(_)) => shot(ctx, ap, "04-command-palette"),
        (7, Some(ws)) if ap.record_clips && ap.clip.is_none() => {
            let _ = ws;
            ap.clip = Some("connect");
            ap.clip_start = now;
            ap.wait_frames = 40;
        }
        (7, Some(ws)) => {
            ws.palette = None;
            match ap.test_host.clone() {
                Some(id) => {
                    ws.open_session(ctx, &app.rt, &id);
                    next(ap, 0);
                    ap.deadline = Some(now + 15.0);
                }
                None => {
                    eprintln!("No TEST_SSH_PASSWORD: terminal steps skipped.");
                    ap.step = 12;
                }
            }
        }
        (8, Some(ws)) => {
            if ws.prompt.is_some() {
                ap.step += 1;
                // Let the entrance and the light sweep finish (over 1.2 s)
                ap.wait_frames = 90;
            } else if timed_out {
                eprintln!("Host key dialog did not appear.");
                ap.step = 12;
            }
        }
        (9, Some(_)) => shot(ctx, ap, "05-host-key"),
        (10, Some(ws)) => {
            // Like clicking "Trust and connect"
            if let Some(mut p) = ws.prompt.take() {
                ws.data.known_hosts.trust_new(
                    &p.host,
                    p.port,
                    &p.info.algorithm,
                    &p.info.key_base64,
                    now_unix(),
                );
                let saved = ws.save(ctx, &app.store);
                if let Some(r) = p.reply.take() {
                    let _ = r.send(saved);
                }
                println!("Fingerprint in the dialog: {}", p.info.fingerprint);
            }
            let connected = ws
                .tabs
                .iter()
                .any(|t| matches!(t.state(), TabState::Connected));
            if connected {
                let demo = "clear; printf '\\033[1mPortius\\033[0m  \\033[32mgreen\\033[0m \\033[33myellow\\033[0m \\033[34mblue\\033[0m \\033[35mmagenta\\033[0m \\033[36mcyan\\033[0m\\n'; uname -a; echo; ls -la --color=always /etc | head -n 18\n";
                let first = ws.tabs.first().map(|t| t.id);
                if let Some(t) = ws.tabs.first() {
                    t.focused_pane()
                        .handle
                        .send(SessionCommand::Input(demo.as_bytes().to_vec()));
                }
                // Second tab to the same local test server (the key is known now),
                // so the screenshot shows active and inactive tabs.
                if let Some(id) = ap.test_host.clone()
                    && std::env::var_os("PORTIUS_AUTOPILOT_ONE_TAB").is_none()
                {
                    ws.open_session(ctx, &app.rt, &id);
                }
                if let Some(first) = first {
                    ws.active = Active::Tab(first);
                }
                next(ap, 90);
            } else if ap.deadline.is_none() {
                ap.deadline = Some(now + 15.0);
            } else if timed_out {
                eprintln!("The connection was not established.");
                ap.step = 12;
            }
        }
        (11, Some(_)) => shot(ctx, ap, "06-terminal"),
        (12, Some(_)) if ap.clip.is_some() => {
            ap.clip = None;
            ap.wait_frames = 0;
        }
        (12, Some(ws)) if ap.test_host.is_some() && !ws.tabs.is_empty() => {
            let host = ap.test_host.clone();
            for c in [
                "sudo apt update && sudo apt upgrade",
                "sudo journalctl -u nginx --since today",
                "tail -f /var/log/nginx/access.log",
                "sudo nginx -t && sudo systemctl reload nginx",
            ] {
                ws.data.remember_command(c, host.clone());
            }
            let tab = &mut ws.tabs[0];
            tab.server_open = true;
            tab.panes[0].focus_next = true;
            tab.panes[0]
                .handle
                .send(SessionCommand::Input(b"clear; df -h / | cat\n".to_vec()));
            ap.step = 500;
            ap.deadline = Some(now + 28.0);
        }
        // Long enough for a curve, with a bit of work for the server
        (500, Some(ws)) => {
            if ap.deadline.is_some_and(|d| now > d - 27.0) {
                let work = b"for i in 2 4 1 3; do seq $i | timeout 2 xargs -P4 -I_ sha1sum /dev/zero; sleep 2; done 2>/dev/null; clear; uptime\n";
                ws.tabs[0].panes[0]
                    .handle
                    .send(SessionCommand::Input(work.to_vec()));
                ap.step = 501;
            }
        }
        (501, Some(_)) if timed_out => {
            ap.typing = vec![egui::Event::Text("sudo n".into())];
            next(ap, 45);
        }
        (501, Some(_)) => {}
        (502, Some(_)) => shot(ctx, ap, "30-server"),
        (503, Some(_)) => {
            ap.typing = vec![egui::Event::Key {
                key: egui::Key::Space,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::CTRL,
            }];
            ap.typing.insert(
                0,
                egui::Event::Key {
                    key: egui::Key::Backspace,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
            );
            next(ap, 45);
        }
        (504, Some(_)) => shot(ctx, ap, "31-suggestions"),
        (505, Some(ws)) => {
            ws.tabs[0].panes[0].list = None;
            ws.tabs[0].server_open = false;
            ws.active = Active::Vault;
            ws.section = Section::KnownHosts;
            ap.step = 13;
            ap.wait_frames = 30;
        }
        (12, Some(ws)) => {
            ws.active = Active::Vault;
            ws.section = Section::KnownHosts;
            next(ap, 30);
        }
        (13, Some(_)) => shot(ctx, ap, "07-known-hosts"),
        (14, Some(ws)) => {
            ws.section = Section::Hosts;
            ws.confirm_delete = ap.web01.clone().map(DeleteTarget::Host);
            next(ap, 30);
        }
        (15, Some(_)) => shot(ctx, ap, "08-delete"),
        (16, Some(ws)) => {
            ws.confirm_delete = None;
            ws.section = Section::Keychain;
            let first = ws.data.keys.first().map(|k| k.id.clone());
            ws.open_key_panel(keychain::KeyMode::Edit, first.as_ref());
            next(ap, 40);
        }
        (17, Some(_)) => shot(ctx, ap, "10-keychain"),
        (18, Some(ws)) => {
            ws.panel = None;
            ws.section = Section::Snippets;
            next(ap, 40);
        }
        (19, Some(_)) => shot(ctx, ap, "11-snippets"),
        (20, Some(ws)) => {
            ws.section = Section::PortForwarding;
            if ap.test_host.is_some()
                && let Some(id) = ws.data.port_forwards.first().map(|f| f.id.clone())
            {
                ws.start_forward(ctx, &app.rt, &id);
            }
            next(ap, 120);
        }
        (21, Some(_)) => shot(ctx, ap, "12-port-forwarding"),
        (22, Some(ws)) => {
            ws.section = Section::History;
            next(ap, 40);
        }
        (23, Some(_)) => shot(ctx, ap, "13-history"),
        (24, Some(ws)) => {
            ws.section = Section::Settings;
            next(ap, 40);
        }
        (25, Some(_)) => shot(ctx, ap, "14-settings"),
        (26, Some(ws)) => match ap.test_host.clone() {
            Some(id) => {
                // A few files on the left so the column is not empty
                let home = ws.sftp.local_path.clone();
                for (n, len) in [
                    ("report.pdf", 182_000usize),
                    ("deploy.sh", 1_240),
                    ("notes.txt", 3_300),
                ] {
                    let _ = std::fs::write(home.join(n), vec![b'x'; len]);
                }
                let _ = std::fs::create_dir_all(home.join("Projects"));
                ws.sftp.local.clear();
                // Create a few folders and files on the test server (through the open terminal)
                if let Some(t) = ws.tabs.first() {
                    let cmd = b"mkdir -p ~/www/html ~/logs ~/backup && echo ok > ~/README.md && head -c 48000 /dev/zero > ~/logs/app.log && head -c 2400000 /dev/zero > ~/backup/db.sql.gz && clear\n";
                    t.focused_pane()
                        .handle
                        .send(SessionCommand::Input(cmd.to_vec()));
                }
                ws.sftp_connect(ctx, &app.rt, &id);
                next(ap, 120);
            }
            None => ap.step = 28,
        },
        (27, Some(_)) => shot(ctx, ap, "15-sftp"),
        (28, Some(ws)) => {
            let first = ws.tabs.first().map(|t| t.id);
            match (first, ap.test_host.is_some()) {
                (Some(tab), true) => {
                    ws.active = Active::Tab(tab);
                    ws.split_tab(ctx, &app.rt, tab, false);
                    next(ap, 0);
                    ap.deadline = Some(now + 15.0);
                }
                _ => ap.step = 30,
            }
        }
        (29, Some(ws)) => {
            let ready = ws.tabs.first().is_some_and(|t| {
                t.panes
                    .iter()
                    .all(|p| matches!(p.state, TabState::Connected))
            });
            if ready {
                if let Some(t) = ws.tabs.first() {
                    let cmd = b"clear; echo 'Second pane, same server'; uptime\n".to_vec();
                    if let Some(p) = t.panes.last() {
                        p.handle.send(SessionCommand::Input(cmd));
                    }
                }
                ap.step = 100;
                ap.wait_frames = 60;
            } else if timed_out {
                eprintln!("The second pane was not established.");
                ap.step = 30;
            }
        }
        (100, Some(_)) => {
            shot(ctx, ap, "16-split-view");
            ap.step = 29; // after the screenshot it goes on with 30
        }
        (30, Some(ws)) => {
            // Overview with favorites and a green dot for open sessions
            ws.active = Active::Vault;
            ws.section = Section::Hosts;
            ap.step = 201;
            ap.wait_frames = 120;
        }
        (201, Some(_)) => shot(ctx, ap, "19-hosts-connected"),
        (202, Some(ws)) => {
            // A server that accepts the connection and then stays silent: the card stays at the first step
            let silent = std::net::TcpListener::bind("127.0.0.1:0").expect("Port");
            let port = silent.local_addr().expect("address").port();
            std::thread::spawn(move || {
                let mut held = Vec::new();
                for s in silent.incoming().take(4).flatten() {
                    held.push(s);
                }
                std::thread::sleep(std::time::Duration::from_secs(60));
            });
            let id = demo_host(ws, "staging", port, "deploy");
            ws.open_session(ctx, &app.rt, &id);
            next(ap, 50);
        }
        (203, Some(_)) => shot(ctx, ap, "20-connecting"),
        (204, Some(ws)) => {
            // Closed port: the error card explains the cause
            let port = std::net::TcpListener::bind("127.0.0.1:0")
                .and_then(|l| l.local_addr())
                .map(|a| a.port())
                .expect("Port");
            let id = demo_host(ws, "mail01", port, "root");
            ws.open_session(ctx, &app.rt, &id);
            next(ap, 0);
            ap.deadline = Some(now + 15.0);
        }
        (205, Some(ws)) => {
            // Windows only reports a closed port after about 2 seconds
            let closed = ws
                .tabs
                .last()
                .is_some_and(|t| matches!(t.state(), TabState::Closed));
            if closed || timed_out {
                ap.step = 300;
                ap.wait_frames = 40;
            }
        }
        (300, Some(_)) => {
            shot(ctx, ap, "21-error-card");
            ap.step = 205; // after the screenshot on with 206
        }
        (206, Some(ws)) => {
            // Question before pasting several lines in the first tab
            if let Some(t) = ws.tabs.first_mut() {
                ws.active = Active::Tab(t.id);
                t.panes[0]
                    .view
                    .queue_paste("cd /var/www/html\ngit pull\nsudo systemctl reload nginx\n");
            }
            ap.step = 400;
            ap.wait_frames = 60;
        }
        (400, Some(_)) => shot(ctx, ap, "22-paste-check"),
        (401, Some(ws)) => {
            if let Some(t) = ws.tabs.first_mut() {
                t.panes[0].view.resolve_paste(false);
            }
            // Placeholders in the snippet
            if let Some(t) = ws.tabs.first().map(|t| t.id) {
                ws.send_snippet(t, "tail -n {{lines}} /var/log/{{file}}", true);
                if let Some(f) = ws.snippet_fill.as_mut() {
                    f.values[0].1 = "200".into();
                    f.values[1].1 = "nginx/error.log".into();
                }
            }
            next(ap, 60);
        }
        (402, Some(_)) => shot(ctx, ap, "23-snippet-values"),
        (403, Some(ws)) => {
            ws.snippet_fill = None;
            ws.active = Active::Vault;
            ws.section = Section::Settings;
            ws.backup = Some(super::dialogs::BackupDialog {
                restore: false,
                path: "~\\Documents\\Portius Backup 2026-12-21.stv".into(),
                ..Default::default()
            });
            next(ap, 60);
        }
        (404, Some(_)) => shot(ctx, ap, "24-backup"),
        (405, Some(ws)) => {
            ws.backup = None;
            // Grid with nine panes in the first tab
            if let Some(tab) = ws.tabs.first().map(|t| t.id) {
                ws.active = Active::Tab(tab);
                for _ in 0..7 {
                    ws.split_tab(ctx, &app.rt, tab, false);
                }
            }
            next(ap, 0);
            ap.deadline = Some(now + 20.0);
        }
        (406, Some(ws)) => {
            let ready = ws.tabs.first().is_some_and(|t| {
                t.panes
                    .iter()
                    .filter(|p| matches!(p.state, TabState::Connected))
                    .count()
                    >= 9
            });
            if ready || timed_out {
                ap.step = 407;
                ap.wait_frames = 60;
            }
        }
        (407, Some(_)) => shot(ctx, ap, "25-grid"),
        (408, Some(ws)) => {
            // Workspace, tags, marked hosts
            if let Some(tab) = ws.tabs.first().map(|t| t.id)
                && let Some(w) = ws.workspace_from_tab(tab, "Web server cluster")
            {
                ws.data.workspaces.push(w);
            }
            ws.active = Active::Vault;
            ws.section = Section::Hosts;
            ws.multi = ws.data.hosts.iter().take(2).map(|h| h.id.clone()).collect();
            ws.tag_filters.clear();
            next(ap, 90);
        }
        (409, Some(_)) => shot(ctx, ap, "26-hosts"),
        (410, Some(ws)) => {
            ws.multi.clear();
            // Editor with proxy and environment variables
            ws.open_editor(ap.web01.clone());
            if let Some(ed) = ws.editor.as_mut() {
                ed.conn.proxy_kind = Some(portius_core::model::ProxyKind::Socks5);
                ed.conn.proxy_host = "proxy.example.com".into();
                ed.conn.proxy_port = "1080".into();
                ed.conn.env = "LANG=en_US.UTF-8".into();
            }
            next(ap, 60);
        }
        (411, Some(_)) => shot(ctx, ap, "27-editor-protocol"),
        (412, Some(ws)) => {
            ws.editor = None;
            // A few session logs, one of them bookmarked
            let demo = b"deploy@web01:~$ sudo systemctl restart nginx\r\ndeploy@web01:~$ tail -n 3 /var/log/nginx/error.log\r\n";
            let t = now_unix();
            ws.finish_log(ap.web01.clone(), "web01", t - 2 * 3600, None, demo.to_vec());
            ws.finish_log(
                None,
                "PowerShell",
                t - 26 * 3600,
                None,
                b"PS C:\\> Get-Date\r\n".to_vec(),
            );
            ws.finish_log(
                ap.test_host.clone(),
                "Test-SSH-Server",
                t - 600,
                None,
                b"tester@box:~$ uptime\r\n".to_vec(),
            );
            if let Some(e) = ws.data.logs.iter_mut().find(|e| e.label == "web01") {
                e.bookmarked = true;
                e.comment = "Restart after the update".into();
            }
            ws.section = Section::Logs;
            next(ap, 60);
        }
        (413, Some(_)) => shot(ctx, ap, "28-logs"),
        (414, Some(ws)) => {
            ws.import = Some(super::import_ui::ImportDialog {
                kind: super::import_ui::ImportKind::Putty,
                path: String::new(),
                ..Default::default()
            });
            next(ap, 60);
        }
        (415, Some(_)) => shot(ctx, ap, "29-import"),
        (416, Some(ws)) => {
            ws.import = None;
            ap.step = 207;
        }
        (207, Some(ws)) => {
            ws.close_all();
            app.state = State::Locked(Box::default());
            ap.step = 211;
            ap.wait_frames = 45;
        }
        (211, None) => shot(ctx, ap, "09-unlock"),
        (212, _) => {
            println!("Autopilot done: {}", ap.out_dir.display());
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            ap.step += 1;
        }
        _ => {}
    }
}
