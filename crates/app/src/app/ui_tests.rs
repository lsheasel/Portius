//! Headless UI tests: every frame gets made-up input, and the AccessKit tree
//! tells us where buttons are and what state they are in. That way clicks hit
//! the real position without sending input to Windows.

use super::*;
use eframe::egui::accesskit;
use eframe::egui::{
    Event, PointerButton, Pos2, RawInput, Rect, Role, Vec2, ViewportCommand, ViewportId,
};
use portius_ssh::sftp::{DirEntry, FileAttrs};
use portius_ssh::sftp_session::{SftpCommand, SftpEvent};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// Start size of the window; [`Harness::screen`] can change it.
const SCREEN: Vec2 = vec2(1280.0, 800.0);
/// Smallest window size (see `main.rs`).
const SMALL: Vec2 = vec2(760.0, 430.0);
const DT: f64 = 1.0 / 60.0;
const MASTER: &str = "ui-test-password-123";
/// Ctrl as on Windows: egui-winit also sets "command".
const CTRL: Modifiers = Modifiers {
    ctrl: true,
    command: true,
    ..Modifiers::NONE
};

/// A file dropped from Explorer (only the path matters).
#[derive(Debug)]
struct TestDrop(PathBuf);

impl egui::DroppedFile for TestDrop {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        Err("not needed".into())
    }
}

/// A node from the AccessKit tree of the last frame.
#[derive(Clone, Debug)]
struct Node {
    role: Role,
    label: String,
    placeholder: String,
    value: String,
    toggled: Option<bool>,
    rect: Rect,
    /// The part not cut off by a scroll area or panel
    visible: Rect,
    /// Inside the content of a scroll area that scrolls this way (so it
    /// may be cut off in that direction)
    scrolls: egui::Vec2b,
    /// Layer it is drawn on (a popup covers what lies below it)
    layer: Option<egui::LayerId>,
}

impl Node {
    fn is_clickable(&self) -> bool {
        matches!(
            self.role,
            Role::Button | Role::MenuItem | Role::Link | Role::ListBoxOption
        )
    }
}

struct Harness {
    ctx: egui::Context,
    app: App,
    dir: PathBuf,
    time: f64,
    events: Vec<Event>,
    nodes: Vec<Node>,
    commands: Vec<ViewportCommand>,
    stop_runtime: Option<oneshot::Sender<()>>,
    /// In the next frame the window reports "close" (like the Windows X)
    close_request: bool,
    /// Files dropped from Explorer in the next frame
    dropped: Vec<PathBuf>,
    /// Modifier keys held (Ctrl, Shift) for all following frames
    mods: Modifiers,
    sent_mods: Modifiers,
    /// Size of the monitor the window is on (None: unknown, as at the very start)
    monitor: Option<Vec2>,
    /// Size of the window
    screen: Vec2,
    /// Text painted in the last frame, with where it was painted
    texts: Vec<(String, Rect)>,
}

/// Own empty folder per test. The real user data stays untouched.
fn unique_dir() -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir()
        .join("portius-ui-tests")
        .join(format!("{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("test folder");
    dir
}

fn read_nodes(ctx: &egui::Context, update: accesskit::TreeUpdate) -> Vec<Node> {
    use std::collections::HashMap;
    let mut parent = HashMap::new();
    // Scroll bars, and whether they stand upright
    let bars: HashMap<_, bool> = update
        .nodes
        .iter()
        .filter(|(_, n)| n.role() == Role::ScrollBar)
        .filter_map(|(id, n)| n.bounds().map(|b| (*id, b.y1 - b.y0 > b.x1 - b.x0)))
        .collect();
    // The content of a scroll area is the child created right before its bars
    let mut content: HashMap<_, egui::Vec2b> = HashMap::new();
    for (id, n) in &update.nodes {
        let mut last = None;
        for c in n.children() {
            parent.insert(*c, *id);
            match (bars.get(c), last) {
                (Some(upright), Some(k)) => {
                    let dirs = content.entry(k).or_insert(egui::Vec2b::FALSE);
                    dirs[usize::from(*upright)] = true;
                }
                (Some(_), None) => {}
                (None, _) => last = Some(*c),
            }
        }
    }
    let scrolls = |mut id| {
        let mut dirs = egui::Vec2b::FALSE;
        while let Some(p) = parent.get(&id) {
            if let Some(d) = content.get(p) {
                dirs = dirs.or(*d);
            }
            id = *p;
        }
        dirs
    };
    // SAFETY: not unsafe for memory; the value comes from an egui Id, so it has entropy
    let response = |id: accesskit::NodeId| {
        ctx.read_response(unsafe { egui::Id::from_high_entropy_bits(id.0) })
    };
    // What can be seen of a node: cut by its own clip rect, or (text runs
    // in a field) by that of the nearest widget around it
    let clip = |mut id| loop {
        if let Some(r) = response(id) {
            return Some(r.interact_rect);
        }
        id = *parent.get(&id)?;
    };
    let mut nodes = Vec::new();
    for (id, n) in &update.nodes {
        let Some(b) = n.bounds() else { continue };
        let rect = Rect::from_min_max(
            pos2(b.x0 as f32, b.y0 as f32),
            pos2(b.x1 as f32, b.y1 as f32),
        );
        let response = response(*id);
        let visible = clip(*id).map_or(rect, |c| c.intersect(rect));
        nodes.push(Node {
            role: n.role(),
            label: n.label().unwrap_or_default().to_owned(),
            placeholder: n.placeholder().unwrap_or_default().to_owned(),
            value: n.value().unwrap_or_default().to_owned(),
            toggled: n.toggled().map(|t| t == accesskit::Toggled::True),
            rect,
            visible,
            scrolls: scrolls(*id),
            layer: response.map(|r| r.layer_id),
        });
    }
    nodes
}

fn collect_texts<'a>(shapes: impl Iterator<Item = &'a egui::Shape>, out: &mut Vec<(String, Rect)>) {
    for shape in shapes {
        match shape {
            egui::Shape::Text(t) => {
                out.push((t.galley.text().to_owned(), t.visual_bounding_rect()))
            }
            egui::Shape::Vec(v) => collect_texts(v.iter(), out),
            _ => {}
        }
    }
}

impl Harness {
    /// Starts with an empty data folder: the lock screen wants to create a vault.
    fn new() -> Self {
        let dir = unique_dir();

        // Network runtime as in main.rs, but stoppable
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio");
        let handle = runtime.handle().clone();
        let (stop, stopped) = oneshot::channel::<()>();
        std::thread::spawn(move || {
            runtime.block_on(async {
                let _ = stopped.await;
            });
        });

        let ctx = egui::Context::default();
        theme::install_fonts(&ctx).expect("Windows fonts");
        theme::apply(&ctx);
        ctx.enable_accesskit();

        let store = VaultStore::in_dir(&dir);
        let mut app = App::new(handle, store, KdfParams::MINIMUM);
        // The start animation has its own tests; here the card should be there right away
        if let State::Locked(l) = &mut app.state {
            l.intro = false;
        }
        let mut h = Self {
            ctx,
            app,
            dir,
            time: 0.0,
            events: Vec::new(),
            nodes: Vec::new(),
            commands: Vec::new(),
            stop_runtime: Some(stop),
            close_request: false,
            dropped: Vec::new(),
            mods: Modifiers::NONE,
            sent_mods: Modifiers::NONE,
            monitor: None,
            screen: SCREEN,
            texts: Vec::new(),
        };
        h.settle();
        h
    }

    /// The window gets this size (and the frames settle).
    fn resize(&mut self, size: Vec2) {
        self.screen = size;
        self.settle();
    }

    /// With an existing vault: the lock screen wants to unlock.
    fn with_vault(data: VaultData) -> Self {
        let mut h = Self::new();
        let store = h.store();
        let (key, _) = store
            .create(MASTER.as_bytes(), KdfParams::MINIMUM)
            .expect("create vault");
        store.save(&key, &data).expect("save vault");
        h.app.state = State::Locked(Box::default());
        h.settle();
        h
    }

    /// Straight into the unlocked workspace with this data.
    fn unlocked(data: VaultData) -> Self {
        let mut h = Self::with_vault(data);
        // Through the app's store, as on the lock screen: it remembers the file
        let (key, data) = h.app.store.unlock(MASTER.as_bytes()).expect("unlock");
        h.app.state = State::Unlocked(Box::new(Workspace::new(key, data)));
        h.settle();
        h
    }

    fn store(&self) -> VaultStore {
        VaultStore::in_dir(&self.dir)
    }

    /// Reads the vault fresh from disk to check what was saved.
    fn saved_data(&self) -> VaultData {
        self.store().unlock(MASTER.as_bytes()).expect("unlock").1
    }

    fn is_locked(&self) -> bool {
        matches!(self.app.state, State::Locked(_))
    }

    fn lock_screen(&self) -> &LockScreen {
        match &self.app.state {
            State::Locked(l) => l,
            State::Unlocked(_) => panic!("vault is unlocked"),
        }
    }

    fn ws(&self) -> &Workspace {
        match &self.app.state {
            State::Unlocked(ws) => ws,
            State::Locked(_) => panic!("vault is locked"),
        }
    }

    fn ws_mut(&mut self) -> &mut Workspace {
        match &mut self.app.state {
            State::Unlocked(ws) => ws,
            State::Locked(_) => panic!("vault is locked"),
        }
    }

    fn frame(&mut self) {
        self.time += DT;
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.screen)),
            time: Some(self.time),
            predicted_dt: DT as f32,
            focused: true,
            events: std::mem::take(&mut self.events),
            ..Default::default()
        };
        if self.mods != self.sent_mods {
            input.events.insert(0, Event::ModifiersChanged(self.mods));
            self.sent_mods = self.mods;
        }
        for path in std::mem::take(&mut self.dropped) {
            input
                .dropped_files
                .push(std::sync::Arc::new(TestDrop(path)));
        }
        let mut info = egui::ViewportInfo {
            monitor_size: self.monitor,
            inner_rect: Some(Rect::from_min_size(Pos2::ZERO, self.screen)),
            ..Default::default()
        };
        if std::mem::take(&mut self.close_request) {
            info.events.push(egui::ViewportEvent::Close);
        }
        input.viewports.insert(ViewportId::ROOT, info);
        let app = &mut self.app;
        let ctx = self.ctx.clone();
        let mut output = ctx.run_ui(input, |ui| app.frame(ui));
        if let Some(vp) = output.viewport_output.get(&ViewportId::ROOT) {
            self.commands.extend(vp.commands.iter().cloned());
        }
        self.texts.clear();
        collect_texts(output.shapes.iter().map(|c| &c.shape), &mut self.texts);
        self.nodes = output
            .platform_output
            .accesskit_update
            .take()
            .map(|u| read_nodes(&ctx, u))
            .unwrap_or_default();
        output.textures_delta.clear();
    }

    /// Lets animations finish (about half a second).
    fn settle(&mut self) {
        for _ in 0..30 {
            self.frame();
        }
    }

    /// Waits for background work (Argon2, network), at most ten seconds.
    fn wait_until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        for _ in 0..1000 {
            self.frame();
            if done(self) {
                self.settle();
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("Timed out waiting for: {what}");
    }

    fn try_find(&self, role: Role, label: &str) -> Option<Node> {
        self.nodes
            .iter()
            .find(|n| n.role == role && n.label == label)
            .cloned()
    }

    fn find(&self, role: Role, label: &str) -> Node {
        self.try_find(role, label).unwrap_or_else(|| {
            let mut known: Vec<String> = self
                .nodes
                .iter()
                .filter(|n| !n.label.is_empty())
                .map(|n| format!("{:?} {:?}", n.role, n.label))
                .collect();
            known.sort();
            panic!(
                "{role:?} {label:?} not found. Present:\n{}",
                known.join("\n")
            )
        })
    }

    fn find_where(&self, what: &str, pick: impl Fn(&Node) -> bool) -> Node {
        self.nodes
            .iter()
            .find(|n| pick(n))
            .cloned()
            .unwrap_or_else(|| panic!("not found: {what}"))
    }

    fn has(&self, role: Role, label: &str) -> bool {
        self.try_find(role, label).is_some()
    }

    fn button(&self, label: &str) -> Node {
        self.find(Role::Button, label)
    }

    /// Where text starting with `start` was painted.
    fn painted(&self, start: &str) -> Rect {
        self.texts
            .iter()
            .find(|(t, _)| t.starts_with(start))
            .map(|(_, r)| *r)
            .unwrap_or_else(|| panic!("no text {start:?} painted"))
    }

    fn shows_text(&self, text: &str) -> bool {
        self.nodes
            .iter()
            .any(|n| n.value.contains(text) || n.label.contains(text))
    }

    fn field(&self, placeholder: &str) -> Node {
        self.find_where(placeholder, |n| n.placeholder == placeholder)
    }

    fn press_at(&mut self, pos: Pos2, button: PointerButton) {
        self.events.push(Event::PointerMoved(pos));
        self.frame();
        for pressed in [true, false] {
            self.events.push(Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Modifiers::NONE,
            });
            self.frame();
        }
    }

    /// Clicks the middle of the part that can be seen.
    fn click_node(&mut self, node: &Node) {
        let shown = node.visible.width() > 0.5 && node.visible.height() > 0.5;
        let at = if shown { node.visible } else { node.rect };
        self.press_at(at.center(), PointerButton::Primary);
        self.settle();
    }

    fn click(&mut self, label: &str) {
        let node = self.button(label);
        self.click_node(&node);
    }

    fn click_menu(&mut self, label: &str) {
        let node = self.find(Role::MenuItem, label);
        self.click_node(&node);
    }

    fn right_click(&mut self, node: &Node) {
        self.press_at(node.rect.center(), PointerButton::Secondary);
        self.settle();
    }

    fn double_click(&mut self, node: &Node) {
        self.press_at(node.rect.center(), PointerButton::Primary);
        self.press_at(node.rect.center(), PointerButton::Primary);
        self.settle();
    }

    /// Clicks into the field, clears it and types the new text.
    fn fill(&mut self, placeholder: &str, text: &str) {
        let node = self.field(placeholder);
        self.click_node(&node);
        self.key_with(CTRL, Key::A);
        self.key(Key::Backspace);
        self.type_text(text);
    }

    /// Mouse wheel over `pos` (negative = down).
    fn scroll(&mut self, pos: Pos2, dy: f32) {
        self.events.push(Event::PointerMoved(pos));
        self.frame();
        self.events.push(Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, dy),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: Modifiers::NONE,
        });
        self.settle();
    }

    /// Scrolls with the wheel over the scroll area of a node until all of
    /// it can be seen.
    fn scroll_to(&mut self, what: &str, pick: impl Fn(&Node) -> bool) -> Node {
        for _ in 0..40 {
            let n = self.find_where(what, &pick);
            if n.visible.height() + 1.0 >= n.rect.height() {
                return n;
            }
            // Over the nearest node in view in the same scroll area column
            let x = n.rect.center().x;
            let window = Rect::from_min_size(Pos2::ZERO, self.screen);
            let at = self
                .nodes
                .iter()
                .filter(|o| o.scrolls.y && o.visible.height() > 4.0)
                .filter(|o| window.contains_rect(o.visible))
                .filter(|o| o.visible.x_range().contains(x))
                .map(|o| o.visible.center())
                .min_by_key(|p| (p.y - n.rect.center().y).abs() as i64)
                .unwrap_or_else(|| panic!("nothing in view next to {what}"));
            // Cut off at the bottom: the content moves up
            let below = n.visible.height() < 0.5 && n.rect.min.y > at.y
                || n.visible.height() >= 0.5 && n.visible.max.y + 1.0 < n.rect.max.y;
            let dy = if below { -120.0 } else { 120.0 };
            self.scroll(at, dy);
        }
        panic!("{what} does not scroll into view")
    }

    fn fill_search(&mut self, text: &str) {
        self.ws_mut().search = text.into();
        self.ws_mut().search_open = true;
        self.settle();
    }

    /// The (only) password field in the open dialog.
    fn fill_password(&mut self, text: &str) {
        let f = self.find_where("password field", |n| n.role == Role::PasswordInput);
        self.click_node(&f);
        self.key_with(CTRL, Key::A);
        self.key(Key::Backspace);
        self.type_text(text);
    }

    fn type_text(&mut self, text: &str) {
        self.events.push(Event::Text(text.to_owned()));
        self.frame();
    }

    fn key(&mut self, key: Key) {
        self.key_with(Modifiers::NONE, key);
    }

    /// From now on every save fails (the vault folder is a file). Returns
    /// the real store for [`Self::fix_saving`].
    fn break_saving(&mut self) -> VaultStore {
        let blocker = self.dir.join("blocker");
        std::fs::write(&blocker, "not a folder").unwrap();
        std::mem::replace(&mut self.app.store, VaultStore::in_dir(&blocker))
    }

    fn fix_saving(&mut self, store: VaultStore) {
        self.app.store = store;
    }

    /// Lets UI time pass (retries, drafts, log writes). A frame first, so a
    /// change made from outside the UI is seen before the clock jumps.
    fn wait_secs(&mut self, secs: f64) {
        self.frame();
        self.time += secs;
        self.settle();
    }

    /// Like a crash and a new start: the workspace is gone without closing
    /// anything and the vault is unlocked again from disk.
    fn crash_and_unlock(&mut self) {
        if let State::Unlocked(ws) = &mut self.app.state {
            // Only the network side, nothing is saved or written
            for t in &ws.tabs {
                for p in &t.panes {
                    p.handle.send(SessionCommand::Close);
                }
            }
            ws.tabs.clear();
        }
        self.app.store = self.store();
        let (key, data) = self.app.store.unlock(MASTER.as_bytes()).expect("unlock");
        self.app.state = State::Unlocked(Box::new(Workspace::new(key, data)));
        self.settle();
    }

    /// Unlocks on the lock screen with the master password.
    fn unlock_on_screen(&mut self) {
        self.fill("Password", MASTER);
        self.key(Key::Enter);
        self.wait_until("unlocked", |h| !h.is_locked());
    }

    fn key_with(&mut self, modifiers: Modifiers, key: Key) {
        for pressed in [true, false] {
            self.events.push(Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            });
            self.frame();
        }
        self.settle();
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        if let State::Unlocked(ws) = &mut self.app.state {
            ws.close_all();
            let _ = std::fs::remove_dir_all(&ws.sftp.edit_root);
        }
        if let Some(stop) = self.stop_runtime.take() {
            let _ = stop.send(());
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn group(name: &str, parent: Option<&Id>) -> Group {
    Group {
        id: Id::new(),
        name: name.into(),
        parent: parent.cloned(),
        settings: Default::default(),
    }
}

fn host(label: &str, address: &str, port: u16, group: Option<&Id>) -> Host {
    let mut h = Host {
        id: Id::new(),
        label: label.into(),
        address: address.into(),
        group: group.cloned(),
        tags: Vec::new(),
        os: OsHint::Unknown,
        settings: Default::default(),
        notes: String::new(),
        protocol: Default::default(),
        serial: None,
    };
    h.settings.port = Some(port);
    h.settings.username = Some("tester".into());
    h.settings.password = Some(Secret::new("just-a-test"));
    h
}

/// A group "Production" with "web-1" and a host "db" at the top.
fn sample_data() -> VaultData {
    let mut data = VaultData::default();
    let prod = group("Production", None);
    data.hosts
        .push(host("web-1", "10.0.0.11", 22, Some(&prod.id)));
    data.hosts.push(host("db", "10.0.0.20", 22, None));
    data.groups.push(prod);
    data
}

/// Local server that closes every connection right away. That way the SSH
/// handshake fails fast without involving another machine.
fn closing_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("Port");
    let port = listener.local_addr().expect("address").port();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            drop(conn);
        }
    });
    port
}

/// Local server that accepts connections and never answers: an SSH
/// connection to it stays at "connecting".
fn silent_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("Port");
    let port = listener.local_addr().expect("address").port();
    std::thread::spawn(move || {
        let mut open = Vec::new();
        for conn in listener.incoming() {
            open.push(conn);
        }
    });
    port
}

fn host_id(h: &Harness, label: &str) -> Id {
    h.ws()
        .data
        .hosts
        .iter()
        .find(|x| x.label == label)
        .map(|x| x.id.clone())
        .unwrap_or_else(|| panic!("host {label} missing"))
}

#[test]
fn creating_a_vault_checks_the_input_first() {
    let mut h = Harness::new();
    assert!(h.has(Role::Button, "Create vault"));

    h.click("Create vault");
    assert!(h.shows_text("Please enter the password."));

    h.fill("at least 10 characters", "short");
    h.click("Create vault");
    assert!(h.shows_text("at least 10 characters"));

    h.fill("at least 10 characters", MASTER);
    h.fill("enter it again", "something-else-entirely");
    h.click("Create vault");
    assert!(h.shows_text("The passwords do not match."));
    assert!(h.is_locked());

    h.fill("enter it again", MASTER);
    h.click("Create vault");
    h.wait_until("vault unlocked", |h| !h.is_locked());
    assert!(h.store().exists());
    assert!(h.saved_data().hosts.is_empty());
}

/// A vault without a master password, made on the first start.
fn vault_without_password() -> Harness {
    let mut h = Harness::new();
    h.click("No password");
    check_layout(&h, "create without a password");
    h.click("Create vault");
    h.wait_until("created", |h| !h.is_locked());
    h.ws_mut()
        .data
        .hosts
        .push(host("kept", "10.0.0.9", 22, None));
    h.ws_mut().needs_save = true;
    h.settle();
    h
}

/// Closes the app and starts it again (without the intro animation).
fn restart(h: &mut Harness) {
    let rt = h.app.rt.clone();
    h.app = App::new(rt, h.store(), KdfParams::MINIMUM);
    if let State::Locked(l) = &mut h.app.state {
        l.intro = false;
    }
    h.settle();
}

fn opens_by_itself(h: &mut Harness) {
    restart(h);
    h.wait_until("open", |h| !h.is_locked());
    assert!(h.ws().data.hosts.iter().any(|x| x.label == "kept"));
}

#[test]
fn a_vault_without_a_password_opens_by_itself() {
    let mut h = vault_without_password();
    opens_by_itself(&mut h);
    // Still encrypted, and there is nothing to lock
    assert!(h.store().unlock(b"").is_err());
    assert!(!h.has(Role::Button, "Lock vault"));
    h.ws_mut().data.settings.auto_lock_minutes = 5;
    h.wait_secs(600.0);
    assert!(!h.is_locked());
}

#[test]
fn the_intro_plays_before_a_vault_opens_by_itself() {
    let mut h = vault_without_password();
    let rt = h.app.rt.clone();
    h.app = App::new(rt, h.store(), KdfParams::MINIMUM);
    h.frame();
    std::thread::sleep(Duration::from_millis(600));
    h.frame();
    assert!(h.is_locked(), "the logo is still drawing itself");
    assert!(!h.has(Role::Button, "Unlock"), "no password is asked for");
    // Any key skips it
    h.key(Key::Space);
    h.wait_until("open", |h| !h.is_locked());
}

#[test]
fn a_password_can_be_set_and_removed_later() {
    let mut h = vault_without_password();
    let key = keyfile::path(&h.store());
    h.click("Settings");
    h.click("Security");
    assert!(!h.has(Role::Button, "Change master password"));
    let c = h.find(Role::CheckBox, "Ask for a master password");
    assert_eq!(c.toggled, Some(false));
    h.click_node(&c);
    check_layout(&h, "set a password");
    h.fill("at least 10 characters", MASTER);
    h.fill("enter it again", MASTER);
    h.click("Set password");
    h.wait_until("set", |h| h.ws().settings_ui.password.is_none());
    assert!(!key.exists(), "the key file is gone");
    assert!(h.store().open_backup(MASTER.as_bytes()).is_ok(), ".bak too");
    assert!(h.has(Role::Button, "Lock vault"));
    restart(&mut h);
    assert!(h.is_locked());
    h.unlock_on_screen();

    // And off again, only with the right password
    h.click("Settings");
    h.click("Security");
    let c = h.find(Role::CheckBox, "Ask for a master password");
    assert_eq!(c.toggled, Some(true));
    h.click_node(&c);
    check_layout(&h, "remove the password");
    h.fill("your current password", "wrong-password-1");
    h.click("Remove password");
    h.wait_until("refused", |h| {
        h.shows_text("The current password is wrong.")
    });
    assert!(!key.exists());
    h.fill("your current password", MASTER);
    h.click("Remove password");
    h.wait_until("removed", |h| h.ws().settings_ui.password.is_none());
    assert!(h.store().unlock(MASTER.as_bytes()).is_err());
    assert!(h.store().open_backup(MASTER.as_bytes()).is_err());
    opens_by_itself(&mut h);
}

#[test]
fn a_password_change_that_cannot_be_saved_changes_nothing() {
    let mut h = vault_without_password();
    h.click("Settings");
    h.click("Security");
    let c = h.find(Role::CheckBox, "Ask for a master password");
    h.click_node(&c);
    h.fill("at least 10 characters", MASTER);
    h.fill("enter it again", MASTER);
    let other = h.store();
    let secret = keyfile::read(&other).unwrap();
    let (key, data) = other.unlock(secret.expose().as_bytes()).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    other.save(&key, &data).unwrap();
    h.click("Set password");
    h.wait_until("refused", |h| h.shows_text("Nothing changed."));
    assert!(h.ws().no_password);
    opens_by_itself(&mut h);
}

#[test]
fn a_crash_while_removing_the_password_keeps_the_password() {
    // The key file is there, but the vault was not saved with it yet
    let mut h = Harness::with_vault(sample_data());
    keyfile::write(&h.store()).unwrap();
    restart(&mut h);
    h.wait_until("asks", |h| h.shows_text("did not open by itself"));
    check_layout(&h, "did not open by itself");
    h.unlock_on_screen();
    assert!(!h.ws().no_password);
    assert!(!keyfile::path(&h.store()).exists(), "cleaned up");
}

#[test]
fn a_vault_from_another_account_is_kept_aside() {
    let mut h = vault_without_password();
    std::fs::write(keyfile::path(&h.store()), b"not for this account").unwrap();
    restart(&mut h);
    assert!(h.shows_text(platform::no_password::UNREADABLE));
    check_layout(&h, "another account");
    h.click("Create a new vault");
    assert!(h.store().exists(), "asks once more");
    h.click("Yes, keep the file and create a new vault");
    assert!(h.has(Role::Button, "Create vault"));
    let aside = |start: &str| {
        std::fs::read_dir(&h.dir)
            .unwrap()
            .flatten()
            .any(|f| f.file_name().to_string_lossy().starts_with(start))
    };
    assert!(aside("vault.stv.old-") && aside("vault.stv.key.old-"));
}

#[test]
fn a_damaged_vault_without_a_password_opens_its_backup() {
    let mut h = vault_without_password();
    h.ws_mut().needs_save = true;
    h.settle();
    let path = h.store().path().to_path_buf();
    let mut bytes = std::fs::read(&path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    std::fs::write(&path, bytes).unwrap();
    restart(&mut h);
    h.wait_until("offer", |h| h.has(Role::Button, "Open the backup copy"));
    h.click("Open the backup copy");
    h.wait_until("open", |h| !h.is_locked());
    assert!(h.ws().no_password);
    opens_by_itself(&mut h);
}

#[test]
fn a_backup_of_a_vault_without_a_password_gets_its_own() {
    let mut h = vault_without_password();
    let file = h.dir.join("own-password.stv");
    h.ws_mut().backup = Some(dialogs::BackupDialog {
        path: file.display().to_string(),
        ..Default::default()
    });
    h.settle();
    check_layout(&h, "backup with its own password");
    h.click("Back up now");
    assert!(h.shows_text("Please enter the password."));
    assert!(!file.exists());
    h.fill("at least 10 characters", MASTER);
    h.fill("enter it again", MASTER);
    h.click("Back up now");
    let data = VaultStore::read_backup(&file, MASTER.as_bytes()).unwrap();
    assert!(data.hosts.iter().any(|x| x.label == "kept"));
    opens_by_itself(&mut h);
}

#[test]
fn command_on_macos_works_like_ctrl() {
    let press = |key, modifiers, in_terminal| {
        let mut events = [egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }];
        command_is_ctrl(&mut events, in_terminal);
        match &events[0] {
            egui::Event::Key { modifiers, .. } => *modifiers,
            _ => unreachable!(),
        }
    };
    let cmd = Modifiers::MAC_CMD | Modifiers::COMMAND;
    let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
    assert_eq!(press(Key::F, cmd, false), Modifiers::CTRL);
    assert_eq!(press(Key::F, cmd, true), ctrl_shift);
    assert_eq!(press(Key::W, cmd, false), ctrl_shift);
    assert_eq!(press(Key::Num2, cmd, true), Modifiers::CTRL);
    // Copy, paste and plain Ctrl stay
    assert_eq!(press(Key::C, cmd, true), cmd);
    assert_eq!(press(Key::K, Modifiers::CTRL, true), Modifiers::CTRL);
}

#[test]
fn the_create_screen_fits_the_smallest_window() {
    let mut h = Harness::new();
    h.resize(SMALL);
    check_layout(&h, "create, small");
    h.click("No password");
    check_layout(&h, "create without a password, small");
}

#[test]
fn wrong_password_is_rejected_and_the_right_one_unlocks() {
    let mut h = Harness::with_vault(sample_data());
    assert!(h.has(Role::Button, "Unlock"));

    h.fill("Password", "this-is-wrong-123");
    h.click("Unlock");
    h.wait_until("error message", |h| {
        h.is_locked() && h.lock_screen().busy.is_none() && h.lock_screen().error.is_some()
    });
    let error = h.lock_screen().error.clone().unwrap();
    assert!(h.shows_text(&error), "error is shown: {error}");

    // Enter in the field submits too
    h.fill("Password", MASTER);
    h.key(Key::Enter);
    h.wait_until("vault unlocked", |h| !h.is_locked());
    assert_eq!(h.ws().data.hosts.len(), 2);
}

#[test]
fn eye_button_shows_and_hides_the_password() {
    let mut h = Harness::new();
    let eye = h.button("Show password");
    assert_eq!(eye.toggled, Some(false));

    h.click_node(&eye);
    assert!(h.lock_screen().show_password);
    assert_eq!(h.button("Hide password").toggled, Some(true));

    h.click("Hide password");
    assert!(!h.lock_screen().show_password);
}

#[test]
fn a_window_larger_than_its_monitor_is_maximized_once() {
    let mut h = Harness::new();
    assert!(
        !h.commands.contains(&ViewportCommand::Maximized(true)),
        "monitor not known yet"
    );
    // 1080p laptop at 150 %
    h.monitor = Some(vec2(1280.0, 720.0));
    h.frame();
    let maximized = |h: &Harness| {
        h.commands
            .iter()
            .filter(|c| **c == ViewportCommand::Maximized(true))
            .count()
    };
    assert_eq!(maximized(&h), 1);
    h.settle();
    assert_eq!(maximized(&h), 1, "only on the first frame");

    let mut big = Harness::new();
    big.monitor = Some(vec2(2560.0, 1440.0));
    big.settle();
    assert!(!big.commands.contains(&ViewportCommand::Maximized(true)));
}

/// An installed app (manifest) with a newer setup in its update folder.
fn installed_with_update(h: &Harness) -> (PathBuf, PathBuf) {
    let dir = h.dir.join("program");
    let src = h.dir.join("builds");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&src).unwrap();
    portius_core::update::Manifest {
        version: "0.2.0".into(),
        source: Some(src.clone()),
        desktop_shortcut: false,
    }
    .write(&dir)
    .unwrap();
    let setup = src.join("Portius Setup 0.3.0.exe");
    std::fs::write(&setup, portius_core::update::fake_setup("0.3.0")).unwrap();
    (dir, setup)
}

#[test]
fn the_update_chip_goes_when_its_setup_breaks() {
    let mut h = Harness::unlocked(sample_data());
    let (dir, setup) = installed_with_update(&h);
    h.ws_mut().updates.install_dir = Some(dir);
    h.wait_until("update offered", |h| h.has(Role::Button, "Update to 0.3.0"));
    // Half overwritten, as by a copy that broke off
    std::fs::write(&setup, b"MZ broken").unwrap();
    h.click("Update to 0.3.0");
    assert!(!h.has(Role::Button, "Update to 0.3.0"));
    assert!(h.shows_text("The setup for 0.3.0 is gone or damaged."));
}

#[test]
fn an_update_quits_first_and_can_be_called_off() {
    let mut h = Harness::unlocked(sample_data());
    let (dir, _) = installed_with_update(&h);
    h.ws_mut().updates.install_dir = Some(dir);
    h.wait_until("update offered", |h| h.has(Role::Button, "Update to 0.3.0"));
    h.click("Update to 0.3.0");
    assert!(h.commands.contains(&ViewportCommand::Close));
    assert!(h.ws().updates.on_exit.is_some());
    // Something is open: the usual question, and "Cancel" stops the update too
    h.ws_mut().confirm_quit = Some(dialogs::QuitKind::Quit);
    h.break_saving();
    h.ws_mut().needs_save = true;
    h.settle();
    h.click("Cancel");
    assert!(h.ws().updates.on_exit.is_none());
}

#[test]
fn updates_are_a_setting_and_can_be_checked_by_hand() {
    let mut h = Harness::unlocked(sample_data());
    h.click("Settings");
    h.click("About");
    check_layout(&h, "about");
    let c = h.find(Role::CheckBox, "Update automatically");
    assert_eq!(c.toggled, Some(true));
    h.click_node(&c);
    assert!(!h.saved_data().settings.auto_update);
}

#[test]
fn the_update_chip_goes_when_its_setup_is_removed() {
    let mut h = Harness::unlocked(sample_data());
    let (dir, setup) = installed_with_update(&h);
    h.ws_mut().updates.install_dir = Some(dir);
    h.wait_until("update offered", |h| h.has(Role::Button, "Update to 0.3.0"));
    std::fs::remove_file(&setup).unwrap();
    h.wait_secs(301.0);
    h.wait_until("chip gone", |h| !h.has(Role::Button, "Update to 0.3.0"));
}

#[test]
fn window_buttons_send_the_right_commands() {
    let mut h = Harness::new();
    h.click("Minimize");
    h.click("Maximize");
    h.click("Close");
    assert!(h.commands.contains(&ViewportCommand::Minimized(true)));
    assert!(h.commands.contains(&ViewportCommand::Maximized(true)));
    assert!(h.commands.contains(&ViewportCommand::Close));
}

#[test]
fn vaults_and_sftp_pills_switch_the_view() {
    let mut h = Harness::unlocked(sample_data());
    assert_eq!(h.button("Vaults").toggled, Some(true));

    h.click("SFTP");
    assert!(h.ws().active == Active::Sftp);
    assert_eq!(h.button("SFTP").toggled, Some(true));
    assert!(h.shows_text("Choose a host"), "host picker on the right");
    assert!(h.shows_text("This computer"), "local files on the left");

    h.click("Vaults");
    assert!(h.ws().active == Active::Vault);
}

#[test]
fn vaults_menu_locks_the_vault() {
    let mut h = Harness::unlocked(sample_data());
    h.click("Vaults: menu");
    h.click_menu("Lock vault");
    assert!(h.is_locked());
    assert!(h.has(Role::Button, "Unlock"));
}

#[test]
fn sidebar_lock_button_locks_the_vault() {
    let mut h = Harness::unlocked(sample_data());
    h.click("Lock vault");
    assert!(h.is_locked());
}

#[test]
fn plus_button_opens_the_palette() {
    let mut h = Harness::unlocked(sample_data());
    h.click("New connection (Ctrl+Shift+T)");
    assert!(h.ws().palette.is_some());
    h.key(Key::Escape);
    assert!(h.ws().palette.is_none());
}

#[test]
fn every_sidebar_item_opens_its_section() {
    let mut h = Harness::unlocked(sample_data());
    let sections = [
        ("Keychain", Section::Keychain),
        ("Port forwarding", Section::PortForwarding),
        ("Snippets", Section::Snippets),
        ("Known hosts", Section::KnownHosts),
        ("History", Section::History),
        ("Hosts", Section::Hosts),
    ];
    for (label, section) in sections {
        h.click(label);
        assert!(h.ws().section == section, "{label} opens its section");
        assert_eq!(h.button(label).toggled, Some(true), "{label} is marked");
        let others_off = sections
            .iter()
            .filter(|(l, _)| *l != label)
            .all(|(l, _)| h.button(l).toggled == Some(false));
        assert!(others_off, "only {label} is marked");
    }
}

#[test]
fn no_section_is_only_planned_anymore() {
    let mut h = Harness::unlocked(sample_data());
    let sections = [
        ("Keychain", "Generate key"),
        ("Port forwarding", "New forward"),
        ("Snippets", "New snippet"),
        ("History", "No connections yet"),
        ("Settings", "Font size"),
    ];
    for (label, shows) in sections {
        h.click(label);
        assert!(!h.shows_text("Planned"), "{label} is done");
        assert!(h.shows_text(shows), "{label} shows {shows:?}");
        assert!(
            !h.has(Role::Button, "New host"),
            "{label} has no host buttons"
        );
    }
}

#[test]
fn new_host_button_opens_and_closes_the_editor() {
    let mut h = Harness::unlocked(sample_data());
    h.click("New host");
    assert!(h.ws().editor.is_some());
    assert!(
        h.nodes
            .iter()
            .any(|n| n.role == Role::Label && n.value == "New host")
    );

    h.click("Close (Esc)");
    assert!(h.ws().editor.is_none());

    // Esc closes the editor too
    h.click("New host");
    h.key(Key::Escape);
    assert!(h.ws().editor.is_none());

    // With something typed it asks first
    h.click("New host");
    h.fill("IP or hostname", "10.0.0.99");
    h.click("Close (Esc)");
    assert!(h.ws().editor.is_some());
    h.click("Discard");
    assert!(h.ws().editor.is_none());
}

#[test]
fn new_host_menu_offers_host_and_group() {
    let mut h = Harness::unlocked(sample_data());
    h.click("New host: more actions");
    assert!(h.has(Role::MenuItem, "New host"));
    assert!(h.has(Role::MenuItem, "New group"));

    h.click_menu("New host");
    assert!(h.ws().editor.is_some());
    h.click("Close (Esc)");

    h.click("New host: more actions");
    h.click_menu("New group");
    assert!(h.ws().group_editor.is_some());
}

#[test]
fn group_dialog_validates_creates_and_cancels() {
    let mut h = Harness::unlocked(sample_data());
    h.ws_mut().group_editor = Some(GroupEditor::default());
    h.settle();

    h.click("Create");
    assert!(h.ws().group_editor.as_ref().unwrap().error.is_some());
    assert_eq!(h.ws().data.groups.len(), 1);

    h.fill("e.g. Production", "Test");
    h.click("Create");
    assert!(h.ws().group_editor.is_none());
    let saved = h.saved_data();
    assert!(saved.groups.iter().any(|g| g.name == "Test"), "saved");

    h.ws_mut().group_editor = Some(GroupEditor::default());
    h.settle();
    h.fill("e.g. Production", "Discarded");
    h.click("Cancel");
    assert!(h.ws().group_editor.is_none());
    assert!(!h.ws().data.groups.iter().any(|g| g.name == "Discarded"));
}

#[test]
fn grid_and_list_toggles() {
    let mut h = Harness::unlocked(sample_data());
    assert_eq!(h.button("Grid").toggled, Some(true));

    h.click("List");
    assert!(h.ws().list_view);
    assert_eq!(h.button("List").toggled, Some(true));
    let db = h.button("db");
    assert!(
        db.rect.width() > 900.0,
        "in the list the card spans the full width"
    );

    h.click("Grid");
    assert!(!h.ws().list_view);
    assert!(h.button("db").rect.width() < 500.0);
}

#[test]
fn search_filters_and_closes_with_escape() {
    let mut h = Harness::unlocked(sample_data());
    h.click("Search (Ctrl+F)");
    assert!(h.ws().search_open);

    h.type_text("web");
    h.settle();
    assert!(h.has(Role::Button, "web-1"), "match from the group");
    assert!(!h.has(Role::Button, "db"));

    h.key(Key::Escape);
    assert!(!h.ws().search_open);
    assert!(h.ws().search.is_empty());
    assert!(h.has(Role::Button, "db"));
}

#[test]
fn quick_connect_prefills_the_editor() {
    let mut h = Harness::unlocked(sample_data());
    h.click("Search (Ctrl+F)");
    h.type_text("root@new.example:2200");
    h.key(Key::Enter);
    let ed = h.ws().editor.as_ref().expect("editor open");
    assert_eq!(ed.address, "new.example");
    assert_eq!(ed.conn.port, "2200");
    assert_eq!(ed.conn.username, "root");
    assert!(ed.info.is_some());
}

#[test]
fn editor_validates_and_saves_a_host() {
    let mut h = Harness::unlocked(sample_data());
    h.click("New host");

    h.click("Save");
    assert!(
        h.ws().editor.as_ref().unwrap().error.is_some(),
        "address missing"
    );

    h.fill("IP or hostname", "192.168.1.50");
    h.fill("e.g. Production web server", "New server");
    h.fill("inherit from the group", "admin");
    h.fill("22", "abc");
    h.click("Save");
    assert!(
        h.ws().editor.as_ref().unwrap().error.is_some(),
        "port is not a number"
    );

    h.fill("22", "2222");
    // Set the group through the picker, further down in the editor
    h.scroll(pos2(1100.0, 450.0), -800.0);
    let combo = h.find_where("group picker", |n| {
        n.role == Role::ComboBox && (n.value.contains("No group") || n.label.contains("No group"))
    });
    h.click_node(&combo);
    let option = h.find_where("Production entry", |n| {
        n.label == "Production" && n.rect.min.x > SCREEN.x - EDITOR_W
    });
    h.click_node(&option);
    h.click("Save");

    assert!(h.ws().editor.is_none());
    assert!(h.shows_text("Saved."));
    let saved = h.saved_data();
    let new = saved
        .hosts
        .iter()
        .find(|x| x.label == "New server")
        .expect("saved");
    assert_eq!(new.address, "192.168.1.50");
    assert_eq!(new.settings.port, Some(2222));
    assert_eq!(new.settings.username.as_deref(), Some("admin"));
    let prod = saved
        .groups
        .iter()
        .find(|g| g.name == "Production")
        .unwrap();
    assert_eq!(new.group.as_ref(), Some(&prod.id));
}

#[test]
fn editor_password_eye_works() {
    let mut h = Harness::unlocked(sample_data());
    h.click("New host");
    h.click("Show password");
    assert!(h.ws().editor.as_ref().unwrap().conn.show_password);
}

#[test]
fn group_card_opens_the_group_and_breadcrumb_goes_back() {
    let mut h = Harness::unlocked(sample_data());
    h.click("Production");
    assert!(h.ws().current_group.is_some());
    assert!(h.has(Role::Button, "web-1"));
    assert!(!h.has(Role::Button, "db"));

    let back = h.find(Role::Link, "All hosts");
    h.click_node(&back);
    assert!(h.ws().current_group.is_none());
    assert!(h.has(Role::Button, "db"));
}

#[test]
fn host_card_click_selects_and_enter_connects() {
    let port = closing_server();
    let mut data = VaultData::default();
    data.hosts.push(host("Loopback", "127.0.0.1", port, None));
    let mut h = Harness::unlocked(data);

    h.click("Loopback");
    assert_eq!(h.ws().selected, Some(host_id(&h, "Loopback")));
    assert_eq!(h.button("Loopback").toggled, Some(true));

    h.key(Key::Enter);
    assert_eq!(h.ws().tabs.len(), 1);
}

#[test]
fn host_context_menu_edits_and_deletes() {
    let mut h = Harness::unlocked(sample_data());
    let db = h.button("db");

    h.right_click(&db);
    for item in ["Connect", "Edit", "Delete"] {
        assert!(h.has(Role::MenuItem, item), "menu has {item}");
    }
    h.click_menu("Edit");
    assert_eq!(h.ws().editor.as_ref().unwrap().address, "10.0.0.20");
    h.click("Close (Esc)");

    // Delete asks first, Cancel keeps the host
    let db = h.button("db");
    h.right_click(&db);
    h.click_menu("Delete");
    assert!(h.shows_text("Delete host?"));
    h.click("Cancel");
    assert_eq!(h.ws().data.hosts.len(), 2);

    let db = h.button("db");
    h.right_click(&db);
    h.click_menu("Delete");
    h.click("Delete");
    assert_eq!(h.ws().data.hosts.len(), 1);
    assert!(!h.saved_data().hosts.iter().any(|x| x.label == "db"));
}

#[test]
fn group_context_menu_opens_and_deletes_after_asking() {
    let mut h = Harness::unlocked(sample_data());
    let card = h.button("Production");
    h.right_click(&card);
    h.click_menu("Open");
    assert!(h.ws().current_group.is_some());

    let back = h.find(Role::Link, "All hosts");
    h.click_node(&back);
    let card = h.button("Production");
    h.right_click(&card);
    h.click_menu("Delete group");
    assert!(h.shows_text("Delete group?"));
    assert_eq!(h.ws().data.groups.len(), 1, "only after confirming");

    h.click("Delete");
    assert!(h.ws().data.groups.is_empty());
    // The host from the group is kept and is now at the top
    let saved = h.saved_data();
    let web = saved.hosts.iter().find(|x| x.label == "web-1").unwrap();
    assert_eq!(web.group, None);
}

#[test]
fn empty_vault_offers_a_new_host_button() {
    let mut h = Harness::unlocked(VaultData::default());
    assert!(h.shows_text("Welcome to"));
    for way in ["Create first host", "Import from ~/.ssh", "Local terminal"] {
        assert!(h.has(Role::Button, way), "start button {way}");
    }
    h.click("Create first host");
    assert!(h.ws().editor.is_some());
    h.click("Close (Esc)");
    h.click("Import from ~/.ssh");
    assert!(h.ws().import.is_some());
}

#[test]
fn session_tab_reconnect_close_and_switch() {
    let port = closing_server();
    let mut data = VaultData::default();
    data.hosts.push(host("Loopback", "127.0.0.1", port, None));
    let mut h = Harness::unlocked(data);

    let card = h.button("Loopback");
    h.double_click(&card);
    assert_eq!(h.ws().tabs.len(), 1);
    h.wait_until("connection closed", |h| {
        h.ws()
            .tabs
            .first()
            .is_some_and(|t| matches!(t.state(), TabState::Closed))
    });
    assert!(h.has(Role::Button, "Reconnect"));

    // Reconnect replaces the session in the same tab with a new one to the same host
    let old_pane = h.ws().tabs[0].focused_pane().id;
    h.click("Reconnect");
    assert_eq!(h.ws().tabs.len(), 1);
    assert_ne!(h.ws().tabs[0].focused_pane().id, old_pane);
    assert_eq!(h.ws().tabs[0].host_id(), Some(&host_id(&h, "Loopback")));

    // Switch between vault and tab
    h.click("Vaults");
    assert!(h.ws().active == Active::Vault);
    let tab = h.find_where("Loopback tab", |n| {
        n.role == Role::Button && n.label == "Loopback" && n.rect.max.y <= TABBAR_H
    });
    h.click_node(&tab);
    assert!(matches!(h.ws().active, Active::Tab(_)));

    // Close with the X on the tab
    h.click("Close tab: Loopback");
    assert!(h.ws().tabs.is_empty());
    assert!(h.ws().active == Active::Vault);
}

#[test]
fn closed_session_bar_closes_the_tab() {
    let port = closing_server();
    let mut data = VaultData::default();
    data.hosts.push(host("Loopback", "127.0.0.1", port, None));
    let mut h = Harness::unlocked(data);
    let card = h.button("Loopback");
    h.right_click(&card);
    h.click_menu("Connect");
    h.wait_until("connection closed", |h| {
        h.ws()
            .tabs
            .first()
            .is_some_and(|t| matches!(t.state(), TabState::Closed))
    });
    h.click("Close tab");
    assert!(h.ws().tabs.is_empty());
}

#[test]
fn reconnect_after_the_host_was_deleted_says_so() {
    let port = closing_server();
    let mut data = VaultData::default();
    data.hosts.push(host("Loopback", "127.0.0.1", port, None));
    let mut h = Harness::unlocked(data);
    let card = h.button("Loopback");
    h.double_click(&card);
    h.wait_until("connection closed", |h| {
        h.ws()
            .tabs
            .first()
            .is_some_and(|t| matches!(t.state(), TabState::Closed))
    });
    let id = host_id(&h, "Loopback");
    h.ws_mut().data.remove_host(&id);
    h.click("Reconnect");
    assert!(h.ws().tabs.is_empty());
    assert!(h.shows_text("no longer in the vault"));
}

fn prompt(changed_from: Option<String>) -> (HostKeyPrompt, oneshot::Receiver<bool>) {
    let (tx, rx) = oneshot::channel();
    let p = HostKeyPrompt {
        source: hostkeys::PromptSource::Pane(99),
        host: "127.0.0.1".into(),
        port: 2222,
        info: HostKeyInfo {
            algorithm: "ssh-ed25519".into(),
            key_base64: "AAAAC3NzaC1lZDI1NTE5AAAAIEtestkeytestkeytestkeytestkeytestkeyte".into(),
            fingerprint: "SHA256:testfingerprint".into(),
        },
        changed_from,
        reply: Some(tx),
    };
    (p, rx)
}

#[test]
fn trusting_a_new_host_key_saves_it() {
    let mut h = Harness::unlocked(sample_data());
    let (p, mut rx) = prompt(None);
    h.ws_mut().prompt = Some(p);
    h.settle();
    assert!(h.shows_text("SHA256:testfingerprint"));

    h.click("Trust and connect");
    assert_eq!(rx.try_recv(), Ok(true));
    assert!(h.ws().prompt.is_none());
    assert_eq!(h.saved_data().known_hosts.entries().len(), 1);
}

#[test]
fn cancelling_a_new_host_key_refuses_it() {
    let mut h = Harness::unlocked(sample_data());
    let (p, mut rx) = prompt(None);
    h.ws_mut().prompt = Some(p);
    h.settle();
    h.click("Cancel");
    assert_eq!(rx.try_recv(), Ok(false));
    assert!(h.ws().data.known_hosts.entries().is_empty());
}

#[test]
fn changed_host_key_warning_only_closes() {
    let mut h = Harness::unlocked(sample_data());
    let (mut p, _rx) = prompt(Some("ssh-ed25519  SHA256:old".into()));
    p.reply = None;
    h.ws_mut().prompt = Some(p);
    h.settle();
    assert!(h.shows_text("Host key changed"));
    assert!(!h.has(Role::Button, "Trust and connect"));
    h.click("Got it");
    assert!(h.ws().prompt.is_none());
    assert!(h.ws().data.known_hosts.entries().is_empty());
}

#[test]
fn known_host_entry_can_be_removed() {
    let mut data = sample_data();
    data.known_hosts.trust_new(
        "srv.example",
        22,
        "ssh-ed25519",
        "AAAAC3NzaC1lZDI1NTE5AAAAIEtestkeytestkeytestkeytestkeytestkeyte",
        1,
    );
    let mut h = Harness::unlocked(data);
    h.click("Known hosts");
    assert!(h.shows_text("srv.example:22"));
    h.click("Remove entry");
    assert!(h.ws().data.known_hosts.entries().is_empty());
    assert!(h.saved_data().known_hosts.entries().is_empty());
}

#[test]
fn palette_filters_moves_and_runs_actions() {
    let mut h = Harness::unlocked(sample_data());
    h.key_with(CTRL, Key::K);
    assert!(h.ws().palette.is_some());
    for label in ["web-1", "db", "New host", "New group", "Lock vault"] {
        assert!(h.has(Role::ListBoxOption, label), "palette shows {label}");
    }

    // Arrow keys move the highlight
    h.key(Key::ArrowDown);
    assert_eq!(h.ws().palette_index, 1);
    h.key(Key::ArrowUp);
    h.key(Key::ArrowUp);
    let last = palette_items(&h.ws().tabs, &h.ws().data, "").len() - 1;
    assert_eq!(h.ws().palette_index, last, "wraps from top to bottom");

    // Search and run with Enter
    h.type_text("group");
    h.settle();
    assert!(h.has(Role::ListBoxOption, "New group"));
    assert!(!h.has(Role::ListBoxOption, "db"));
    h.key(Key::Enter);
    assert!(h.ws().palette.is_none());
    assert!(h.ws().group_editor.is_some());
}

#[test]
fn palette_row_click_and_background_click() {
    let mut h = Harness::unlocked(sample_data());
    h.key_with(CTRL, Key::K);
    let row = h.find(Role::ListBoxOption, "New host");
    h.click_node(&row);
    assert!(h.ws().palette.is_none());
    assert!(h.ws().editor.is_some());
    h.click("Close (Esc)");

    // A click next to the palette closes it
    h.key_with(CTRL, Key::K);
    h.press_at(
        pos2(SCREEN.x / 2.0, SCREEN.y - 60.0),
        PointerButton::Primary,
    );
    h.settle();
    assert!(h.ws().palette.is_none());
}

#[test]
fn palette_items_put_actions_last() {
    let data = sample_data();
    let all = palette_items(&[], &data, "");
    assert_eq!(all.len(), 9, "2 hosts and 7 actions");
    assert!(matches!(all[0], PaletteItem::Host(..)));
    assert_eq!(all[2], PaletteItem::NewHost);
    assert_eq!(all[8], PaletteItem::Lock);

    let only_lock = palette_items(&[], &data, "lock");
    assert_eq!(only_lock, vec![PaletteItem::Lock]);
    assert!(palette_items(&[], &data, "does-not-exist").is_empty());
}

/// Checks a view: every control has a name, lies fully inside the window
/// (or is cut off only by a scroll area), is big enough to hit and covers
/// no other control and no text. Popups stay inside the window, and the host
/// list keeps room to show hosts.
fn check_layout(h: &Harness, screen: &str) {
    let window = Rect::from_min_size(Pos2::ZERO, h.screen).expand(0.5);
    let shown = |n: &&Node| n.visible.width() > 0.5 && n.visible.height() > 0.5;
    let clickable: Vec<&Node> = h.nodes.iter().filter(|n| n.is_clickable()).collect();
    assert!(!clickable.is_empty(), "{screen}: no buttons found");

    for n in &clickable {
        assert!(
            !n.label.trim().is_empty(),
            "{screen}: button without a name at {:?}",
            n.rect
        );
        let cut = egui::Vec2b::new(
            n.visible.width() + 1.0 < n.rect.width(),
            n.visible.height() + 1.0 < n.rect.height(),
        );
        // Out of view entirely: some scroll area must bring it back
        let reachable = if n.visible.width() < 0.5 || n.visible.height() < 0.5 {
            n.scrolls.any()
        } else {
            (!cut.x || n.scrolls.x) && (!cut.y || n.scrolls.y)
        };
        assert!(
            n.role != Role::MenuItem || n.rect.width() <= widgets::MENU_MAX_W + 0.5,
            "{screen}: the menu with {:?} is {} px wide",
            n.label,
            n.rect.width()
        );
        if cut.any() {
            assert!(
                reachable,
                "{screen}: {:?} is cut off and cannot be scrolled to: {:?} of {:?}",
                n.label, n.visible, n.rect
            );
        } else {
            assert!(
                window.contains_rect(n.rect),
                "{screen}: {:?} sticks out of the window: {:?}",
                n.label,
                n.rect
            );
            if n.role == Role::Button {
                let small = n.rect.width().min(n.rect.height());
                assert!(
                    small >= 20.0,
                    "{screen}: {:?} is too small ({small} px)",
                    n.label
                );
            }
        }
        assert!(
            !shown(n) || window.contains_rect(n.visible),
            "{screen}: {:?} is drawn outside the window: {:?}",
            n.label,
            n.visible
        );
    }

    let overlap = |a: &Node, b: &Node| {
        let o = a.visible.intersect(b.visible);
        let nested = a.visible.contains_rect(b.visible) || b.visible.contains_rect(a.visible);
        a.layer == b.layer && !nested && o.width().max(0.0) * o.height().max(0.0) > 1.0
    };
    // Fields and pickers must not lie under buttons either
    let field = |n: &&Node| {
        matches!(
            n.role,
            Role::TextInput
                | Role::PasswordInput
                | Role::MultilineTextInput
                | Role::ComboBox
                | Role::CheckBox
        )
    };
    let visible: Vec<&Node> = h
        .nodes
        .iter()
        .filter(|n| n.is_clickable() || field(n))
        .filter(shown)
        .collect();
    for (i, a) in visible.iter().enumerate() {
        for b in &visible[i + 1..] {
            assert!(
                !overlap(a, b),
                "{screen}: {:?} and {:?} overlap",
                if a.label.is_empty() {
                    &a.placeholder
                } else {
                    &a.label
                },
                if b.label.is_empty() {
                    &b.placeholder
                } else {
                    &b.label
                }
            );
        }
    }
    let texts = h
        .nodes
        .iter()
        .filter(|n| n.role == Role::Label)
        .filter(shown);
    for t in texts {
        for b in &visible {
            assert!(
                !overlap(t, b),
                "{screen}: the text {:?} runs under {:?}",
                if t.label.is_empty() {
                    &t.value
                } else {
                    &t.label
                },
                b.label
            );
        }
    }

    // Menus, popups and dialogs
    h.ctx.memory(|m| {
        for layer in m.areas().visible_layer_ids() {
            if let Some(r) = m.area_rect(layer.id) {
                assert!(
                    window.contains_rect(r),
                    "{screen}: a popup sticks out of the window: {r:?}"
                );
            }
        }
    });
    check_host_list(h, screen);
}

/// While hosts are listed, the list keeps at least about 120 px of height
/// (or shows all of it, if it is shorter).
fn check_host_list(h: &Harness, screen: &str) {
    let State::Unlocked(ws) = &h.app.state else {
        return;
    };
    if ws.active != Active::Vault || ws.section != Section::Hosts {
        return;
    }
    let names: std::collections::HashSet<&str> =
        ws.data.hosts.iter().map(|x| x.label.as_str()).collect();
    let cards: Vec<&Node> = h
        .nodes
        .iter()
        .filter(|n| n.role == Role::Button && n.toggled.is_some())
        .filter(|n| names.contains(n.label.as_str()) && n.rect.max.y > TABBAR_H)
        .collect();
    if cards.is_empty() {
        return;
    }
    // The scroll bar of the list runs along its whole height
    let bar = h
        .nodes
        .iter()
        .filter(|n| n.role == Role::ScrollBar && n.rect.min.x > SIDEBAR_W)
        .map(|n| n.rect.height())
        .reduce(f32::max);
    match bar {
        Some(height) => assert!(
            height + 1.0 >= 120.0,
            "{screen}: the host list is only {height} px high"
        ),
        None => {
            let cut = cards
                .iter()
                .find(|n| n.visible.height() + 1.0 < n.rect.height());
            assert!(
                cut.is_none(),
                "{screen}: {cut:?} is cut off without a scroll bar"
            );
        }
    }
}

#[test]
fn layouts_are_clean_on_every_screen() {
    let mut h = Harness::new();
    check_layout(&h, "Create vault");

    let mut h2 = Harness::with_vault(sample_data());
    check_layout(&h2, "Unlock");
    h2.fill("Password", MASTER);
    h2.key(Key::Enter);
    h2.wait_until("unlocked", |h| !h.is_locked());
    check_layout(&h2, "Hosts");

    for section in ["Keychain", "Known hosts", "History"] {
        h2.click(section);
        check_layout(&h2, section);
    }
    h2.click("Hosts");
    h2.click("New host");
    check_layout(&h2, "Editor");
    h2.click("Close (Esc)");
    h2.click("List");
    check_layout(&h2, "List");
    h2.click("SFTP");
    check_layout(&h2, "SFTP");

    h.click("Maximize");
    check_layout(&h, "Create vault after maximizing");
}

use portius_core::model::{
    ForwardKind, HistoryEntry, HistoryOutcome, Identity, PortForward, Snippet, SshKey,
};
use portius_ssh::keys::{KeyKind, generate};

/// Sample data with everything: key, identity, snippet, forward, history.
fn rich_data() -> VaultData {
    let mut d = sample_data();
    let k = generate(KeyKind::Ed25519, "test@ui", None).unwrap();
    let key = SshKey {
        id: Id::new(),
        label: "Laptop".into(),
        private_openssh: k.private_openssh,
        public_openssh: k.public_openssh,
        passphrase: None,
        certificate: None,
    };
    d.identities.push(Identity {
        id: Id::new(),
        label: "Deploy".into(),
        username: "deploy".into(),
        password: Some(Secret::new("pw")),
        key: Some(key.id.clone()),
    });
    d.keys.push(key);
    d.snippets.push(Snippet {
        id: Id::new(),
        label: "Disk".into(),
        script: "df -h".into(),
        package: String::new(),
        targets: Vec::new(),
    });
    let db = d.hosts.iter().find(|h| h.label == "db").unwrap().id.clone();
    d.port_forwards.push(PortForward {
        id: Id::new(),
        label: "Postgres".into(),
        host: db.clone(),
        kind: ForwardKind::Local,
        bind_address: "127.0.0.1".into(),
        bind_port: 15432,
        destination_host: "localhost".into(),
        destination_port: 5432,
    });
    d.push_history(HistoryEntry {
        id: Id::new(),
        host: Some(db),
        label: "db".into(),
        address: "10.0.0.20".into(),
        port: 22,
        username: "tester".into(),
        kind: "ssh".into(),
        started_unix: now_unix() - 600,
        ended_unix: Some(now_unix() - 300),
        outcome: HistoryOutcome::Failed,
        error: Some("Login failed".into()),
    });
    d
}

#[test]
fn layouts_are_clean_on_every_new_screen() {
    let mut h = Harness::unlocked(rich_data());
    for section in [
        "Keychain",
        "Port forwarding",
        "Snippets",
        "Known hosts",
        "History",
        "Settings",
    ] {
        h.click(section);
        check_layout(&h, section);
    }
    for page in [
        "Terminal",
        "Local terminal",
        "Security",
        "Keyboard shortcuts",
        "About",
        "Appearance",
    ] {
        h.click(page);
        check_layout(&h, page);
    }
    // Every editor on the right
    h.click("Keychain");
    h.click("Laptop");
    check_layout(&h, "Edit key");
    h.click("Deploy");
    check_layout(&h, "Identity");
    h.click("Key");
    check_layout(&h, "Generate key");
    h.click("Port forwarding");
    h.click("Edit: Postgres");
    check_layout(&h, "Forward");
    h.click("Snippets");
    h.click("Disk");
    check_layout(&h, "Snippet");
    h.click("Hosts");
    let card = h.button("Production");
    h.right_click(&card);
    h.click_menu("Edit");
    check_layout(&h, "Edit group");
    h.click("Close (Esc)");
    h.ws_mut().import = Some(import_ui::ImportDialog::default());
    h.settle();
    // Behind a dialog the cards stay in the tree: only the dialog itself
    check_nodes(
        &h,
        "Import",
        &["SSH config", "Known hosts", "Read file", "Cancel"],
    );
}

/// Like `check_layout`, but only for the named buttons (for example in a dialog).
fn check_nodes(h: &Harness, screen: &str, labels: &[&str]) {
    let window = Rect::from_min_size(Pos2::ZERO, h.screen);
    let nodes: Vec<Node> = labels.iter().map(|l| h.find(Role::Button, l)).collect();
    for n in &nodes {
        assert!(
            window.contains_rect(n.rect),
            "{screen}: {:?} sticks out",
            n.label
        );
        assert!(n.rect.height() >= 20.0, "{screen}: {:?} too small", n.label);
    }
    for (i, a) in nodes.iter().enumerate() {
        for b in &nodes[i + 1..] {
            let o = a.rect.intersect(b.rect);
            assert!(
                o.width().max(0.0) * o.height().max(0.0) <= 1.0,
                "{screen}: {:?} and {:?} overlap",
                a.label,
                b.label
            );
        }
    }
}

#[test]
fn generating_a_key_saves_it_and_shows_the_public_key() {
    let mut h = Harness::unlocked(sample_data());
    h.click("Keychain");
    h.click("Generate key");
    h.fill("e.g. Laptop 2026", "My key");
    h.click("Generate");
    h.wait_until("key generated", |h| h.ws().data.keys.len() == 1);
    let saved = h.saved_data();
    assert_eq!(saved.keys.len(), 1);
    assert_eq!(saved.keys[0].label, "My key");
    assert!(saved.keys[0].public_openssh.starts_with("ssh-ed25519 "));
    // Then the editor is in edit mode with the public key
    assert!(h.shows_text("ssh-ed25519 AAAA"));
    h.click("Copy public key");
    assert!(h.shows_text("Public key copied."));
}

#[test]
fn deleting_a_key_asks_and_clears_references() {
    let mut data = rich_data();
    let kid = data.keys[0].id.clone();
    data.hosts[0].settings.key = Some(kid.clone());
    let mut h = Harness::unlocked(data);
    h.click("Keychain");
    let card = h.button("Laptop");
    h.right_click(&card);
    h.click_menu("Delete");
    assert!(h.shows_text("Delete key?"));
    h.click("Delete");
    let saved = h.saved_data();
    assert!(saved.keys.is_empty());
    assert_eq!(saved.hosts[0].settings.key, None);
    assert_eq!(saved.identities[0].key, None);
}

#[test]
fn importing_a_pasted_key_checks_it() {
    let mut h = Harness::unlocked(sample_data());
    h.ws_mut().open_key_panel(keychain::KeyMode::Import, None);
    h.settle();
    h.click("Import");
    assert!(h.shows_text("not a private key"), "empty text is rejected");
    let k = generate(KeyKind::Ed25519, "imported", Some("pass-123")).unwrap();
    if let Some(Panel::Key(kp)) = &mut h.ws_mut().panel {
        kp.private_text = SecretInput(k.private_openssh.expose().to_string());
    }
    h.settle();
    h.click("Import");
    assert!(
        h.shows_text("Passphrase"),
        "protected key asks for the passphrase"
    );
    h.fill("if the key is protected", "pass-123");
    h.click("Import");
    let saved = h.saved_data();
    assert_eq!(saved.keys.len(), 1);
    assert_eq!(saved.keys[0].public_openssh, k.public_openssh);
    assert_eq!(
        saved.keys[0].passphrase.as_ref().unwrap().expose(),
        "pass-123"
    );
}

#[test]
fn identity_is_created_from_the_keychain_menu() {
    let mut h = Harness::unlocked(sample_data());
    h.click("Keychain");
    h.click("Key: more actions");
    h.click_menu("New identity");
    h.fill("e.g. deploy", "ops");
    h.click("Save");
    let saved = h.saved_data();
    assert_eq!(saved.identities.len(), 1);
    assert_eq!(saved.identities[0].label, "ops");
}

#[test]
fn snippet_is_created_validated_and_deleted() {
    let mut h = Harness::unlocked(sample_data());
    h.click("Snippets");
    h.click("New snippet");
    h.click("Save");
    assert!(
        h.ws().panel.is_some(),
        "without a name the editor stays open"
    );
    h.fill("e.g. Check disk space", "Uptime");
    let field = h.field("df -h\nfree -m");
    h.click_node(&field);
    h.type_text("uptime");
    h.click("Save");
    assert_eq!(h.saved_data().snippets[0].script, "uptime");
    let card = h.button("Uptime");
    h.right_click(&card);
    h.click_menu("Delete");
    h.click("Delete");
    assert!(h.saved_data().snippets.is_empty());
}

#[test]
fn forward_rule_is_validated_saved_and_fails_cleanly_without_server() {
    let port = closing_server();
    let mut data = VaultData::default();
    data.hosts.push(host("Loopback", "127.0.0.1", port, None));
    let mut h = Harness::unlocked(data);
    h.click("Port forwarding");
    h.click("New forward");
    h.click("Save");
    assert!(h.shows_text("Please choose the host"));
    let hid = host_id(&h, "Loopback");
    if let Some(Panel::Forward(fp)) = &mut h.ws_mut().panel {
        fp.host = Some(hid);
    }
    h.settle();
    h.fill("e.g. 8080", "0");
    h.scroll(pos2(1100.0, 450.0), -800.0);
    h.fill("e.g. localhost or db.internal", "localhost");
    h.fill("e.g. 5432", "80");
    h.click("Save");
    assert!(h.shows_text("Port"), "port 0 is not valid");
    h.fill("e.g. 8080", "18080");
    h.click("Save");
    let rule = h.saved_data().port_forwards[0].clone();
    assert_eq!(rule.bind_port, 18080);
    // Starting fails on the test server, which closes every connection
    h.click("Start");
    h.wait_until("error", |h| {
        h.ws()
            .forwards
            .get(&rule.id)
            .is_some_and(|f| f.state == forwarding::FwdState::Failed)
    });
    assert!(
        h.has(Role::Button, "Start"),
        "can be started again after the error"
    );
}

#[test]
fn failed_connection_lands_in_history_and_history_can_be_cleared() {
    let port = closing_server();
    let mut data = VaultData::default();
    data.hosts.push(host("Loopback", "127.0.0.1", port, None));
    let mut h = Harness::unlocked(data);
    let card = h.button("Loopback");
    h.double_click(&card);
    h.wait_until("connection closed", |h| {
        h.ws()
            .tabs
            .first()
            .is_some_and(|t| matches!(t.state(), TabState::Closed))
    });
    let saved = h.saved_data();
    assert_eq!(saved.history.len(), 1);
    assert_eq!(saved.history[0].outcome, HistoryOutcome::Failed);
    assert!(saved.history[0].ended_unix.is_some());
    h.click("Vaults");
    h.click("History");
    assert!(h.shows_text("Loopback"));
    h.click("Clear history");
    assert!(h.shows_text("Clear history?"));
    h.click("Delete");
    assert!(h.saved_data().history.is_empty());
}

#[test]
fn settings_are_saved_and_history_can_be_turned_off() {
    let mut h = Harness::unlocked(sample_data());
    h.click("Settings");
    h.scroll(pos2(800.0, 500.0), -300.0);
    h.click("Theme Nord");
    h.click("Terminal");
    h.click("Bar");
    let c = h.find(Role::CheckBox, "Blinking cursor");
    assert_eq!(c.toggled, Some(false));
    h.click_node(&c);
    assert_eq!(
        h.find(Role::CheckBox, "Blinking cursor").toggled,
        Some(true)
    );
    // "History" in the settings navigation, not in the vault sidebar
    let nav = h.find_where("History in the settings", |n| {
        n.label == "History" && n.rect.min.x > SIDEBAR_W
    });
    h.click_node(&nav);
    let c = h.find(Role::CheckBox, "Keep history (at most 500 entries)");
    h.click_node(&c);
    let s = h.saved_data().settings;
    assert_eq!(s.terminal_theme, "Nord");
    assert_eq!(s.cursor_style, portius_core::model::CursorStyle::Beam);
    assert!(!s.keep_history);
    assert!(s.cursor_blink);
}

#[test]
fn idle_vault_locks_itself() {
    let mut data = sample_data();
    data.settings.auto_lock_minutes = 5;
    let mut h = Harness::unlocked(data);
    assert!(!h.is_locked());
    let t = h.time;
    h.ws_mut().last_input = t - 301.0;
    h.frame();
    h.settle();
    assert!(h.is_locked(), "locked after 5 minutes without input");
}

#[test]
fn master_password_can_be_changed() {
    let mut h = Harness::unlocked(sample_data());
    h.click("Settings");
    h.click("Security");
    h.click("Change master password");
    h.fill("your current password", "wrong-password-1");
    h.fill("at least 10 characters", "new-password-456");
    h.fill("enter it again", "new-password-456");
    h.click("Change");
    h.wait_until("error", |h| {
        h.ws()
            .settings_ui
            .password
            .as_ref()
            .is_some_and(|p| p.busy.is_none() && p.error.is_some())
    });
    assert!(h.shows_text("The current password is wrong."));
    h.fill("your current password", MASTER);
    h.fill("at least 10 characters", "new-password-456");
    h.fill("enter it again", "new-password-456");
    h.click("Change");
    h.wait_until("changed", |h| h.ws().settings_ui.password.is_none());
    assert!(
        h.store().unlock(MASTER.as_bytes()).is_err(),
        "old password no longer works"
    );
    assert_eq!(
        h.store().unlock(b"new-password-456").unwrap().1.hosts.len(),
        2
    );
}

#[test]
fn terminal_splits_broadcasts_searches_and_closes_panes() {
    let port = closing_server();
    let mut data = VaultData::default();
    data.hosts.push(host("Loopback", "127.0.0.1", port, None));
    data.snippets.push(Snippet {
        id: Id::new(),
        label: "Disk".into(),
        script: "df -h".into(),
        package: String::new(),
        targets: Vec::new(),
    });
    let mut h = Harness::unlocked(data);
    let card = h.button("Loopback");
    h.double_click(&card);
    h.click("Split side by side (Ctrl+Shift+D)");
    assert_eq!(h.ws().tabs[0].panes.len(), 2);
    assert!(!h.ws().tabs[0].vertical);
    check_layout(&h, "Split terminal");
    h.click("Broadcast to all panes (Ctrl+Shift+B)");
    assert!(h.ws().tabs[0].broadcast);
    h.click("Split top and bottom (Ctrl+Shift+E)");
    assert_eq!(h.ws().tabs[0].panes.len(), 3);
    assert!(h.ws().tabs[0].vertical);
    h.click("Search (Ctrl+Shift+F)");
    assert!(h.ws().tabs[0].search.is_some());
    h.click("Close search");
    assert!(h.ws().tabs[0].search.is_none());
    h.click("Snippets (Ctrl+Shift+S)");
    assert!(h.has(Role::Button, "Run"));
    check_layout(&h, "Terminal with snippets");
    h.click("Snippets (Ctrl+Shift+S)");
    let close = h.find_where("Close pane", |n| n.label.starts_with("Close pane"));
    h.click_node(&close);
    assert_eq!(h.ws().tabs[0].panes.len(), 2);
}

#[test]
fn tab_context_menu_duplicates_and_closes() {
    let port = closing_server();
    let mut data = VaultData::default();
    data.hosts.push(host("Loopback", "127.0.0.1", port, None));
    let mut h = Harness::unlocked(data);
    let card = h.button("Loopback");
    h.double_click(&card);
    let tab = h.find_where("Loopback tab", |n| {
        n.role == Role::Button && n.label == "Loopback" && n.rect.min.y < TABBAR_H
    });
    h.right_click(&tab);
    h.click_menu("Duplicate");
    assert_eq!(h.ws().tabs.len(), 2);
    let tab = h.find_where("Loopback tab", |n| {
        n.role == Role::Button && n.label == "Loopback" && n.rect.min.y < TABBAR_H
    });
    h.right_click(&tab);
    h.click_menu("Close tab");
    assert_eq!(h.ws().tabs.len(), 1);
}

#[test]
fn group_settings_are_edited_and_inherited() {
    let mut h = Harness::unlocked(sample_data());
    let card = h.button("Production");
    h.right_click(&card);
    h.click_menu("Edit");
    h.fill("inherit from the parent group", "group-admin");
    h.fill("22, or from the parent group", "2200");
    h.click("Save");
    let saved = h.saved_data();
    let g = saved
        .groups
        .iter()
        .find(|g| g.name == "Production")
        .unwrap();
    assert_eq!(g.settings.username.as_deref(), Some("group-admin"));
    assert_eq!(g.settings.port, Some(2200));
}

#[test]
fn host_can_be_duplicated() {
    let mut h = Harness::unlocked(sample_data());
    let db = h.button("db");
    h.right_click(&db);
    h.click_menu("Duplicate");
    assert!(h.saved_data().hosts.iter().any(|x| x.label == "db (copy)"));
}

#[test]
fn ssh_config_import_previews_and_never_takes_proxy_command() {
    let mut h = Harness::unlocked(VaultData::default());
    let file = h.dir.join("config");
    std::fs::write(
        &file,
        "Host web\n  HostName web.example.com\n  User deploy\n  ProxyCommand nc %h %p\nHost *\n  Port 2222\n",
    )
    .unwrap();
    h.ws_mut().import = Some(import_ui::ImportDialog::default());
    h.settle();
    h.fill("Path to the file", &file.display().to_string());
    h.click("Read file");
    assert!(h.shows_text("1 hosts found"));
    assert!(h.shows_text("ProxyCommand"));
    h.click("Import");
    let saved = h.saved_data();
    assert_eq!(saved.hosts.len(), 1);
    assert_eq!(saved.hosts[0].address, "web.example.com");
    assert_eq!(saved.hosts[0].settings.port, Some(2222));
    h.click("Done");
    assert!(h.ws().import.is_none());
}

#[test]
fn sftp_lists_the_test_home_and_reports_connection_errors() {
    let port = closing_server();
    let mut data = VaultData::default();
    data.hosts.push(host("Loopback", "127.0.0.1", port, None));
    let mut h = Harness::unlocked(data);
    let local = h.dir.join("local");
    std::fs::create_dir_all(local.join("subfolder")).unwrap();
    std::fs::write(local.join("file.txt"), "hello").unwrap();
    h.ws_mut().sftp.local_path = local.clone();
    h.ws_mut().sftp.local.clear();
    h.click("SFTP");
    assert!(h.has(Role::Button, "subfolder"));
    assert!(h.has(Role::Button, "file.txt"));
    h.click("New folder (local)");
    h.fill("e.g. backup", "new");
    h.click("Create");
    assert!(local.join("new").is_dir());
    // Escaping the path while creating is rejected
    h.click("New folder (local)");
    h.fill("e.g. backup", "../outside");
    h.click("Create");
    assert!(!h.dir.join("outside").exists());
    // Connect to a server that closes right away
    h.click("Loopback");
    h.wait_until("SFTP error", |h| {
        matches!(h.ws().sftp.conn, sftp::ConnState::Failed(_))
    });
    assert!(h.shows_text("SSH connection failed") || h.shows_text("failed"));
}

#[test]
fn second_host_key_question_waits_in_line() {
    let mut h = Harness::unlocked(sample_data());
    let (p1, mut rx1) = prompt(None);
    let (mut p2, mut rx2) = prompt(None);
    p2.host = "second.example".into();
    h.ws_mut().queue_prompt(p1);
    h.ws_mut().queue_prompt(p2);
    h.settle();
    h.click("Trust and connect");
    assert_eq!(rx1.try_recv(), Ok(true));
    assert!(
        h.ws()
            .prompt
            .as_ref()
            .is_some_and(|p| p.host == "second.example"),
        "second question comes"
    );
    h.click("Cancel");
    assert_eq!(rx2.try_recv(), Ok(false));
    assert!(h.ws().prompt.is_none());
}

#[test]
fn start_animation_plays_once_and_any_key_skips_it() {
    let mut h = Harness::new();
    h.app.state = State::Locked(Box::new(LockScreen {
        intro: true,
        ..LockScreen::default()
    }));
    h.frame();
    h.frame();
    // In the middle of the start animation: the logo is still drawing
    let drawing = |h: &Harness| match &h.app.state {
        State::Locked(l) => l.logo.as_ref().map(|(_, p, _)| *p),
        _ => None,
    };
    let p = drawing(&h).expect("logo is being drawn");
    assert!(p.chevron < 1.0 && p.cursor < 1.0, "not done yet: {p:?}");
    // A key jumps to the end
    h.key(Key::Space);
    assert_eq!(drawing(&h), Some(crate::logo::Progress::DONE));
    assert!(h.lock_screen().skipped);
    assert!(h.has(Role::Button, "Create vault"));
}

#[test]
fn start_animation_ends_by_itself() {
    let mut h = Harness::new();
    h.app.state = State::Locked(Box::new(LockScreen {
        intro: true,
        ..LockScreen::default()
    }));
    // ~2.5 s at 60 frames per second
    for _ in 0..150 {
        h.frame();
    }
    match &h.app.state {
        State::Locked(l) => {
            assert_eq!(
                l.logo.as_ref().map(|(_, p, _)| *p),
                Some(crate::logo::Progress::DONE)
            );
            assert!(!l.skipped);
        }
        _ => panic!("expected locked"),
    }
}

#[test]
fn reduced_motion_is_saved_and_remembered_before_unlock() {
    let mut h = Harness::unlocked(sample_data());
    h.click("Settings");
    h.scroll(pos2(800.0, 500.0), -600.0);
    let c = h.find(Role::CheckBox, "Reduce motion");
    h.click_node(&c);
    assert!(h.saved_data().settings.reduce_motion);
    assert!(anim::reduced(), "applies right away");
    let marker = motion_marker(&h.store()).unwrap();
    assert!(marker.exists(), "remembered for the next start");
    // Off again: marker gone
    let c = h.find(Role::CheckBox, "Reduce motion");
    h.click_node(&c);
    assert!(!marker.exists());
    assert!(!anim::reduced());
}

#[test]
fn a_design_changes_the_app_but_not_the_terminals() {
    let mut data = sample_data();
    data.settings.terminal_theme = "Nord".into();
    let mut h = Harness::unlocked(data);
    h.click("Settings");
    h.click("Design Forest");
    assert_eq!(theme::design().name, "Forest", "applies right away");
    assert_eq!(h.ctx.global_style().visuals.window_fill, theme::popup());
    let s = h.saved_data().settings;
    assert_eq!(
        (s.design.as_str(), s.terminal_theme.as_str()),
        ("Forest", "Nord")
    );

    // The other way round
    h.fill("Search", "dracula");
    h.click("Theme Dracula");
    let s = h.saved_data().settings;
    assert_eq!(
        (s.design.as_str(), s.terminal_theme.as_str()),
        ("Forest", "Dracula")
    );
}

#[test]
fn the_lock_screen_knows_the_design_at_the_next_start() {
    let mut h = Harness::unlocked(sample_data());
    h.click("Settings");
    h.click("Design Daylight");
    let start = |h: &Harness| {
        theme::set_design(&theme::DESIGNS[0]);
        let rt = h.app.rt.clone();
        App::new(rt, h.store(), KdfParams::MINIMUM);
        theme::design().name
    };
    assert_eq!(start(&h), "Daylight");
    let file = design_file(&h.store()).unwrap();
    std::fs::write(&file, "from a newer version").unwrap();
    assert_eq!(start(&h), "Plum", "an unknown name is the default");
    std::fs::remove_file(&file).unwrap();
    assert_eq!(start(&h), "Plum");
}

#[test]
fn undo_after_a_reset_brings_the_design_back() {
    let mut data = sample_data();
    data.settings.design = "Sand".into();
    let mut h = Harness::unlocked(data);
    assert_eq!(theme::design().name, "Sand");
    h.click("Settings");
    h.click("Reset to defaults");
    assert_eq!(theme::design().name, "Plum");
    h.click("Undo");
    assert_eq!(theme::design().name, "Sand");
    let file = design_file(&h.store()).unwrap();
    assert_eq!(std::fs::read_to_string(file).unwrap(), "Sand");
}

#[test]
fn dialogs_settle_in_and_stay_clickable() {
    let mut h = Harness::unlocked(sample_data());
    let db = h.button("db");
    h.right_click(&db);
    h.click_menu("Delete");
    // After settling the dialog is in place and usable
    assert!(h.shows_text("Delete host?"));
    h.click("Cancel");
    assert!(h.ws().confirm_delete.is_none());
}

/// Guard: motion rules from "premium-ui-gestaltung", checked in the source.
#[test]
fn motion_rules_are_kept_in_the_source() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    let mut stack = vec![root];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                files.push(p);
            }
        }
    }
    let mut problems = Vec::new();
    for f in &files {
        let name = f.file_name().unwrap().to_string_lossy().to_string();
        if name == "anim.rs" || name == "ui_tests.rs" {
            continue;
        }
        let text = std::fs::read_to_string(f).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            // 1. Durations only from tokens
            for call in ["anim::progress(", "anim::enter(", "anim::leave("] {
                if code.contains(call) {
                    let stmt: String = lines[i..(i + 4).min(lines.len())].join(" ");
                    if !stmt.contains("dur::") {
                        problems.push(format!(
                            "{name}:{}: duration without token: {}",
                            i + 1,
                            line.trim()
                        ));
                    }
                }
            }
            // 2. egui animations and curves only through anim.rs
            for banned in [
                "animate_bool_with_time",
                "emath::easing",
                "animate_value_with_time",
            ] {
                if code.contains(banned) {
                    problems.push(format!("{name}:{}: {banned} only in anim.rs", i + 1));
                }
            }
        }
    }
    assert!(
        problems.is_empty(),
        "Rules broken:\n{}",
        problems.join("\n")
    );
}

#[test]
fn reduced_motion_jumps_to_the_end() {
    anim::set_reduced(true);
    assert_eq!(anim::progress(10.0, 10.0, anim::dur::D4), 1.0);
    assert_eq!(anim::pulse(1.1), 1.0);
    anim::set_reduced(false);
    assert!(anim::progress(10.0, 10.0, anim::dur::D4) < 1.0);
}

#[test]
fn dragging_a_local_file_onto_the_server_column_starts_an_upload() {
    let mut h = Harness::unlocked(sample_data());
    let local = h.dir.join("drag");
    std::fs::create_dir_all(&local).unwrap();
    std::fs::write(local.join("file.txt"), "hello").unwrap();
    let mut server = {
        let st = &mut h.ws_mut().sftp;
        st.local_path = local.clone();
        st.local.clear();
        st.fake_connected(None, "/home/tester")
    };
    h.click("SFTP");
    let row = h.button("file.txt");
    let from = row.rect.center();
    let to = pos2(SCREEN.x * 0.75, SCREEN.y * 0.5);
    h.events.push(Event::PointerMoved(from));
    h.frame();
    h.events.push(Event::PointerButton {
        pos: from,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    h.frame();
    for i in 1..=12 {
        let p = from + (to - from) * (i as f32 / 12.0);
        h.events.push(Event::PointerMoved(p));
        h.frame();
    }
    h.events.push(Event::PointerButton {
        pos: to,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    h.frame();
    h.settle();
    let t = h.ws().sftp.transfers.first().expect("transfer created");
    assert!(t.upload, "left to right means upload");
    assert_eq!(t.name, "file.txt");
    assert!(
        server
            .sent()
            .iter()
            .any(|c| matches!(c, SftpCommand::Upload { local: l, .. } if l.ends_with("file.txt")))
    );
}

#[test]
fn deleting_can_be_undone_from_the_notice() {
    let mut h = Harness::unlocked(sample_data());
    let db = h.button("db");
    h.right_click(&db);
    h.click_menu("Delete");
    h.click("Delete");
    assert!(!h.saved_data().hosts.iter().any(|x| x.label == "db"));
    h.click("Undo");
    assert!(h.shows_text("Restored."));
    assert!(
        h.saved_data().hosts.iter().any(|x| x.label == "db"),
        "back and saved"
    );
}

#[test]
fn settings_search_finds_options_across_pages() {
    let mut h = Harness::unlocked(sample_data());
    h.click("Settings");
    h.fill("Search", "password");
    assert!(h.shows_text("Search results"));
    assert!(
        h.has(Role::Button, "Change master password"),
        "from Security"
    );
    h.fill("Search", "dark");
    assert!(
        h.has(Role::Button, "Theme Dracula"),
        "theme through a keyword"
    );
    h.fill("Search", "doesnotexist");
    assert!(h.shows_text("Nothing found"));
}

#[test]
fn reset_to_defaults_can_be_undone() {
    let mut data = sample_data();
    data.settings.terminal_theme = "Nord".into();
    data.settings.font_size = 20;
    let mut h = Harness::unlocked(data);
    h.click("Settings");
    h.click("Reset to defaults");
    assert_eq!(h.saved_data().settings.font_size, 14);
    h.click("Undo");
    let s = h.saved_data().settings;
    assert_eq!((s.font_size, s.terminal_theme.as_str()), (20, "Nord"));
}

#[test]
fn failed_connection_shows_cause_and_ways_out() {
    let port = closing_server();
    let mut data = VaultData::default();
    data.hosts.push(host("Loopback", "127.0.0.1", port, None));
    let mut h = Harness::unlocked(data);
    let card = h.button("Loopback");
    h.double_click(&card);
    h.wait_until("connection closed", |h| {
        h.ws()
            .tabs
            .first()
            .is_some_and(|t| matches!(t.state(), TabState::Closed))
    });
    assert!(h.shows_text("Connection interrupted") || h.shows_text("Server"));
    for b in ["Reconnect", "Copy details", "Close tab"] {
        assert!(h.has(Role::Button, b), "button {b}");
    }
    check_layout(&h, "error card");
    h.click("Copy details");
    assert!(h.shows_text("Details copied."));
}

#[test]
fn favorites_move_to_the_top_and_sorting_is_saved() {
    let mut h = Harness::unlocked(sample_data());
    let db = h.button("db");
    h.right_click(&db);
    h.click_menu("Add to favorites");
    assert!(h.shows_text("Favorites"));
    let saved = h.saved_data();
    assert_eq!(saved.favorites.len(), 1);
    h.click("Sort");
    h.click_menu("Recently connected");
    assert_eq!(
        h.saved_data().settings.host_sort,
        portius_core::model::HostSort::Recent
    );
    let db = h.button("db");
    h.right_click(&db);
    h.click_menu("Remove from favorites");
    assert!(h.saved_data().favorites.is_empty());
}

#[test]
fn hovering_a_host_card_offers_connect() {
    let port = closing_server();
    let mut data = VaultData::default();
    data.hosts.push(host("Loopback", "127.0.0.1", port, None));
    let mut h = Harness::unlocked(data);
    let card = h.button("Loopback");
    h.events.push(Event::PointerMoved(card.rect.center()));
    h.settle();
    h.click("Connect: Loopback");
    assert_eq!(h.ws().tabs.len(), 1, "the button on the card connects");
}

#[test]
fn palette_groups_results_into_sections() {
    let mut h = Harness::unlocked(sample_data());
    h.key_with(CTRL, Key::K);
    let y = |t: &str| {
        h.nodes
            .iter()
            .find(|n| n.label == t || n.value == t)
            .unwrap_or_else(|| panic!("{t} missing"))
            .rect
            .min
            .y
    };
    // Heading, then its entries, then the next section
    assert!(y("HOSTS") < y("ACTIONS"));
    let host_row = h.find_where("db row in the palette", |n| {
        n.label == "db" && n.role == Role::ListBoxOption
    });
    assert!(y("HOSTS") < host_row.rect.min.y && host_row.rect.min.y < y("ACTIONS"));
}

#[test]
fn editor_explains_difficult_terms() {
    let mut h = Harness::unlocked(sample_data());
    h.click("New host");
    h.scroll(pos2(1100.0, 450.0), -800.0);
    h.click("Advanced");
    h.scroll(pos2(1100.0, 450.0), -800.0);
    for term in ["Jump host", "Identity", "Key", "Startup snippet"] {
        assert!(
            h.shows_text(&format!("What is {term}?")),
            "explanation for {term}"
        );
    }
}

/// Tab to a server that closes right away; then it pretends to be
/// connected (input goes nowhere).
/// A tab whose session stays at "connecting" (the server never answers).
fn waiting_tab(h: &mut Harness) {
    let hst = host("Silent", "127.0.0.1", silent_server(), None);
    let id = hst.id.clone();
    h.ws_mut().data.hosts.push(hst);
    let (ctx, rt) = (h.ctx.clone(), h.app.rt.clone());
    h.ws_mut().open_session(&ctx, &rt, &id);
    h.settle();
    assert!(matches!(h.ws().tabs[0].state(), TabState::Connecting));
}

fn connected_tab(h: &mut Harness) {
    let port = closing_server();
    let hst = host("Loopback", "127.0.0.1", port, None);
    let id = hst.id.clone();
    h.ws_mut().data.hosts.push(hst);
    let (ctx, rt) = (h.ctx.clone(), h.app.rt.clone());
    h.ws_mut().open_session(&ctx, &rt, &id);
    h.wait_until("connection closed", |h| {
        h.ws()
            .tabs
            .last()
            .is_some_and(|t| matches!(t.state(), TabState::Closed))
    });
    let p = &mut h.ws_mut().tabs.last_mut().unwrap().panes[0];
    p.state = TabState::Connected;
    p.error = None;
    p.may_retry = false;
    p.retry_at = None;
    p.focus_next = true;
    h.settle();
}

#[test]
fn many_tabs_spill_into_a_menu_and_the_active_one_stays_visible() {
    let mut h = Harness::unlocked(VaultData::default());
    for _ in 0..16 {
        connected_tab(&mut h);
    }
    h.ws_mut().active = Active::Vault;
    h.settle();
    check_layout(&h, "Many tabs");
    let more = h.find_where("overflow button", |n| {
        n.role == Role::Button && n.label.ends_with("more tabs")
    });
    // Tabs sit in the bar at the top; the host cards below have the same name
    let in_bar = |n: &Node| n.label == "Loopback" && n.rect.max.y <= TABBAR_H;
    let shown = h.nodes.iter().filter(|n| in_bar(n)).count();
    let hidden: usize = more.label.split(' ').next().unwrap().parse().unwrap();
    assert_eq!(shown + hidden, 16, "every tab is in the bar or in the menu");

    // Picking a hidden tab makes it active and puts it into the bar
    h.click_node(&more);
    let items: Vec<Node> = h
        .nodes
        .iter()
        .filter(|n| n.role == Role::MenuItem && n.label == "Loopback")
        .cloned()
        .collect();
    assert_eq!(items.len(), hidden);
    h.click_node(&items[hidden - 1]);
    h.settle();
    assert!(matches!(h.ws().active, Active::Tab(_)));
    assert!(
        h.nodes.iter().any(|n| in_bar(n) && n.toggled == Some(true)),
        "the active tab is shown"
    );
    check_layout(&h, "Many tabs, last one active");
}

#[test]
fn the_system_seen_on_the_first_connection_sets_the_icon() {
    let mut h = Harness::unlocked(VaultData::default());
    connected_tab(&mut h);
    let (tx, events) = std::sync::mpsc::channel();
    let (commands, _keep) = tokio::sync::mpsc::unbounded_channel();
    h.ws_mut().tabs[0].panes[0].handle = portius_ssh::SessionHandle { commands, events };
    tx.send(portius_ssh::SessionEvent::System("ID=debian\n".into()))
        .unwrap();
    h.settle();
    assert_eq!(h.ws().tabs[0].panes[0].os, OsHint::Debian);
    assert_eq!(h.saved_data().hosts[0].os, OsHint::Debian);

    // A choice made by hand is never overwritten
    h.ws_mut().data.hosts[0].os = OsHint::Arch;
    tx.send(portius_ssh::SessionEvent::System("ID=ubuntu\n".into()))
        .unwrap();
    h.settle();
    assert_eq!(h.ws().data.hosts[0].os, OsHint::Arch);
}

/// A connected tab whose server is this test: (events to it, commands from it).
fn shell_tab(
    h: &mut Harness,
) -> (
    std::sync::mpsc::Sender<SessionEvent>,
    tokio::sync::mpsc::UnboundedReceiver<SessionCommand>,
) {
    connected_tab(h);
    let (tx, events) = std::sync::mpsc::channel();
    let (commands, rx) = tokio::sync::mpsc::unbounded_channel();
    h.ws_mut().tabs[0].panes[0].handle = SessionHandle { commands, events };
    h.settle();
    (tx, rx)
}

/// Everything sent to the shell since the last call.
fn sent(rx: &mut tokio::sync::mpsc::UnboundedReceiver<SessionCommand>) -> String {
    let mut out = Vec::new();
    while let Ok(c) = rx.try_recv() {
        if let SessionCommand::Input(b) = c {
            out.extend(b);
        }
    }
    String::from_utf8(out).unwrap()
}

#[test]
fn typed_commands_are_remembered_and_suggested() {
    let mut h = Harness::unlocked(VaultData::default());
    let (tx, mut rx) = shell_tab(&mut h);
    let say = |h: &mut Harness, text: &str| {
        tx.send(SessionEvent::Data(text.as_bytes().to_vec()))
            .unwrap();
        h.settle();
    };
    say(&mut h, "me@web:~$ ");
    for (cmd, reply) in [("git status", "clean"), ("sudo id", "[sudo] password: ")] {
        h.type_text(cmd);
        say(&mut h, cmd);
        h.key(Key::Enter);
        say(&mut h, &format!("\r\n{reply}"));
        if cmd.starts_with("sudo") {
            // Not shown, so not kept
            h.type_text("hunter2");
            h.key(Key::Enter);
        }
        say(&mut h, "\r\nme@web:~$ ");
    }
    let texts = |h: &Harness| -> Vec<String> {
        let c = h.ws().data.commands.iter();
        c.map(|c| c.text.clone()).collect()
    };
    assert_eq!(texts(&h), ["sudo id", "git status"]);
    assert_eq!(
        h.ws().data.commands[0].host,
        Some(h.ws().data.hosts[0].id.clone())
    );
    h.wait_secs(6.0);
    h.settle();
    assert_eq!(h.saved_data().commands.len(), 2, "saved after a while");

    // Gray preview, taken with the right arrow
    sent(&mut rx);
    h.type_text("git");
    say(&mut h, "git");
    assert_eq!(
        h.ws().tabs[0].panes[0].view.preview.as_deref(),
        Some("git status")
    );
    h.key(Key::ArrowRight);
    assert_eq!(sent(&mut rx), "git status");
    say(&mut h, " status");
    // Without a preview the key goes to the shell
    h.key(Key::ArrowRight);
    assert_eq!(sent(&mut rx), "\u{1b}[C");
    h.key_with(Modifiers::CTRL, Key::C);
    say(&mut h, "^C\r\nme@web:~$ ");
    sent(&mut rx);

    // The list: also what only contains the text, never runs by itself
    h.type_text("id");
    say(&mut h, "id");
    h.key_with(Modifiers::CTRL, Key::Space);
    assert!(h.has(Role::ListBoxOption, "sudo id") || h.shows_text("sudo id"));
    check_layout(&h, "suggestions");
    h.key(Key::Enter);
    assert_eq!(sent(&mut rx), "id\u{7f}\u{7f}sudo id");
    say(&mut h, "\u{8}\u{8}sudo id");

    // Forget one from the list
    h.key_with(Modifiers::CTRL, Key::C);
    say(&mut h, "^C\r\nme@web:~$ ");
    h.key_with(Modifiers::CTRL, Key::Space);
    h.key(Key::ArrowDown);
    h.key(Key::Delete);
    assert_eq!(texts(&h), ["sudo id"]);
    h.key(Key::Escape);
    sent(&mut rx);
    h.key(Key::ArrowUp);
    assert_eq!(
        sent(&mut rx),
        "\u{1b}[A",
        "closed: keys go to the shell again"
    );

    // Switched off: nothing is kept or shown
    h.ws_mut().data.settings.suggest_commands = false;
    h.key(Key::Enter);
    say(&mut h, "\r\nme@web:~$ ");
    h.type_text("uptime");
    say(&mut h, "uptime");
    h.key(Key::Enter);
    assert_eq!(texts(&h), ["sudo id"]);
}

#[test]
fn forgotten_commands_can_be_brought_back() {
    let mut data = VaultData::default();
    data.remember_command("git status", None);
    let mut h = Harness::unlocked(data);
    h.click("Settings");
    h.ws_mut().settings_ui.page = settings::SettingsPage::History;
    h.settle();
    let forget = |n: &Node| n.role == Role::Button && n.label == "Forget commands";
    let button = h.scroll_to("forget button", forget);
    h.click_node(&button);
    assert!(h.saved_data().commands.is_empty());
    h.click("Undo");
    assert_eq!(h.saved_data().commands.len(), 1);
}

#[test]
fn the_server_overview_asks_only_while_open() {
    let mut h = Harness::unlocked(VaultData::default());
    let (tx, mut rx) = shell_tab(&mut h);
    let asked = |rx: &mut tokio::sync::mpsc::UnboundedReceiver<SessionCommand>| {
        let mut n = 0;
        while let Ok(c) = rx.try_recv() {
            n += usize::from(matches!(c, SessionCommand::Stats));
        }
        n
    };
    h.wait_secs(10.0);
    assert_eq!(asked(&mut rx), 0);
    h.click("Server overview (Ctrl+Shift+I)");
    h.settle();
    assert_eq!(asked(&mut rx), 1);
    let answer = |cpu: &str, up: u32| {
        let disk = "/dev/sda1 1000000 950000 50000 95% /\n/dev/sdb1 9000000 100 1 1% /mnt/a very long name of a mounted drive\n";
        SessionEvent::Stats(Some(format!(
            "@cpu\ncpu  {cpu}\ncpu0 1\n@mem\nMemTotal: 4000000 kB\nMemAvailable: 1000000 kB\n@load\n0.1 0.2 0.3\n@up\n{up}.0 1\n@net\neth0: 0 0 0 0 0 0 0 0 0\n@df\n{disk}@end\n"
        )))
    };
    tx.send(answer("0 0 0 0", 100_000)).unwrap();
    h.settle();
    h.wait_secs(1.5);
    assert_eq!(asked(&mut rx), 1);
    tx.send(answer("25 0 0 75", 100_002)).unwrap();
    h.settle();
    for text in ["25 %", "75 %", "95 %", "1 core", "Disk /", "1 day 3 h"] {
        assert!(h.shows_text(text), "{text}");
    }
    check_layout(&h, "server overview");
    h.resize(SMALL);
    h.settle();
    check_layout(&h, "server overview, small");

    // The snippets take its place
    h.key_with(Modifiers::CTRL | Modifiers::SHIFT, Key::S);
    assert!(!h.ws().tabs[0].server_open);
    asked(&mut rx);
    h.wait_secs(10.0);
    assert_eq!(asked(&mut rx), 0);
}

fn press(h: &mut Harness, pos: Pos2, button: PointerButton, pressed: bool) {
    h.events.push(Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: Modifiers::NONE,
    });
}

/// Middle of the terminal (right of the sidebar, below the tab bar).
fn terminal_center() -> Pos2 {
    pos2(SCREEN.x * 0.45, SCREEN.y * 0.6)
}

#[test]
fn terminal_right_click_menu_selects_searches_and_clears() {
    let mut h = Harness::unlocked(VaultData::default());
    connected_tab(&mut h);
    h.ws_mut().tabs[0].panes[0]
        .view
        .feed(b"line one\r\nline two\r\n");
    let c = terminal_center();
    h.press_at(c, PointerButton::Secondary);
    h.settle();
    for item in ["Copy", "Paste", "Select all", "Search", "Clear terminal"] {
        assert!(h.has(Role::MenuItem, item), "menu item {item}");
    }
    h.click_menu("Search");
    assert!(
        h.ws().tabs[0].search.is_some(),
        "Search opens the search bar"
    );
    h.ws_mut().tabs[0].search = None;
    h.settle();
    h.press_at(c, PointerButton::Secondary);
    h.settle();
    h.click_menu("Clear terminal");
    assert!(!h.has(Role::MenuItem, "Clear terminal"), "menu closes");
}

#[test]
fn right_click_can_paste_directly_instead() {
    let mut data = VaultData::default();
    data.settings.right_click_paste = true;
    let mut h = Harness::unlocked(data);
    connected_tab(&mut h);
    let c = terminal_center();
    h.press_at(c, PointerButton::Secondary);
    h.settle();
    assert!(!h.has(Role::MenuItem, "Select all"), "no menu");
    assert!(
        h.commands
            .iter()
            .any(|c| matches!(c, ViewportCommand::RequestPaste))
    );
}

#[test]
fn pasting_several_lines_asks_first() {
    let mut h = Harness::unlocked(VaultData::default());
    connected_tab(&mut h);
    h.events.push(Event::Paste("ls\nrm -rf old\n".into()));
    h.settle();
    assert!(h.shows_text("Paste 2 lines?"));
    assert!(h.shows_text("rm -rf old"), "preview shows the lines");
    check_nodes(&h, "Confirm paste", &["Paste", "Cancel"]);
    h.click("Cancel");
    assert!(h.ws().tabs[0].panes[0].view.pending_paste().is_none());
    // Enter pastes
    h.events.push(Event::Paste("a\nb".into()));
    h.settle();
    assert!(h.ws().tabs[0].panes[0].view.pending_paste().is_some());
    h.key(Key::Enter);
    h.settle();
    assert!(h.ws().tabs[0].panes[0].view.pending_paste().is_none());
    // One line without a break does not ask
    h.events.push(Event::Paste("whoami".into()));
    h.settle();
    assert!(h.ws().tabs[0].panes[0].view.pending_paste().is_none());
}

#[test]
fn paste_warning_can_be_turned_off() {
    let mut data = VaultData::default();
    data.settings.paste_warning = false;
    let mut h = Harness::unlocked(data);
    connected_tab(&mut h);
    h.events.push(Event::Paste("ls\npwd\n".into()));
    h.settle();
    assert!(h.ws().tabs[0].panes[0].view.pending_paste().is_none());
}

#[test]
fn links_open_only_for_http_and_https() {
    sessions::OPENED.with(|o| o.borrow_mut().clear());
    let mut h = Harness::unlocked(VaultData::default());
    connected_tab(&mut h);
    let id = h.ws().tabs[0].id;
    let rt = h.app.rt.clone();
    let ctx = h.ctx.clone();
    h.ws_mut().term_action(
        &ctx,
        &rt,
        id,
        sessions::TermAction::OpenUrl("https://example.com/x".into()),
    );
    h.ws_mut().term_action(
        &ctx,
        &rt,
        id,
        sessions::TermAction::OpenUrl("https://a b\" & calc".into()),
    );
    h.settle();
    assert_eq!(
        sessions::OPENED.with(|o| o.borrow().clone()),
        ["https://example.com/x"]
    );
    assert!(h.shows_text("Could not open the link"));
}

#[test]
fn ctrl_mouse_wheel_zooms_the_terminal() {
    let mut h = Harness::unlocked(VaultData::default());
    connected_tab(&mut h);
    let c = terminal_center();
    h.events.push(Event::PointerMoved(c));
    h.frame();
    for _ in 0..3 {
        h.events.push(Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0.0, 1.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: CTRL,
        });
        h.frame();
    }
    h.settle();
    let z = h.ws().tabs[0].zoom.expect("zoom set");
    assert!(z > 14.0, "got bigger: {z}");
}

#[test]
fn background_tabs_show_new_output() {
    let mut h = Harness::unlocked(VaultData::default());
    connected_tab(&mut h);
    h.ws_mut().active = Active::Vault;
    h.ws_mut().tabs[0].panes[0].view.feed(b"new");
    h.settle();
    assert!(
        h.ws().tabs[0].panes[0].view.activity,
        "in the background the dot stays"
    );
    let id = h.ws().tabs[0].id;
    h.ws_mut().active = Active::Tab(id);
    h.settle();
    assert!(!h.ws().tabs[0].panes[0].view.activity, "seen: dot gone");
}

#[test]
fn ctrl_number_jumps_between_tabs_and_shift_goes_back() {
    let mut h = Harness::unlocked(VaultData::default());
    connected_tab(&mut h);
    connected_tab(&mut h);
    connected_tab(&mut h);
    let ids: Vec<u64> = h.ws().tabs.iter().map(|t| t.id).collect();
    h.key_with(CTRL, Key::Num1);
    assert_eq!(h.ws().active, Active::Tab(ids[0]));
    h.key_with(CTRL, Key::Num9);
    assert_eq!(h.ws().active, Active::Tab(ids[2]), "Ctrl+9 is the last tab");
    h.key_with(CTRL | Modifiers::SHIFT, Key::Tab);
    assert_eq!(h.ws().active, Active::Tab(ids[1]), "back");
    h.key_with(CTRL, Key::Tab);
    assert_eq!(h.ws().active, Active::Tab(ids[2]), "forward");
}

#[test]
fn tabs_can_be_renamed() {
    let mut h = Harness::unlocked(VaultData::default());
    connected_tab(&mut h);
    let tab = h.button("Loopback");
    h.right_click(&tab);
    h.click_menu("Rename");
    assert!(h.shows_text("Rename tab"));
    h.fill("Tab name", "Production DB");
    h.click("Save");
    assert_eq!(h.ws().tabs[0].title(), "Production DB");
    // Empty: back to the host's name
    let tab = h.button("Production DB");
    h.double_click(&tab);
    h.fill("Tab name", "");
    h.click("Save");
    assert_eq!(h.ws().tabs[0].title(), "Loopback");
}

#[test]
fn tabs_are_reordered_by_dragging() {
    let mut h = Harness::unlocked(VaultData::default());
    connected_tab(&mut h);
    connected_tab(&mut h);
    let rename = |h: &mut Harness, i: usize, name: &str| {
        h.ws_mut().tabs[i].custom_title = Some(name.into());
    };
    rename(&mut h, 0, "one");
    rename(&mut h, 1, "two");
    h.settle();
    let from = h.button("two").rect.center();
    let to = h.button("one").rect.center();
    h.events.push(Event::PointerMoved(from));
    h.frame();
    press(&mut h, from, PointerButton::Primary, true);
    h.frame();
    for i in 1..=10 {
        h.events
            .push(Event::PointerMoved(from + (to - from) * (i as f32 / 10.0)));
        h.frame();
    }
    press(&mut h, to, PointerButton::Primary, false);
    h.settle();
    let order: Vec<String> = h.ws().tabs.iter().map(|t| t.title()).collect();
    assert_eq!(order, ["two", "one"]);
}

#[test]
fn dropped_session_in_the_background_is_reported_with_a_way_there() {
    // The server closes only once the tab is in the background
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (hidden, is_hidden) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        for c in listener.incoming() {
            let _ = is_hidden.recv();
            drop(c);
        }
    });
    let mut data = VaultData::default();
    data.hosts.push(host("Late", "127.0.0.1", port, None));
    let mut h = Harness::unlocked(data);
    let card = h.button("Late");
    h.double_click(&card);
    h.ws_mut().active = Active::Vault;
    hidden.send(()).unwrap();
    h.wait_until("drop", |h| {
        matches!(h.ws().tabs[0].state(), TabState::Closed)
    });
    // The login never finished: it was never connected, so nothing was lost
    assert!(h.shows_text("Late: Could not connect."));
    assert!(!h.shows_text("Connection lost"));
    h.click("Go to tab");
    assert_eq!(h.ws().active, Active::Tab(h.ws().tabs[0].id));
}

#[test]
fn lost_connection_reconnects_by_itself_and_can_be_stopped() {
    let mut h = Harness::unlocked(VaultData::default());
    connected_tab(&mut h);
    // Like a drop after a real connection
    let now = h.time;
    {
        let p = &mut h.ws_mut().tabs[0].panes[0];
        p.state = TabState::Closed;
        p.error = Some("Connection interrupted".into());
        p.may_retry = true;
        p.retry_at = Some(now + 0.5);
    }
    h.frame();
    h.frame();
    assert!(h.shows_text("Retrying in 1 s (attempt 1 of 10)"));
    let old = h.ws().tabs[0].panes[0].id;
    h.wait_until("new attempt", |h| h.ws().tabs[0].panes[0].id != old);
    assert_eq!(h.ws().tabs[0].panes[0].retries, 1);
    // The test server closes again: the next attempt is scheduled
    h.wait_until("second drop", |h| {
        h.ws().tabs[0].panes[0].retry_at.is_some()
    });
    assert!(h.shows_text("attempt 2 of 10"));
    h.click("Do not reconnect");
    assert!(h.ws().tabs[0].panes[0].retry_at.is_none());
}

#[test]
fn never_connected_does_not_retry() {
    let port = closing_server();
    let mut data = VaultData::default();
    data.hosts.push(host("Loopback", "127.0.0.1", port, None));
    let mut h = Harness::unlocked(data);
    let card = h.button("Loopback");
    h.double_click(&card);
    h.wait_until("drop", |h| {
        matches!(h.ws().tabs[0].state(), TabState::Closed)
    });
    assert!(
        h.ws().tabs[0].panes[0].retry_at.is_none(),
        "error on the first try: no retry"
    );
    assert_eq!(sessions::retry_delay(0), 2.0);
    assert_eq!(sessions::retry_delay(7), 120.0);
}

#[test]
fn reconnecting_keeps_trying_through_a_server_reboot() {
    // A reboot takes 30 to 90 s: the attempts must cover that and more
    let total: f64 = (0..sessions::MAX_RETRIES).map(sessions::retry_delay).sum();
    assert!(total >= 300.0, "only {total} s");
    assert_eq!(
        sessions::retry_delay(sessions::MAX_RETRIES),
        120.0,
        "at most 2 min"
    );
}

/// Replaces the session of the first pane with one the test drives.
fn fake_session(h: &mut Harness) -> std::sync::mpsc::Sender<SessionEvent> {
    let (tx, rx) = std::sync::mpsc::channel();
    let (commands, _) = tokio::sync::mpsc::unbounded_channel();
    h.ws_mut().tabs[0].panes[0].handle = SessionHandle {
        commands,
        events: rx,
    };
    tx
}

#[test]
fn a_real_drop_says_connection_lost_and_a_failed_start_does_not() {
    let mut h = Harness::unlocked(VaultData::default());
    connected_tab(&mut h);
    h.ws_mut().tabs[0].panes[0].state = TabState::Connecting;
    let events = fake_session(&mut h);
    h.ws_mut().active = Active::Vault;
    events.send(SessionEvent::Connected).unwrap();
    h.settle();
    events
        .send(SessionEvent::Closed(Some(
            portius_ssh::CONNECTION_LOST.into(),
        )))
        .unwrap();
    h.settle();
    assert!(h.shows_text("Loopback: Connection lost, reconnecting."));
    assert!(h.ws().tabs[0].panes[0].retry_at.is_some());
}

#[test]
fn many_failed_connections_come_as_one_notice() {
    let mut data = VaultData::default();
    for name in ["one", "two", "three", "four", "five"] {
        data.hosts
            .push(host(name, "127.0.0.1", closing_server(), None));
    }
    let ids: Vec<Id> = data.hosts.iter().map(|x| x.id.clone()).collect();
    let mut h = Harness::unlocked(data);
    let (ctx, rt) = (h.ctx.clone(), h.app.rt.clone());
    h.ws_mut().connect_many(&ctx, &rt, &ids);
    h.ws_mut().active = Active::Vault;
    h.wait_until("all failed", |h| {
        h.ws()
            .tabs
            .iter()
            .all(|t| matches!(t.state(), TabState::Closed))
    });
    assert!(h.shows_text("5 connections failed."));
    // In the order they failed, which differs under load
    let list = h.find_where("names", |n| n.value.ends_with(" and 1 more"));
    assert_eq!(list.value.split(", ").count(), 4);
}

#[test]
fn an_undo_notice_stays_when_another_notice_comes() {
    let mut h = Harness::unlocked(sample_data());
    let db = h.button("db");
    h.right_click(&db);
    h.click_menu("Delete");
    h.click("Delete");
    let ctx = h.ctx.clone();
    h.ws_mut().toast(&ctx, "Something else happened.", false);
    h.settle();
    assert!(h.shows_text("Something else happened."));
    h.click("Undo");
    assert!(h.saved_data().hosts.iter().any(|x| x.label == "db"));
}

#[test]
fn waiting_attempts_start_right_away_after_sleep() {
    let mut h = Harness::unlocked(VaultData::default());
    connected_tab(&mut h);
    let now = h.time;
    {
        let p = &mut h.ws_mut().tabs[0].panes[0];
        p.state = TabState::Closed;
        p.error = Some("Connection lost".into());
        p.may_retry = true;
        p.retries = 6;
        p.retry_at = Some(now + 120.0);
    }
    h.settle();
    let old = h.ws().tabs[0].panes[0].id;
    // The computer slept for a minute: the next frame comes much later
    h.wait_secs(60.0);
    assert_ne!(h.ws().tabs[0].panes[0].id, old, "tried again at once");
    assert_eq!(h.ws().tabs[0].panes[0].retries, 7);
}

#[test]
fn an_automatic_attempt_can_be_stopped_while_it_connects() {
    let mut data = VaultData::default();
    data.hosts
        .push(host("Silent", "127.0.0.1", silent_server(), None));
    let mut h = Harness::unlocked(data);
    let card = h.button("Silent");
    h.double_click(&card);
    {
        let p = &mut h.ws_mut().tabs[0].panes[0];
        p.may_retry = true;
        p.retries = 3;
    }
    h.settle();
    assert!(h.shows_text("Reconnecting, attempt 3 of 10"));
    h.click("Do not reconnect");
    let p = &h.ws().tabs[0].panes[0];
    assert!(!p.may_retry && p.retry_at.is_none());
}

#[test]
fn the_keepalive_setting_says_what_off_means() {
    let mut h = Harness::unlocked(sample_data());
    h.click("Settings");
    h.fill("Search", "keep");
    assert!(h.shows_text("a dead connection is never noticed"));
}

#[test]
fn a_dropped_forward_starts_again_with_a_notice_and_can_be_stopped() {
    let mut data = VaultData::default();
    let hst = host("Loopback", "127.0.0.1", closing_server(), None);
    let free = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let fwd = PortForward {
        id: Id::new(),
        label: "Web".into(),
        host: hst.id.clone(),
        kind: ForwardKind::Local,
        bind_address: "127.0.0.1".into(),
        bind_port: free,
        destination_host: "localhost".into(),
        destination_port: 80,
    };
    let fid = fwd.id.clone();
    data.hosts.push(hst);
    data.port_forwards.push(fwd);
    let mut h = Harness::unlocked(data);
    let (ctx, rt) = (h.ctx.clone(), h.app.rt.clone());
    h.ws_mut().start_forward(&ctx, &rt, &fid);
    // Pretend it ran before: the drop that follows is like a server reboot
    h.ws_mut().forwards.get_mut(&fid).unwrap().was_active = true;
    h.wait_until("restart planned", |h| {
        h.ws()
            .forwards
            .get(&fid)
            .is_some_and(|f| f.retry_at.is_some())
    });
    assert!(h.shows_text("Forward Web stopped, retrying."));
    h.click("Port forwarding");
    assert!(h.shows_text("Stopped, retrying in"));
    assert!(h.ws().open_things().is_some(), "quitting would close it");
    h.wait_secs(3.0);
    assert_eq!(h.ws().forwards[&fid].retries, 1, "started again");
    h.wait_until("next restart planned", |h| {
        h.ws()
            .forwards
            .get(&fid)
            .is_some_and(|f| f.retry_at.is_some())
    });
    h.click("Stop");
    assert!(!h.ws().forwards.contains_key(&fid));
}

#[test]
fn closing_the_window_with_open_sessions_asks_first() {
    let mut h = Harness::unlocked(VaultData::default());
    connected_tab(&mut h);
    h.commands.clear();
    h.close_request = true;
    h.settle();
    assert!(
        h.commands
            .iter()
            .any(|c| matches!(c, ViewportCommand::CancelClose))
    );
    assert!(h.shows_text("Quit Portius?"));
    assert!(h.shows_text("1 session is still open"));
    h.click("Cancel");
    assert!(!h.shows_text("Quit Portius?"));
    h.close_request = true;
    h.settle();
    h.commands.clear();
    h.click("Quit");
    assert!(
        h.commands
            .iter()
            .any(|c| matches!(c, ViewportCommand::Close))
    );
    // Confirmed: the next close goes through without asking
    h.commands.clear();
    h.close_request = true;
    h.settle();
    assert!(
        !h.commands
            .iter()
            .any(|c| matches!(c, ViewportCommand::CancelClose))
    );
}

#[test]
fn closing_without_sessions_does_not_ask() {
    let mut h = Harness::unlocked(sample_data());
    // A change that is saved does not count
    add_favorite(&mut h, "db");
    h.close_request = true;
    h.settle();
    assert!(
        !h.commands
            .iter()
            .any(|c| matches!(c, ViewportCommand::CancelClose))
    );
}

#[test]
fn locking_with_open_sessions_asks_first() {
    let mut h = Harness::unlocked(VaultData::default());
    connected_tab(&mut h);
    h.ws_mut().active = Active::Vault;
    h.settle();
    h.click("Lock vault");
    assert!(h.shows_text("Lock vault?"));
    h.click("Lock");
    assert!(h.is_locked());
}

#[test]
fn times_in_the_future_do_not_jump_to_the_top_of_recent() {
    let mut data = sample_data();
    data.settings.host_sort = portius_core::model::HostSort::Recent;
    let now = now_unix();
    for (i, t) in [now + 10 * 365 * 86_400, now].into_iter().enumerate() {
        let hst = data.hosts[i].clone();
        data.history.push(HistoryEntry {
            id: Id::new(),
            host: Some(hst.id.clone()),
            label: hst.label.clone(),
            address: hst.address.clone(),
            port: 22,
            username: "tester".into(),
            kind: "ssh".into(),
            started_unix: t,
            ended_unix: None,
            outcome: HistoryOutcome::Ok,
            error: None,
        });
    }
    let recent: Vec<String> = palette_items(&[], &data, "")
        .iter()
        .filter_map(|i| match i {
            PaletteItem::Recent(_, label, _) => Some(label.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(recent, ["db", "web-1"]);
    let mut hosts = data.hosts.clone();
    sort_hosts(&data, &mut hosts, now);
    let order: Vec<&str> = hosts.iter().map(|h| h.label.as_str()).collect();
    assert_eq!(order, ["db", "web-1"]);
    assert_ne!(history::when(now + 10 * 365 * 86_400, now), "just now");
}

#[test]
fn quick_connect_and_recent_hosts_in_the_palette() {
    assert_eq!(
        parse_quick("root@10.1.2.3:2222"),
        Some(("root".into(), "10.1.2.3".into(), 2222))
    );
    assert_eq!(parse_quick("a@b"), Some(("a".into(), "b".into(), 22)));
    assert_eq!(
        parse_quick("a@[fe80::1]:2200"),
        Some(("a".into(), "fe80::1".into(), 2200))
    );
    assert_eq!(
        parse_quick("a@fe80::1"),
        Some(("a".into(), "fe80::1".into(), 22))
    );
    for bad in ["@b", "a@", "a b@c", "a@b:x", "a@b:0", "a@[x]y", "web"] {
        assert!(parse_quick(bad).is_none(), "{bad}");
    }

    let mut data = sample_data();
    let db = data.hosts[1].clone();
    data.history.push(HistoryEntry {
        id: Id::new(),
        host: Some(db.id.clone()),
        label: db.label.clone(),
        address: db.address.clone(),
        port: 22,
        username: "tester".into(),
        kind: "ssh".into(),
        started_unix: now_unix() - 600,
        ended_unix: None,
        outcome: HistoryOutcome::Ok,
        error: None,
    });
    let items = palette_items(&[], &data, "");
    assert!(matches!(&items[0], PaletteItem::Recent(id, _, _) if *id == db.id));
    assert!(
        !items
            .iter()
            .any(|i| matches!(i, PaletteItem::Host(id, _, _) if *id == db.id)),
        "not twice"
    );

    let mut h = Harness::unlocked(data);
    h.key_with(CTRL, Key::K);
    assert!(h.shows_text("RECENT"));
    h.type_text("root@10.1.2.3:2222");
    h.settle();
    assert!(h.has(Role::ListBoxOption, "Connect to root@10.1.2.3:2222"));
    h.key(Key::Enter);
    h.settle();
    let ed = h.ws().editor.as_ref().expect("editor open");
    assert_eq!(
        (
            ed.address.as_str(),
            ed.conn.port.as_str(),
            ed.conn.username.as_str()
        ),
        ("10.1.2.3", "2222", "root")
    );
}

#[test]
fn host_menu_copies_the_ssh_command_and_address() {
    let mut h = Harness::unlocked(sample_data());
    let db = h.button("db");
    h.right_click(&db);
    h.click_menu("Copy SSH command");
    assert!(h.shows_text("SSH command copied."));
    let db = h.button("db");
    h.right_click(&db);
    h.click_menu("Copy address");
    assert!(h.shows_text("Address copied."));
}

#[test]
fn keyboard_works_in_the_host_overview() {
    let mut h = Harness::unlocked(sample_data());
    let db = h.button("db");
    h.click_node(&db);
    h.key_with(CTRL, Key::D);
    assert_eq!(h.ws().data.hosts.len(), 3, "Ctrl+D duplicates");
    let db = h.button("db");
    h.click_node(&db);
    h.key(Key::F2);
    assert!(
        h.ws().editor.as_ref().is_some_and(|e| e.label == "db"),
        "F2 edits"
    );
    h.key(Key::Escape);
    h.settle();
    let db = h.button("db");
    h.click_node(&db);
    h.key(Key::Delete);
    assert!(h.shows_text("Delete host?"), "Del asks");
    h.click("Cancel");
    h.key_with(CTRL, Key::N);
    assert!(
        h.ws().editor.as_ref().is_some_and(|e| e.id.is_none()),
        "Ctrl+N new"
    );
}

#[test]
fn hosts_are_dragged_into_a_group_and_back() {
    let mut h = Harness::unlocked(sample_data());
    let from = h.button("db").rect.center();
    let to = h.button("Production").rect.center();
    let drag = |h: &mut Harness, from: Pos2, to: Pos2| {
        h.events.push(Event::PointerMoved(from));
        h.frame();
        press(h, from, PointerButton::Primary, true);
        h.frame();
        for i in 1..=12 {
            h.events
                .push(Event::PointerMoved(from + (to - from) * (i as f32 / 12.0)));
            h.frame();
        }
        press(h, to, PointerButton::Primary, false);
        h.settle();
    };
    drag(&mut h, from, to);
    let prod = h.ws().data.groups[0].id.clone();
    assert_eq!(
        h.saved_data()
            .hosts
            .iter()
            .find(|x| x.label == "db")
            .unwrap()
            .group,
        Some(prod)
    );
    assert!(h.shows_text("Moved to \"Production\"."));
    // From inside the group back to the top: drag onto "All hosts"
    let g = h.button("Production");
    h.click_node(&g);
    let from = h.button("db").rect.center();
    let to = h
        .find_where("All hosts", |n| n.label == "All hosts")
        .rect
        .center();
    drag(&mut h, from, to);
    assert_eq!(
        h.saved_data()
            .hosts
            .iter()
            .find(|x| x.label == "db")
            .unwrap()
            .group,
        None
    );
}

#[test]
fn tags_filter_the_hosts() {
    let mut data = sample_data();
    data.hosts[0].tags = vec!["prod".into()];
    data.hosts[1].tags = vec!["database".into()];
    let mut h = Harness::unlocked(data);
    check_layout(&h, "Hosts with tags");
    h.click("prod");
    assert!(h.has(Role::Button, "web-1"), "also from the group");
    assert!(!h.has(Role::Button, "db"));
    h.click("All");
    assert!(h.has(Role::Button, "db"));
}

#[test]
fn notes_are_saved_with_the_host() {
    let mut h = Harness::unlocked(sample_data());
    let db = h.button("db");
    h.right_click(&db);
    h.click_menu("Edit");
    // The field is at the bottom of the editor (outside the test window); set the value directly
    assert!(
        h.nodes
            .iter()
            .any(|n| n.placeholder == "e.g. maintenance on Sundays, contact person")
    );
    h.ws_mut().editor.as_mut().unwrap().notes = "Maintenance on Sundays".into();
    h.frame();
    h.click("Save");
    let saved = h.saved_data();
    assert_eq!(
        saved.hosts.iter().find(|x| x.label == "db").unwrap().notes,
        "Maintenance on Sundays"
    );
    h.fill_search("sundays");
    assert!(h.has(Role::Button, "db"), "notes are searchable");
}

#[test]
fn snippet_placeholders_are_asked_before_running() {
    let mut data = VaultData::default();
    data.snippets.push(Snippet {
        id: Id::new(),
        label: "Logs".into(),
        script: "tail -n {{lines}} {{file}}".into(),
        package: String::new(),
        targets: Vec::new(),
    });
    let mut h = Harness::unlocked(data);
    connected_tab(&mut h);
    h.key_with(CTRL | Modifiers::SHIFT, Key::K);
    h.type_text("Logs");
    h.settle();
    h.key(Key::Enter);
    h.settle();
    assert!(h.shows_text("Values for the snippet"));
    h.fill("lines", "50");
    h.fill("file", "app.log");
    assert!(h.shows_text("tail -n 50 app.log"), "preview");
    h.click("Run");
    assert!(h.ws().snippet_fill.is_none());
}

#[test]
fn backup_is_created_and_restored_with_undo() {
    let mut h = Harness::unlocked(sample_data());
    h.click("Settings");
    h.click("Security");
    check_layout(&h, "Security with backup");
    h.click("Create backup");
    assert!(h.shows_text("A copy of the vault"));
    let file = h.dir.join("backup.stv");
    h.fill(dialogs::BACKUP_HINT, &file.display().to_string());
    h.click("Back up now");
    assert!(file.is_file(), "file created");
    assert!(h.shows_text("Backup created"));
    // Once more to the same place: not overwritten
    h.click("Create backup");
    h.fill(dialogs::BACKUP_HINT, &file.display().to_string());
    h.click("Back up now");
    assert!(h.shows_text("A file already exists there"));
    h.click("Cancel");

    // Delete something, then restore
    h.ws_mut().data.hosts.clear();
    h.settle();
    h.click("Restore");
    h.fill(dialogs::BACKUP_HINT, &file.display().to_string());
    h.fill_password("wrong");
    h.click("Restore now");
    assert!(h.shows_text("Wrong password"));
    h.fill_password(MASTER);
    h.click("Restore now");
    assert_eq!(h.saved_data().hosts.len(), 2);
    assert!(h.shows_text("Backup restored."));
    h.click("Undo");
    assert!(h.saved_data().hosts.is_empty());
}

#[test]
fn new_terminal_settings_are_saved() {
    let mut h = Harness::unlocked(sample_data());
    h.click("Settings");
    h.click("Terminal");
    check_layout(&h, "Terminal settings");
    for n in &h.nodes {
        if n.label.contains("Paste") || n.label.contains("Reconnect") || n.label.contains("lines") {
            eprintln!("NODE {:?} {:?} {:?}", n.role, n.label, n.rect);
        }
    }
    h.click("Paste");
    h.scroll(pos2(800.0, 500.0), -600.0);
    let c = h.find(Role::CheckBox, "Ask before pasting several lines");
    h.click_node(&c);
    let c = h.find(Role::CheckBox, "Reconnect automatically");
    h.click_node(&c);
    let s = h.saved_data().settings;
    assert!(s.right_click_paste && !s.paste_warning && !s.auto_reconnect);
}

fn open_new_host_editor(h: &mut Harness) {
    h.click("New host");
}

#[test]
fn telnet_and_serial_hosts_are_edited_and_saved() {
    let mut h = Harness::unlocked(VaultData::default());
    open_new_host_editor(&mut h);
    h.click("Telnet");
    assert!(h.shows_text("Telnet is not encrypted"));
    assert!(
        !h.nodes.iter().any(|n| n.placeholder == "stored encrypted"),
        "no SSH fields"
    );
    h.fill("IP or hostname", "switch.lan");
    h.click("Save");
    let saved = h.saved_data();
    let t = &saved.hosts[0];
    assert_eq!(t.protocol, portius_core::model::Protocol::Telnet);
    assert_eq!(saved.resolve(&t.id).unwrap().port, 23);

    open_new_host_editor(&mut h);
    h.click("Serial");
    assert!(
        h.nodes
            .iter()
            .any(|n| n.placeholder == crate::serial::EXAMPLE),
        "serial port field"
    );
    assert!(
        !h.nodes.iter().any(|n| n.placeholder == "IP or hostname"),
        "no address"
    );
    h.fill(
        crate::serial::EXAMPLE,
        if cfg!(windows) { "com9" } else { "ttyS9" },
    );
    h.click("RTS/CTS");
    h.click("Even");
    h.click("Save");
    let saved = h.saved_data();
    let s = saved
        .hosts
        .iter()
        .find(|x| x.protocol == portius_core::model::Protocol::Serial)
        .unwrap();
    let ser = s.serial.as_ref().unwrap();
    let port = if cfg!(windows) { "COM9" } else { "/dev/ttyS9" };
    assert_eq!((ser.port.as_str(), ser.baud), (port, 9600));
    assert_eq!(ser.flow, portius_core::model::FlowControl::Hardware);
    assert_eq!(ser.parity, portius_core::model::Parity::Even);
    assert_eq!(s.address, port);
}

#[test]
fn serial_host_on_a_missing_port_explains_the_error() {
    let mut data = VaultData::default();
    let mut s = host("Console", "COM250", 0, None);
    s.protocol = portius_core::model::Protocol::Serial;
    s.serial = Some(portius_core::model::SerialSettings {
        port: "COM250".into(),
        ..Default::default()
    });
    data.hosts.push(s);
    let mut h = Harness::unlocked(data);
    let card = h.button("Console");
    h.double_click(&card);
    h.wait_until("drop", |h| {
        matches!(h.ws().tabs[0].state(), TabState::Closed)
    });
    assert!(h.ws().tabs[0].panes[0].error.is_some());
    assert!(h.has(Role::Button, "Reconnect"));
}

#[test]
fn proxy_and_environment_are_saved_on_the_host() {
    let mut h = Harness::unlocked(sample_data());
    let db = h.button("db");
    h.right_click(&db);
    h.click_menu("Edit");
    {
        let ed = h.ws_mut().editor.as_mut().unwrap();
        ed.conn.proxy_kind = Some(portius_core::model::ProxyKind::Http);
        ed.conn.proxy_host = "proxy.example.com".into();
        ed.conn.proxy_port = "3128".into();
        ed.conn.env = "LANG=en_US.UTF-8\nTZ=Europe/Berlin".into();
    }
    h.frame();
    h.click("Save");
    let saved = h.saved_data();
    let id = saved
        .hosts
        .iter()
        .find(|x| x.label == "db")
        .unwrap()
        .id
        .clone();
    let opts = route::options(&saved, &id);
    assert_eq!(opts.proxy.unwrap().port, 3128);
    assert_eq!(
        opts.env,
        [
            ("LANG".to_string(), "en_US.UTF-8".to_string()),
            ("TZ".to_string(), "Europe/Berlin".to_string())
        ]
    );
    // Bad line: error instead of saving
    let db = h.button("db");
    h.right_click(&db);
    h.click_menu("Edit");
    h.ws_mut().editor.as_mut().unwrap().conn.env = "NO EQUALS".into();
    h.frame();
    h.click("Save");
    assert!(h.shows_text("expected NAME=value"));
}

#[test]
fn several_hosts_are_marked_with_ctrl_and_handled_together() {
    let mut data = sample_data();
    data.hosts.push(host("cache", "10.0.0.30", 22, None));
    let mut h = Harness::unlocked(data);
    let db = h.button("db");
    h.click_node(&db);
    let cache = h.button("cache");
    h.mods = CTRL;
    h.click_node(&cache);
    h.mods = Modifiers::NONE;
    h.settle();
    assert_eq!(h.ws().multi.len(), 2, "both marked");
    let cache = h.button("cache");
    h.right_click(&cache);
    assert!(h.has(Role::MenuItem, "Connect 2 hosts"));
    h.click_menu("Delete 2 hosts");
    assert!(h.shows_text("2 hosts and their forwards"));
    h.click("Delete");
    let saved = h.saved_data();
    assert_eq!(saved.hosts.len(), 1, "only web-1 is left");
    assert!(h.ws().multi.is_empty());
}

#[test]
fn a_whole_group_connects_at_once() {
    let port = closing_server();
    let mut data = VaultData::default();
    let g = group("Cluster", None);
    for n in ["n1", "n2", "n3"] {
        data.hosts.push(host(n, "127.0.0.1", port, Some(&g.id)));
    }
    data.groups.push(g);
    let mut h = Harness::unlocked(data);
    let card = h.button("Cluster");
    h.right_click(&card);
    h.click_menu("Connect all");
    assert_eq!(h.ws().tabs.len(), 3);
}

#[test]
fn tags_combine_and_can_be_renamed_and_removed() {
    let mut data = sample_data();
    data.hosts[0].tags = vec!["prod".into(), "web".into()];
    data.hosts[1].tags = vec!["prod".into()];
    let mut h = Harness::unlocked(data);
    h.click("prod");
    h.click("web");
    assert!(h.has(Role::Button, "web-1"));
    assert!(!h.has(Role::Button, "db"), "both tags must match");
    h.click("All");
    let chip = h.button("prod");
    h.right_click(&chip);
    h.click_menu("Rename tag");
    h.fill("New name", "live");
    h.click("Rename");
    assert!(
        h.saved_data()
            .hosts
            .iter()
            .all(|x| x.tags.contains(&"live".to_string()))
    );
    let chip = h.button("live");
    h.right_click(&chip);
    h.click_menu("Remove tag");
    assert!(
        h.saved_data()
            .hosts
            .iter()
            .all(|x| !x.tags.contains(&"live".to_string()))
    );
    h.click("Undo");
    assert!(
        h.saved_data()
            .hosts
            .iter()
            .all(|x| x.tags.contains(&"live".to_string()))
    );
}

#[test]
fn a_tab_is_saved_as_workspace_and_opened_again() {
    let mut h = Harness::unlocked(VaultData::default());
    connected_tab(&mut h);
    let id = h.ws().tabs[0].id;
    let (ctx, rt) = (h.ctx.clone(), h.app.rt.clone());
    h.ws_mut().split_tab(&ctx, &rt, id, true);
    h.settle();
    let tab = h.button("Loopback +1");
    h.right_click(&tab);
    h.click_menu("Save as workspace");
    h.fill("Workspace name", "Cluster");
    h.click("Save");
    let w = h.saved_data().workspaces;
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].panes.len(), 2);
    assert!(w[0].vertical);
    h.click("Vaults");
    assert!(h.shows_text("Workspaces"));
    let card = h.button("Cluster");
    h.double_click(&card);
    assert_eq!(h.ws().tabs.len(), 2);
    assert_eq!(h.ws().tabs[1].panes.len(), 2);
    assert_eq!(h.ws().tabs[1].title(), "Cluster +1");
}

#[test]
fn up_to_sixteen_panes_and_focus_mode() {
    let mut h = Harness::unlocked(VaultData::default());
    connected_tab(&mut h);
    let id = h.ws().tabs[0].id;
    let (ctx, rt) = (h.ctx.clone(), h.app.rt.clone());
    for _ in 0..16 {
        h.ws_mut().split_tab(&ctx, &rt, id, false);
    }
    h.settle();
    assert_eq!(h.ws().tabs[0].panes.len(), 16, "at most 16");
    assert!(h.shows_text("At most 16 panes per tab."));
    h.ws_mut().tabs[0].panes.truncate(6);
    h.ws_mut().tabs[0].focused = 2;
    h.settle();
    h.key_with(CTRL | Modifiers::ALT, Key::M);
    assert!(h.ws().tabs[0].focus_mode);
    h.click("4 Loopback");
    assert_eq!(h.ws().tabs[0].focused, 3, "bar switches the pane");
    check_nodes(&h, "Focus mode", &["1 Loopback", "6 Loopback"]);
}

#[test]
fn theme_can_be_chosen_per_tab() {
    let mut h = Harness::unlocked(VaultData::default());
    connected_tab(&mut h);
    let tab = h.button("Loopback");
    h.right_click(&tab);
    let m = h.find_where("theme menu", |n| n.label == "Theme for this tab");
    h.events.push(Event::PointerMoved(m.rect.center()));
    h.settle();
    h.click_menu("Dracula");
    assert_eq!(h.ws().tabs[0].theme.as_deref(), Some("Dracula"));
}

#[test]
fn hosts_dropped_on_a_tab_join_it() {
    let port = closing_server();
    let mut data = VaultData::default();
    data.hosts.push(host("second", "127.0.0.1", port, None));
    let mut h = Harness::unlocked(data);
    connected_tab(&mut h);
    h.ws_mut().active = Active::Vault;
    h.settle();
    let from = h.button("second").rect.center();
    // The tab at the top, not the host card with the same name
    let to = h
        .find_where("Loopback tab", |n| {
            n.label == "Loopback" && n.rect.max.y < TABBAR_H
        })
        .rect
        .center();
    h.events.push(Event::PointerMoved(from));
    h.frame();
    press(&mut h, from, PointerButton::Primary, true);
    h.frame();
    for i in 1..=12 {
        h.events
            .push(Event::PointerMoved(from + (to - from) * (i as f32 / 12.0)));
        h.frame();
    }
    press(&mut h, to, PointerButton::Primary, false);
    h.settle();
    assert_eq!(h.ws().tabs.len(), 1);
    assert_eq!(h.ws().tabs[0].panes.len(), 2, "as second pane");
}

#[test]
fn snippets_have_packages_and_run_on_several_hosts() {
    let port = closing_server();
    let mut data = VaultData::default();
    data.hosts.push(host("a1", "127.0.0.1", port, None));
    data.hosts.push(host("a2", "127.0.0.1", port, None));
    data.snippets.push(Snippet {
        id: Id::new(),
        label: "Deploy".into(),
        script: "git pull".into(),
        package: "Tools".into(),
        targets: Vec::new(),
    });
    let mut h = Harness::unlocked(data);
    h.click("Snippets");
    assert!(h.shows_text("Tools"), "package as a section");
    let card = h.button("Deploy");
    h.click_node(&card);
    h.scroll(pos2(1100.0, 450.0), -800.0);
    for host in ["a1 (127.0.0.1)", "a2 (127.0.0.1)"] {
        let c = h.find(Role::CheckBox, host);
        h.click_node(&c);
    }
    h.scroll(pos2(1100.0, 450.0), -800.0);
    h.click("Run on 2 hosts");
    h.settle();
    assert_eq!(h.ws().tabs.len(), 1, "one tab");
    assert_eq!(h.ws().tabs[0].panes.len(), 2, "with both hosts");
    assert_eq!(
        h.saved_data().snippets[0].targets.len(),
        2,
        "targets remembered"
    );
}

#[test]
fn snippet_runs_in_all_tabs() {
    let mut data = VaultData::default();
    data.snippets.push(Snippet {
        id: Id::new(),
        label: "Clock".into(),
        script: "date".into(),
        package: String::new(),
        targets: Vec::new(),
    });
    let mut h = Harness::unlocked(data);
    connected_tab(&mut h);
    connected_tab(&mut h);
    h.key_with(CTRL | Modifiers::SHIFT, Key::S);
    assert!(h.has(Role::Button, "In all tabs"));
    h.click("In all tabs");
    assert!(
        h.ws().snippet_fill.is_none(),
        "without placeholders right away"
    );
}

#[test]
fn finished_sessions_are_logged_viewed_exported_and_deleted() {
    let mut h = Harness::unlocked(VaultData::default());
    connected_tab(&mut h);
    {
        let p = &mut h.ws_mut().tabs[0].panes[0];
        p.log = Some(b"\x1b[32mhello\x1b[0m world\r\nsecond line\r\n".to_vec());
    }
    let id = h.ws().tabs[0].id;
    h.ws_mut().close_tab(id);
    h.settle();
    let saved = h.saved_data();
    assert_eq!(saved.logs.len(), 1);
    let raw = std::fs::read_dir(h.dir.join("logs")).unwrap().count();
    assert_eq!(raw, 1, "one encrypted file");
    h.click("Logs");
    check_layout(&h, "Logs");
    h.click("Bookmark");
    assert!(h.saved_data().logs[0].bookmarked);
    h.click("View");
    assert!(h.shows_text("Loopback"));
    h.click("Close");
    h.click("As text");
    let dir = user_home().unwrap().join("Documents").join("Portius Logs");
    let file = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .find(|f| f.file_name().to_string_lossy().starts_with("Loopback"))
        .expect("text file");
    let text = std::fs::read_to_string(file.path()).unwrap();
    assert!(text.contains("hello world\nsecond line"), "{text:?}");
    let _ = std::fs::remove_file(file.path());
    h.click("Delete: Loopback");
    assert!(h.saved_data().logs.is_empty());
}

#[test]
fn logging_can_be_turned_off() {
    let mut data = VaultData::default();
    data.settings.session_logs = false;
    let mut h = Harness::unlocked(data);
    connected_tab(&mut h);
    assert!(h.ws().tabs[0].panes[0].log.is_none());
}

fn set_cert(h: &mut Harness, text: &str) {
    if let Some(Panel::Key(kp)) = &mut h.ws_mut().panel {
        kp.certificate = text.to_string();
    }
}

#[test]
fn certificates_are_stored_with_the_key() {
    let mut data = VaultData::default();
    let k = generate(KeyKind::Ed25519, "t", None).unwrap();
    data.keys.push(SshKey {
        id: Id::new(),
        label: "Laptop".into(),
        private_openssh: k.private_openssh,
        public_openssh: k.public_openssh,
        passphrase: None,
        certificate: None,
    });
    let mut h = Harness::unlocked(data);
    h.click("Keychain");
    let card = h.button("Laptop");
    h.click_node(&card);
    set_cert(&mut h, "not a certificate");
    h.frame();
    h.click("Save");
    assert!(h.shows_text("not an OpenSSH certificate"));
    let cert = format!("ssh-ed25519-cert-v01@openssh.com {} t", "A".repeat(80));
    set_cert(&mut h, &cert);
    h.frame();
    h.click("Save");
    assert_eq!(
        h.saved_data().keys[0].certificate.as_deref(),
        Some(cert.as_str())
    );
}

#[test]
fn sftp_opens_a_file_and_offers_to_upload_changes() {
    sftp::OPENED_FILES.with(|o| o.borrow_mut().clear());
    let mut h = Harness::unlocked(sample_data());
    let db = host_id(&h, "db");
    let _server = h.ws_mut().sftp.fake_connected(Some(db), "/home/tester");
    h.ws_mut().open_remote_file("app.conf", false);
    assert_eq!(h.ws().sftp.edits.len(), 1);
    // Pretend the file arrived and was opened
    let local = h.ws().sftp.edits[0].local.clone();
    std::fs::write(&local, "a=1").unwrap();
    h.ws_mut().sftp.edits[0].stamp = std::fs::metadata(&local).unwrap().modified().ok();
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&local, "a=2 changed").unwrap();
    // Move time forward so the check runs
    h.time += 2.0;
    h.click("SFTP");
    h.settle();
    assert!(h.shows_text("Upload changed file?"));
    h.click("Upload");
    let up = h
        .ws()
        .sftp
        .transfers
        .iter()
        .find(|t| t.upload)
        .expect("upload created");
    assert_eq!(up.name, "app.conf");
}

#[test]
fn files_dropped_from_explorer_are_uploaded() {
    let mut h = Harness::unlocked(sample_data());
    let _server = h.ws_mut().sftp.fake_connected(None, "/srv");
    h.click("SFTP");
    let f = h.dir.join("report.txt");
    std::fs::write(&f, "x").unwrap();
    h.dropped.push(f);
    h.settle();
    let t = h.ws().sftp.transfers.first().expect("Upload");
    assert!(t.upload);
    assert_eq!(t.name, "report.txt");
}

#[test]
fn new_settings_for_keepalive_and_logs_are_saved() {
    let mut h = Harness::unlocked(sample_data());
    h.click("Settings");
    h.fill("Search", "keep");
    assert!(h.shows_text("Keep-alive"));
    h.fill("Search", "record");
    let c = h.find(Role::CheckBox, "Record sessions");
    h.click_node(&c);
    assert!(!h.saved_data().settings.session_logs);
}

#[test]
fn csv_import_creates_groups_and_hosts() {
    let mut h = Harness::unlocked(VaultData::default());
    let f = h.dir.join("hosts.csv");
    std::fs::write(
        &f,
        "Groups,Label,Tags,Hostname/IP,Protocol,Port,Username,Password\r\nCustomers/Müller,web,prod,10.1.1.1,ssh,2222,root,\r\n,switch,,10.1.1.2,telnet,23,,\r\n",
    )
    .unwrap();
    h.ws_mut().import = Some(import_ui::ImportDialog::default());
    h.settle();
    h.click("CSV");
    h.fill("Path to the file", &f.display().to_string());
    h.click("Read file");
    assert!(h.shows_text("2 hosts found"));
    check_nodes(
        &h,
        "Import CSV",
        &["CSV", "PuTTY", "MobaXterm", "SecureCRT", "Import", "Cancel"],
    );
    h.click("Import");
    let saved = h.saved_data();
    assert_eq!(saved.hosts.len(), 2);
    let web = saved.hosts.iter().find(|x| x.label == "web").unwrap();
    assert_eq!(
        saved.group_path(web.group.as_ref().unwrap()),
        "Customers / Müller"
    );
    assert_eq!(
        saved
            .hosts
            .iter()
            .find(|x| x.label == "switch")
            .unwrap()
            .protocol,
        portius_core::model::Protocol::Telnet
    );
}

#[test]
fn hosts_are_exported_without_passwords() {
    let mut h = Harness::unlocked(sample_data());
    h.ws_mut().export = Some(dialogs::ExportDialog::new());
    h.settle();
    let out = h.dir.join("export").join("config");
    h.fill("Path", &out.display().to_string());
    h.click("Export");
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(text.contains("Host db") && text.contains("HostName 10.0.0.20"));
    assert!(!text.contains("just-a-test"), "no password");
    // Do not overwrite
    h.ws_mut().export = Some(dialogs::ExportDialog::new());
    h.settle();
    h.fill("Path", &out.display().to_string());
    h.click("Export");
    assert!(h.shows_text("A file already exists there"));
    h.click("CSV");
    let csv = h.dir.join("export").join("hosts.csv");
    h.fill("Path", &csv.display().to_string());
    h.click("Export");
    let text = std::fs::read_to_string(&csv).unwrap();
    assert!(text.starts_with("Groups,Label,Tags,Hostname/IP,Protocol,Port,Username,Password"));
    assert!(!text.contains("just-a-test"));
}

#[test]
fn telnet_host_connects_and_shows_output() {
    // Small Telnet server: greets and stays open
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        if let Ok((mut c, _)) = listener.accept() {
            use std::io::Write;
            let _ = c.write_all(b"Welcome to the switch\r\nlogin: ");
            std::thread::sleep(Duration::from_secs(5));
        }
    });
    let mut data = VaultData::default();
    let mut t = host("switch", "127.0.0.1", port, None);
    t.protocol = portius_core::model::Protocol::Telnet;
    data.hosts.push(t);
    let mut h = Harness::unlocked(data);
    let card = h.button("switch");
    h.double_click(&card);
    h.wait_until("connected", |h| {
        matches!(h.ws().tabs[0].state(), TabState::Connected)
    });
    h.wait_until("greeting", |h| {
        h.ws().tabs[0].panes[0]
            .view
            .all_text()
            .contains("Welcome to the switch")
    });
    assert!(h.ws().tabs[0].panes[0].raw);
}

// Data safety: nothing typed or changed may get lost.

use portius_core::logs::LogStore;
use portius_core::model::LogEntry;

fn add_favorite(h: &mut Harness, label: &str) {
    let card = h.button(label);
    h.right_click(&card);
    h.click_menu("Add to favorites");
}

fn old_log(host: &Id) -> LogEntry {
    LogEntry {
        id: Id::new(),
        host: Some(host.clone()),
        label: "Loopback".into(),
        started_unix: 1,
        ended_unix: Some(2),
        bytes: 3,
        bookmarked: false,
        comment: String::new(),
    }
}

#[test]
fn quitting_saves_what_closing_the_sessions_wrote() {
    let mut h = Harness::unlocked(VaultData::default());
    waiting_tab(&mut h);
    assert_eq!(h.saved_data().history[0].ended_unix, None, "still running");
    eframe::App::on_exit(&mut h.app, None);
    assert!(h.saved_data().history[0].ended_unix.is_some());
}

#[test]
fn locking_saves_what_closing_the_sessions_wrote() {
    let mut h = Harness::unlocked(VaultData::default());
    waiting_tab(&mut h);
    assert_eq!(h.saved_data().history[0].ended_unix, None, "still running");
    h.ws_mut().active = Active::Vault;
    h.settle();
    h.click("Lock vault");
    h.click("Lock");
    assert!(h.is_locked());
    assert!(h.saved_data().history[0].ended_unix.is_some());
}

#[test]
fn a_replaced_log_file_goes_only_after_the_vault_is_saved() {
    let mut h = Harness::unlocked(VaultData::default());
    connected_tab(&mut h);
    let old = old_log(&host_id(&h, "Loopback"));
    let logs = LogStore::in_dir(&h.dir);
    logs.save(&h.ws().key, &old.id, b"old").unwrap();
    h.ws_mut().data.logs.push(old.clone());
    h.ws_mut().needs_save = true;
    h.settle();
    let real = h.break_saving();
    h.ws_mut().tabs[0].panes[0].log = Some(b"new output".to_vec());
    let tab = h.ws().tabs[0].id;
    h.ws_mut().close_tab(tab);
    h.settle();
    assert!(h.shows_text("Changes not saved yet"));
    assert_eq!(
        h.saved_data().logs,
        vec![old.clone()],
        "the file on disk lists it"
    );
    assert!(logs.load(&h.ws().key, &old.id).is_ok(), "so its file stays");
    h.fix_saving(real);
    h.click("Try again");
    assert!(!h.shows_text("Changes not saved yet"));
    assert!(
        logs.load(&h.ws().key, &old.id).is_err(),
        "gone after the save"
    );
    let saved = h.saved_data();
    assert_eq!(saved.logs.len(), 1);
    assert_ne!(saved.logs[0].id, old.id);
}

#[test]
fn a_failed_save_stays_visible_and_is_tried_again() {
    let mut h = Harness::unlocked(sample_data());
    let real = h.break_saving();
    add_favorite(&mut h, "db");
    assert!(h.shows_text("Changes not saved yet"));
    check_layout(&h, "Save failed");
    h.fix_saving(real);
    h.settle();
    assert!(
        h.saved_data().favorites.is_empty(),
        "the next try waits a moment"
    );
    h.wait_secs(5.0);
    assert!(!h.shows_text("Changes not saved yet"));
    assert_eq!(h.saved_data().favorites, vec![host_id(&h, "db")]);
}

#[test]
fn saving_new_items_again_after_a_failure_makes_no_copies() {
    let mut h = Harness::unlocked(sample_data());
    let real = h.break_saving();
    h.click("New host");
    h.fill("IP or hostname", "10.9.9.9");
    h.click("Save");
    assert!(h.ws().editor.is_some(), "stays open after the failure");
    h.click("Save");
    h.ws_mut().apply_side(None, None);

    h.ws_mut().open_snippet_editor(None);
    if let Some(Panel::Snippet(sp)) = &mut h.ws_mut().panel {
        sp.label = "List".into();
        sp.script = "ls".into();
    }
    h.settle();
    h.click("Save");
    h.click("Save");
    h.ws_mut().apply_side(None, None);

    h.ws_mut().open_identity_panel(None);
    if let Some(Panel::Identity(ip)) = &mut h.ws_mut().panel {
        ip.username = "deploy".into();
    }
    h.settle();
    h.click("Save");
    h.click("Save");
    h.ws_mut().apply_side(None, None);

    let db = host_id(&h, "db");
    h.ws_mut().open_forward_editor(None);
    if let Some(Panel::Forward(fp)) = &mut h.ws_mut().panel {
        fp.host = Some(db);
        fp.bind_port = "18080".into();
        fp.destination_host = "localhost".into();
        fp.destination_port = "80".into();
    }
    h.settle();
    h.click("Save");
    h.click("Save");
    h.ws_mut().apply_side(None, None);

    let private = generate(KeyKind::Ed25519, "t", None)
        .unwrap()
        .private_openssh;
    h.ws_mut().open_key_panel(keychain::KeyMode::Import, None);
    if let Some(Panel::Key(kp)) = &mut h.ws_mut().panel {
        kp.private_text = SecretInput(private.expose().to_string());
    }
    h.settle();
    h.click("Import");
    h.click("Import");
    h.ws_mut().apply_side(None, None);

    h.fix_saving(real);
    h.wait_secs(40.0);
    let saved = h.saved_data();
    let count = |n: usize, what: &str| assert_eq!(n, 1, "one {what}");
    count(
        saved
            .hosts
            .iter()
            .filter(|x| x.address == "10.9.9.9")
            .count(),
        "host",
    );
    count(saved.snippets.len(), "snippet");
    count(saved.identities.len(), "identity");
    count(saved.port_forwards.len(), "forward");
    count(saved.keys.len(), "key");
}

#[test]
fn import_does_not_claim_success_when_saving_failed() {
    let mut h = Harness::unlocked(VaultData::default());
    let f = h.dir.join("hosts.csv");
    std::fs::write(
        &f,
        "Groups,Label,Tags,Hostname/IP,Protocol,Port,Username,Password\r\n,web,,10.1.1.1,ssh,22,root,\r\n",
    )
    .unwrap();
    let _real = h.break_saving();
    h.ws_mut().import = Some(import_ui::ImportDialog::default());
    h.settle();
    h.click("CSV");
    h.fill("Path to the file", &f.display().to_string());
    h.click("Read file");
    h.click("Import");
    assert!(h.shows_text("Imported, but not saved yet"));
    assert!(!h.nodes.iter().any(|n| n.label.starts_with("1 hosts added")));
}

#[test]
fn quitting_with_unsaved_changes_asks_first() {
    let mut h = Harness::unlocked(sample_data());
    let _real = h.break_saving();
    add_favorite(&mut h, "db");
    h.commands.clear();
    h.close_request = true;
    h.settle();
    assert!(
        h.commands
            .iter()
            .any(|c| matches!(c, ViewportCommand::CancelClose))
    );
    assert!(h.shows_text("Quit without saving?"));
    h.commands.clear();
    h.click("Quit without saving");
    assert!(
        h.commands
            .iter()
            .any(|c| matches!(c, ViewportCommand::Close))
    );
}

#[test]
fn locking_with_unsaved_changes_asks_first() {
    let mut h = Harness::unlocked(sample_data());
    let real = h.break_saving();
    add_favorite(&mut h, "db");
    h.click("Lock vault");
    assert!(h.shows_text("Lock without saving?"));
    h.click("Cancel");
    assert!(!h.is_locked());
    h.fix_saving(real);
    h.click("Try again");
    h.click("Lock vault");
    assert!(h.is_locked(), "saved: locks without asking");
}

#[test]
fn typed_host_input_survives_a_crash() {
    let mut h = Harness::unlocked(sample_data());
    h.click("New host");
    h.fill("e.g. Production web server", "Half done");
    h.fill("IP or hostname", "10.7.7.7");
    let typing = h.saved_data().drafts;
    assert!(!typing.expose().contains("10.7.7.7"), "not while typing");
    h.wait_secs(2.0);
    assert!(
        h.saved_data().drafts.expose().contains("10.7.7.7"),
        "after a short pause"
    );
    h.crash_and_unlock();
    let ed = h.ws().editor.as_ref().expect("the editor is back");
    assert_eq!(
        (ed.address.as_str(), ed.label.as_str()),
        ("10.7.7.7", "Half done")
    );
    assert!(h.shows_text("Restored your unsaved changes."));
    check_layout(&h, "Restored draft");
    h.click("Save");
    let saved = h.saved_data();
    assert!(saved.hosts.iter().any(|x| x.label == "Half done"));
    assert!(saved.drafts.is_empty(), "saving clears the draft");
}

#[test]
fn a_restored_draft_can_be_discarded() {
    let mut h = Harness::unlocked(rich_data());
    h.click("Keychain");
    h.click("Deploy");
    h.fill("e.g. deploy", "someone-else");
    h.wait_secs(2.0);
    h.crash_and_unlock();
    match &h.ws().panel {
        Some(Panel::Identity(ip)) => assert_eq!(ip.username, "someone-else"),
        _ => panic!("identity panel is back"),
    }
    assert!(h.ws().section == Section::Keychain);
    h.click("Discard");
    assert!(h.ws().panel.is_none());
    let saved = h.saved_data();
    assert!(saved.drafts.is_empty());
    assert_eq!(saved.identities[0].username, "deploy", "unchanged");
}

#[test]
fn the_auto_lock_keeps_a_draft() {
    let mut data = sample_data();
    data.settings.auto_lock_minutes = 5;
    let mut h = Harness::unlocked(data);
    h.ws_mut().open_snippet_editor(None);
    h.settle();
    h.fill("e.g. Check disk space", "Half a snippet");
    let t = h.time;
    h.ws_mut().last_input = t - 301.0;
    h.frame();
    h.settle();
    assert!(h.is_locked(), "locks without asking");
    h.unlock_on_screen();
    match &h.ws().panel {
        Some(Panel::Snippet(sp)) => assert_eq!(sp.label, "Half a snippet"),
        _ => panic!("snippet editor is back"),
    }
}

#[test]
fn a_changed_editor_asks_before_it_is_dropped() {
    let mut h = Harness::unlocked(sample_data());
    h.click("New host");
    h.fill("IP or hostname", "10.1.2.3");
    h.click("Close (Esc)");
    assert!(h.shows_text("Discard changes?"));
    check_nodes(&h, "Discard changes", &["Discard", "Keep editing"]);
    h.click("Keep editing");
    assert_eq!(h.ws().editor.as_ref().unwrap().address, "10.1.2.3");

    h.key(Key::Escape);
    assert!(h.shows_text("Discard changes?"), "Esc asks too");
    h.key(Key::Escape);
    assert!(!h.shows_text("Discard changes?"), "Esc keeps editing");

    h.click("Keychain");
    assert!(h.shows_text("Discard changes?"));
    assert!(h.ws().section == Section::Hosts);
    h.click("Keep editing");

    h.ws_mut().quick_connect_to("root", "10.5.5.5", 22);
    h.settle();
    assert!(h.shows_text("Discard changes?"), "quick connect asks");
    h.click("Keep editing");

    let db = h.button("db");
    h.right_click(&db);
    h.click_menu("Edit");
    assert!(h.shows_text("Discard changes?"));
    assert_eq!(h.ws().editor.as_ref().unwrap().address, "10.1.2.3");
    h.click("Discard");
    assert_eq!(h.ws().editor.as_ref().unwrap().address, "10.0.0.20");

    // Unchanged: goes without asking
    h.click("Keychain");
    assert!(h.ws().editor.is_none());
    assert!(h.ws().section == Section::Keychain);
}

#[test]
fn a_dialog_with_typed_text_asks_before_a_click_outside_closes_it() {
    let mut h = Harness::unlocked(sample_data());
    let outside = pos2(20.0, 780.0);
    h.click("New host: more actions");
    h.click_menu("New group");
    h.press_at(outside, PointerButton::Primary);
    h.settle();
    assert!(h.ws().group_editor.is_none(), "nothing typed: closes");

    h.click("New host: more actions");
    h.click_menu("New group");
    h.fill("e.g. Production", "Staging");
    h.press_at(outside, PointerButton::Primary);
    h.settle();
    assert!(h.shows_text("Discard changes?"));
    h.click("Keep editing");
    assert_eq!(h.ws().group_editor.as_ref().unwrap().name, "Staging");
    h.press_at(outside, PointerButton::Primary);
    h.settle();
    h.click("Discard");
    assert!(h.ws().group_editor.is_none());

    // The shared dialog frame does the same (here: restore a backup)
    h.ws_mut().backup = Some(dialogs::BackupDialog {
        restore: true,
        ..Default::default()
    });
    h.settle();
    h.fill_password("typed");
    h.press_at(outside, PointerButton::Primary);
    h.settle();
    assert!(h.shows_text("Discard changes?"));
    h.click("Discard");
    assert!(h.ws().backup.is_none());
}

#[test]
fn closing_with_a_changed_editor_asks() {
    let mut h = Harness::unlocked(sample_data());
    h.click("New host");
    h.fill("IP or hostname", "10.4.4.4");
    h.commands.clear();
    h.close_request = true;
    h.settle();
    assert!(
        h.commands
            .iter()
            .any(|c| matches!(c, ViewportCommand::CancelClose))
    );
    assert!(h.shows_text("The open editor has changes."));
    h.click("Quit");
    assert!(!h.saved_data().drafts.is_empty(), "kept for next time");
}

#[test]
fn locking_counts_transfers_and_port_forwards() {
    let mut data = VaultData::default();
    let hst = host("Silent", "127.0.0.1", silent_server(), None);
    let free = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let fwd = PortForward {
        id: Id::new(),
        label: "Web".into(),
        host: hst.id.clone(),
        kind: ForwardKind::Local,
        bind_address: "127.0.0.1".into(),
        bind_port: free,
        destination_host: "localhost".into(),
        destination_port: 80,
    };
    let fid = fwd.id.clone();
    data.hosts.push(hst);
    data.port_forwards.push(fwd);
    let mut h = Harness::unlocked(data);
    let (ctx, rt) = (h.ctx.clone(), h.app.rt.clone());
    h.ws_mut().start_forward(&ctx, &rt, &fid);
    h.ws_mut()
        .sftp
        .transfers
        .push(sftp::Transfer::for_test(sftp::TransferState::Running));
    h.settle();
    h.click("Lock vault");
    assert!(h.shows_text("Lock vault?"));
    assert!(h.shows_text("1 transfer and 1 port forward are still open"));
    h.click("Lock");
    assert!(h.is_locked());
}

#[test]
fn the_auto_lock_says_afterwards_what_it_closed() {
    let mut data = VaultData::default();
    data.settings.auto_lock_minutes = 5;
    let mut h = Harness::unlocked(data);
    connected_tab(&mut h);
    let t = h.time;
    h.ws_mut().last_input = t - 301.0;
    h.frame();
    h.settle();
    assert!(h.is_locked());
    h.unlock_on_screen();
    assert!(h.shows_text("Locked after 5 min idle. 1 session was closed."));
}

#[test]
fn the_auto_lock_waits_for_a_running_transfer() {
    let mut data = sample_data();
    data.settings.auto_lock_minutes = 5;
    let mut h = Harness::unlocked(data);
    h.ws_mut()
        .sftp
        .transfers
        .push(sftp::Transfer::for_test(sftp::TransferState::Running));
    let t = h.time;
    h.ws_mut().last_input = t - 301.0;
    h.frame();
    h.settle();
    assert!(!h.is_locked(), "not while the transfer runs");
    h.ws_mut().sftp.transfers[0].state = sftp::TransferState::Done;
    let t = h.time;
    h.ws_mut().last_input = t - 301.0;
    h.frame();
    h.settle();
    assert!(h.is_locked());
}

#[test]
fn deleting_the_edited_item_closes_its_editor_and_only_that() {
    let mut h = Harness::unlocked(rich_data());
    let db = h.button("db");
    h.right_click(&db);
    h.click_menu("Edit");
    let db = host_id(&h, "db");
    h.ws_mut().confirm_delete = Some(DeleteTarget::Host(db));
    h.settle();
    h.click("Delete");
    assert!(h.ws().editor.is_none(), "its editor closes");

    h.click("Snippets");
    h.click("Disk");
    let key = h.ws().data.keys[0].id.clone();
    h.ws_mut().confirm_delete = Some(DeleteTarget::Key(key));
    h.settle();
    h.click("Delete");
    assert!(
        matches!(h.ws().panel, Some(Panel::Snippet(_))),
        "another item's editor stays"
    );
}

#[test]
fn saving_a_host_that_was_deleted_meanwhile_does_not_bring_it_back() {
    let mut h = Harness::unlocked(sample_data());
    let db = h.button("db");
    h.right_click(&db);
    h.click_menu("Edit");
    let id = host_id(&h, "db");
    h.ws_mut().data.remove_host(&id);
    h.click("Save");
    assert!(h.shows_text("This host was deleted in the meantime."));
    assert!(h.ws().data.host(&id).is_none());
}

#[test]
fn deleting_a_jump_host_names_the_hosts_that_use_it() {
    let mut data = sample_data();
    let db = data
        .hosts
        .iter()
        .find(|x| x.label == "db")
        .unwrap()
        .id
        .clone();
    data.hosts[0].settings.jump_host = Some(db);
    let mut h = Harness::unlocked(data);
    let card = h.button("db");
    h.right_click(&card);
    h.click_menu("Delete");
    assert!(
        h.shows_text("These hosts use it as a jump host and will then connect directly: web-1.")
    );
    assert!(h.shows_text("You can undo this right afterwards."));
    assert!(!h.shows_text("This cannot be undone."));
}

#[test]
fn deleting_a_group_keeps_how_its_hosts_connect() {
    let mut data = sample_data();
    data.groups[0].settings.username = Some("prod-user".into());
    data.hosts[0].settings.username = None;
    let mut h = Harness::unlocked(data);
    let web = host_id(&h, "web-1");
    let card = h.button("Production");
    h.right_click(&card);
    h.click_menu("Delete group");
    assert!(h.shows_text("they connect as before"));
    h.click("Delete");
    let saved = h.saved_data();
    assert!(saved.groups.is_empty());
    assert_eq!(
        saved.resolve(&web).unwrap().username.as_deref(),
        Some("prod-user")
    );
}

#[test]
fn undo_keeps_what_happened_since_the_delete() {
    let mut h = Harness::unlocked(sample_data());
    let db = h.button("db");
    h.right_click(&db);
    h.click_menu("Delete");
    h.click("Delete");
    // Meanwhile: a trusted host key and a new history entry
    h.ws_mut()
        .data
        .known_hosts
        .trust_new("new.example", 22, "ssh-ed25519", "AAAA", 1);
    h.ws_mut().data.push_history(HistoryEntry {
        id: Id::new(),
        host: None,
        label: "x".into(),
        address: "x".into(),
        port: 22,
        username: String::new(),
        kind: "ssh".into(),
        started_unix: 1,
        ended_unix: Some(2),
        outcome: HistoryOutcome::Ok,
        error: None,
    });
    h.click("Undo");
    let saved = h.saved_data();
    assert!(saved.hosts.iter().any(|x| x.label == "db"));
    assert_eq!(saved.known_hosts.entries().len(), 1);
    assert_eq!(saved.history.len(), 1);
}

#[test]
fn deleting_all_logs_offers_no_undo() {
    let mut h = Harness::unlocked(VaultData::default());
    let entry = old_log(&Id::new());
    let logs = LogStore::in_dir(&h.dir);
    logs.save(&h.ws().key, &entry.id, b"x").unwrap();
    h.ws_mut().data.logs.push(entry.clone());
    h.ws_mut().confirm_delete = Some(DeleteTarget::Logs);
    h.settle();
    assert!(h.shows_text("This cannot be undone."));
    h.click("Delete");
    assert!(!h.has(Role::Button, "Undo"));
    assert!(h.saved_data().logs.is_empty());
    assert!(logs.load(&h.ws().key, &entry.id).is_err(), "file gone");
}

fn restore_from(h: &mut Harness, file: &std::path::Path) {
    h.ws_mut().backup = Some(dialogs::BackupDialog {
        restore: true,
        ..Default::default()
    });
    h.settle();
    h.fill(dialogs::BACKUP_HINT, &file.display().to_string());
    h.fill_password(MASTER);
    h.click("Restore now");
}

#[test]
fn restoring_a_backup_keeps_a_copy_and_the_session_logs() {
    let mut h = Harness::unlocked(sample_data());
    let backup = h.dir.join("backup.stv");
    h.store().export_backup(&backup).unwrap();
    // Since the backup: a new host and a log
    h.ws_mut()
        .data
        .hosts
        .push(host("later", "10.8.8.8", 22, None));
    let entry = old_log(&Id::new());
    LogStore::in_dir(&h.dir)
        .save(&h.ws().key, &entry.id, b"x")
        .unwrap();
    h.ws_mut().data.logs.push(entry.clone());
    h.ws_mut().needs_save = true;
    h.settle();

    restore_from(&mut h, &backup);
    let saved = h.saved_data();
    assert!(!saved.hosts.iter().any(|x| x.label == "later"), "restored");
    assert_eq!(saved.logs, vec![entry], "logs stay");
    let copy = std::fs::read_dir(&h.dir)
        .unwrap()
        .flatten()
        .find(|f| {
            f.file_name()
                .to_string_lossy()
                .starts_with("vault.stv.pre-restore-")
        })
        .expect("copy of the vault before the restore");
    assert!(portius_core::store::is_own_data(
        &copy.file_name().to_string_lossy()
    ));
    let before = VaultStore::read_backup(&copy.path(), MASTER.as_bytes()).unwrap();
    assert!(before.hosts.iter().any(|x| x.label == "later"));
}

#[test]
fn a_restore_that_cannot_be_saved_can_still_be_undone() {
    let mut h = Harness::unlocked(sample_data());
    let backup = h.dir.join("backup.stv");
    h.store().export_backup(&backup).unwrap();
    h.ws_mut()
        .data
        .hosts
        .push(host("later", "10.8.8.8", 22, None));
    h.settle();
    let _real = h.break_saving();
    restore_from(&mut h, &backup);
    assert!(h.shows_text("Changes not saved yet"));
    h.click("Undo");
    assert!(h.ws().data.hosts.iter().any(|x| x.label == "later"));
}

#[test]
fn a_running_session_log_is_on_disk_and_readable() {
    let mut h = Harness::unlocked(VaultData::default());
    connected_tab(&mut h);
    {
        let p = &mut h.ws_mut().tabs[0].panes[0];
        p.log = Some(b"first output".to_vec());
        p.log_due = Some(0.0);
    }
    h.settle();
    let saved = h.saved_data();
    assert_eq!(saved.logs.len(), 1, "listed while it runs");
    assert_eq!(saved.logs[0].ended_unix, None);
    let id = saved.logs[0].id.clone();
    let logs = LogStore::in_dir(&h.dir);
    assert_eq!(logs.load(&h.ws().key, &id).unwrap(), b"first output");

    let due = h.time + 30.0;
    {
        let p = &mut h.ws_mut().tabs[0].panes[0];
        p.log.as_mut().unwrap().extend_from_slice(b", more");
        p.log_due = Some(due);
    }
    h.settle();
    assert_eq!(logs.load(&h.ws().key, &id).unwrap(), b"first output");
    h.wait_secs(31.0);
    assert_eq!(logs.load(&h.ws().key, &id).unwrap(), b"first output, more");
    assert_eq!(h.ws().tabs.len(), 1, "the session is still open");

    // After a crash the log ends where its file ends
    h.crash_and_unlock();
    assert!(h.ws().data.logs[0].ended_unix.is_some());
    assert!(h.saved_data().logs[0].ended_unix.is_some());
}

#[test]
fn a_vault_changed_outside_is_not_overwritten_without_asking() {
    let mut h = Harness::unlocked(sample_data());
    let other = h.store();
    let (key, mut outside) = other.unlock(MASTER.as_bytes()).unwrap();
    outside.hosts.push(host("outside", "10.3.3.3", 22, None));
    other.save(&key, &outside).unwrap();

    add_favorite(&mut h, "db");
    assert!(h.shows_text("The vault was changed outside Portius."));
    check_layout(&h, "Changed on disk");
    h.wait_secs(40.0);
    let on_disk = h.saved_data();
    assert!(on_disk.hosts.iter().any(|x| x.label == "outside"), "kept");
    assert!(on_disk.favorites.is_empty());

    h.click("Keep mine");
    let saved = h.saved_data();
    assert!(!saved.hosts.iter().any(|x| x.label == "outside"));
    assert_eq!(saved.favorites, vec![host_id(&h, "db")]);
    assert!(!h.shows_text("The vault was changed outside Portius."));
}

#[test]
fn reload_after_an_outside_change_opens_that_version() {
    let mut h = Harness::unlocked(sample_data());
    let other = h.store();
    let (key, mut outside) = other.unlock(MASTER.as_bytes()).unwrap();
    outside.hosts.push(host("outside", "10.3.3.3", 22, None));
    other.save(&key, &outside).unwrap();
    add_favorite(&mut h, "db");
    h.click("Reload");
    assert!(h.is_locked());
    h.unlock_on_screen();
    assert!(h.ws().data.hosts.iter().any(|x| x.label == "outside"));
    assert!(h.ws().data.favorites.is_empty(), "nothing stale");
}

#[test]
fn a_vault_from_a_newer_version_is_refused() {
    let mut data = sample_data();
    data.version = portius_core::model::DATA_VERSION + 1;
    let mut h = Harness::with_vault(data);
    let path = h.store().path().to_path_buf();
    let before = std::fs::read(&path).unwrap();
    h.fill("Password", MASTER);
    h.key(Key::Enter);
    h.wait_until("error", |h| {
        h.lock_screen().busy.is_none() && h.lock_screen().error.is_some()
    });
    assert!(h.is_locked());
    assert!(h.shows_text("A newer version of Portius saved this vault"));
    assert!(!h.has(Role::Button, "Open the backup copy"));
    assert_eq!(std::fs::read(&path).unwrap(), before, "never written");
}

/// A vault whose `.bak` holds the sample data.
fn vault_with_backup() -> Harness {
    let h = Harness::with_vault(sample_data());
    let store = h.store();
    let (key, data) = store.unlock(MASTER.as_bytes()).unwrap();
    store.save(&key, &data).unwrap();
    h
}

#[test]
fn a_damaged_vault_offers_its_backup_copy() {
    let mut h = vault_with_backup();
    std::fs::write(h.store().path(), b"damaged beyond repair").unwrap();
    h.fill("Password", MASTER);
    h.key(Key::Enter);
    h.wait_until("error", |h| {
        h.lock_screen().busy.is_none() && h.lock_screen().error.is_some()
    });
    assert!(h.shows_text("Wrong password, or the file is damaged."));
    check_layout(&h, "Damaged vault");
    h.fill("Password", MASTER);
    h.click("Open the backup copy");
    h.wait_until("unlocked", |h| !h.is_locked());
    assert_eq!(h.ws().data.hosts.len(), 2);
    assert_eq!(h.saved_data().hosts.len(), 2, "written back as the vault");
    let aside = std::fs::read_dir(&h.dir).unwrap().flatten().any(|f| {
        f.file_name()
            .to_string_lossy()
            .starts_with("vault.stv.old-")
    });
    assert!(aside, "the damaged file is kept aside");
}

#[test]
fn a_missing_vault_offers_its_backup_next_to_create() {
    let mut h = vault_with_backup();
    std::fs::remove_file(h.store().path()).unwrap();
    h.app.state = State::Locked(Box::default());
    h.settle();
    assert!(h.has(Role::Button, "Create vault"));
    assert!(h.has(Role::Button, "Open the backup copy"));
    assert!(h.shows_text("The vault file is missing"));
    check_layout(&h, "Only a backup");
    h.fill("at least 10 characters", MASTER);
    h.click("Open the backup copy");
    h.wait_until("unlocked", |h| !h.is_locked());
    assert_eq!(h.saved_data().hosts.len(), 2);
}

/// Data with something for every dialog: a tag, a workspace, a host that
/// never answers (SFTP).
fn dialog_data() -> VaultData {
    let mut data = sample_data();
    data.hosts[0].tags.push("prod".into());
    data.hosts
        .push(host("Silent", "127.0.0.1", silent_server(), None));
    data.workspaces.push(portius_core::model::Workspace {
        id: Id::new(),
        label: "Morning".into(),
        vertical: false,
        panes: Vec::new(),
    });
    data
}

type DialogCase = (&'static str, fn(&mut Harness), fn(&mut Harness));

#[test]
fn typed_text_in_every_dialog_survives_a_crash() {
    let cases: Vec<DialogCase> = vec![
        (
            "new group",
            |h| {
                h.ws_mut().group_editor = Some(GroupEditor {
                    name: "Staging".into(),
                    ..Default::default()
                })
            },
            |h| assert_eq!(h.ws().group_editor.as_ref().unwrap().name, "Staging"),
        ),
        (
            "rename tag",
            |h| h.ws_mut().rename_tag = Some(("prod".into(), "production".into())),
            |h| {
                let t = h.ws().rename_tag.clone().unwrap();
                assert_eq!((t.0.as_str(), t.1.as_str()), ("prod", "production"));
            },
        ),
        (
            "rename workspace",
            |h| {
                let id = h.ws().data.workspaces[0].id.clone();
                h.ws_mut().rename_workspace = Some((id, "Evening".into()));
            },
            |h| assert_eq!(h.ws().rename_workspace.as_ref().unwrap().1, "Evening"),
        ),
        (
            "snippet values",
            |h| {
                h.ws_mut().snippet_fill = Some(dialogs::SnippetFill {
                    tab: 7,
                    script: "ls {{dir}}".into(),
                    run: true,
                    values: vec![("dir".into(), "/var/log".into())],
                    all_tabs: false,
                })
            },
            |h| {
                assert_eq!(
                    h.ws().snippet_fill.as_ref().unwrap().values[0].1,
                    "/var/log"
                );
                // Its tab is gone: without a terminal it says so and stays
                h.click("Run");
                assert!(h.shows_text("Open a terminal first"));
                assert!(h.ws().snippet_fill.is_some());
            },
        ),
        (
            "backup",
            |h| {
                h.ws_mut().backup = Some(dialogs::BackupDialog {
                    restore: true,
                    path: "D:\\Backups\\vault.stv".into(),
                    password: "old-master-password".into(),
                    // Opened with an empty path, then typed
                    start: Some(String::new()),
                    ..Default::default()
                })
            },
            |h| {
                let b = h.ws().backup.as_ref().unwrap();
                assert_eq!(b.path, "D:\\Backups\\vault.stv");
                assert!(b.password.is_empty(), "never kept");
            },
        ),
        (
            "export",
            |h| {
                let mut d = dialogs::ExportDialog::new();
                d.csv = true;
                d.with_passwords = true;
                d.path = "~\\Desktop\\hosts.csv".into();
                h.ws_mut().export = Some(d);
            },
            |h| {
                let d = h.ws().export.as_ref().unwrap();
                assert!(d.csv && d.with_passwords);
                assert_eq!(d.path, "~\\Desktop\\hosts.csv");
            },
        ),
        (
            "import",
            |h| {
                h.ws_mut().import = Some(import_ui::ImportDialog {
                    path: "C:\\elsewhere\\config".into(),
                    with_keys: false,
                    ..Default::default()
                });
            },
            |h| {
                let d = h.ws().import.as_ref().unwrap();
                assert_eq!(d.path, "C:\\elsewhere\\config");
                assert!(!d.with_keys);
            },
        ),
        (
            "SFTP new folder",
            |h| {
                h.ws_mut().active = Active::Sftp;
                h.ws_mut().sftp.dialog = Some(sftp::SftpDialog::NewFolder {
                    remote: false,
                    name: "photos".into(),
                })
            },
            |h| {
                assert!(h.ws().active == Active::Sftp);
                match &h.ws().sftp.dialog {
                    Some(sftp::SftpDialog::NewFolder { name, .. }) => assert_eq!(name, "photos"),
                    _ => panic!("new folder dialog"),
                }
            },
        ),
        (
            "SFTP rename on the server",
            |h| {
                let silent = host_id(h, "Silent");
                let st = &mut h.ws_mut().sftp;
                st.host = Some(silent);
                st.remote_path = "/var/www".into();
                st.dialog = Some(sftp::SftpDialog::Rename {
                    remote: true,
                    from: "old.html".into(),
                    to: "new.html".into(),
                });
            },
            |h| {
                let st = &h.ws().sftp;
                assert_eq!(st.host, Some(host_id(h, "Silent")), "connects again");
                assert_eq!(st.remote_path, "/var/www");
                match &st.dialog {
                    Some(sftp::SftpDialog::Rename { to, .. }) => assert_eq!(to, "new.html"),
                    _ => panic!("rename dialog"),
                }
                // Not connected yet: nothing is sent and nothing is lost
                h.click("Apply");
                assert!(h.shows_text("Not connected to the server yet."));
                assert!(h.ws().sftp.dialog.is_some());
            },
        ),
        (
            "SFTP permissions",
            |h| {
                let silent = host_id(h, "Silent");
                h.ws_mut().sftp.host = Some(silent);
                h.ws_mut().sftp.dialog = Some(sftp::SftpDialog::Chmod {
                    name: "run.sh".into(),
                    mode: "755".into(),
                    was: "644".into(),
                })
            },
            |h| match &h.ws().sftp.dialog {
                Some(sftp::SftpDialog::Chmod { mode, .. }) => assert_eq!(mode, "755"),
                _ => panic!("permissions dialog"),
            },
        ),
    ];
    for (name, open, check) in cases {
        let mut h = Harness::unlocked(dialog_data());
        open(&mut h);
        h.wait_secs(2.0);
        assert!(!h.saved_data().drafts.is_empty(), "{name}: draft written");
        h.crash_and_unlock();
        assert!(
            h.shows_text("Restored your unsaved changes."),
            "{name}: says it came back"
        );
        check(&mut h);
    }
}

#[test]
fn master_passwords_never_go_into_a_draft() {
    let mut h = Harness::unlocked(sample_data());
    // Only the password typed: nothing else to keep
    h.ws_mut().backup = Some(dialogs::BackupDialog {
        restore: true,
        password: "backup-master-123".into(),
        ..Default::default()
    });
    h.wait_secs(2.0);
    assert!(h.saved_data().drafts.is_empty());
    if let Some(b) = &mut h.ws_mut().backup {
        b.path = "D:\\b.stv".into();
    }
    h.wait_secs(2.0);
    let drafts = h.saved_data().drafts;
    assert!(drafts.expose().contains("D:\\\\b.stv"), "the path is kept");
    assert!(!drafts.expose().contains("backup-master-123"));

    h.ws_mut().backup = None;
    h.ws_mut().settings_ui.password = Some(settings::PasswordChange {
        old: SecretInput("old-master-456".into()),
        new: SecretInput("new-master-789".into()),
        confirm: SecretInput("new-master-789".into()),
        ..Default::default()
    });
    h.wait_secs(2.0);
    assert!(
        h.saved_data().drafts.is_empty(),
        "the password change is never kept"
    );
}

#[test]
fn a_restored_dialog_loses_its_note_once_closed() {
    let mut h = Harness::unlocked(dialog_data());
    h.ws_mut().rename_tag = Some(("prod".into(), "production".into()));
    h.wait_secs(2.0);
    h.crash_and_unlock();
    assert!(h.shows_text("Restored your unsaved changes."));
    check_nodes(&h, "Restored rename tag", &["Rename", "Cancel"]);
    h.click("Cancel");
    assert!(h.ws().rename_tag.is_none());
    assert!(h.saved_data().drafts.is_empty(), "cancel drops the draft");
    h.ws_mut().rename_tag = Some(("prod".into(), "prod".into()));
    h.settle();
    assert!(!h.shows_text("Restored your unsaved changes."));
}

/// A server file in a listing.
fn remote_file(name: &str, size: u64, mtime: u32) -> DirEntry {
    DirEntry {
        name: name.into(),
        attrs: FileAttrs {
            size: Some(size),
            permissions: Some(0o100644),
            mtime: Some(mtime),
            ..Default::default()
        },
    }
}

/// SFTP to "db" with app.conf opened, downloaded and changed locally.
fn edited_file(h: &mut Harness) -> (sftp::FakeServer, PathBuf) {
    let db = host_id(h, "db");
    let mut server = h.ws_mut().sftp.fake_connected(Some(db), "/etc");
    server
        .events
        .send(SftpEvent::Listing {
            path: "/etc".into(),
            entries: vec![remote_file("app.conf", 3, 1_700_000_000)],
        })
        .unwrap();
    h.settle();
    h.ws_mut().open_remote_file("app.conf", false);
    let (id, local) = {
        let e = &h.ws().sftp.edits[0];
        (e.transfer, e.local.clone())
    };
    std::fs::write(&local, "a=1").unwrap();
    server
        .events
        .send(SftpEvent::TransferDone { id, result: Ok(3) })
        .unwrap();
    h.settle();
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&local, "a=2 changed").unwrap();
    server.sent();
    (server, local)
}

fn uploads(server: &mut sftp::FakeServer) -> Vec<(u64, PathBuf)> {
    server
        .sent()
        .into_iter()
        .filter_map(|c| match c {
            SftpCommand::Upload { id, local, .. } => Some((id, local)),
            _ => None,
        })
        .collect()
}

#[test]
fn an_edit_saved_while_disconnected_is_kept_and_sent_after_reconnecting() {
    let mut h = Harness::unlocked(sample_data());
    let (server, local) = edited_file(&mut h);
    h.click("SFTP");
    // The connection drops
    server
        .events
        .send(SftpEvent::Closed(Some(portius_ssh::CONNECTION_LOST.into())))
        .unwrap();
    h.wait_secs(2.0);
    assert!(h.shows_text("Upload changed file?"));
    h.click("Upload");
    assert!(h.shows_text(sftp::KEPT_FOR_LATER));
    assert!(
        h.ws().sftp.transfers.iter().all(|t| !t.upload),
        "nothing runs"
    );
    assert!(h.ws().sftp.edits[0].pending && h.ws().sftp.edits[0].unsent());
    assert!(h.shows_text("1 changed file waits to be uploaded once connected."));
    assert!(h.has(Role::Button, "Reconnect to Test server"));
    // Back again (as after "Reconnect"): the change goes out by itself
    let db = host_id(&h, "db");
    let mut server = h.ws_mut().sftp.fake_connected(Some(db), "/etc");
    server
        .events
        .send(SftpEvent::Connected {
            home: "/etc".into(),
        })
        .unwrap();
    h.settle();
    // First it checks the server file, which is unchanged
    assert!(
        matches!(&server.sent()[..], [SftpCommand::List(_), SftpCommand::List(p)] if p == "/etc")
    );
    server
        .events
        .send(SftpEvent::Listing {
            path: "/etc".into(),
            entries: vec![remote_file("app.conf", 3, 1_700_000_000)],
        })
        .unwrap();
    server
        .events
        .send(SftpEvent::Listing {
            path: "/etc".into(),
            entries: vec![remote_file("app.conf", 3, 1_700_000_000)],
        })
        .unwrap();
    h.settle();
    let up = uploads(&mut server);
    assert_eq!(up.len(), 1);
    assert_eq!(up[0].1, local);
    assert!(
        h.ws().sftp.edits[0].unsent(),
        "not synced before it is done"
    );
    server
        .events
        .send(SftpEvent::TransferDone {
            id: up[0].0,
            result: Ok(11),
        })
        .unwrap();
    h.settle();
    assert!(!h.ws().sftp.edits[0].unsent());
}

#[test]
fn a_dropped_connection_ends_its_running_transfers() {
    let mut h = Harness::unlocked(sample_data());
    let server = h.ws_mut().sftp.fake_connected(None, "/srv");
    let f = h.dir.join("big.iso");
    std::fs::write(&f, "x").unwrap();
    h.ws_mut().upload_path(f, "/srv".into());
    server
        .events
        .send(SftpEvent::Closed(Some("Connection lost".into())))
        .unwrap();
    h.settle();
    assert_eq!(
        h.ws().running_transfers(),
        0,
        "no row stays running forever"
    );
    // Without a connection nothing is sent and no row is made
    let g = h.dir.join("other.iso");
    std::fs::write(&g, "x").unwrap();
    assert_eq!(h.ws_mut().upload_path(g, "/srv".into()), None);
    assert_eq!(h.ws().sftp.transfers.len(), 1);
}

#[test]
fn a_failed_upload_does_not_count_as_uploaded() {
    let mut h = Harness::unlocked(sample_data());
    let (mut server, _) = edited_file(&mut h);
    h.wait_secs(2.0);
    h.click("Upload");
    server
        .events
        .send(SftpEvent::Listing {
            path: "/etc".into(),
            entries: vec![remote_file("app.conf", 3, 1_700_000_000)],
        })
        .unwrap();
    h.settle();
    let up = uploads(&mut server);
    assert_eq!(up.len(), 1);
    server
        .events
        .send(SftpEvent::TransferDone {
            id: up[0].0,
            result: Err("Permission denied".into()),
        })
        .unwrap();
    h.settle();
    assert!(h.ws().sftp.edits[0].unsent());
    assert!(h.shows_text("was not uploaded"));
    // Quitting still knows about it
    h.close_request = true;
    h.settle();
    assert!(h.shows_text("1 changed file is not uploaded yet."));
}

#[test]
fn a_file_changed_on_the_server_is_not_overwritten_without_asking() {
    let mut h = Harness::unlocked(sample_data());
    let (mut server, _) = edited_file(&mut h);
    h.wait_secs(2.0);
    h.click("Upload");
    // Someone else saved it on the server in the meantime
    server
        .events
        .send(SftpEvent::Listing {
            path: "/etc".into(),
            entries: vec![remote_file("app.conf", 9, 1_700_000_500)],
        })
        .unwrap();
    h.settle();
    assert!(uploads(&mut server).is_empty());
    assert!(h.shows_text("the file changed on the server since you opened it"));
    h.click("Cancel");
    assert!(uploads(&mut server).is_empty());
    assert!(h.ws().sftp.edits[0].unsent());
    // Asked again after the next save; this time overwrite
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&h.ws().sftp.edits[0].local, "a=3").unwrap();
    h.wait_secs(2.0);
    h.click("Upload");
    server
        .events
        .send(SftpEvent::Listing {
            path: "/etc".into(),
            entries: vec![remote_file("app.conf", 9, 1_700_000_500)],
        })
        .unwrap();
    h.settle();
    h.click("Overwrite");
    assert_eq!(uploads(&mut server).len(), 1);
}

#[test]
fn leaving_sftp_with_changed_files_asks_first() {
    let mut h = Harness::unlocked(sample_data());
    let (mut server, _) = edited_file(&mut h);
    let dir = h.ws().sftp.edits[0].dir.clone();
    h.click("SFTP");
    h.ws_mut().sftp.dialog = None;
    h.settle();
    h.click("Disconnect SFTP");
    assert!(h.shows_text("1 changed file is not uploaded yet."));
    h.click("Cancel");
    assert_eq!(h.ws().sftp.conn, sftp::ConnState::Connected);
    assert_eq!(h.ws().sftp.edits.len(), 1);
    // Upload: sends it and stays
    h.click("Disconnect SFTP");
    h.click("Upload");
    assert!(matches!(&server.sent()[..], [SftpCommand::List(p)] if p == "/etc"));
    assert_eq!(h.ws().sftp.conn, sftp::ConnState::Connected);
    // Another host asks too
    let web = host_id(&h, "web-1");
    let (ctx, rt) = (h.ctx.clone(), h.app.rt.clone());
    h.ws_mut().request_sftp(&ctx, &rt, &web);
    h.settle();
    assert!(h.shows_text("1 changed file is not uploaded yet."));
    h.click("Discard");
    assert!(h.ws().sftp.edits.is_empty());
    assert!(!dir.exists(), "the discarded file is gone");
    assert_eq!(h.ws().sftp.host.as_ref(), Some(&web));
}

#[test]
fn locking_counts_changed_files_and_can_upload_them_first() {
    let mut h = Harness::unlocked(sample_data());
    let (mut server, _) = edited_file(&mut h);
    h.ws_mut().active = Active::Vault;
    h.ws_mut().sftp.dialog = None;
    h.settle();
    h.click("Lock vault");
    assert!(h.shows_text("1 changed file is not uploaded yet."));
    h.click("Upload first");
    assert!(!h.is_locked());
    assert!(matches!(&server.sent()[..], [SftpCommand::List(p)] if p == "/etc"));
}

#[test]
fn changes_left_by_an_earlier_session_are_offered_again() {
    let mut h = Harness::unlocked(sample_data());
    let (_server, local) = edited_file(&mut h);
    let root = h.ws().sftp.edit_root.clone();
    // An unchanged file from that session is cleaned up
    let db = host_id(&h, "db");
    let other = h.ws_mut().sftp.fake_connected(Some(db), "/etc");
    h.ws_mut().open_remote_file("other.conf", false);
    let (id, same) = {
        let e = &h.ws().sftp.edits[1];
        (e.transfer, e.dir.clone())
    };
    std::fs::write(same.join("other.conf"), "x").unwrap();
    other
        .events
        .send(SftpEvent::TransferDone { id, result: Ok(1) })
        .unwrap();
    h.settle();
    h.crash_and_unlock();
    h.ws_mut().sftp.edit_root = root;
    h.settle();
    assert!(same.exists() && local.exists());
    let db = host_id(&h, "db");
    let mut server = h.ws_mut().sftp.fake_connected(Some(db), "/etc");
    server
        .events
        .send(SftpEvent::Connected {
            home: "/etc".into(),
        })
        .unwrap();
    h.wait_secs(2.0);
    assert!(!same.exists(), "unchanged and on the server: removed");
    assert!(local.exists(), "the change is still there");
    assert!(h.shows_text("Unsent changes to \"app.conf\", upload now?"));
    h.click("Upload");
    server.sent();
    server
        .events
        .send(SftpEvent::Listing {
            path: "/etc".into(),
            entries: vec![remote_file("app.conf", 3, 1_700_000_000)],
        })
        .unwrap();
    server
        .events
        .send(SftpEvent::Listing {
            path: "/etc".into(),
            entries: vec![remote_file("app.conf", 3, 1_700_000_000)],
        })
        .unwrap();
    h.settle();
    let up = uploads(&mut server);
    assert_eq!(up.len(), 1);
    assert_eq!(up[0].1, local);
}

#[test]
fn part_files_are_hidden_and_queued_transfers_wait() {
    let mut h = Harness::unlocked(sample_data());
    let local = h.dir.join("parts");
    std::fs::create_dir_all(&local).unwrap();
    std::fs::write(local.join("done.txt"), "x").unwrap();
    std::fs::write(local.join("half.iso.portius-part"), "x").unwrap();
    let server = {
        let st = &mut h.ws_mut().sftp;
        st.local_path = local.clone();
        st.local.clear();
        st.fake_connected(None, "/srv")
    };
    server
        .events
        .send(SftpEvent::Listing {
            path: "/srv".into(),
            entries: vec![
                remote_file("ready.tar", 5, 1),
                remote_file("ready.tar.portius-part", 2, 1),
            ],
        })
        .unwrap();
    h.ws_mut()
        .upload_path(local.join("done.txt"), "/srv".into());
    h.click("SFTP");
    assert!(h.has(Role::Button, "done.txt"));
    assert!(h.has(Role::Button, "ready.tar"));
    assert!(!h.shows_text("portius-part"));
    assert!(
        h.shows_text("Waiting"),
        "no progress yet: waits for its turn"
    );
}

#[test]
fn trimming_the_transfer_list_keeps_every_running_one() {
    let mut list: Vec<sftp::Transfer> = (0..60)
        .map(|_| sftp::Transfer::for_test(sftp::TransferState::Running))
        .chain((0..60).map(|_| sftp::Transfer::for_test(sftp::TransferState::Done)))
        .collect();
    sftp::trim_transfers(&mut list);
    let running = list
        .iter()
        .filter(|t| t.state == sftp::TransferState::Running)
        .count();
    assert_eq!((running, list.len()), (60, 110));
}

#[test]
fn opening_sftp_to_the_open_host_again_keeps_its_transfers() {
    let mut h = Harness::unlocked(sample_data());
    let db = host_id(&h, "db");
    let mut server = h.ws_mut().sftp.fake_connected(Some(db.clone()), "/srv");
    let f = h.dir.join("big.iso");
    std::fs::write(&f, "x").unwrap();
    h.ws_mut().upload_path(f, "/srv".into());
    let (ctx, rt) = (h.ctx.clone(), h.app.rt.clone());
    h.ws_mut().request_sftp(&ctx, &rt, &db);
    h.settle();
    assert_eq!(h.ws().running_transfers(), 1);
    assert_eq!(h.ws().active, Active::Sftp);
    assert_eq!(uploads(&mut server).len(), 1);
}

// Scale and limits: many items, long text, huge output, small windows.

/// Text of exactly `n` characters that starts with `start`.
fn long(start: &str, n: usize) -> String {
    let mut s = start.to_string();
    while s.chars().count() < n {
        s.push_str(" and-more");
    }
    s.chars().take(n).collect()
}

/// A big vault: 300 hosts with 128-character names and addresses, 200 tags,
/// 30 groups nested 6 deep (with the same names in every branch), long
/// errors, forwards, keys, logs and snippets with a 64 KB first line, and a
/// workspace of 16 panes. Every host connects to `port`.
fn stress_data(port: u16) -> VaultData {
    let mut d = VaultData::default();
    let mut deepest = Vec::new();
    for _ in 0..5 {
        let mut parent: Option<Id> = None;
        for level in 1..=6 {
            let g = group(&long(&format!("Level {level}"), 128), parent.as_ref());
            parent = Some(g.id.clone());
            d.groups.push(g);
        }
        deepest.extend(parent);
    }
    for i in 0..300 {
        let in_group = (i % 3 == 0).then(|| &deepest[i % 5]);
        let address = long(&format!("h{i}.example"), 128).replace(' ', "-");
        let mut x = host(
            &long(&format!("host {i:03}"), 128),
            &address,
            port,
            in_group,
        );
        x.tags = vec![
            format!("tag-{:03}-{}", i % 200, "x".repeat(20)),
            format!("tag-{:03}-{}", (i * 7 + 3) % 200, "x".repeat(20)),
        ];
        x.notes = long("Notes", 3000);
        d.hosts.push(x);
    }
    for i in [1, 2, 4, 5, 7] {
        let id = d.hosts[i].id.clone();
        d.toggle_favorite(&id);
    }
    d.workspaces.push(portius_core::model::Workspace {
        id: Id::new(),
        label: long("Sixteen panes", 128),
        vertical: false,
        panes: (0..16)
            .map(|i| portius_core::model::WorkspacePane {
                host: Some(d.hosts[i * 3 + 1].id.clone()),
                local_shell: None,
            })
            .collect(),
    });
    for i in 0..10 {
        d.snippets.push(Snippet {
            id: Id::new(),
            label: long(&format!("Snippet {i}"), 128),
            script: format!("echo {}\nsecond line", "x".repeat(65_000)),
            package: long("Package", 64),
            targets: Vec::new(),
        });
    }
    for i in 0..20 {
        d.port_forwards.push(PortForward {
            id: Id::new(),
            label: long(&format!("Forward {i}"), 128),
            host: d.hosts[i].id.clone(),
            kind: ForwardKind::Local,
            bind_address: "127.0.0.1".into(),
            bind_port: 20_000 + i as u16,
            destination_host: long("db.internal.example", 128).replace(' ', "-"),
            destination_port: 5432,
        });
    }
    for i in 0..30 {
        d.known_hosts.trust_new(
            &long(&format!("k{i}.example"), 128).replace(' ', "-"),
            22,
            "ssh-ed25519",
            &format!("AAAAC3NzaC1lZDI1NTE5AAAAIEtestkeytestkeytestkeytestkeytestk{i:02}"),
            1,
        );
    }
    for i in 0..60 {
        let x = &d.hosts[i];
        let entry = HistoryEntry {
            id: Id::new(),
            host: Some(x.id.clone()),
            label: x.label.clone(),
            address: x.address.clone(),
            port: 22,
            username: long("user", 64),
            kind: "ssh".into(),
            started_unix: now_unix() - 600 - i as u64,
            ended_unix: Some(now_unix() - 300),
            outcome: HistoryOutcome::Failed,
            error: Some(long("Login failed because", 1500)),
        };
        d.push_history(entry);
    }
    for i in 0..30 {
        d.logs.push(LogEntry {
            id: Id::new(),
            host: Some(d.hosts[i].id.clone()),
            label: long(&format!("Log {i}"), 128),
            started_unix: now_unix() - 900,
            ended_unix: Some(now_unix() - 800),
            bytes: 12_345,
            bookmarked: i % 4 == 0,
            comment: long("Comment", 300),
        });
    }
    for i in 0..3 {
        let k = generate(KeyKind::Ed25519, "stress@ui", None).unwrap();
        let key = SshKey {
            id: Id::new(),
            label: long(&format!("Key {i}"), 128),
            private_openssh: k.private_openssh,
            public_openssh: k.public_openssh,
            passphrase: None,
            certificate: None,
        };
        d.identities.push(Identity {
            id: Id::new(),
            label: long(&format!("Identity {i}"), 128),
            username: long("deploy", 64),
            password: None,
            key: Some(key.id.clone()),
        });
        d.keys.push(key);
    }
    d
}

/// Every screen with the big vault, in a window of `size`.
fn check_stress_screens(size: Vec2) {
    let port = closing_server();
    let mut h = Harness::with_vault(stress_data(port));
    h.resize(size);
    let at = |what: &str| format!("{what} at {}x{}", size.x, size.y);
    check_layout(&h, &at("Unlock"));
    h.unlock_on_screen();
    check_layout(&h, &at("Hosts"));
    h.click("List");
    check_layout(&h, &at("Hosts as list"));
    h.click("Grid");
    h.fill_search("host 1");
    check_layout(&h, &at("Search"));
    h.ws_mut().search.clear();
    h.ws_mut().search_open = false;

    let deepest = h.ws().data.groups[5].id.clone();
    h.ws_mut().current_group = Some(deepest);
    h.settle();
    check_layout(&h, &at("Deepest group"));
    let card = h.find_where("host card", |n| {
        n.role == Role::Button && n.label.starts_with("host ") && n.toggled.is_some()
    });
    h.right_click(&card);
    check_layout(&h, &at("Host menu"));
    h.key(Key::Escape);
    let id = h.ws().data.hosts[0].id.clone();
    h.fill_search("host");
    h.ws_mut().open_editor(Some(id));
    h.settle();
    check_layout(&h, &at("Editor and search"));
    let is_picker = |n: &Node| n.role == Role::ComboBox && n.value.starts_with("Level 1");
    let picker = h.scroll_to("group picker", is_picker);
    h.click_node(&picker);
    check_layout(&h, &at("Group picker"));
    h.key(Key::Escape);
    assert!(
        h.ws().editor.is_some(),
        "Esc closes the picker, not the editor"
    );
    h.click("Close (Esc)");
    h.ws_mut().search.clear();
    h.ws_mut().search_open = false;
    h.ws_mut().current_group = None;
    h.settle();

    // Straight to each section: in a low window the sidebar scrolls
    for section in [
        Section::Keychain,
        Section::PortForwarding,
        Section::Snippets,
        Section::KnownHosts,
        Section::History,
        Section::Logs,
        Section::Settings,
    ] {
        h.ws_mut().section = section;
        h.settle();
        check_layout(&h, &at(section.title()));
    }
    for page in settings::SettingsPage::ALL {
        h.ws_mut().settings_ui.page = page;
        h.settle();
        check_layout(&h, &at(&format!("Settings: {}", page.title())));
    }
    h.ws_mut().section = Section::Hosts;
    h.settle();

    // 30 tabs that could not connect
    let (ctx, rt) = (h.ctx.clone(), h.app.rt.clone());
    for i in 0..30 {
        let id = h.ws().data.hosts[i].id.clone();
        h.ws_mut().open_session(&ctx, &rt, &id);
    }
    h.wait_until("all tabs closed", |h| {
        h.ws()
            .tabs
            .iter()
            .all(|t| matches!(t.state(), TabState::Closed))
    });
    h.ws_mut().tabs[0].panes[0]
        .view
        .feed(format!("\x1b]0;{}\x07", long("Remote title", 300)).as_bytes());
    h.ws_mut().active = Active::Vault;
    h.settle();
    check_layout(&h, &at("30 tabs"));
    let more = h.find_where("overflow button", |n| n.label.ends_with("more tabs"));
    h.click_node(&more);
    check_layout(&h, &at("Tab menu"));
    h.key(Key::Escape);
    let first = h.ws().tabs[0].id;
    h.ws_mut().active = Active::Tab(first);
    h.settle();
    check_layout(&h, &at("Failed tab"));
    let t = &mut h.ws_mut().tabs[0];
    t.snippets_open = true;
    t.search = Some(long("Search", 300));
    h.settle();
    check_layout(&h, &at("Snippets and search"));
    let t = &mut h.ws_mut().tabs[0];
    t.snippets_open = false;
    t.search = None;
    h.ws_mut().palette = Some(String::new());
    h.settle();
    check_layout(&h, &at("Palette"));
    h.key(Key::Escape);

    // A workspace of 16 panes that all fail
    let w = h.ws().data.workspaces[0].id.clone();
    h.ws_mut().open_workspace(&ctx, &rt, &w);
    h.wait_until("all panes closed", |h| {
        let t = h.ws().tabs.last().unwrap();
        t.panes.len() == 16 && t.panes.iter().all(|p| matches!(p.state, TabState::Closed))
    });
    for p in &mut h.ws_mut().tabs.last_mut().unwrap().panes {
        p.error = Some(long("Login failed because", 1500));
    }
    h.settle();
    check_layout(&h, &at("16 failing panes"));
    h.ws_mut().tabs.last_mut().unwrap().focus_mode = true;
    h.settle();
    check_layout(&h, &at("Focus mode"));
    h.ws_mut().tabs.last_mut().unwrap().focus_mode = false;
    for (n, vertical) in [(4, false), (2, false), (2, true), (1, false)] {
        let t = h.ws_mut().tabs.last_mut().unwrap();
        t.panes.truncate(n);
        t.vertical = vertical;
        t.focused = 0;
        h.settle();
        check_layout(&h, &at(&format!("{n} failing panes, vertical: {vertical}")));
    }

    // Dialogs
    let tab = h.ws().tabs.last().unwrap().id;
    h.ws_mut().rename_tab = Some((tab, long("Tab", 256)));
    h.settle();
    check_layout(&h, &at("Rename tab"));
    h.click("Cancel");
    h.ws_mut().snippet_fill = Some(dialogs::SnippetFill {
        tab,
        script: (0..30).map(|i| format!("{{{{value{i}}}}} ")).collect(),
        run: true,
        values: (0..30)
            .map(|i| (format!("value{i}"), String::new()))
            .collect(),
        all_tabs: false,
    });
    h.settle();
    check_layout(&h, &at("Snippet values"));
    h.click("Cancel");
    h.ws_mut().log_viewer = Some(logs_ui::LogViewer {
        id: Id::new(),
        label: long("Log", 128),
        view: TerminalView::new(110, 32),
    });
    h.settle();
    check_layout(&h, &at("Log viewer"));
    h.click("Close");
    h.ws_mut().export = Some(dialogs::ExportDialog::new());
    h.settle();
    check_layout(&h, &at("Export"));
    h.click("Cancel");
    let gone = h.ws().data.hosts[0].id.clone();
    h.ws_mut().confirm_delete = Some(DeleteTarget::Host(gone));
    h.settle();
    check_layout(&h, &at("Delete"));
    h.click("Cancel");
    for open in 0..4 {
        let ws = h.ws_mut();
        match open {
            0 => ws.import = Some(import_ui::ImportDialog::default()),
            1 => ws.group_editor = Some(GroupEditor::default()),
            2 => {
                ws.backup = Some(dialogs::BackupDialog {
                    restore: true,
                    error: Some(long("The backup could not be read because", 600)),
                    ..Default::default()
                })
            }
            _ => {
                // Only the settings show it
                ws.active = Active::Vault;
                ws.section = Section::Settings;
                ws.settings_ui.password = Some(settings::PasswordChange::default());
            }
        }
        h.settle();
        check_layout(&h, &at(&format!("Dialog {open}")));
        assert!(h.has(Role::Button, "Cancel"), "dialog {open} has no Cancel");
        h.click("Cancel");
    }
    let (p, _answer) = prompt(Some(long("SHA256:old", 300)));
    h.ws_mut().prompt = Some(p);
    h.settle();
    check_layout(&h, &at("Changed host key"));
    h.ws_mut().active = Active::Sftp;
    h.settle();
    check_layout(&h, &at("SFTP"));
}

#[test]
fn every_screen_holds_a_big_vault_at_full_size() {
    with_big_stack(|| check_stress_screens(SCREEN));
}

#[test]
fn every_screen_holds_a_big_vault_at_the_minimum_size() {
    with_big_stack(|| check_stress_screens(SMALL));
}

// A debug build of egui walks a 300 host vault deeper than the 2 MiB test stack allows.
fn with_big_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn a_flood_of_output_comes_in_over_several_frames_and_in_order() {
    let mut h = Harness::unlocked(VaultData::default());
    connected_tab(&mut h);
    let events = fake_session(&mut h);
    h.ws_mut().tabs[0].panes[0].log = Some(Vec::new());
    let mut sent = Vec::new();
    for i in 0..48 {
        let chunk: Vec<u8> = (0..64 * 1024)
            .map(|j| b'a' + ((i + j) % 26) as u8)
            .collect();
        sent.extend_from_slice(&chunk);
        events.send(SessionEvent::Data(chunk)).unwrap();
    }
    let got = |h: &Harness| h.ws().tabs[0].panes[0].log.as_ref().unwrap().len();
    h.frame();
    assert!(
        got(&h) <= sessions::FEED_PER_FRAME + 64 * 1024,
        "one frame took {} bytes",
        got(&h)
    );
    let mut frames = 1;
    while got(&h) < sent.len() {
        h.frame();
        frames += 1;
        assert!(frames < 100, "the output never arrived");
    }
    assert!(frames >= 3, "spread over {frames} frames");
    assert!(
        h.ws().tabs[0].panes[0].log.as_deref() == Some(&sent[..]),
        "every byte, in order"
    );
}

#[test]
fn the_palette_keeps_hosts_next_to_many_tabs_and_shortens_long_rows() {
    let mut h = Harness::unlocked(stress_data(closing_server()));
    let (ctx, rt) = (h.ctx.clone(), h.app.rt.clone());
    for i in 0..12 {
        let id = h.ws().data.hosts[i].id.clone();
        h.ws_mut().open_session(&ctx, &rt, &id);
    }
    let items = palette_items(&h.ws().tabs, &h.ws().data, "");
    let count = |pick: fn(&PaletteItem) -> bool| items.iter().filter(|i| pick(i)).count();
    assert_eq!(count(|i| matches!(i, PaletteItem::Tab(..))), PALETTE_TABS);
    assert_eq!(count(|i| matches!(i, PaletteItem::Host(..))), PALETTE_HOSTS);
    assert!(count(|i| matches!(i, PaletteItem::Snippet(..))) > 0);

    h.ws_mut().palette = Some("host 000".into());
    h.settle();
    let title = h.painted("host 000");
    let address = h.painted("h0.example");
    assert!(
        title.max.x < address.min.x,
        "{title:?} runs into {address:?}"
    );
}

#[test]
fn the_palette_scrolls_to_the_row_picked_with_the_arrow_keys() {
    let mut h = Harness::unlocked(stress_data(closing_server()));
    h.resize(SMALL);
    h.ws_mut().palette = Some(String::new());
    h.settle();
    let n = palette_items(&h.ws().tabs, &h.ws().data, "").len();
    for i in 1..n {
        h.key(Key::ArrowDown);
        let row = h.find_where("highlighted row", |n| {
            n.role == Role::ListBoxOption && n.toggled == Some(true)
        });
        assert!(
            row.visible.height() + 1.0 >= row.rect.height(),
            "row {i} is out of view: {:?}",
            row.label
        );
    }
}

#[test]
fn the_update_chip_has_its_own_room_next_to_many_tabs() {
    let mut h = Harness::unlocked(VaultData::default());
    let hst = host("Silent", "127.0.0.1", silent_server(), None);
    let id = hst.id.clone();
    h.ws_mut().data.hosts.push(hst);
    let (ctx, rt) = (h.ctx.clone(), h.app.rt.clone());
    for _ in 0..20 {
        h.ws_mut().open_session(&ctx, &rt, &id);
    }
    h.ws_mut().updates.found = Some(portius_core::update::Found {
        version: "10.20.30-beta.4".into(),
        path: h.dir.join("setup.exe"),
    });
    for size in [SCREEN, SMALL] {
        h.resize(size);
        assert!(h.has(Role::Button, "Update to 10.20.30-beta.4"));
        check_layout(&h, &format!("Update chip at {}x{}", size.x, size.y));
    }
}

#[test]
fn cards_far_down_a_long_list_appear_without_waiting() {
    let mut h = Harness::unlocked(stress_data(closing_server()));
    // Away from the cards: a hovered card lifts a little
    h.events.push(Event::PointerGone);
    h.wait_secs(1.0);
    let cards = |h: &Harness| -> Vec<Node> {
        h.nodes
            .iter()
            .filter(|n| n.role == Role::Button && n.toggled.is_some())
            .filter(|n| n.label.starts_with("host ") && n.rect.max.y > TABBAR_H)
            .filter(|n| n.visible.height() + 1.0 >= n.rect.height())
            .cloned()
            .collect()
    };
    // Where the title sits in a card that has appeared
    let offset = |h: &Harness, n: &Node| h.painted(&n.label[..8]).min.y - n.rect.min.y;
    let first = cards(&h).remove(0);
    let settled = offset(&h, &first);

    h.scroll(pos2(700.0, 500.0), -100_000.0);
    h.events.push(Event::PointerGone);
    h.wait_secs(1.0);
    let last = cards(&h);
    assert!(last.len() > 3, "the end of the list is shown");
    for n in &last {
        assert!(
            (offset(&h, n) - settled).abs() < 0.5,
            "{} is still moving in",
            &n.label[..8]
        );
    }
}

#[test]
fn fingerprints_are_worked_out_once_not_in_every_frame() {
    let mut h = Harness::unlocked(stress_data(closing_server()));
    let made = || keychain::FINGERPRINTS_MADE.with(|n| n.get());
    let before = made();
    h.ws_mut().section = Section::KnownHosts;
    h.settle();
    h.ws_mut().section = Section::Keychain;
    h.settle();
    h.settle();
    // 30 known hosts and 3 keys, each once
    assert_eq!(made() - before, 33);
}

/// Guard: lists that can get long are borrowed in every frame, not copied.
#[test]
fn long_lists_are_not_copied_in_every_frame() {
    let src = |f: &str| {
        std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(f)).unwrap()
    };
    let sftp = src("src/app/sftp.rs");
    for copy in ["self.sftp.local.clone()", "self.sftp.remote.clone()"] {
        assert!(!sftp.contains(copy), "sftp.rs copies a listing: {copy}");
    }
    let settings = src("src/app/settings.rs");
    let view = &settings[settings.find("fn settings_view(").unwrap()..];
    let view = &view[..view.find("fn setting_row(").unwrap()];
    assert!(
        !view.contains("let before = self.data.clone()"),
        "the settings copy the whole vault in every frame"
    );
}

#[test]
fn a_server_folder_with_100000_entries_stays_usable() {
    let mut h = Harness::unlocked(sample_data());
    let db = host_id(&h, "db");
    let server = h.ws_mut().sftp.fake_connected(Some(db), "/big");
    let entries = (0..100_000)
        .map(|i| remote_file(&format!("file-{i:06}.log"), i, 1_700_000_000))
        .collect();
    server
        .events
        .send(SftpEvent::Listing {
            path: "/big".into(),
            entries,
        })
        .unwrap();
    h.ws_mut().active = Active::Sftp;
    for size in [SCREEN, SMALL] {
        h.resize(size);
        let rows = h
            .nodes
            .iter()
            .filter(|n| n.label.starts_with("file-"))
            .count();
        assert!(
            rows > 3 && rows < 60,
            "only the rows in view are drawn: {rows}"
        );
        check_layout(&h, &format!("100,000 entries at {}x{}", size.x, size.y));
    }
    h.click("file-000001.log");
    assert_eq!(h.ws().sftp.remote_sel.as_deref(), Some("file-000001.log"));
}

#[test]
fn a_tab_name_is_cut_at_its_limit() {
    let mut h = Harness::unlocked(VaultData::default());
    connected_tab(&mut h);
    let id = h.ws().tabs[0].id;
    h.ws_mut().rename_tab = Some((id, String::new()));
    h.settle();
    h.type_text(&"n".repeat(5000));
    h.click("Save");
    let title = h.ws().tabs[0].custom_title.clone().unwrap();
    assert_eq!(title.chars().count(), widgets::MAX_TITLE);
}

#[test]
fn the_sidebar_scrolls_in_a_low_window() {
    let mut h = Harness::unlocked(sample_data());
    h.resize(SMALL);
    check_layout(&h, "Low window");
    for fixed in ["Settings", "Lock vault"] {
        let n = h.button(fixed);
        assert!(
            n.visible.height() + 1.0 >= n.rect.height(),
            "{fixed} stays in view"
        );
    }
    let logs = h.button("Logs");
    assert!(
        logs.visible.height() < logs.rect.height(),
        "cut off at first"
    );
    let keychain = h.button("Keychain");
    h.scroll(keychain.visible.center(), -400.0);
    let logs = h.button("Logs");
    assert!(
        logs.visible.height() + 1.0 >= logs.rect.height(),
        "scrolled into view"
    );
    h.click_node(&logs);
    assert!(h.ws().section == Section::Logs);
}

#[test]
fn error_cards_fit_panes_of_every_size() {
    let mut data = VaultData::default();
    let port = closing_server();
    for i in 0..6 {
        data.hosts
            .push(host(&format!("fails {i}"), "127.0.0.1", port, None));
    }
    let mut h = Harness::unlocked(data);
    let (ctx, rt) = (h.ctx.clone(), h.app.rt.clone());
    let id = h.ws().data.hosts[0].id.clone();
    h.ws_mut().open_session(&ctx, &rt, &id);
    let tab = h.ws().tabs[0].id;
    for i in 1..6 {
        let id = h.ws().data.hosts[i].id.clone();
        h.ws_mut().add_hosts_to_tab(&ctx, &rt, tab, &[id]);
    }
    h.wait_until("all failed", |h| {
        h.ws().tabs[0].panes.len() == 6
            && h.ws().tabs[0]
                .panes
                .iter()
                .all(|p| matches!(p.state, TabState::Closed))
    });
    // The most buttons: a login problem with an attempt waiting
    let now = h.time;
    for p in &mut h.ws_mut().tabs[0].panes {
        p.error = Some(long("Authentication failed: permission denied", 900));
        p.retry_at = Some(now + 600.0);
        p.retries = 1;
    }
    let mut spare = std::mem::take(&mut h.ws_mut().tabs[0].panes);
    for size in [SMALL, vec2(1000.0, 430.0), vec2(1100.0, 520.0), SCREEN] {
        for n in 1..=4 {
            for vertical in [false, true] {
                let t = &mut h.ws_mut().tabs[0];
                t.panes = spare.drain(..n).collect();
                t.vertical = vertical;
                t.focused = 0;
                h.resize(size);
                let what = format!("{n} panes, vertical: {vertical}, {}x{}", size.x, size.y);
                check_layout(&h, &what);
                let back = std::mem::take(&mut h.ws_mut().tabs[0].panes);
                spare.splice(0..0, back);
            }
        }
    }
    h.ws_mut().tabs[0].panes = spare;
}

#[test]
fn many_tags_take_two_rows_until_more_are_asked_for() {
    let mut h = Harness::unlocked(stress_data(closing_server()));
    let is_tag = |n: &Node| n.role == Role::Button && n.label.starts_with("tag-");
    let rows = |h: &Harness| {
        let mut tops: Vec<i32> = h
            .nodes
            .iter()
            .filter(|n| is_tag(n))
            .map(|n| n.rect.min.y as i32)
            .collect();
        tops.sort_unstable();
        tops.dedup();
        tops.len()
    };
    let shown = h.nodes.iter().filter(|n| is_tag(n)).count();
    assert!(shown > 0 && shown < 200);
    assert_eq!(rows(&h), 2);
    let more = h.find_where("more tags", |n| n.label == format!("+{} more", 200 - shown));
    h.click_node(&more);
    assert_eq!(h.nodes.iter().filter(|n| is_tag(n)).count(), 200);
    check_layout(&h, "All tags");
    let fewer = h.scroll_to("fewer tags", |n| n.label == "Fewer tags");
    h.click_node(&fewer);
    assert_eq!(h.nodes.iter().filter(|n| is_tag(n)).count(), shown);
}
