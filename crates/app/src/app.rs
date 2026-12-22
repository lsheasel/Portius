//! Application state and frame building.

use crate::anim;
use crate::icons::{self, Icon};
use crate::platform;
use crate::terminal::TerminalView;
use crate::theme;
use crate::titlebar;
use crate::widgets::{self, Card, Kind};
use eframe::egui::{self, Align2, Color32, FontId, Key, Modifiers, RichText, Sense, pos2, vec2};
use portius_core::crypto::{KdfParams, VaultKey};
use portius_core::known_hosts::HostKeyStatus;
use portius_core::model::{Group, Host, Id, OsHint, VaultData};
use portius_core::secret::Secret;
use portius_core::store::{StoreError, VaultStore};
use portius_core::validate;
use portius_ssh::{
    ConnectParams, HostKeyInfo, SessionCommand, SessionEvent, SessionHandle, fingerprint_of_known,
    spawn_session,
};
use std::collections::HashMap;
use std::sync::{Arc, mpsc};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::oneshot;
use zeroize::Zeroize;

#[cfg(feature = "dev-tools")]
mod dev;
mod dialogs;
mod drafts;
mod editor;
mod edits;
mod forwarding;
mod history;
mod hostkeys;
mod import_ui;
mod keychain;
mod keyfile;
mod logs_ui;
mod release;
mod route;
mod saving;
mod server;
mod sessions;
mod settings;
mod sftp;
mod snippets;
mod suggestions;
mod toasts;
#[cfg(test)]
mod ui_tests;
mod updates;

use editor::{GroupPanel, HostEditor};
use hostkeys::HostKeyPrompt;
use sessions::TabState;
use sessions::{SessionTab, session_tab, session_tab_width, tab_split, tabs_that_fit};

pub const MIN_PASSWORD_LEN: usize = 10;

pub struct App {
    rt: tokio::runtime::Handle,
    store: VaultStore,
    state: State,
    kdf: KdfParams,
    /// The window was checked against its monitor
    fitted: bool,
    #[cfg(feature = "dev-tools")]
    dev: Option<dev::Autopilot>,
}

enum State {
    Locked(Box<LockScreen>),
    Unlocked(Box<Workspace>),
}

type UnlockResult = Result<(VaultKey, VaultData), StoreError>;

/// Input field for secrets: overwritten when dropped.
#[derive(Default)]
struct SecretInput(String);

impl Drop for SecretInput {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

#[derive(Default)]
struct LockScreen {
    password: SecretInput,
    confirm: SecretInput,
    show_password: bool,
    error: Option<String>,
    busy: Option<mpsc::Receiver<UnlockResult>>,
    /// Time of the first frame (fade in)
    shown_at: Option<f64>,
    /// Error the card last shook for, and when
    shake: Option<(String, f64)>,
    /// Show the intro animation (only on the first lock screen after launch)
    intro: bool,
    /// A key press or click skipped the intro animation
    skipped: bool,
    /// Logo as an image: progress and pixel size it was rasterized at
    logo: Option<(egui::TextureHandle, crate::logo::Progress, usize)>,
    /// Where the logo sits in the card (from the last frame)
    tile_rect: Option<egui::Rect>,
    /// The vault may be damaged and its backup copy is there
    offer_backup: bool,
    /// The running attempt opens the backup copy
    opening_backup: bool,
    /// Told after unlocking (e.g. what the auto lock closed)
    notice: Option<String>,
    /// The first start: create the vault without a master password
    no_password: bool,
    /// The running attempt creates the vault
    creating: bool,
    /// The running attempt uses the secret from the key file
    with_key: bool,
    /// Opens by itself: no card, unless that fails
    auto: bool,
    /// The vault did not open by itself: offer to start over
    /// (`Some(true)`: clicked once, asks again)
    start_over: Option<bool>,
}

/// Intro animation timeline in seconds from the first frame.
mod intro {
    use crate::anim::{dur, stagger};
    pub const CHEVRON_AT: f64 = 0.12;
    /// The cursor starts just before the chevron settles
    pub const CURSOR_AT: f64 = CHEVRON_AT + dur::INTRO_CHEVRON - 0.04;
    pub const NAME_AT: f64 = 0.6;
    pub const NAME: &str = "Portius";
    /// The name leaves before the card arrives (otherwise it covers the fields)
    pub const NAME_OUT_AT: f64 = dur::INTRO_HANDOFF - 0.2;
    /// The card parts settle once the name is gone
    pub const CARD_AT: f64 = NAME_OUT_AT + dur::OUT3;
    /// When everything is done (name written out, card settled)
    pub fn end() -> f64 {
        let letters = NAME.chars().count() as f64;
        (NAME_AT + letters * stagger::LETTER + dur::INTRO_LETTER)
            .max(CARD_AT + 4.0 * stagger::PART + dur::D3)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Hosts,
    Keychain,
    PortForwarding,
    Snippets,
    KnownHosts,
    History,
    Logs,
    Settings,
}

impl Section {
    /// Position in the sidebar (for the direction when switching).
    fn order(self) -> usize {
        match self {
            Section::Hosts => 0,
            Section::Keychain => 1,
            Section::PortForwarding => 2,
            Section::Snippets => 3,
            Section::KnownHosts => 4,
            Section::History => 5,
            Section::Logs => 6,
            Section::Settings => 7,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Section::Hosts => "Hosts",
            Section::Keychain => "Keychain",
            Section::PortForwarding => "Port forwarding",
            Section::Snippets => "Snippets",
            Section::KnownHosts => "Known hosts",
            Section::History => "History",
            Section::Logs => "Logs",
            Section::Settings => "Settings",
        }
    }
}

/// Tasks a view triggers and `show` runs with the runtime.
enum Pending {
    /// Open a terminal to the host and run `command` once connected
    RunOnHost { host: Id, command: String },
    /// Several hosts together in one tab, each runs `command`
    RunOnHosts { hosts: Vec<Id>, command: String },
}

/// Entries in the context menu of a connection tab.
#[derive(Clone)]
enum TabMenu {
    Rename,
    SaveWorkspace,
    FocusMode,
    Theme(Option<String>),
    Duplicate,
    Split(bool),
    Broadcast,
    Close,
}

/// Editor in the right sidebar (except the host editor, which has its own).
#[derive(serde::Serialize, serde::Deserialize)]
enum Panel {
    Group(GroupPanel),
    Key(keychain::KeyPanel),
    Identity(keychain::IdentityPanel),
    Snippet(snippets::SnippetPanel),
    Forward(forwarding::ForwardPanel),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Active {
    Vault,
    Sftp,
    Tab(u64),
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct GroupEditor {
    name: String,
    /// Created in this group
    parent: Option<Id>,
    #[serde(skip)]
    error: Option<String>,
}

/// What the delete dialog is asking to confirm.
#[derive(Clone, PartialEq, Eq, Debug)]
enum DeleteTarget {
    Host(Id),
    /// Several selected hosts
    Hosts(Vec<Id>),
    Group(Id),
    Key(Id),
    Identity(Id),
    Snippet(Id),
    Forward(Id),
    History,
    /// All session logs
    Logs,
}

struct Workspace {
    key: VaultKey,
    /// The vault opens by itself, see `keyfile`
    no_password: bool,
    data: VaultData,
    tabs: Vec<SessionTab>,
    next_tab: u64,
    active: Active,
    section: Section,
    search: String,
    search_open: bool,
    list_view: bool,
    current_group: Option<Id>,
    selected: Option<Id>,
    editor: Option<HostEditor>,
    /// Other editors on the right (group, key, identity, snippet, forward)
    panel: Option<Panel>,
    group_editor: Option<GroupEditor>,
    prompt: Option<HostKeyPrompt>,
    /// More host key prompts waiting
    prompt_queue: Vec<HostKeyPrompt>,
    /// Save at the end of the frame (e.g. history)
    needs_save: bool,
    /// Running forwards by rule
    forwards: HashMap<Id, forwarding::RunningForward>,
    sftp: sftp::SftpState,
    import: Option<import_ui::ImportDialog>,
    /// Time of the last input (auto lock)
    last_input: f64,
    pending: Vec<Pending>,
    settings_ui: settings::SettingsUi,
    palette: Option<String>,
    palette_index: usize,
    toasts: toasts::Toasts,
    /// Values for a snippet's placeholders
    snippet_fill: Option<dialogs::SnippetFill>,
    /// Export hosts as ssh_config or CSV
    export: Option<dialogs::ExportDialog>,
    /// Create or restore a backup
    backup: Option<dialogs::BackupDialog>,
    updates: updates::Updates,
    /// Folder of the vault file (session logs live there)
    log_dir: Option<std::path::PathBuf>,
    log_viewer: Option<logs_ui::LogViewer>,
    /// Visible COM ports (read when an editor opens)
    serial_ports: Vec<String>,
    /// Only show hosts with these tags
    tag_filters: Vec<String>,
    /// All tags shown instead of two rows
    tags_expanded: bool,
    fingerprints: keychain::Fingerprints,
    /// Hosts selected with Ctrl+click (edit several at once)
    multi: Vec<Id>,
    /// Rename tag: old name and text in the field
    rename_tag: Option<(String, String)>,
    /// Save tab as workspace: tab and name in the field
    save_workspace: Option<(u64, String)>,
    /// Rename workspace: id and name in the field
    rename_workspace: Option<(Id, String)>,
    /// Rename tab: tab and text in the field
    rename_tab: Option<(u64, String)>,
    /// Confirmation because connections are open
    confirm_quit: Option<dialogs::QuitKind>,
    /// Quit is confirmed (the next close goes through)
    quit_ok: bool,
    /// Before and after the last delete or restore (for "Undo" in the toast)
    undo: Option<Box<(VaultData, VaultData)>>,
    confirm_delete: Option<DeleteTarget>,
    /// Checked at the end of the frame: lock the vault
    lock_requested: bool,
    /// Gliding highlight in the sidebar
    nav_anim: anim::Glide,
    /// Direction of the last view: 1 = comes from below, -1 = from above
    view_dir: f32,
    /// The last change switched the whole view (vault, SFTP, tab)
    view_switch: bool,
    /// Since when the right sidebar is closing (exit)
    side_closing: Option<f64>,
    /// Since when dialogs are visible (enter)
    clock: anim::Clock,
    /// Current view and since when it is visible (fade in)
    view_key: Option<(Section, Option<Id>, Active)>,
    view_since: f64,
    editor_since: Option<f64>,
    palette_since: Option<f64>,
    /// UI time of this frame
    now: f64,
    saving: saving::SaveState,
    /// Waits for "Discard" before dropping a changed editor or dialog
    leave: Option<drafts::Leave>,
    /// A dialog the user chose to drop: it closes on its next frame
    dropped_dialog: Option<&'static str>,
    /// The side editor as it was opened (None: it came back from a draft)
    side_origin: Option<Secret>,
    /// The side editor came back from a draft
    restored: bool,
    /// Dialogs that came back from a draft (by key) and are still open
    restored_dialogs: Vec<&'static str>,
    /// The user agreed to quit or lock although not everything is saved
    drop_unsaved: bool,
    /// Lock without saving and read the file again (it changed on disk)
    reload: bool,
    /// The auto lock fired
    auto_locked: bool,
}

/// Marker next to the vault: "Reduce motion" applies even before
/// unlocking. Contains nothing secret.
pub(crate) fn motion_marker(store: &VaultStore) -> Option<std::path::PathBuf> {
    store
        .path()
        .parent()
        .map(|d| d.join(portius_core::store::MOTION_MARKER))
}

/// Next to the vault: the design, so the lock screen has it before
/// unlocking. Contains nothing secret.
fn design_file(store: &VaultStore) -> Option<std::path::PathBuf> {
    store
        .path()
        .parent()
        .map(|d| d.join(portius_core::store::DESIGN_FILE))
}

/// Home folder for SFTP, key search and import. In tests and when a custom
/// data folder is set (development, recordings), a subfolder of it, so the
/// user's real files are never shown or read.
pub(crate) fn user_home() -> Option<std::path::PathBuf> {
    if cfg!(test) {
        return Some(std::env::temp_dir().join("portius-ui-tests").join("home"));
    }
    if let Some(dir) = std::env::var_os(portius_core::store::DATA_DIR_ENV).filter(|d| !d.is_empty())
    {
        return Some(std::path::PathBuf::from(dir).join("home"));
    }
    std::env::home_dir()
}

/// macOS: Cmd works for our shortcuts like Ctrl elsewhere, in the terminal
/// like Ctrl+Shift, because Ctrl alone belongs to the shell there. Cmd+C, V, X,
/// A and Z stay what they are.
fn command_is_ctrl(events: &mut [egui::Event], in_terminal: bool) {
    for e in events {
        let egui::Event::Key { key, modifiers, .. } = e else {
            continue;
        };
        if !modifiers.command || modifiers.ctrl {
            continue;
        }
        let letter = matches!(
            key,
            Key::B | Key::D | Key::E | Key::F | Key::K | Key::L | Key::N | Key::S | Key::T | Key::W
        );
        let other = matches!(
            key,
            Key::Num0
                | Key::Num1
                | Key::Num2
                | Key::Num3
                | Key::Num4
                | Key::Num5
                | Key::Num6
                | Key::Num7
                | Key::Num8
                | Key::Num9
                | Key::Plus
                | Key::Equals
                | Key::Minus
                | Key::Period
        );
        if letter || other {
            // Closing a tab always needs Shift
            let shift = modifiers.shift || (letter && in_terminal) || *key == Key::W;
            *modifiers = Modifiers {
                ctrl: true,
                shift,
                alt: modifiers.alt,
                ..Modifiers::NONE
            };
        }
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Tile color of a host, in the color the system is known for.
fn os_color(os: OsHint) -> Color32 {
    let rgb = match os {
        OsHint::Ubuntu => 0xE95420,
        OsHint::Debian => 0xC70A4E,
        OsHint::Centos => 0x932279,
        OsHint::Redhat => 0xCC1F1F,
        OsHint::Fedora => 0x2F6EB5,
        OsHint::Arch => 0x1478B0,
        OsHint::Alpine => 0x0D597F,
        OsHint::Windows => 0x0067B8,
        OsHint::Freebsd => 0xAB2B28,
        OsHint::Macos => 0x5E5E66,
        OsHint::Linux => 0xF2B807,
        OsHint::Unknown => 0x4A3D58,
    };
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

fn os_icon(os: OsHint) -> Icon {
    match os {
        OsHint::Ubuntu => Icon::Ubuntu,
        OsHint::Debian => Icon::Debian,
        OsHint::Centos => Icon::Centos,
        OsHint::Redhat => Icon::Redhat,
        OsHint::Fedora => Icon::Fedora,
        OsHint::Arch => Icon::Arch,
        OsHint::Alpine => Icon::Alpine,
        OsHint::Windows => Icon::Windows,
        OsHint::Freebsd => Icon::Freebsd,
        OsHint::Macos => Icon::Macos,
        OsHint::Linux => Icon::Linux,
        OsHint::Unknown => Icon::Server,
    }
}

impl App {
    pub fn new(rt: tokio::runtime::Handle, store: VaultStore, kdf: KdfParams) -> Self {
        // The lock screen should already know the last choice
        anim::set_reduced(motion_marker(&store).is_some_and(|m| m.exists()));
        let design = design_file(&store).and_then(|f| std::fs::read_to_string(f).ok());
        theme::set_design(theme::design_by_name(design.unwrap_or_default().trim()));
        Self {
            rt,
            store,
            state: State::Locked(Box::new(LockScreen {
                intro: true,
                ..LockScreen::default()
            })),
            kdf,
            fitted: false,
            #[cfg(feature = "dev-tools")]
            dev: dev::Autopilot::from_env(),
        }
    }
}

impl App {
    /// Builds one frame. Separate from eframe so the UI tests can call it
    /// without a window.
    pub fn frame(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if !self.fitted {
            self.fitted = titlebar::fit_window(&ctx);
        }
        // Never carry the lock screen shake into the workspace
        ctx.set_transform_layer(
            egui::LayerId::background(),
            egui::emath::TSTransform::IDENTITY,
        );

        ui.painter().rect_filled(ui.max_rect(), 0.0, theme::bg());
        let mut next: Option<State> = None;
        match &mut self.state {
            State::Locked(lock) => {
                if let Some(ws) = lock_screen(&ctx, ui, lock, &self.store, self.kdf) {
                    next = Some(State::Unlocked(ws));
                }
            }
            State::Unlocked(ws) => {
                if ws.show(&ctx, ui, &self.rt, &self.store) {
                    let notice = ws.lock_notice();
                    ws.close_all();
                    // Drafts and what closing wrote (history, logs) go to disk first
                    if ws.reload || ws.save_if_behind(&self.store) || ws.drop_unsaved {
                        next = Some(State::Locked(Box::new(LockScreen {
                            notice,
                            ..LockScreen::default()
                        })));
                    } else {
                        ws.confirm_quit = Some(dialogs::QuitKind::Lock);
                    }
                }
            }
        }
        if let Some(s) = next {
            self.state = s;
        }

        #[cfg(feature = "dev-tools")]
        dev::step(self, &ctx);
        titlebar::resize_edges(&ctx);
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, input: &mut egui::RawInput) {
        if cfg!(target_os = "macos") {
            let in_terminal =
                matches!(&self.state, State::Unlocked(ws) if matches!(ws.active, Active::Tab(_)));
            command_is_ctrl(&mut input.events, in_terminal);
        }
        #[cfg(feature = "dev-tools")]
        if let Some(ap) = self.dev.as_mut() {
            let fixed = dev::recording(ap);
            ap.clock.apply(input, fixed);
            input.events.append(&mut ap.typing);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.frame(ui);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let State::Unlocked(ws) = &mut self.state {
            ws.close_all();
            ws.save_if_behind(&self.store);
            ws.install_on_exit();
        }
    }
}

const LOCK_CARD_W: f32 = 400.0;

fn lock_screen(
    ctx: &egui::Context,
    ui: &mut egui::Ui,
    lock: &mut LockScreen,
    store: &VaultStore,
    kdf: KdfParams,
) -> Option<Box<Workspace>> {
    let now = ctx.input(|i| i.time);
    let first_frame = lock.shown_at.is_none();
    let shown = *lock.shown_at.get_or_insert(now);
    if first_frame && store.exists() && keyfile::path(store).exists() {
        match keyfile::read(store) {
            Some(secret) => {
                lock.auto = true;
                start_unlock(ctx, lock, store, kdf, Opening::Unlock, secret, true);
            }
            None => {
                lock.error = Some(platform::no_password::UNREADABLE.into());
                lock.start_over = Some(false);
            }
        }
    }
    // Opening by itself waits for the intro animation
    let hold = lock.auto
        && lock.intro
        && !lock.skipped
        && !anim::reduced()
        && now - shown < intro::NAME_OUT_AT + anim::dur::OUT3;
    if let Some(rx) = lock.busy.as_ref().filter(|_| !hold) {
        match rx.try_recv() {
            Ok(Ok((key, data))) => {
                lock.busy = None;
                let mut ws = Box::new(Workspace::new(key, data));
                ws.no_password = lock.with_key;
                if !lock.with_key {
                    // The password opened it, so the key file is not for this vault
                    if lock.creating {
                        let _ = keyfile::retire(store);
                    } else {
                        keyfile::remove(store);
                    }
                }
                if lock.opening_backup {
                    // Writes the backup back as the vault
                    ws.needs_save = true;
                    ws.toast(ctx, "Opened the backup copy.", true);
                }
                if let Some(n) = lock.notice.take() {
                    ws.notice(ctx, n);
                }
                return Some(ws);
            }
            Ok(Err(e)) => {
                lock.busy = None;
                lock.offer_backup = e.may_be_damaged() && store.backup_exists();
                lock.error = Some(unlock_error(&e, lock.offer_backup));
                if lock.with_key && lock.creating {
                    keyfile::remove(store);
                } else if lock.with_key && e.may_be_damaged() {
                    lock.error = Some(NOT_BY_ITSELF.into());
                    lock.start_over = Some(false);
                }
                lock.auto = false;
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                lock.busy = None;
                lock.auto = false;
            }
        }
    }

    let creating = !store.exists();
    if creating && store.only_backup_exists() {
        lock.offer_backup = true;
    }
    let busy = lock.busy.is_some();
    // Intro animation: any key or click jumps to the end
    if lock.intro
        && ctx.input(|i| {
            i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::Key { pressed: true, .. }
                        | egui::Event::PointerButton { pressed: true, .. }
                )
            })
        })
    {
        lock.skipped = true;
    }
    let playing = lock.intro && !lock.skipped && !anim::reduced();
    // Without the intro the card is already past the handoff point
    let e = if playing {
        now - shown
    } else {
        now - shown + intro::end()
    };
    if playing && e < intro::end() {
        ctx.request_repaint();
    }
    let at = |start: f64, dur: f64| anim::progress(0.0, e - start, dur);
    let logo_p = crate::logo::Progress {
        tile: anim::ease_out(at(0.0, anim::dur::D1)),
        chevron: anim::ease_out(at(intro::CHEVRON_AT, anim::dur::INTRO_CHEVRON)),
        cursor: anim::ease_out(at(intro::CURSOR_AT, anim::dur::INTRO_CURSOR)),
    };
    // Handoff: the logo glides into the card, the card parts follow staggered
    let handoff = if lock.auto {
        0.0
    } else {
        anim::spring(at(anim::dur::INTRO_HANDOFF, anim::dur::D3))
    };
    let part = |i: usize| {
        anim::spring(at(
            intro::CARD_AT + i as f64 * anim::stagger::PART,
            anim::dur::D3,
        ))
    };
    let appear = part(0);

    // On a new error the card shakes briefly
    let mut new_error = false;
    match (&lock.error, &lock.shake) {
        (Some(e), Some((seen, _))) if e == seen => {}
        (Some(e), _) => {
            lock.shake = Some((e.clone(), now));
            new_error = true;
        }
        (None, _) => lock.shake = None,
    }
    // Focus the password field only on open and after an error
    let focus_password = first_frame || new_error;
    let shake_x = match &lock.shake {
        Some((_, started)) => {
            let t = anim::progress(*started, now, anim::dur::D2);
            anim::keep_running(ctx, t);
            (t * std::f32::consts::PI * 6.0).sin() * 10.0 * (1.0 - t)
        }
        None => 0.0,
    };

    egui::Panel::top("lock-titlebar")
        .exact_size(LOCK_BAR_H)
        .show_separator_line(false)
        .frame(egui::Frame::new().fill(theme::bg()))
        .show(ui, |ui| titlebar::simple_bar(ui, LOCK_BAR_H));

    let mut clicked = LockClicks::default();
    egui::CentralPanel::default()
        .frame(egui::Frame::new().fill(theme::bg()))
        .show(ui, |ui| {
            if shake_x != 0.0 {
                let shift = egui::emath::TSTransform::from_translation(vec2(shake_x, 0.0));
                ctx.set_transform_layer(ui.layer_id(), shift);
            }
            let screen = ui.max_rect();
            let card_h = match (creating, lock.no_password) {
                (true, false) => 530.0,
                (true, true) => 430.0,
                _ => 330.0,
            };
            let top = ((ui.available_height() - card_h) / 2.0).max(16.0);
            ui.add_space(top + (1.0 - appear) * anim::rise::SMALL);
            let parts = [part(0), part(1), part(2), part(3)];
            let painter = ui.painter().clone();

            let auto = lock.auto;
            let card = |ui: &mut egui::Ui| {
                ui.set_max_width(LOCK_CARD_W);
                egui::Frame::new()
                    .fill(theme::panel())
                    .stroke(egui::Stroke::new(1.0, theme::border()))
                    .corner_radius(16)
                    .inner_margin(32)
                    .shadow(egui::epaint::Shadow {
                        offset: [0, 18],
                        blur: 48,
                        spread: 0,
                        color: theme::shadow(110),
                    })
                    .multiply_with_opacity(appear)
                    .show(ui, |ui| {
                        ui.set_width(LOCK_CARD_W - 64.0);
                        // Labels and fields left aligned, only the header is centered
                        let form = ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                            lock_form(ui, lock, creating, busy, focus_password, parts)
                        });
                        clicked = form.inner;
                    });
                if creating {
                    ui.add_space(16.0);
                    let note = if lock.no_password {
                        platform::no_password::NOTE
                    } else {
                        "The password is not stored anywhere. \
                         If you forget it, the vault can no longer be opened."
                    };
                    ui.scope(|ui| {
                        ui.multiply_opacity(parts[3]);
                        ui.label(RichText::new(note).size(12.5).color(theme::muted()));
                    });
                }
                ui.add_space(8.0);
            };
            if !auto {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| ui.vertical_centered(card));
            }

            // Logo: large in the middle, then it glides to its place in the card
            let big = 104.0;
            let center = egui::Rect::from_center_size(
                pos2(screen.center().x, screen.center().y - 40.0),
                vec2(big, big),
            );
            let target = lock.tile_rect.unwrap_or(center);
            let r = egui::Rect::from_min_max(
                center.min + (target.min - center.min) * handoff,
                center.max + (target.max - center.max) * handoff,
            );
            paint_logo(ctx, &painter, lock, r, logo_p);

            // Name, letter by letter, leaves again at the handoff
            let fade = anim::leave(ctx, now - e + intro::NAME_OUT_AT, anim::dur::OUT3);
            if fade > 0.0 && e < intro::end() + 1.0 {
                let font = bold_font(26.0);
                let full = painter.layout_no_wrap(intro::NAME.into(), font.clone(), theme::text());
                let mut x = screen.center().x - full.size().x / 2.0;
                let y = center.max.y + 26.0;
                for (i, ch) in intro::NAME.chars().enumerate() {
                    let t = anim::spring(at(
                        intro::NAME_AT + i as f64 * anim::stagger::LETTER,
                        anim::dur::INTRO_LETTER,
                    ));
                    let g = painter.layout_no_wrap(ch.to_string(), font.clone(), theme::text());
                    let w = g.size().x;
                    let color = theme::text().gamma_multiply(t * fade);
                    painter.text(
                        pos2(x, y + (1.0 - t) * 8.0 - (1.0 - fade) * anim::rise::SETTLE),
                        Align2::LEFT_TOP,
                        ch,
                        font.clone(),
                        color,
                    );
                    x += w;
                }
            }
        });

    if busy {
        return None;
    }
    let typed = |lock: &mut LockScreen| Secret::new(std::mem::take(&mut lock.password.0));
    if clicked.start_over {
        if lock.start_over == Some(true) {
            let moved = store.set_aside().and_then(|()| keyfile::retire(store));
            *lock = LockScreen::default();
            lock.error = moved.err().map(|e| portius_ssh::io_text(&e));
        } else {
            lock.start_over = Some(true);
        }
    } else if clicked.backup {
        // Without a typed password the key file may open it
        if lock.password.0.is_empty()
            && let Some(secret) = keyfile::read(store)
        {
            start_unlock(ctx, lock, store, kdf, Opening::Backup, secret, true);
            return None;
        }
        lock.error = check_master_password(false, &lock.password.0, "");
        if lock.error.is_none() {
            let pw = typed(lock);
            start_unlock(ctx, lock, store, kdf, Opening::Backup, pw, false);
        }
    } else if clicked.submit && creating && lock.no_password {
        match keyfile::write(store) {
            Ok(secret) => start_unlock(ctx, lock, store, kdf, Opening::Create, secret, true),
            Err(e) => {
                lock.error = Some(format!(
                    "The vault could not be created: {}",
                    portius_ssh::io_text(&e)
                ))
            }
        }
    } else if clicked.submit {
        lock.error = check_master_password(creating, &lock.password.0, &lock.confirm.0);
        if lock.error.is_none() {
            let how = if creating {
                Opening::Create
            } else {
                Opening::Unlock
            };
            let pw = typed(lock);
            start_unlock(ctx, lock, store, kdf, how, pw, false);
        }
    }
    None
}

const NOT_BY_ITSELF: &str =
    "The vault did not open by itself. If it has a master password, enter it here.";

/// What was clicked on the lock screen card.
#[derive(Default)]
struct LockClicks {
    submit: bool,
    /// Open the backup copy instead
    backup: bool,
    /// Set the vault aside and create a new one
    start_over: bool,
}

/// What the lock screen says when the vault does not open.
fn unlock_error(e: &StoreError, backup: bool) -> String {
    match e {
        StoreError::NewerVersion(v) => format!(
            "A newer version of Portius saved this vault (data version {v}). \
             Please update Portius to open it. The file was not changed."
        ),
        _ if backup => "Wrong password, or the file is damaged.".into(),
        other => other.to_string(),
    }
}

/// Content of the lock screen card.
fn lock_form(
    ui: &mut egui::Ui,
    lock: &mut LockScreen,
    creating: bool,
    busy: bool,
    focus_password: bool,
    parts: [f32; 4],
) -> LockClicks {
    ui.vertical_centered(|ui| {
        // `lock_screen` paints the logo on top (it glides here)
        let (tile, _) = ui.allocate_exact_size(vec2(64.0, 64.0), Sense::hover());
        lock.tile_rect = Some(tile);
        ui.add_space(14.0);
        ui.multiply_opacity(parts[1]);
        let title = if creating {
            "Create vault"
        } else {
            "Unlock vault"
        };
        ui.label(RichText::new(title).font(bold_font(22.0)));
        let subtitle = if creating {
            "How should your vault open?"
        } else {
            "Enter your master password."
        };
        ui.label(RichText::new(subtitle).color(theme::muted()));
    });
    ui.add_space(22.0);

    let mut submit = false;
    ui.add_enabled_ui(!busy, |ui| {
        ui.multiply_opacity(parts[2]);
        if creating {
            widgets::segmented(
                ui,
                "vault-password",
                &mut lock.no_password,
                &[(false, "Master password"), (true, "No password")],
            );
            ui.add_space(10.0);
            if lock.no_password {
                ui.label(platform::no_password::CREATE);
                return;
            }
        }
        let pw = widgets::password_field(
            ui,
            "Master password",
            &mut lock.password.0,
            if creating {
                "at least 10 characters"
            } else {
                "Password"
            },
            &mut lock.show_password,
        );
        if focus_password {
            pw.request_focus();
        }
        submit |= pw.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));

        if creating {
            ui.add_space(6.0);
            widgets::strength_meter(ui, &lock.password.0);
            ui.add_space(6.0);
            let confirm = widgets::password_field(
                ui,
                "Repeat password",
                &mut lock.confirm.0,
                "enter it again",
                &mut lock.show_password,
            );
            submit |= confirm.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        }
    });

    if let Some(e) = &lock.error {
        ui.add_space(12.0);
        widgets::banner(ui, e, theme::danger());
    }
    if creating && lock.offer_backup {
        ui.add_space(12.0);
        widgets::banner(
            ui,
            "The vault file is missing, but its backup copy is still there. \
             Open it with its master password, or without one if it had none.",
            theme::warning(),
        );
    }
    ui.add_space(18.0);
    ui.multiply_opacity(parts[3]);

    let label = if creating { "Create vault" } else { "Unlock" };
    let mut backup = false;
    let mut start_over = false;
    if lock.offer_backup && !busy {
        backup = widgets::secondary_button(ui, "Open the backup copy").clicked();
        ui.add_space(8.0);
    }
    if let Some(sure) = lock.start_over.filter(|_| !creating && !busy) {
        let text = if sure {
            "Yes, keep the file and create a new vault"
        } else {
            "Create a new vault"
        };
        start_over = widgets::secondary_button(ui, text).clicked();
        ui.add_space(8.0);
    }
    let width = ui.available_width();
    if busy {
        // While Argon2 runs: button disabled, a spinner next to it
        let resp = widgets::button(ui, Kind::Primary, "Please wait", Some(width), false);
        let spinner = egui::Rect::from_center_size(
            pos2(resp.rect.min.x + 24.0, resp.rect.center().y),
            vec2(16.0, 16.0),
        );
        ui.put(
            spinner,
            egui::Spinner::new().size(16.0).color(theme::on_accent()),
        );
    } else {
        submit |= widgets::button(ui, Kind::Primary, label, Some(width), true).clicked();
    }
    LockClicks {
        submit,
        backup,
        start_over,
    }
}

/// Paints the logo into `r`. Only re-rasterizes when progress or size
/// change (every frame during the intro, never after).
fn paint_logo(
    ctx: &egui::Context,
    painter: &egui::Painter,
    lock: &mut LockScreen,
    r: egui::Rect,
    p: crate::logo::Progress,
) {
    let px = ((r.width() * ctx.pixels_per_point()).round() as usize).clamp(16, 512);
    let stale = lock
        .logo
        .as_ref()
        .is_none_or(|(_, lp, lsize)| *lp != p || *lsize != px);
    if stale {
        let img = crate::logo::image(px, p);
        match &mut lock.logo {
            Some((tex, lp, lsize)) => {
                tex.set(img, egui::TextureOptions::LINEAR);
                *lp = p;
                *lsize = px;
            }
            None => {
                let tex = ctx.load_texture("logo", img, egui::TextureOptions::LINEAR);
                lock.logo = Some((tex, p, px));
            }
        }
    }
    if let Some((tex, ..)) = &lock.logo {
        painter.image(
            tex.id(),
            r,
            egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    }
}

/// Checks the lock screen inputs. `None` means everything is fine.
fn check_master_password(creating: bool, password: &str, confirm: &str) -> Option<String> {
    if password.is_empty() {
        return Some("Please enter the password.".into());
    }
    if creating && password.chars().count() < MIN_PASSWORD_LEN {
        return Some(format!(
            "The password needs at least {MIN_PASSWORD_LEN} characters."
        ));
    }
    if creating && password != confirm {
        return Some("The passwords do not match.".into());
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Opening {
    Create,
    Unlock,
    /// The backup copy instead of the (missing or damaged) vault
    Backup,
}

/// Starts creating or unlocking on its own thread, because Argon2 is slow
/// on purpose and the UI should not freeze.
fn start_unlock(
    ctx: &egui::Context,
    lock: &mut LockScreen,
    store: &VaultStore,
    kdf: KdfParams,
    how: Opening,
    pw: Secret,
    with_key: bool,
) {
    lock.password.0.zeroize();
    lock.confirm.0.zeroize();
    lock.with_key = with_key;
    lock.creating = how == Opening::Create;
    lock.opening_backup = how == Opening::Backup;
    let (tx, rx) = mpsc::channel();
    lock.busy = Some(rx);
    // A clone shares what it learns about the file with the one that saves
    let store = store.clone();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let pw = pw.expose().as_bytes();
        let result = match how {
            Opening::Create => store.create(pw, kdf),
            Opening::Unlock => store.unlock(pw),
            Opening::Backup => store.open_backup(pw),
        };
        let _ = tx.send(result);
        ctx.request_repaint();
    });
}

fn bold_font(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Name(theme::BOLD.into()))
}

impl Workspace {
    fn new(key: VaultKey, data: VaultData) -> Self {
        let mut ws = Self {
            key,
            no_password: false,
            data,
            tabs: Vec::new(),
            next_tab: 1,
            active: Active::Vault,
            section: Section::Hosts,
            search: String::new(),
            search_open: false,
            list_view: false,
            current_group: None,
            selected: None,
            editor: None,
            panel: None,
            group_editor: None,
            prompt: None,
            prompt_queue: Vec::new(),
            needs_save: false,
            forwards: HashMap::new(),
            sftp: sftp::SftpState::default(),
            import: None,
            last_input: 0.0,
            pending: Vec::new(),
            settings_ui: settings::SettingsUi::default(),
            palette: None,
            palette_index: 0,
            toasts: toasts::Toasts::default(),
            rename_tab: None,
            save_workspace: None,
            rename_workspace: None,
            tag_filters: Vec::new(),
            tags_expanded: false,
            fingerprints: Default::default(),
            multi: Vec::new(),
            rename_tag: None,
            serial_ports: Vec::new(),
            log_dir: None,
            updates: updates::Updates::new(),
            log_viewer: None,
            snippet_fill: None,
            backup: None,
            export: None,
            confirm_quit: None,
            quit_ok: false,
            undo: None,
            confirm_delete: None,
            lock_requested: false,
            nav_anim: anim::Glide::default(),
            view_dir: 1.0,
            view_switch: false,
            side_closing: None,
            clock: anim::Clock::default(),
            view_key: None,
            view_since: 0.0,
            editor_since: None,
            palette_since: None,
            now: 0.0,
            saving: saving::SaveState::default(),
            leave: None,
            dropped_dialog: None,
            side_origin: None,
            restored: false,
            restored_dialogs: Vec::new(),
            drop_unsaved: false,
            reload: false,
            auto_locked: false,
        };
        ws.restore_drafts();
        ws
    }

    /// Dialog entrance: 0..1 on the spring, since it became visible.
    fn dialog_t(&mut self, ctx: &egui::Context, key: &'static str) -> f32 {
        let now = ctx.input(|i| i.time);
        let since = self.clock.since(key, now);
        anim::enter(ctx, since, anim::dur::D3)
    }

    /// Running SFTP transfers.
    fn running_transfers(&self) -> usize {
        self.sftp
            .transfers
            .iter()
            .filter(|t| t.state == sftp::TransferState::Running)
            .count()
    }

    /// Forwards that are starting or listening.
    fn active_forwards(&self) -> usize {
        self.forwards.values().filter(|f| f.is_on()).count()
    }

    /// Sessions, transfers and forwards that quitting or locking would close.
    fn open_things(&self) -> Option<String> {
        saving::open_things(
            self.open_connections(),
            self.running_transfers(),
            self.active_forwards(),
        )
    }

    /// Quitting or locking asks first: something is open, typed or not on disk.
    fn quit_needs_asking(&self) -> bool {
        self.open_things().is_some()
            || self.side_changed()
            || self.unsaved()
            || self.unsent_edits() > 0
    }

    /// Shown after unlocking when the auto lock closed something.
    fn lock_notice(&self) -> Option<String> {
        if !self.auto_locked {
            return None;
        }
        let mins = self.data.settings.auto_lock_minutes;
        let mut text = format!("Locked after {mins} min idle.");
        if let Some(things) = self.open_things() {
            let one = things.starts_with("1 ") && !things.contains(" and ");
            let verb = if one { "was" } else { "were" };
            text.push_str(&format!(" {things} {verb} closed."));
        }
        Some(text)
    }

    /// One frame. Returns `true` when the vault should be locked.
    fn show(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        rt: &tokio::runtime::Handle,
        store: &VaultStore,
    ) -> bool {
        let now = ctx.input(|i| i.time);
        if self.now > 0.0 && now - self.now > sessions::RESUME_GAP {
            self.retry_now(now);
        }
        self.now = now;
        anim::set_reduced(self.data.settings.reduce_motion);
        // Also after undo, reset or restoring a backup
        let design = theme::design_by_name(&self.data.settings.design);
        if design.name != theme::design().name {
            theme::set_design(design);
            theme::apply(ctx);
            // Without the file only the next lock screen has the old look
            if let Some(f) = design_file(store) {
                let _ = std::fs::write(f, design.name);
            }
        }
        self.pump_updates(ctx);
        if self.log_dir.is_none() {
            self.log_dir = store.path().parent().map(std::path::Path::to_path_buf);
            self.recover_logs();
        }
        self.pump_sessions(ctx, rt);
        // Closing with open connections, typed input or unsaved changes only
        // after confirmation (the rest is saved in `on_exit`)
        if ctx.input(|i| i.viewport().close_requested()) && !self.quit_ok {
            self.save_if_behind(store);
            if self.quit_needs_asking() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.confirm_quit = Some(dialogs::QuitKind::Quit);
            }
        }
        self.pump_forwards(ctx, rt);
        // A restored SFTP dialog: connect again
        if let Some(host) = self.sftp.resume_host.take() {
            self.sftp_connect(ctx, rt, &host);
        }
        self.pump_sftp(ctx);
        let now = ctx.input(|i| i.time);
        // Auto lock after idle time (mouse or keyboard)
        let any_input = ctx.input(|i| !i.events.is_empty() || i.pointer.is_moving());
        if any_input || self.last_input == 0.0 {
            self.last_input = now;
            self.auto_locked = false;
        }
        // Without a password a lock would keep nobody out
        let lock_after = if self.no_password {
            0
        } else {
            self.data.settings.auto_lock_minutes
        };
        // Not while a transfer runs or changes are not on disk: locking would lose them
        if self.running_transfers() > 0 || self.unsaved() {
            self.last_input = now;
        }
        if lock_after > 0 && now - self.last_input > f64::from(lock_after) * 60.0 {
            self.lock_requested = true;
            self.auto_locked = true;
        } else if lock_after > 0 {
            let left = f64::from(lock_after) * 60.0 - (now - self.last_input);
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(left.max(1.0)));
        }
        let key = (self.section, self.current_group.clone(), self.active);
        if self.view_key.as_ref() != Some(&key) {
            // Direction with meaning: further down the list comes from below,
            // opening a group goes deeper (from below), going back comes from above
            self.view_switch = self.view_key.as_ref().is_some_and(|(_, _, a)| *a != key.2);
            self.view_dir = match &self.view_key {
                Some((old_s, old_g, _)) if *old_s != key.0 => {
                    if key.0.order() >= old_s.order() {
                        1.0
                    } else {
                        -1.0
                    }
                }
                Some((_, old_g, _)) if old_g.is_some() && key.1.is_none() => -1.0,
                _ => 1.0,
            };
            self.view_key = Some(key);
            self.view_since = now;
        }
        let side_open = self.editor.is_some() || self.panel.is_some();
        match (side_open, self.editor_since) {
            (true, None) => {
                self.editor_since = Some(now);
                self.side_closing = None;
            }
            (false, Some(_)) => {
                self.editor_since = None;
                self.side_closing = Some(now);
            }
            _ => {}
        }
        match (self.palette.is_some(), self.palette_since) {
            (true, None) => self.palette_since = Some(now),
            (false, Some(_)) => self.palette_since = None,
            _ => {}
        }
        let in_terminal = matches!(self.active, Active::Tab(_));

        // Keyboard shortcuts (with Shift in the terminal, so Ctrl+K/W/T belong to the shell)
        let palette_key = ui.input_mut(|i| {
            i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::K)
                || i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::T)
                || (!in_terminal
                    && (i.consume_key(Modifiers::CTRL, Key::K)
                        || i.consume_key(Modifiers::CTRL, Key::T)))
        });
        if palette_key && self.palette.is_none() {
            self.palette = Some(String::new());
            self.palette_index = 0;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::W))
            && let Active::Tab(id) = self.active
        {
            self.close_tab(id);
        }
        // Check with Shift first: Ctrl+Tab would otherwise also match Ctrl+Shift+Tab
        if ui.input_mut(|i| i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Tab)) {
            self.cycle_tab(true);
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Tab)) {
            self.cycle_tab(false);
        }
        let digits = [
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
            Key::Num7,
            Key::Num8,
            Key::Num9,
        ];
        let jump = ui.input_mut(|i| {
            digits
                .iter()
                .position(|k| i.consume_key(Modifiers::CTRL, *k))
        });
        if let Some(n) = jump {
            self.jump_to_tab(n + 1);
        }
        if ui.input_mut(|i| {
            i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::L)
                || (!in_terminal && i.consume_key(Modifiers::CTRL, Key::L))
        }) {
            self.open_local(ctx);
        }
        if in_terminal {
            self.terminal_shortcuts(ctx, ui, rt);
        }

        egui::Panel::top("tabs")
            .exact_size(TABBAR_H)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::topbar())
                    .inner_margin(egui::Margin {
                        left: 10,
                        right: 0,
                        top: 0,
                        bottom: 0,
                    }),
            )
            .show(ui, |ui| self.tab_bar(ctx, ui, rt));
        self.save_banner(ctx, ui, store);

        match self.active {
            Active::Vault => self.vault_screen(ctx, ui, rt, store),
            Active::Sftp => self.sftp_screen(ctx, ui, rt),
            Active::Tab(id) => self.terminal_screen(ctx, ui, id, rt),
        }

        for job in std::mem::take(&mut self.pending) {
            match job {
                Pending::RunOnHost { host, command } => {
                    if let Some(mut pane) = self.ssh_pane(ctx, rt, &host) {
                        pane.startup = Some(command);
                        self.push_tab(ctx, pane);
                    }
                }
                Pending::RunOnHosts { hosts, command } => {
                    let mut panes = Vec::new();
                    for h in hosts.iter().take(sessions::MAX_PANES) {
                        if let Some(mut pane) = self.ssh_pane(ctx, rt, h) {
                            pane.startup = Some(command.clone());
                            panes.push(pane);
                        }
                    }
                    if !panes.is_empty() {
                        let first = panes.remove(0);
                        self.push_tab(ctx, first);
                        if let Some(t) = self.tabs.last_mut() {
                            t.panes.extend(panes);
                        }
                    }
                }
            }
        }
        self.group_dialog(ctx, store);
        self.delete_dialog(ctx, store);
        self.rename_dialog(ctx);
        self.rename_tag_dialog(ctx);
        self.workspace_dialogs(ctx);
        self.log_viewer_dialog(ctx);
        self.snippet_fill_dialog(ctx);
        self.backup_dialog(ctx, store);
        self.export_dialog(ctx);
        self.quit_dialog(ctx, store);
        self.import_dialog(ctx, store);
        self.sftp_dialogs(ctx);
        self.host_key_dialog(ctx, store);
        self.palette_dialog(ctx, rt);
        // A "Discard" from the last frame that no dialog picked up
        self.dropped_dialog = None;
        self.leave_dialog(ctx);
        self.toast_overlay(ctx);
        self.flush_logs(false);
        self.forget_closed_dialogs();
        self.save_when_due(ctx, store);
        self.clock.end_frame();
        std::mem::take(&mut self.lock_requested)
    }

    fn tab_bar(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, rt: &tokio::runtime::Handle) {
        let mut close: Option<u64> = None;
        let mut tab_rects: Vec<(u64, egui::Rect)> = Vec::new();
        let mut dragging: Option<(u64, f32)> = None;
        let mut dropped_on_tab: Option<(u64, Vec<Id>)> = None;
        let mut menu_action: Option<(u64, TabMenu)> = None;
        // Empty space in the bar moves the window (register before the buttons)
        let bar = ui.max_rect().expand2(vec2(10.0, 0.0));
        titlebar::drag_area(ui, bar, egui::Id::unique("tabbar-drag"));
        ui.horizontal_centered(|ui| {
            ui.add_space(titlebar::LEFT_INSET);
            ui.spacing_mut().item_spacing.x = 10.0;
            let gap = ui.spacing().item_spacing.x;
            // The update chip on the right gets its room before the tabs
            let update = self
                .updates
                .found
                .as_ref()
                .map(|f| format!("Update to {}", f.version));
            let update_w = update
                .as_ref()
                .map_or(0.0, |t| widgets::chip_width(ui, t).min(UPDATE_CHIP_W) + 8.0);
            let reserved = titlebar::CONTROLS_W + 56.0 + update_w;
            // Without room for a tab and "+N", the pills show only their icons
            let pills =
                pill_width(ui, "Vaults", true, false) + pill_width(ui, "SFTP", false, false);
            let one_tab = TAB_MIN_W + OVERFLOW_W + gap;
            let compact = !self.tabs.is_empty()
                && ui.available_width() - pills - 3.0 * gap - 1.0 - reserved < one_tab;
            // "Vaults" with a menu arrow, like Termius
            let (vault, menu) = pill(
                ui,
                Icon::Vault,
                "Vaults",
                self.active == Active::Vault,
                true,
                compact,
            );
            if vault.clicked() {
                self.active = Active::Vault;
            }
            if let Some(menu) = menu {
                egui::Popup::menu(&menu).show(|ui| {
                    if !self.no_password
                        && widgets::menu_item(ui, Some(Icon::Lock), "Lock vault", false).clicked()
                    {
                        self.request_lock();
                    }
                    if widgets::menu_item(ui, Some(Icon::Import), "Import", false).clicked() {
                        self.import = Some(import_ui::ImportDialog::default());
                    }
                    if widgets::menu_item(ui, Some(Icon::Upload), "Export hosts", false).clicked() {
                        self.export = Some(dialogs::ExportDialog::new());
                    }
                    if widgets::menu_item(ui, Some(Icon::Settings), "Settings", false).clicked() {
                        self.active = Active::Vault;
                        self.section = Section::Settings;
                    }
                });
            }
            if pill(
                ui,
                Icon::Folder,
                "SFTP",
                self.active == Active::Sftp,
                false,
                compact,
            )
            .0
            .clicked()
            {
                self.active = Active::Sftp;
            }
            // Divider between fixed tabs and connections
            let (sep, _) = ui.allocate_exact_size(vec2(1.0, 26.0), Sense::hover());
            ui.painter().rect_filled(sep, 0.0, theme::border());

            let free = (ui.available_width() - reserved).max(0.0);
            // Tabs that do not fit go into a "+N" menu; the active one is always shown
            let mut fit = tabs_that_fit(free, gap);
            if self.tabs.len() > fit {
                fit = tabs_that_fit(free - OVERFLOW_W - gap, gap);
            }
            let active = self
                .tabs
                .iter()
                .position(|t| self.active == Active::Tab(t.id));
            let (shown, hidden) = tab_split(self.tabs.len(), active, fit);
            let room = if hidden.is_empty() {
                free
            } else {
                free - OVERFLOW_W - gap
            };
            let w = session_tab_width(room, shown.len(), gap);
            for t in shown.iter().map(|&i| &self.tabs[i]) {
                let sel = self.active == Active::Tab(t.id);
                let title = t.title();
                let grow = anim::enter(ui.ctx(), t.opened_at, anim::dur::D2);
                let (resp, closed) = session_tab(ui, t, &title, sel, w, grow);
                tab_rects.push((t.id, resp.rect));
                if let Some(h) = resp.dnd_release_payload::<widgets::DragHost>() {
                    dropped_on_tab = Some((t.id, h.0.clone()));
                }
                if resp.clicked() || resp.drag_started() {
                    self.active = Active::Tab(t.id);
                }
                if resp.dragged()
                    && let Some(p) = resp.interact_pointer_pos()
                {
                    dragging = Some((t.id, p.x));
                }
                if resp.double_clicked() {
                    self.rename_tab = Some((t.id, title.clone()));
                }
                if resp.middle_clicked() || closed {
                    close = Some(t.id);
                }
                let multi = t.panes.len() > 1;
                let broadcast = t.broadcast;
                resp.context_menu(|ui| {
                    let mut pick = |ui: &mut egui::Ui, icon, text: &str, what: TabMenu| {
                        if widgets::menu_item(ui, Some(icon), text, matches!(what, TabMenu::Close))
                            .clicked()
                        {
                            menu_action = Some((t.id, what));
                            ui.close();
                        }
                    };
                    pick(ui, Icon::Edit, "Rename", TabMenu::Rename);
                    pick(ui, Icon::Group, "Save as workspace", TabMenu::SaveWorkspace);
                    if multi {
                        let text = if t.focus_mode {
                            "Show all panes"
                        } else {
                            "Focus mode (Ctrl+Alt+M)"
                        };
                        pick(ui, Icon::Eye, text, TabMenu::FocusMode);
                    }
                    let mut theme_choice: Option<Option<String>> = None;
                    ui.menu_button("Theme for this tab", |ui| {
                        if widgets::menu_item(
                            ui,
                            t.theme.is_none().then_some(Icon::Check),
                            "Same as host",
                            false,
                        )
                        .clicked()
                        {
                            theme_choice = Some(None);
                            ui.close();
                        }
                        for (name, _) in crate::themes::THEMES.iter() {
                            let on = t.theme.as_deref() == Some(*name);
                            if widgets::menu_item(ui, on.then_some(Icon::Check), name, false)
                                .clicked()
                            {
                                theme_choice = Some(Some(name.to_string()));
                                ui.close();
                            }
                        }
                    });
                    pick(ui, Icon::Copy, "Duplicate", TabMenu::Duplicate);
                    pick(
                        ui,
                        Icon::SplitH,
                        "Split side by side",
                        TabMenu::Split(false),
                    );
                    pick(
                        ui,
                        Icon::SplitV,
                        "Split top and bottom",
                        TabMenu::Split(true),
                    );
                    if multi {
                        let text = if broadcast {
                            "Broadcast off"
                        } else {
                            "Broadcast on"
                        };
                        pick(ui, Icon::Broadcast, text, TabMenu::Broadcast);
                    }
                    ui.separator();
                    pick(ui, Icon::Close, "Close tab", TabMenu::Close);
                    if let Some(c) = theme_choice {
                        menu_action = Some((t.id, TabMenu::Theme(c)));
                    }
                });
            }
            if !hidden.is_empty()
                && let Some(id) = overflow_menu(ui, &self.tabs, &hidden)
            {
                self.active = Active::Tab(id);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                titlebar::window_controls(ui, TABBAR_H);
                ui.add_space(10.0);
                if widgets::icon_button(ui, Icon::Plus, 14.0, "New connection (Ctrl+Shift+T)")
                    .clicked()
                {
                    self.palette = Some(String::new());
                    self.palette_index = 0;
                }
                if let Some(text) = &update {
                    ui.add_space(8.0);
                    if widgets::chip_at_most(ui, text, true, UPDATE_CHIP_W).clicked() {
                        self.start_update(ctx);
                    }
                }
            });
        });
        if let Some(id) = close {
            self.close_tab(id);
        }
        if let Some((tab, hosts)) = dropped_on_tab {
            self.add_hosts_to_tab(ctx, rt, tab, &hosts);
        }
        if let Some((id, x)) = dragging {
            // Live reorder: when the pointer is over another tab, they swap places
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
            let from = self.tabs.iter().position(|t| t.id == id);
            let to = tab_rects
                .iter()
                .find(|(_, r)| x >= r.min.x && x <= r.max.x)
                .and_then(|(over, _)| self.tabs.iter().position(|t| t.id == *over));
            if let (Some(from), Some(to)) = (from, to)
                && from != to
            {
                let t = self.tabs.remove(from);
                self.tabs.insert(to, t);
            }
        }
        match menu_action {
            Some((id, TabMenu::Rename)) => {
                let current = self
                    .tabs
                    .iter()
                    .find(|t| t.id == id)
                    .map(|t| {
                        t.custom_title
                            .clone()
                            .unwrap_or_else(|| t.label().to_string())
                    })
                    .unwrap_or_default();
                self.rename_tab = Some((id, current));
            }
            Some((id, TabMenu::Duplicate)) => self.duplicate_tab(ctx, rt, id),
            Some((id, TabMenu::SaveWorkspace)) => {
                let name = self
                    .tabs
                    .iter()
                    .find(|t| t.id == id)
                    .map(|t| t.title())
                    .unwrap_or_default();
                self.save_workspace = Some((id, name));
            }
            Some((id, TabMenu::FocusMode)) => {
                if let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) {
                    t.focus_mode = !t.focus_mode;
                }
            }
            Some((id, TabMenu::Theme(theme))) => {
                if let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) {
                    t.theme = theme;
                }
            }
            Some((id, TabMenu::Split(v))) => self.split_tab(ctx, rt, id, v),
            Some((id, TabMenu::Broadcast)) => {
                if let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) {
                    t.broadcast = !t.broadcast;
                }
            }
            Some((id, TabMenu::Close)) => self.close_tab(id),
            None => {}
        }
    }

    fn vault_screen(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        rt: &tokio::runtime::Handle,
        store: &VaultStore,
    ) {
        egui::Panel::left("vault-nav")
            .exact_size(SIDEBAR_W)
            .resizable(false)
            .show_separator_line(false)
            .frame(surface().outer_margin(egui::Margin {
                left: theme::GAP,
                bottom: theme::GAP,
                ..Default::default()
            }))
            .show(ui, |ui| {
                brand(ui);
                ui.add_space(10.0);
                ui.spacing_mut().item_spacing.y = 4.0;
                // Settings and Lock vault stay at the bottom; in a low window the rest scrolls
                let pinned = if self.no_password { 1.0 } else { 2.0 } * widgets::NAV_ITEM_H;
                let bottom = pinned + 19.0;
                egui::ScrollArea::vertical()
                    .id_salt("vault-nav-items")
                    .max_height((ui.available_height() - bottom).max(0.0))
                    .auto_shrink([false, true])
                    .show(ui, |ui| self.nav_items(ui));
                ui.add_space(6.0);
                let (line, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                ui.painter().rect_filled(line, 0.0, theme::border());

                // At the bottom of the sidebar: Settings and Lock vault
                let rest = ui.available_height() - pinned - 4.0;
                ui.add_space(rest.max(0.0));
                let on = self.section == Section::Settings;
                if on {
                    let r = egui::Rect::from_min_size(
                        ui.cursor().min,
                        vec2(ui.available_width(), widgets::NAV_ITEM_H),
                    );
                    ui.painter()
                        .rect_filled(r, theme::RADIUS, theme::selected());
                }
                if widgets::nav_item(ui, Icon::Settings, "Settings", on).clicked() {
                    self.switch_side(None, Some(Section::Settings));
                }
                if !self.no_password
                    && widgets::nav_item(ui, Icon::Lock, "Lock vault", false).clicked()
                {
                    self.request_lock();
                }
            });

        let side_open = self.editor.is_some() || self.panel.is_some();
        // Too narrow for the list next to the editor: the editor takes the room
        let room = ui.available_width() - 2.0 * f32::from(theme::GAP);
        let narrow = room < EDITOR_W + MIN_LIST_W;
        let editor_w = if narrow { room } else { EDITOR_W };
        // Right sidebar closing: short exit, the content is already gone
        if let Some(since) = self.side_closing.filter(|_| !side_open) {
            let t = anim::leave(ctx, since, anim::dur::OUT3);
            if t <= 0.0 {
                self.side_closing = None;
            } else {
                egui::Panel::right("host-editor")
                    .exact_size((editor_w * t).max(1.0))
                    .resizable(false)
                    .show_separator_line(false)
                    .frame(
                        surface()
                            .multiply_with_opacity(t)
                            .outer_margin(side_margin()),
                    )
                    .show(ui, |_| {});
            }
        }
        if let Some(since) = self.editor_since.filter(|_| side_open) {
            // The editor slides in from the right, the content settles after
            let t = anim::enter(ctx, since, anim::dur::D3);
            egui::Panel::right("host-editor")
                .exact_size((editor_w * t).max(41.0))
                .resizable(false)
                .show_separator_line(false)
                .frame(
                    surface()
                        .inner_margin(egui::Margin::same(20))
                        .outer_margin(side_margin()),
                )
                .show(ui, |ui| {
                    ui.multiply_opacity(t);
                    let inner = egui::Rect::from_min_size(
                        ui.max_rect().min,
                        vec2(editor_w - 40.0 - theme::GAP as f32, ui.max_rect().height()),
                    );
                    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                        if self.restored_banner(ui) {
                            self.apply_side(None, None);
                        } else if self.editor.is_some() {
                            self.editor_panel(ctx, ui, rt, store)
                        } else {
                            self.side_panel(ctx, ui, rt, store)
                        }
                    });
                });
        }

        if narrow && self.editor_since.is_some() {
            return;
        }
        egui::CentralPanel::default()
            .frame(
                surface()
                    .inner_margin(egui::Margin::ZERO)
                    .outer_margin(egui::Margin {
                        left: theme::GAP,
                        right: theme::GAP,
                        top: 0,
                        bottom: theme::GAP,
                    }),
            )
            .show(ui, |ui| {
                egui::Panel::top("vault-toolbar")
                    .exact_size(TOOLBAR_H)
                    .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(20, 0)))
                    .show(ui, |ui| self.toolbar(ctx, ui, rt));
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().inner_margin(egui::Margin {
                        left: 20,
                        right: 20,
                        top: 22,
                        bottom: 10,
                    }))
                    .show(ui, |ui| self.section_view(ctx, ui, rt, store));
            });
    }

    /// Sections of the vault in the sidebar, with the gliding highlight.
    fn nav_items(&mut self, ui: &mut egui::Ui) {
        let items = [
            (Section::Hosts, Icon::Server),
            (Section::Keychain, Icon::Key),
            (Section::PortForwarding, Icon::Forward),
            (Section::Snippets, Icon::Snippets),
            (Section::KnownHosts, Icon::Fingerprint),
            (Section::History, Icon::History),
            (Section::Logs, Icon::Log),
        ];
        // The highlight glides to the chosen entry
        // If the section is at the bottom (Settings), there is no highlight at the top
        let idx = items.iter().position(|(s, ..)| *s == self.section);
        let step = widgets::NAV_ITEM_H + ui.spacing().item_spacing.y;
        let top = ui.cursor().min.y;
        if let Some(idx) = idx {
            // Relative to the top, so scrolling does not make it glide
            let now = ui.input(|i| i.time);
            let y = top + self.nav_anim.value(idx as f32 * step, now);
            if self.nav_anim.moving(now) {
                ui.ctx().request_repaint();
            }
            ui.painter().rect_filled(
                egui::Rect::from_min_size(
                    pos2(ui.max_rect().min.x, y),
                    vec2(ui.available_width(), widgets::NAV_ITEM_H),
                ),
                theme::RADIUS,
                theme::selected(),
            );
        }
        for (s, ic) in items {
            if widgets::nav_item(ui, ic, s.title(), self.section == s).clicked() {
                self.switch_side(None, Some(s));
            }
        }
    }

    /// Toolbar above the content: actions on the left, search and view on the right.
    fn toolbar(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, rt: &tokio::runtime::Handle) {
        let hosts = self.section == Section::Hosts;
        if hosts
            && !ctx.egui_wants_keyboard_input()
            && ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::F))
        {
            self.search_open = true;
        }
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            match self.section {
                Section::Hosts => {
                    let (main, arrow) = widgets::toolbar_button(ui, Icon::Server, "New host", true);
                    if main.clicked() {
                        self.open_editor(None);
                    }
                    if let Some(arrow) = arrow {
                        egui::Popup::menu(&arrow).show(|ui| {
                            if widgets::menu_item(ui, Some(Icon::Server), "New host", false)
                                .clicked()
                            {
                                self.open_editor(None);
                            }
                            if widgets::menu_item(ui, Some(Icon::Group), "New group", false)
                                .clicked()
                            {
                                self.new_group();
                            }
                            if widgets::menu_item(ui, Some(Icon::Terminal), "Local terminal", false)
                                .clicked()
                            {
                                self.open_local(ctx);
                            }
                            if widgets::menu_item(
                                ui,
                                Some(Icon::Import),
                                "Import from ~/.ssh",
                                false,
                            )
                            .clicked()
                            {
                                self.import = Some(import_ui::ImportDialog::default());
                            }
                        });
                    }
                }
                Section::Keychain => self.keychain_toolbar(ui),
                Section::PortForwarding => {
                    if widgets::toolbar_button(ui, Icon::Forward, "New forward", false)
                        .0
                        .clicked()
                    {
                        self.open_forward_editor(None);
                    }
                }
                Section::Snippets => {
                    if widgets::toolbar_button(ui, Icon::Snippets, "New snippet", false)
                        .0
                        .clicked()
                    {
                        self.open_snippet_editor(None);
                    }
                }
                Section::KnownHosts => {
                    ui.label(RichText::new(self.section.title()).font(bold_font(16.0)));
                    let count = self.data.known_hosts.entries().len();
                    widgets::badge(ui, &count.to_string(), theme::selected(), theme::nav_text());
                    if widgets::toolbar_button(ui, Icon::Import, "Import", false)
                        .0
                        .clicked()
                    {
                        self.import = Some(import_ui::ImportDialog::known_hosts());
                    }
                }
                Section::History => {
                    ui.label(RichText::new(self.section.title()).font(bold_font(16.0)));
                    let count = self.data.history.len();
                    widgets::badge(ui, &count.to_string(), theme::selected(), theme::nav_text());
                    if count > 0
                        && widgets::toolbar_button(ui, Icon::Trash, "Clear history", false)
                            .0
                            .clicked()
                    {
                        self.confirm_delete = Some(DeleteTarget::History);
                    }
                }
                Section::Logs => {
                    ui.label(RichText::new(self.section.title()).font(bold_font(16.0)));
                    let count = self.data.logs.len();
                    widgets::badge(ui, &count.to_string(), theme::selected(), theme::nav_text());
                }
                Section::Settings => {
                    ui.label(RichText::new(self.section.title()).font(bold_font(16.0)));
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if hosts {
                    let sort = widgets::icon_button(ui, Icon::Sort, 15.0, "Sort");
                    egui::Popup::menu(&sort).show(|ui| {
                        use portius_core::model::HostSort;
                        for (how, text) in [
                            (HostSort::Name, "By name"),
                            (HostSort::Recent, "Recently connected"),
                            (HostSort::Address, "By address"),
                        ] {
                            let on = self.data.settings.host_sort == how;
                            let icon = if on { Some(Icon::Check) } else { None };
                            if widgets::menu_item(ui, icon, text, false).clicked() {
                                self.data.settings.host_sort = how;
                                self.needs_save = true;
                            }
                        }
                    });
                    ui.add_space(6.0);
                    if widgets::icon_toggle(ui, Icon::List, 15.0, "List", self.list_view).clicked()
                    {
                        self.list_view = true;
                    }
                    if widgets::icon_toggle(ui, Icon::Grid, 15.0, "Grid", !self.list_view).clicked()
                    {
                        self.list_view = false;
                    }
                    ui.add_space(6.0);
                    if self.search_open || !self.search.is_empty() {
                        let edit = egui::TextEdit::singleline(&mut self.search)
                            .hint_text("Search or user@address")
                            .desired_width(280.0)
                            .margin(vec2(32.0, 7.0));
                        let resp = ui.add(edit);
                        icons::paint(
                            ui.painter(),
                            icons::square(pos2(resp.rect.min.x + 17.0, resp.rect.center().y), 14.0),
                            Icon::Search,
                            theme::muted(),
                            theme::field(),
                        );
                        if self.search_open && self.search.is_empty() && !resp.has_focus() {
                            resp.request_focus();
                        }
                        let (enter, esc) =
                            ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
                        if resp.lost_focus() && enter {
                            self.quick_connect(ctx, rt);
                        } else if esc || (resp.lost_focus() && self.search.is_empty()) {
                            self.search.clear();
                            self.search_open = false;
                        }
                    } else if widgets::icon_button(ui, Icon::Search, 17.0, "Search (Ctrl+F)")
                        .clicked()
                    {
                        self.search_open = true;
                    }
                }
            });
        });
    }

    fn section_view(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        rt: &tokio::runtime::Handle,
        store: &VaultStore,
    ) {
        // Whole view switched (e.g. back from the terminal): longer and farther
        let t = if self.view_switch {
            anim::enter(ctx, self.view_since, anim::dur::SWITCH_IN)
        } else {
            anim::enter(ctx, self.view_since, anim::dur::D4)
        };
        let way = if self.view_switch {
            anim::rise::VIEW
        } else {
            anim::rise::SMALL
        };
        ui.multiply_opacity(t);
        // Draw the content offset by the remaining distance, clipped at the edge
        let area = ui.max_rect();
        let dy = (1.0 - t) * way * self.view_dir;
        let mut inner =
            ui.new_child(egui::UiBuilder::new().max_rect(area.translate(vec2(0.0, dy))));
        inner.set_clip_rect(area.intersect(ui.clip_rect()));
        let ui = &mut inner;
        match self.section {
            Section::Hosts => self.hosts_view(ctx, ui, rt),
            Section::KnownHosts => self.known_hosts_view(ctx, ui, store),
            Section::Keychain => self.keychain_view(ctx, ui),
            Section::PortForwarding => self.forwarding_view(ctx, ui, rt),
            Section::Snippets => self.snippets_view(ctx, ui),
            Section::History => self.history_view(ctx, ui, rt),
            Section::Logs => self.logs_view(ctx, ui),
            Section::Settings => self.settings_view(ctx, ui, store),
        }
    }

    fn hosts_view(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, rt: &tokio::runtime::Handle) {
        if self.data.hosts.is_empty() && self.data.groups.is_empty() {
            let pick = widgets::Empty {
                ghost: Some("Portius"),
                icon: Icon::Server,
                title: "Welcome to",
                title_soft: Some("Portius"),
                text: "Your servers, keys and commands in one place, encrypted on this computer.",
                actions: &["Create first host", "Import from ~/.ssh", "Local terminal"],
            }
            .show(ui);
            match pick {
                Some(0) => self.open_editor(None),
                Some(1) => self.import = Some(import_ui::ImportDialog::default()),
                Some(2) => self.open_local(ctx),
                _ => {}
            }
            return;
        }

        if let Some(gid) = self.current_group.clone() {
            self.breadcrumb(ui, &gid);
        }

        // Tags as filters: all chosen tags must match (also in groups)
        let tags = self.data.all_tags();
        self.tag_filters.retain(|t| tags.contains(t));
        let tag_filters = self.tag_filters.clone();
        let query = self.search.trim().to_string();
        let searching = !query.is_empty() || !tag_filters.is_empty();
        let groups: Vec<Group> = if searching {
            Vec::new()
        } else {
            self.data
                .groups
                .iter()
                .filter(|g| g.parent == self.current_group)
                .cloned()
                .collect()
        };
        let at_root = !searching && self.current_group.is_none();
        let mut hosts: Vec<Host> = if searching {
            self.data
                .search_hosts(&query)
                .into_iter()
                .filter(|h| {
                    tag_filters
                        .iter()
                        .all(|t| h.tags.iter().any(|x| x.eq_ignore_ascii_case(t)))
                })
                .cloned()
                .collect()
        } else {
            self.data
                .hosts
                .iter()
                .filter(|h| h.group == self.current_group)
                // Favorites have their own section at the top, not listed twice
                .filter(|h| !(at_root && self.data.is_favorite(&h.id)))
                .cloned()
                .collect()
        };
        sort_hosts(&self.data, &mut hosts, now_unix());
        let favorites: Vec<Host> = if at_root {
            self.data
                .favorites
                .iter()
                .filter_map(|id| self.data.host(id).cloned())
                .collect()
        } else {
            Vec::new()
        };
        let last = self.data.last_connected();
        let open: std::collections::HashSet<Id> = self
            .tabs
            .iter()
            .flat_map(|t| t.panes.iter())
            .filter(|p| matches!(p.state, TabState::Connected))
            .filter_map(|p| match &p.kind {
                sessions::PaneKind::Ssh(id) => Some(id.clone()),
                sessions::PaneKind::Local(_) => None,
            })
            .collect();

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // One pixel of slack so rounding does not wrap the last card
                let avail = (ui.available_width() - 1.0).floor();
                let card_w = if self.list_view {
                    avail
                } else {
                    widgets::grid_columns(avail, widgets::CARD_MIN_W, widgets::CARD_GAP).1
                };
                let card_w = card_w.floor();

                // Cards appear one after another
                let now = ctx.input(|i| i.time);
                let since = self.view_since;
                let mut nth = 0usize;
                let mut appear = move || {
                    // Like the palette: after ten cards the rest come at once
                    let start = since + nth.min(10) as f64 * anim::stagger::ROW;
                    nth += 1;
                    let a = anim::progress(start, now, anim::dur::D3);
                    anim::keep_running(ctx, a);
                    a
                };

                if !tags.is_empty() {
                    self.tag_chips(ctx, ui, &tags);
                    ui.add_space(12.0);
                }
                if at_root && !self.data.workspaces.is_empty() {
                    let list = self.data.workspaces.clone();
                    widgets::section_title(ui, "Workspaces", Some(list.len()));
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(widgets::CARD_GAP, widgets::CARD_GAP);
                        for w in &list {
                            let sub = format!("{} panes", w.panes.len());
                            let (resp, go) = Card {
                                icon: Icon::SplitH,
                                icon_bg: theme::tab_active(),
                                title: &w.label,
                                subtitle: &sub,
                                selected: false,
                                width: card_w,
                                appear: appear(),
                                status: None,
                                action: Some("Open"),
                            }
                            .show_action(ui);
                            if resp.double_clicked() || go {
                                self.open_workspace(ctx, rt, &w.id);
                            }
                            resp.context_menu(|ui| {
                                if widgets::menu_item(ui, Some(Icon::Connect), "Open", false)
                                    .clicked()
                                {
                                    self.open_workspace(ctx, rt, &w.id);
                                    ui.close();
                                }
                                if widgets::menu_item(ui, Some(Icon::Edit), "Rename", false)
                                    .clicked()
                                {
                                    self.rename_workspace = Some((w.id.clone(), w.label.clone()));
                                    ui.close();
                                }
                                ui.separator();
                                if widgets::menu_item(
                                    ui,
                                    Some(Icon::Trash),
                                    "Delete workspace",
                                    true,
                                )
                                .clicked()
                                {
                                    let before = self.data.clone();
                                    self.data.workspaces.retain(|x| x.id != w.id);
                                    self.needs_save = true;
                                    self.toast_undo(ctx, "Workspace deleted.", before);
                                    ui.close();
                                }
                            });
                        }
                    });
                    ui.add_space(18.0);
                }
                if !favorites.is_empty() {
                    widgets::section_title(ui, "Favorites", Some(favorites.len()));
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(widgets::CARD_GAP, widgets::CARD_GAP);
                        self.host_cards(ctx, ui, rt, &favorites, card_w, &mut appear, &last, &open);
                    });
                    ui.add_space(18.0);
                }
                if !groups.is_empty() {
                    widgets::section_title(ui, "Groups", Some(groups.len()));
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(widgets::CARD_GAP, widgets::CARD_GAP);
                        for g in &groups {
                            let subtitle = hosts_count_text(self.data.hosts_in_group(&g.id));
                            let resp = Card {
                                icon: Icon::Group,
                                icon_bg: theme::icon_tile(),
                                title: &g.name,
                                subtitle: &subtitle,
                                selected: false,
                                width: card_w,
                                appear: appear(),
                                status: None,
                                action: None,
                            }
                            .show(ui);
                            if resp.clicked() {
                                self.current_group = Some(g.id.clone());
                            }
                            if let Some(h) = resp.dnd_release_payload::<widgets::DragHost>() {
                                let moved =
                                    h.0.iter()
                                        .filter(|id| self.data.move_host(id, Some(g.id.clone())))
                                        .count();
                                if moved > 0 {
                                    self.needs_save = true;
                                    self.multi.clear();
                                    let what = if moved == 1 {
                                        "Moved to".to_string()
                                    } else {
                                        format!("Moved {moved} hosts to")
                                    };
                                    self.toast(ctx, format!("{what} \"{}\".", g.name), true);
                                }
                            }
                            resp.context_menu(|ui| {
                                if widgets::menu_item(ui, Some(Icon::Folder), "Open", false)
                                    .clicked()
                                {
                                    self.current_group = Some(g.id.clone());
                                    ui.close();
                                }
                                if widgets::menu_item(ui, Some(Icon::Connect), "Connect all", false)
                                    .clicked()
                                {
                                    self.connect_group(ctx, rt, &g.id);
                                    ui.close();
                                }
                                if widgets::menu_item(ui, Some(Icon::Edit), "Edit", false).clicked()
                                {
                                    self.open_group_panel(&g.id);
                                    ui.close();
                                }
                                ui.separator();
                                if widgets::menu_item(ui, Some(Icon::Trash), "Delete group", true)
                                    .clicked()
                                {
                                    self.confirm_delete = Some(DeleteTarget::Group(g.id.clone()));
                                    ui.close();
                                }
                            });
                        }
                    });
                    ui.add_space(18.0);
                }

                let title = if searching { "Results" } else { "Hosts" };
                widgets::section_title(ui, title, Some(hosts.len()));
                if hosts.is_empty() {
                    let hint = if searching {
                        format!("No host matches \"{query}\".")
                    } else {
                        "There are no hosts in this group yet.".to_string()
                    };
                    ui.label(RichText::new(hint).color(theme::muted()));
                }
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(widgets::CARD_GAP, widgets::CARD_GAP);
                    self.host_cards(ctx, ui, rt, &hosts, card_w, &mut appear, &last, &open);
                });
            });

        // Enter connects the selected host
        let enter = ui.input(|i| i.key_pressed(Key::Enter));
        let nothing_else_open = self.editor.is_none()
            && self.panel.is_none()
            && self.import.is_none()
            && self.palette.is_none()
            && self.group_editor.is_none()
            && self.confirm_delete.is_none()
            && self.leave.is_none();
        let free = nothing_else_open && !ctx.egui_wants_keyboard_input();
        if enter
            && free
            && let Some(sel) = self.selected.clone()
        {
            self.open_session(ctx, rt, &sel);
        }
        // More keys in the overview: Ctrl+N new, F2 edit, Del delete, Ctrl+D duplicate
        if free && !self.multi.is_empty() && ui.input(|i| i.key_pressed(Key::Escape)) {
            self.multi.clear();
        }
        if free
            && self.multi.len() > 1
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Delete))
        {
            self.confirm_delete = Some(DeleteTarget::Hosts(self.multi.clone()));
        }
        if free {
            let (new, edit, del, dup) = ui.input_mut(|i| {
                (
                    i.consume_key(Modifiers::CTRL, Key::N),
                    i.consume_key(Modifiers::NONE, Key::F2),
                    i.consume_key(Modifiers::NONE, Key::Delete),
                    i.consume_key(Modifiers::CTRL, Key::D),
                )
            });
            if new {
                self.open_editor(None);
            }
            if let Some(sel) = self
                .selected
                .clone()
                .filter(|id| self.data.host(id).is_some())
            {
                if edit {
                    self.open_editor(Some(sel.clone()));
                }
                if del {
                    self.confirm_delete = Some(DeleteTarget::Host(sel.clone()));
                }
                if dup && let Some(copy) = self.data.duplicate_host(&sel) {
                    self.selected = Some(copy);
                    self.needs_save = true;
                }
            }
        }
    }

    /// Tags as filter chips, at most two rows unless "+N more" is open.
    fn tag_chips(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, tags: &[String]) {
        const GAP: f32 = 6.0;
        let more = |n: usize| format!("+{n} more");
        let shown = if self.tags_expanded {
            tags.len()
        } else {
            let widths: Vec<f32> = std::iter::once("All")
                .chain(tags.iter().map(String::as_str))
                .map(|t| widgets::chip_width(ui, t))
                .collect();
            let more_w = widgets::chip_width(ui, &more(tags.len()));
            let fit = widgets::chips_that_fit(&widths, ui.available_width(), GAP, 2, more_w);
            fit.saturating_sub(1)
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(GAP, GAP);
            if widgets::chip(ui, "All", self.tag_filters.is_empty()).clicked() {
                self.tag_filters.clear();
            }
            for t in &tags[..shown] {
                let on = self.tag_filters.contains(t);
                let chip = widgets::chip(ui, t, on);
                if chip.clicked() {
                    if on {
                        self.tag_filters.retain(|x| x != t);
                    } else {
                        self.tag_filters.push(t.clone());
                    }
                }
                chip.context_menu(|ui| {
                    if widgets::menu_item(ui, Some(Icon::Edit), "Rename tag", false).clicked() {
                        self.rename_tag = Some((t.clone(), t.clone()));
                        ui.close();
                    }
                    if widgets::menu_item(ui, Some(Icon::Trash), "Remove tag", true).clicked() {
                        let before = self.data.clone();
                        let n = self.data.remove_tag(t);
                        self.needs_save = true;
                        self.toast_undo(ctx, format!("Tag removed from {n} hosts."), before);
                        ui.close();
                    }
                });
            }
            let hidden = &tags[shown..];
            if self.tags_expanded {
                if widgets::chip(ui, "Fewer tags", false).clicked() {
                    self.tags_expanded = false;
                }
            } else if !hidden.is_empty() {
                // Lit when a chosen tag is among the hidden ones
                let on = hidden.iter().any(|t| self.tag_filters.contains(t));
                if widgets::chip(ui, &more(hidden.len()), on).clicked() {
                    self.tags_expanded = true;
                }
            }
        });
    }

    /// Host cards: subtitle with user and last connection, green dot for an
    /// open session, connect button on hover.
    #[allow(clippy::too_many_arguments)]
    fn host_cards(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        rt: &tokio::runtime::Handle,
        hosts: &[Host],
        card_w: f32,
        appear: &mut dyn FnMut() -> f32,
        last: &HashMap<Id, u64>,
        open: &std::collections::HashSet<Id>,
    ) {
        let now = now_unix();
        for h in hosts {
            let resolved = self.data.resolve(&h.id);
            let user = resolved
                .as_ref()
                .and_then(|r| r.username.clone())
                .unwrap_or_else(|| "no user".into());
            let port = resolved.as_ref().map(|r| r.port).unwrap_or(22);
            use portius_core::model::Protocol;
            let subtitle = match (h.protocol, last.get(&h.id)) {
                (Protocol::Serial, _) => match &h.serial {
                    Some(s) => format!("serial, {} at {} baud", s.port, s.baud),
                    None => "serial".to_string(),
                },
                (Protocol::Telnet, Some(t)) => format!("telnet, {}", history::when(*t, now)),
                (Protocol::Telnet, None) => "telnet".to_string(),
                (Protocol::Ssh, Some(t)) => format!("{user}, {}", history::when(*t, now)),
                (Protocol::Ssh, None) => format!("ssh, {user}"),
            };
            let marked = self.multi.contains(&h.id);
            let fav = self.data.is_favorite(&h.id);
            let (resp, connect) = Card {
                icon: os_icon(h.os),
                icon_bg: os_color(h.os),
                title: &h.label,
                subtitle: &subtitle,
                selected: self.selected.as_ref() == Some(&h.id) || marked,
                width: card_w,
                appear: appear(),
                status: open.contains(&h.id).then_some(theme::success()),
                action: Some("Connect"),
            }
            .show_action(ui);
            // Drag all selected hosts if this one is among them
            let dragged = if marked {
                self.multi.clone()
            } else {
                vec![h.id.clone()]
            };
            resp.dnd_set_drag_payload(widgets::DragHost(dragged));
            let tip = if h.notes.trim().is_empty() {
                format!("{}:{port}", h.address)
            } else {
                format!("{}:{port}\n\n{}", h.address, h.notes.trim())
            };
            let resp = if resp.dragged() {
                resp
            } else {
                resp.on_hover_text(tip)
            };
            if resp.clicked() {
                if ui.input(|i| i.modifiers.command) {
                    // Ctrl+click: select or deselect
                    if marked {
                        self.multi.retain(|x| x != &h.id);
                    } else {
                        if self.multi.is_empty()
                            && let Some(sel) = self.selected.clone().filter(|s| s != &h.id)
                        {
                            self.multi.push(sel);
                        }
                        self.multi.push(h.id.clone());
                    }
                } else {
                    self.multi.clear();
                }
                self.selected = Some(h.id.clone());
            }
            if resp.double_clicked() || connect {
                self.open_session(ctx, rt, &h.id);
            }
            if marked && self.multi.len() > 1 {
                let ids = self.multi.clone();
                resp.context_menu(|ui| self.multi_menu(ctx, ui, rt, &ids));
                continue;
            }
            resp.context_menu(|ui| {
                if widgets::menu_item(ui, Some(Icon::Connect), "Connect", false).clicked() {
                    self.open_session(ctx, rt, &h.id);
                    ui.close();
                }
                if widgets::menu_item(ui, Some(Icon::Folder), "Open SFTP", false).clicked() {
                    self.request_sftp(ctx, rt, &h.id);
                    ui.close();
                }
                let fav_text = if fav {
                    "Remove from favorites"
                } else {
                    "Add to favorites"
                };
                if widgets::menu_item(ui, Some(Icon::Star), fav_text, false).clicked() {
                    self.data.toggle_favorite(&h.id);
                    self.needs_save = true;
                    ui.close();
                }
                if widgets::menu_item(ui, Some(Icon::Edit), "Edit", false).clicked() {
                    self.open_editor(Some(h.id.clone()));
                    ui.close();
                }
                ui.separator();
                if widgets::menu_item(ui, Some(Icon::Terminal), "Copy SSH command", false).clicked()
                {
                    if let Some(cmd) = self.data.ssh_command(&h.id) {
                        ctx.copy_text(cmd);
                        self.toast(ctx, "SSH command copied.", true);
                    }
                    ui.close();
                }
                if widgets::menu_item(ui, Some(Icon::Copy), "Copy address", false).clicked() {
                    ctx.copy_text(h.address.clone());
                    self.toast(ctx, "Address copied.", true);
                    ui.close();
                }
                if widgets::menu_item(ui, Some(Icon::Copy), "Duplicate", false).clicked() {
                    if let Some(copy) = self.data.duplicate_host(&h.id) {
                        self.selected = Some(copy);
                        self.needs_save = true;
                    }
                    ui.close();
                }
                ui.separator();
                if widgets::menu_item(ui, Some(Icon::Trash), "Delete", true).clicked() {
                    self.confirm_delete = Some(DeleteTarget::Host(h.id.clone()));
                    ui.close();
                }
            });
        }
    }

    fn multi_menu(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        rt: &tokio::runtime::Handle,
        ids: &[Id],
    ) {
        let n = ids.len();
        if widgets::menu_item(
            ui,
            Some(Icon::Connect),
            &format!("Connect {n} hosts"),
            false,
        )
        .clicked()
        {
            self.connect_many(ctx, rt, ids);
            ui.close();
        }
        if widgets::menu_item(ui, Some(Icon::Star), "Add to favorites", false).clicked() {
            for id in ids {
                if !self.data.is_favorite(id) {
                    self.data.toggle_favorite(id);
                }
            }
            self.needs_save = true;
            ui.close();
        }
        ui.menu_button("Move to group", |ui| {
            let mut targets: Vec<(Option<Id>, String)> = vec![(None, "Top level".into())];
            for g in &self.data.groups {
                targets.push((Some(g.id.clone()), self.data.group_path(&g.id)));
            }
            widgets::scroll_menu(ui, |ui| {
                for (gid, name) in targets {
                    if widgets::menu_item(ui, Some(Icon::Group), &name, false).clicked() {
                        for id in ids {
                            self.data.move_host(id, gid.clone());
                        }
                        self.needs_save = true;
                        self.multi.clear();
                        ui.close();
                    }
                }
            });
        });
        ui.separator();
        if widgets::menu_item(ui, Some(Icon::Trash), &format!("Delete {n} hosts"), true).clicked() {
            self.confirm_delete = Some(DeleteTarget::Hosts(ids.to_vec()));
            ui.close();
        }
    }

    /// Opens a tab for each host (at most 16 at once).
    fn connect_many(&mut self, ctx: &egui::Context, rt: &tokio::runtime::Handle, ids: &[Id]) {
        const MAX: usize = 16;
        for id in ids.iter().take(MAX) {
            self.open_session(ctx, rt, id);
        }
        if ids.len() > MAX {
            self.toast(
                ctx,
                format!("Opened the first {MAX} of {} hosts.", ids.len()),
                false,
            );
        }
    }

    /// Connect all hosts of a group and its subgroups (quick connect).
    fn connect_group(&mut self, ctx: &egui::Context, rt: &tokio::runtime::Handle, group: &Id) {
        let ids: Vec<Id> = self
            .data
            .hosts
            .iter()
            .filter(|h| {
                self.data
                    .group_chain(h.group.as_ref())
                    .iter()
                    .any(|g| &g.id == group)
            })
            .map(|h| h.id.clone())
            .collect();
        if ids.is_empty() {
            self.toast(ctx, "There are no hosts in this group.", false);
        } else {
            self.connect_many(ctx, rt, &ids);
        }
    }

    /// Path above the host view: "All hosts › Group › Subgroup". A deep
    /// path folds its middle into "…", a menu with the folded groups.
    fn breadcrumb(&mut self, ui: &mut egui::Ui, group: &Id) {
        const NAME_W: f32 = 180.0;
        let chain: Vec<(Id, String)> = self
            .data
            .group_chain(Some(group))
            .into_iter()
            .rev()
            .map(|g| (g.id.clone(), g.name.clone()))
            .collect();
        let body = egui::TextStyle::Body.resolve(ui.style());
        let gap = ui.spacing().item_spacing.x;
        let measure = |text: &str| widgets::text_width(ui, text, &body);
        let sep = measure("›") + gap;
        let part = |name: &str| sep + measure(name).min(NAME_W) + gap;
        let widths: Vec<f32> = chain.iter().map(|(_, n)| part(n)).collect();
        let fixed = measure("All hosts") + gap;
        let avail = ui.available_width();
        let total = |fold: &std::ops::Range<usize>| {
            let shown: f32 = (0..widths.len())
                .filter(|i| !fold.contains(i))
                .map(|i| widths[i])
                .sum();
            fixed + shown + if fold.is_empty() { 0.0 } else { part("…") }
        };
        // Fold from the second group on; the current one always stays
        let last = chain.len().saturating_sub(1);
        let start = usize::from(last >= 2);
        let mut fold = start..start;
        while total(&fold) > avail && fold.end < last {
            fold.end += 1;
        }
        if total(&fold) > avail {
            fold = 0..last;
        }
        ui.horizontal(|ui| {
            let all = ui.link("All hosts");
            if all.clicked() {
                self.current_group = None;
            }
            if let Some(h) = all.dnd_release_payload::<widgets::DragHost>() {
                let moved =
                    h.0.iter()
                        .filter(|id| self.data.move_host(id, None))
                        .count();
                if moved > 0 {
                    self.needs_save = true;
                    self.multi.clear();
                }
            }
            for (i, (id, name)) in chain.iter().enumerate() {
                if fold.contains(&i) {
                    if i == fold.start {
                        ui.label(RichText::new("›").color(theme::muted()));
                        let more = ui.link("…").on_hover_text("More groups");
                        egui::Popup::menu(&more).show(|ui| {
                            widgets::scroll_menu(ui, |ui| {
                                for (id, name) in &chain[fold.clone()] {
                                    if widgets::menu_item(ui, Some(Icon::Group), name, false)
                                        .clicked()
                                    {
                                        self.current_group = Some(id.clone());
                                    }
                                }
                            });
                        });
                    }
                    continue;
                }
                ui.label(RichText::new("›").color(theme::muted()));
                if i == last {
                    let font = bold_font(14.0);
                    let shown = widgets::elide(ui, name, font.clone(), ui.available_width() - 4.0);
                    ui.label(RichText::new(&shown).font(font))
                        .on_hover_text(name);
                } else {
                    let shown = widgets::elide(ui, name, body.clone(), NAME_W);
                    if ui.link(&shown).on_hover_text(name).clicked() {
                        self.current_group = Some(id.clone());
                    }
                }
            }
        });
        ui.add_space(10.0);
    }

    fn delete_dialog(&mut self, ctx: &egui::Context, store: &VaultStore) {
        let motion = if self.confirm_delete.is_some() {
            self.dialog_t(ctx, "delete-dialog")
        } else {
            1.0
        };
        let Some(target) = self.confirm_delete.clone() else {
            return;
        };
        let (title, mut text) = match &target {
            DeleteTarget::Host(id) => {
                let name = self
                    .data
                    .host(id)
                    .map(|h| h.label.clone())
                    .unwrap_or_default();
                (
                    "Delete host?",
                    format!("\"{name}\" and its forwards will be removed from the vault."),
                )
            }
            DeleteTarget::Hosts(ids) => (
                "Delete hosts?",
                format!(
                    "{} hosts and their forwards will be removed from the vault.",
                    ids.len()
                ),
            ),
            DeleteTarget::Group(id) => {
                let name = self
                    .data
                    .group(id)
                    .map(|g| g.name.clone())
                    .unwrap_or_default();
                (
                    "Delete group?",
                    format!(
                        "The group \"{name}\" will be removed. Its hosts and subgroups \
                         move up one level and keep the settings they got from it, so \
                         they connect as before."
                    ),
                )
            }
            DeleteTarget::Key(id) => {
                let name = self
                    .data
                    .key(id)
                    .map(|k| k.label.clone())
                    .unwrap_or_default();
                (
                    "Delete key?",
                    format!(
                        "\"{name}\" will be removed from the Keychain. Hosts, groups and \
                         identities that use it will lose it."
                    ),
                )
            }
            DeleteTarget::Identity(id) => {
                let name = self
                    .data
                    .identity(id)
                    .map(|i| i.label.clone())
                    .unwrap_or_default();
                (
                    "Delete identity?",
                    format!("\"{name}\" will be removed. Hosts that use it will lose it."),
                )
            }
            DeleteTarget::Snippet(id) => {
                let name = self
                    .data
                    .snippet(id)
                    .map(|s| s.label.clone())
                    .unwrap_or_default();
                ("Delete snippet?", format!("\"{name}\" will be removed."))
            }
            DeleteTarget::Forward(id) => {
                let name = self
                    .data
                    .port_forwards
                    .iter()
                    .find(|f| &f.id == id)
                    .map(|f| f.label.clone())
                    .unwrap_or_default();
                (
                    "Delete forward?",
                    format!("\"{name}\" will be stopped and removed."),
                )
            }
            DeleteTarget::History => (
                "Clear history?",
                "All entries in the connection history will be removed.".to_string(),
            ),
            DeleteTarget::Logs => (
                "Delete all logs?",
                format!(
                    "{} session logs will be removed, including pinned ones.",
                    self.data.logs.len()
                ),
            ),
        };
        let gone_hosts = match &target {
            DeleteTarget::Host(id) => std::slice::from_ref(id),
            DeleteTarget::Hosts(ids) => ids.as_slice(),
            _ => &[],
        };
        let users = jump_users(&self.data, gone_hosts);
        if !users.is_empty() {
            text.push_str(&format!(
                "\n\nThese hosts use it as a jump host and will then connect directly: {}.",
                users.join(", ")
            ));
        }
        let can_undo = target != DeleteTarget::Logs;
        let after = if can_undo {
            "You can undo this right afterwards."
        } else {
            "This cannot be undone."
        };

        let mut delete = false;
        let mut cancel = false;
        let modal = egui::Modal::new(egui::Id::unique("delete-dialog"))
            .frame(widgets::dialog_frame())
            .show(ctx, |ui| {
                ui.multiply_opacity(motion);
                widgets::dialog_body(ui, 420.0, |ui| {
                    widgets::dialog_header(ui, Icon::Trash, theme::danger_bg(), title);
                    ui.label(RichText::new(text).color(theme::text()));
                    ui.label(RichText::new(after).color(theme::muted()));
                    widgets::dialog_buttons(ui, |ui| {
                        delete = widgets::button(ui, Kind::Danger, "Delete", None, true).clicked();
                        cancel = widgets::secondary_button(ui, "Cancel").clicked();
                    });
                })
            });
        anim::move_layer(
            ctx,
            modal.response.layer_id,
            modal.response.rect.center(),
            motion,
            anim::rise::SETTLE,
            0.98,
        );
        if modal.should_close() {
            cancel = true;
        }

        if delete {
            let before = self.data.clone();
            match &target {
                DeleteTarget::Host(id) => {
                    self.data.remove_host(id);
                    if self.selected.as_ref() == Some(id) {
                        self.selected = None;
                    }
                }
                DeleteTarget::Hosts(ids) => {
                    for id in ids {
                        self.data.remove_host(id);
                    }
                    self.multi.clear();
                    self.selected = None;
                }
                DeleteTarget::Group(id) => {
                    self.data.remove_group(id);
                    if self.current_group.as_ref() == Some(id) {
                        self.current_group = None;
                    }
                }
                DeleteTarget::Key(id) => self.data.remove_key(id),
                DeleteTarget::Identity(id) => self.data.remove_identity(id),
                DeleteTarget::Snippet(id) => self.data.remove_snippet(id),
                DeleteTarget::Forward(id) => {
                    self.stop_forward(id);
                    self.data.port_forwards.retain(|f| &f.id != id);
                }
                DeleteTarget::History => self.data.history.clear(),
                DeleteTarget::Logs => self.clear_logs(),
            }
            // An open editor for a deleted item closes, any other stays
            let (kind, ids) = match &target {
                DeleteTarget::Host(id) => ("host", vec![id.clone()]),
                DeleteTarget::Hosts(ids) => ("host", ids.clone()),
                DeleteTarget::Group(id) => ("group", vec![id.clone()]),
                DeleteTarget::Key(id) => ("key", vec![id.clone()]),
                DeleteTarget::Identity(id) => ("identity", vec![id.clone()]),
                DeleteTarget::Snippet(id) => ("snippet", vec![id.clone()]),
                DeleteTarget::Forward(id) => ("forward", vec![id.clone()]),
                DeleteTarget::History | DeleteTarget::Logs => ("", Vec::new()),
            };
            if self
                .side_item()
                .is_some_and(|(k, id)| k == kind && ids.contains(&id))
            {
                self.apply_side(None, None);
            }
            let data = &self.data;
            self.forwards
                .retain(|id, _| data.port_forwards.iter().any(|f| &f.id == id));
            // A failed save stays in the banner and is tried again, undo still works
            self.save(ctx, store);
            if can_undo {
                self.toast_undo(ctx, "Deleted.", before);
            } else {
                self.toast(ctx, "Deleted.", true);
            }
        }
        if delete || cancel {
            self.confirm_delete = None;
        }
    }

    /// "New group" in the current group.
    fn new_group(&mut self) {
        if self.group_editor.is_none() {
            self.group_editor = Some(GroupEditor {
                parent: self.current_group.clone(),
                ..Default::default()
            });
        }
    }

    fn group_dialog(&mut self, ctx: &egui::Context, store: &VaultStore) {
        let motion = if self.group_editor.is_some() {
            self.dialog_t(ctx, "group-dialog")
        } else {
            1.0
        };
        // A draft may point at a group that is gone by now
        let Some(parent) = self
            .group_editor
            .as_ref()
            .map(|g| g.parent.clone().filter(|p| self.data.group(p).is_some()))
        else {
            return;
        };
        let parent_name = parent
            .as_ref()
            .and_then(|id| self.data.group(id))
            .map(|g| g.name.clone());
        let changed = self
            .group_editor
            .as_ref()
            .is_some_and(|g| !g.name.trim().is_empty());
        let restored = self.restored_dialogs.contains(&"group-dialog");
        let Some(ge) = &mut self.group_editor else {
            return;
        };

        let mut create = false;
        let mut cancel = false;
        let modal = egui::Modal::new(egui::Id::unique("group-dialog"))
            .frame(widgets::dialog_frame())
            .show(ctx, |ui| {
                ui.multiply_opacity(motion);
                widgets::dialog_body(ui, 400.0, |ui| {
                    widgets::dialog_header(ui, Icon::Group, theme::icon_tile(), "New group");
                    if restored {
                        drafts::restored_note(ui);
                    }
                    if let Some(p) = &parent_name {
                        ui.label(
                            RichText::new(format!("Will be created in \"{p}\"."))
                                .color(theme::muted()),
                        );
                        ui.add_space(6.0);
                    }
                    let name = widgets::field(ui, "Name", &mut ge.name, "e.g. Production");
                    if ge.name.is_empty() && !name.has_focus() && ge.error.is_none() {
                        name.request_focus();
                    }
                    if name.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        create = true;
                    }
                    if let Some(e) = &ge.error {
                        ui.add_space(8.0);
                        widgets::banner(ui, e, theme::danger());
                    }
                    widgets::dialog_buttons(ui, |ui| {
                        create |= widgets::primary_button(ui, "Create").clicked();
                        cancel = widgets::secondary_button(ui, "Cancel").clicked();
                    });
                })
            });
        anim::move_layer(
            ctx,
            modal.response.layer_id,
            modal.response.rect.center(),
            motion,
            anim::rise::SETTLE,
            0.98,
        );
        let requested = modal.should_close();
        if self.dialog_closes("group-dialog", requested, changed) {
            cancel = true;
        }
        let Some(ge) = &mut self.group_editor else {
            return;
        };

        if create {
            match validate::label(&ge.name) {
                Ok(name) => {
                    self.data.groups.push(Group {
                        id: Id::new(),
                        name,
                        parent,
                        settings: Default::default(),
                    });
                    self.group_editor = None;
                    if self.save(ctx, store) {
                        self.toast(ctx, "Group created.", true);
                    }
                }
                Err(e) => ge.error = Some(e.to_string()),
            }
        } else if cancel {
            self.group_editor = None;
        }
    }

    /// Connect "user@address[:port]" straight from the search bar: creates a
    /// host (like Termius) and opens the editor for the password.
    fn quick_connect(&mut self, ctx: &egui::Context, rt: &tokio::runtime::Handle) {
        let q = self.search.trim().to_string();
        let Some((user, addr, port)) = parse_quick(&q) else {
            if let Some(first) = self.data.search_hosts(&q).first().map(|h| h.id.clone()) {
                self.open_session(ctx, rt, &first);
            }
            return;
        };
        self.quick_connect_to(&user, &addr, port);
    }

    /// Prepare the editor for "user@address:port" (only the password is missing).
    fn quick_connect_to(&mut self, user: &str, addr: &str, port: u16) {
        let (addr, port) = (addr.to_string(), port.to_string());
        self.active = Active::Vault;
        let mut ed = HostEditor {
            label: addr.clone(),
            address: addr,
            conn: editor::ConnInputs {
                port,
                username: user.to_string(),
                ..Default::default()
            },
            group: self.current_group.clone(),
            ..Default::default()
        };
        ed.info = Some("Enter the password, then \"Save and connect\".".into());
        self.switch_side(Some(drafts::Side::Host(ed)), Some(Section::Hosts));
        self.search.clear();
        self.search_open = false;
    }

    fn known_hosts_view(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, store: &VaultStore) {
        let count = self.data.known_hosts.entries().len();
        ui.label(
            RichText::new(
                "Servers whose keys you have confirmed. \
                 If a key changes, Portius drops the connection.",
            )
            .color(theme::muted()),
        );
        ui.add_space(12.0);
        if count == 0 {
            let pick = widgets::Empty {
                ghost: Some("Known hosts"),
                icon: Icon::Fingerprint,
                title: "No known servers yet",
                title_soft: None,
                text: "On the first connection Portius shows the fingerprint and asks.",
                actions: &["Import from known_hosts"],
            }
            .show(ui);
            if pick == Some(0) {
                self.import = Some(import_ui::ImportDialog::known_hosts());
            }
            return;
        }
        let mut remove: Option<(String, u16)> = None;
        let fingerprints = &mut self.fingerprints;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for e in self.data.known_hosts.entries() {
                egui::Frame::new()
                    .fill(theme::card())
                    .corner_radius(theme::CARD_RADIUS)
                    .inner_margin(12)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let (ir, _) = ui.allocate_exact_size(vec2(42.0, 42.0), Sense::hover());
                            ui.painter().rect_filled(ir, 10.0, theme::icon_tile());
                            icons::paint(
                                ui.painter(),
                                icons::square(ir.center(), 24.0),
                                Icon::Fingerprint,
                                theme::text(),
                                theme::icon_tile(),
                            );
                            let text = |ui: &mut egui::Ui| {
                                widgets::line(
                                    ui,
                                    RichText::new(format!("{}:{}", e.host, e.port))
                                        .font(bold_font(14.5)),
                                );
                                let fp = fingerprints
                                    .get(&e.key_base64, || {
                                        fingerprint_of_known(&e.algorithm, &e.key_base64)
                                    })
                                    .unwrap_or_default();
                                widgets::line(
                                    ui,
                                    RichText::new(format!("{}  {}", e.algorithm, fp))
                                        .monospace()
                                        .size(12.0)
                                        .color(theme::muted()),
                                );
                            };
                            widgets::row_end(ui, text, |ui| {
                                if widgets::icon_button(ui, Icon::Trash, 15.0, "Remove entry")
                                    .clicked()
                                {
                                    remove = Some((e.host.clone(), e.port));
                                }
                            });
                        });
                    });
                ui.add_space(6.0);
            }
        });
        if let Some((h, p)) = remove {
            self.data.known_hosts.remove(&h, p);
            if self.save(ctx, store) {
                self.toast(
                    ctx,
                    format!("{h}:{p} removed. Portius will ask again on the next connection."),
                    true,
                );
            }
        }
    }

    fn palette_dialog(&mut self, ctx: &egui::Context, rt: &tokio::runtime::Handle) {
        let Some(query) = &self.palette else {
            return;
        };
        let mut items = palette_items(&self.tabs, &self.data, query);
        if self.no_password {
            items.retain(|i| *i != PaletteItem::Lock);
        }
        let n = items.len();
        let (down, up, enter, esc) = ctx.input(|i| {
            (
                i.key_pressed(Key::ArrowDown),
                i.key_pressed(Key::ArrowUp),
                i.key_pressed(Key::Enter),
                i.key_pressed(Key::Escape),
            )
        });
        if n > 0 && down {
            self.palette_index = (self.palette_index + 1) % n;
        }
        if n > 0 && up {
            self.palette_index = (self.palette_index + n - 1) % n;
        }
        self.palette_index = self.palette_index.min(n.saturating_sub(1));

        let mut choose: Option<PaletteItem> = None;
        let mut close = esc;
        // The palette drops in from the top (spring), the background dims more calmly
        let since = self.palette_since.unwrap_or(0.0);
        let t = anim::enter(ctx, since, anim::dur::D2);
        let dim_t = anim::enter(ctx, since, anim::dur::D3);

        // Dimmed background, a click outside closes
        egui::Area::new(egui::Id::unique("palette-bg"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos2(0.0, 0.0))
            .fade_in(false)
            .show(ctx, |ui| {
                let r = ctx.content_rect();
                let resp = ui.allocate_rect(r, Sense::click());
                let dim = Color32::from_black_alpha((110.0 * dim_t) as u8);
                ui.painter().rect_filled(r, 0.0, dim);
                if resp.clicked() {
                    close = true;
                }
            });

        let Some(query) = &mut self.palette else {
            return;
        };
        let palette_id = egui::Id::unique("palette");
        let top = pos2(ctx.content_rect().center().x, 72.0);
        anim::move_layer(
            ctx,
            egui::LayerId::new(egui::Order::Tooltip, palette_id),
            top,
            t,
            -anim::rise::POP,
            0.96,
        );
        egui::Area::new(palette_id)
            .order(egui::Order::Tooltip)
            .anchor(Align2::CENTER_TOP, vec2(0.0, 72.0))
            .fade_in(false)
            .show(ctx, |ui| {
                ui.multiply_opacity(t);
                widgets::dialog_frame().inner_margin(10).show(ui, |ui| {
                    ui.set_width(620.0);
                    let edit = egui::TextEdit::singleline(query)
                        .hint_text("Search hosts, tabs, snippets or actions")
                        .desired_width(f32::INFINITY)
                        .font(FontId::proportional(16.0))
                        .margin(egui::Margin {
                            left: 40,
                            right: 12,
                            top: 11,
                            bottom: 11,
                        });
                    let r = ui.add(edit);
                    icons::paint(
                        ui.painter(),
                        icons::square(pos2(r.rect.min.x + 20.0, r.rect.center().y), 16.0),
                        Icon::Search,
                        theme::muted(),
                        theme::field(),
                    );
                    r.request_focus();
                    if r.changed() {
                        self.palette_index = 0;
                    }
                    ui.add_space(6.0);

                    if items.is_empty() {
                        ui.add_space(10.0);
                        ui.vertical_centered(|ui| {
                            ui.label(RichText::new("No results").color(theme::muted()));
                        });
                        ui.add_space(10.0);
                    }
                    let since = self.palette_since.unwrap_or(0.0);
                    let max_h = (ctx.content_rect().height() - 260.0).max(200.0);
                    egui::ScrollArea::vertical()
                        .max_height(max_h)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            let mut section = "";
                            for (i, item) in items.iter().enumerate() {
                                // Sections: open tabs, hosts, snippets, actions
                                let this = item.section();
                                if this != section {
                                    section = this;
                                    ui.add_space(if i == 0 { 2.0 } else { 6.0 });
                                    ui.label(
                                        RichText::new(this)
                                            .monospace()
                                            .size(10.5)
                                            .color(theme::muted()),
                                    );
                                }
                                // The first results appear shortly one after another
                                let row_t = anim::enter(
                                    ctx,
                                    since + i.min(10) as f64 * anim::stagger::PALETTE,
                                    anim::dur::D2,
                                );
                                let highlighted = i == self.palette_index;
                                let resp = ui
                                    .scope(|ui| {
                                        ui.multiply_opacity(row_t);
                                        palette_row(ui, item, highlighted)
                                    })
                                    .inner;
                                // Arrow keys move the highlight: it stays in view
                                if highlighted && (down || up) {
                                    resp.scroll_to_me(None);
                                }
                                if resp.hovered()
                                    && ui.input(|inp| inp.pointer.delta() != vec2(0.0, 0.0))
                                {
                                    self.palette_index = i;
                                }
                                if resp.clicked() {
                                    choose = Some(item.clone());
                                }
                            }
                        });

                    // Footer with the keys
                    ui.add_space(6.0);
                    let (line, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                    ui.painter().rect_filled(line, 0.0, theme::border());
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        for (key, what) in [("↑ ↓", "select"), ("Enter", "open"), ("Esc", "close")]
                        {
                            widgets::badge(ui, key, theme::selected(), theme::text());
                            ui.label(RichText::new(what).size(12.0).color(theme::muted()));
                            ui.add_space(8.0);
                        }
                    });
                });
            });
        if enter && choose.is_none() {
            choose = items.get(self.palette_index).cloned();
        }

        if let Some(item) = choose {
            self.palette = None;
            match item {
                PaletteItem::Tab(id, _) => {
                    self.active = Active::Tab(id);
                    if let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) {
                        t.focus_pane();
                    }
                }
                PaletteItem::Snippet(sid, _) => {
                    let script = self.data.snippet(&sid).map(|s| s.script.clone());
                    let tab = match self.active {
                        Active::Tab(t) => Some(t),
                        _ => self.tabs.last().map(|t| t.id),
                    };
                    if let (Some(script), Some(tab)) = (script, tab) {
                        self.active = Active::Tab(tab);
                        self.send_snippet(tab, &script, true);
                    }
                }
                PaletteItem::Local => self.open_local(ctx),
                PaletteItem::Sftp => self.active = Active::Sftp,
                PaletteItem::Import => self.import = Some(import_ui::ImportDialog::default()),
                PaletteItem::Settings => self.switch_side(None, Some(Section::Settings)),
                PaletteItem::Host(id, _, _) | PaletteItem::Recent(id, _, _) => {
                    self.open_session(ctx, rt, &id)
                }
                PaletteItem::Quick(user, addr, port) => self.quick_connect_to(&user, &addr, port),
                PaletteItem::Workspace(id, _) => self.open_workspace(ctx, rt, &id),
                PaletteItem::NewHost => self.open_editor(None),
                PaletteItem::NewGroup => {
                    self.active = Active::Vault;
                    self.section = Section::Hosts;
                    self.new_group();
                }
                PaletteItem::Lock => self.request_lock(),
            }
        } else if close {
            self.palette = None;
            if let Active::Tab(id) = self.active
                && let Some(t) = self.tabs.iter_mut().find(|t| t.id == id)
            {
                t.focus_pane();
            }
        }
    }
}

/// Names of the hosts that reach their target through one of `gone` and
/// would connect directly once it is deleted.
fn jump_users(data: &VaultData, gone: &[Id]) -> Vec<String> {
    data.hosts
        .iter()
        .filter(|h| !gone.contains(&h.id))
        .filter(|h| {
            data.resolve(&h.id)
                .and_then(|r| r.jump_host)
                .is_some_and(|j| gone.contains(&j))
        })
        .map(|h| h.label.clone())
        .collect()
}

/// "user@address[:port]" for a direct connection. IPv6 addresses in square
/// brackets: "root@[fe80::1]:2222".
/// Hosts in the chosen order. "Recent" goes by [`history::recent_key`], so a
/// time in the future does not put a host at the top.
fn sort_hosts(data: &VaultData, hosts: &mut [Host], now: u64) {
    let how = data.settings.host_sort;
    if how != portius_core::model::HostSort::Recent {
        data.sort_hosts(hosts, how);
        return;
    }
    let last = data.last_connected();
    let key = |h: &Host| history::recent_key(last.get(&h.id).copied().unwrap_or(0), now);
    hosts.sort_by(|a, b| {
        key(b)
            .cmp(&key(a))
            .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
    });
}

fn parse_quick(q: &str) -> Option<(String, String, u16)> {
    let q = q.trim();
    let (user, rest) = q.split_once('@')?;
    if user.is_empty() || rest.is_empty() || q.contains(char::is_whitespace) {
        return None;
    }
    let (addr, port) = if let Some(inner) = rest.strip_prefix('[') {
        let (a, after) = inner.split_once(']')?;
        let port = match after.strip_prefix(':') {
            Some(p) => p.parse().ok()?,
            None if after.is_empty() => 22,
            None => return None,
        };
        (a.to_string(), port)
    } else {
        match rest.rsplit_once(':') {
            Some((a, p)) if !a.contains(':') => (a.to_string(), p.parse().ok()?),
            Some(_) => (rest.to_string(), 22),
            None => (rest.to_string(), 22),
        }
    };
    if addr.is_empty() || port == 0 {
        return None;
    }
    Some((user.to_string(), addr, port))
}

/// Most open tabs and hosts in the command palette (typing narrows them down).
const PALETTE_TABS: usize = 8;
const PALETTE_HOSTS: usize = 10;

/// Command palette entries: quick connect, open tabs, recently used hosts,
/// hosts, snippets, then actions.
fn palette_items(tabs: &[SessionTab], data: &VaultData, query: &str) -> Vec<PaletteItem> {
    let q = query.trim().to_lowercase();
    let matches = |text: &str| q.is_empty() || text.to_lowercase().contains(&q);

    let mut items = Vec::new();
    if let Some((user, addr, port)) = parse_quick(query) {
        items.push(PaletteItem::Quick(user, addr, port));
    }
    // Each section has its own limit, so many tabs never push the hosts out
    for t in tabs
        .iter()
        .filter(|t| matches(t.label()))
        .take(PALETTE_TABS)
    {
        items.push(PaletteItem::Tab(t.id, t.label().to_string()));
    }
    for w in data.workspaces.iter().filter(|w| matches(&w.label)).take(5) {
        items.push(PaletteItem::Workspace(w.id.clone(), w.label.clone()));
    }
    // Without a search: recently used hosts first
    let mut recent: Vec<Id> = Vec::new();
    if q.is_empty() {
        let last = data.last_connected();
        let mut by_time: Vec<(&Id, &u64)> = last
            .iter()
            .filter(|(id, _)| data.host(id).is_some())
            .collect();
        let now = now_unix();
        by_time.sort_by(|a, b| {
            history::recent_key(*b.1, now)
                .cmp(&history::recent_key(*a.1, now))
                .then_with(|| a.0.as_str().cmp(b.0.as_str()))
        });
        for (id, t) in by_time.into_iter().take(5) {
            if let Some(h) = data.host(id) {
                items.push(PaletteItem::Recent(h.id.clone(), h.label.clone(), *t));
                recent.push(h.id.clone());
            }
        }
    }
    let hosts = data.search_hosts(&q);
    for h in hosts
        .into_iter()
        .filter(|h| !recent.contains(&h.id))
        .take(PALETTE_HOSTS)
    {
        items.push(PaletteItem::Host(
            h.id.clone(),
            h.label.clone(),
            h.address.clone(),
        ));
    }
    // Snippets only when there is a terminal that can run them
    if !tabs.is_empty() {
        for s in data.snippets.iter().filter(|s| matches(&s.label)).take(5) {
            items.push(PaletteItem::Snippet(s.id.clone(), s.label.clone()));
        }
    }
    for action in [
        PaletteItem::NewHost,
        PaletteItem::NewGroup,
        PaletteItem::Local,
        PaletteItem::Sftp,
        PaletteItem::Import,
        PaletteItem::Settings,
        PaletteItem::Lock,
    ] {
        if matches(action.title()) {
            items.push(action);
        }
    }
    items
}

fn palette_row(ui: &mut egui::Ui, item: &PaletteItem, highlighted: bool) -> egui::Response {
    let quick_title;
    let when;
    let (icon, title, detail) = match item {
        PaletteItem::Quick(u, a, p) => {
            quick_title = if *p == 22 {
                format!("Connect to {u}@{a}")
            } else {
                format!("Connect to {u}@{a}:{p}")
            };
            (Icon::Connect, quick_title.as_str(), "Enter")
        }
        PaletteItem::Workspace(_, label) => (Icon::SplitH, label.as_str(), "Workspace"),
        PaletteItem::Recent(_, label, t) => {
            when = history::when(*t, now_unix());
            (Icon::History, label.as_str(), when.as_str())
        }
        PaletteItem::Tab(_, label) => (Icon::Terminal, label.as_str(), "Ctrl+Tab"),
        PaletteItem::Host(_, label, address) => (Icon::Server, label.as_str(), address.as_str()),
        PaletteItem::Snippet(_, label) => (Icon::Snippets, label.as_str(), "run"),
        PaletteItem::NewHost => (Icon::Plus, item.title(), ""),
        PaletteItem::NewGroup => (Icon::Group, item.title(), ""),
        PaletteItem::Local => (Icon::Terminal, item.title(), "Ctrl+Shift+L"),
        PaletteItem::Sftp => (Icon::Folder, item.title(), ""),
        PaletteItem::Import => (Icon::Import, item.title(), ""),
        PaletteItem::Settings => (Icon::Settings, item.title(), ""),
        PaletteItem::Lock => (Icon::Lock, item.title(), ""),
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 42.0), Sense::click());
    let s = anim::select(ui.ctx(), resp.id, highlighted);
    let bg = anim::lerp_color(theme::popup(), theme::selected(), s);
    let p = ui.painter();
    p.rect_filled(rect, 8.0, bg);

    let tile = icons::square(pos2(rect.min.x + 23.0, rect.center().y), 28.0);
    let tile_color = match item {
        PaletteItem::Tab(..) => theme::tab_active(),
        PaletteItem::Host(..) | PaletteItem::Recent(..) => theme::icon_tile(),
        PaletteItem::Quick(..) => theme::accent(),
        _ => theme::selected_hover(),
    };
    p.rect_filled(tile, 7.0, tile_color);
    icons::paint(
        p,
        icons::square(tile.center(), 15.0),
        icon,
        theme::ink_on(tile_color),
        tile_color,
    );
    let detail_font = FontId::proportional(12.5);
    let detail = widgets::elide(ui, detail, detail_font.clone(), rect.width() * 0.35);
    let detail_w = widgets::text_width(ui, &detail, &detail_font) + 28.0;
    let shown = widgets::elide(
        ui,
        title,
        FontId::proportional(14.5),
        rect.width() - 48.0 - detail_w,
    );
    p.text(
        pos2(rect.min.x + 48.0, rect.center().y),
        Align2::LEFT_CENTER,
        shown,
        FontId::proportional(14.5),
        theme::text(),
    );
    if detail.starts_with("Ctrl") {
        // Keyboard shortcuts as small badges on the right
        let font = FontId::proportional(11.5);
        let mut x = rect.max.x - 12.0;
        for part in detail.split('+').rev() {
            let w = p
                .layout_no_wrap(part.to_string(), font.clone(), theme::text())
                .size()
                .x
                + 12.0;
            let r = egui::Rect::from_min_size(pos2(x - w, rect.center().y - 10.0), vec2(w, 20.0));
            p.rect_filled(r, 5.0, theme::selected());
            p.text(
                r.center(),
                Align2::CENTER_CENTER,
                part,
                font.clone(),
                theme::nav_text(),
            );
            x -= w + 4.0;
        }
    } else {
        p.text(
            pos2(rect.max.x - 14.0, rect.center().y),
            Align2::RIGHT_CENTER,
            detail,
            detail_font,
            theme::muted(),
        );
    }
    widgets::describe_option(&resp, title, highlighted);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

#[derive(Clone, Debug, PartialEq)]
enum PaletteItem {
    /// Connect directly: user, address, port
    Quick(String, String, u16),
    Tab(u64, String),
    /// Recently used: host id, name, time (Unix)
    Recent(Id, String, u64),
    Workspace(Id, String),
    /// Host id, name, address
    Host(Id, String, String),
    Snippet(Id, String),
    NewHost,
    NewGroup,
    Local,
    Sftp,
    Import,
    Settings,
    Lock,
}

impl PaletteItem {
    /// Heading of the section the entry is in.
    fn section(&self) -> &'static str {
        match self {
            PaletteItem::Quick(..) => "QUICK CONNECT",
            PaletteItem::Tab(..) => "OPEN TABS",
            PaletteItem::Recent(..) => "RECENT",
            PaletteItem::Workspace(..) => "WORKSPACES",
            PaletteItem::Host(..) => "HOSTS",
            PaletteItem::Snippet(..) => "SNIPPETS",
            _ => "ACTIONS",
        }
    }

    fn title(&self) -> &str {
        match self {
            PaletteItem::Tab(_, label)
            | PaletteItem::Host(_, label, _)
            | PaletteItem::Recent(_, label, _)
            | PaletteItem::Workspace(_, label)
            | PaletteItem::Snippet(_, label) => label,
            PaletteItem::Quick(..) => "Quick connect",
            PaletteItem::NewHost => "New host",
            PaletteItem::NewGroup => "New group",
            PaletteItem::Local => "Local terminal",
            PaletteItem::Sftp => "SFTP",
            PaletteItem::Import => "Import",
            PaletteItem::Settings => "Settings",
            PaletteItem::Lock => "Lock vault",
        }
    }
}

pub const TABBAR_H: f32 = 56.0;
pub const TOOLBAR_H: f32 = 52.0;
pub const SIDEBAR_W: f32 = 232.0;
const LOCK_BAR_H: f32 = 40.0;
const EDITOR_W: f32 = 374.0;
/// Narrowest host list next to the editor; below, the editor takes the room
const MIN_LIST_W: f32 = 440.0;
const TOAST_SECS: f64 = 4.0;
/// What the auto lock closed stays a while after unlocking
const NOTICE_SECS: f64 = 12.0;
/// With "Undo" the toast stays longer
const UNDO_SECS: f64 = 6.0;
const PILL_H: f32 = 36.0;
const TAB_MAX_W: f32 = 210.0;
const UPDATE_CHIP_W: f32 = 180.0;
const TAB_MIN_W: f32 = 110.0;

/// Small heading in the editor ("GENERAL", "CONNECTION").
fn editor_heading(ui: &mut egui::Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .font(bold_font(11.5))
            .color(theme::muted()),
    );
}

/// "1 host" or "3 hosts".
fn hosts_count_text(n: usize) -> String {
    if n == 1 {
        "1 host".to_string()
    } else {
        format!("{n} hosts")
    }
}

/// Fixed pill at the top left ("Vaults", "SFTP"). With `menu` an arrow hangs on the right.
const OVERFLOW_W: f32 = 58.0;

/// "+N" button with the tabs that do not fit. Returns the tab picked from its menu.
fn overflow_menu(ui: &mut egui::Ui, tabs: &[SessionTab], hidden: &[usize]) -> Option<u64> {
    let (rect, resp) = ui.allocate_exact_size(vec2(OVERFLOW_W, PILL_H), Sense::click());
    let h = anim::hover(ui.ctx(), resp.id, resp.hovered());
    let p = ui.painter();
    let round = (PILL_H / 2.0) as u8;
    p.rect_filled(
        rect,
        round,
        anim::lerp_color(theme::pill(), theme::pill_hover(), h),
    );
    p.rect_stroke(
        rect,
        round,
        egui::Stroke::new(1.0, theme::border()),
        egui::StrokeKind::Inside,
    );
    p.text(
        rect.center(),
        Align2::CENTER_CENTER,
        format!("+{}", hidden.len()),
        bold_font(14.0),
        theme::pill_text(),
    );
    // New output in a hidden tab
    let busy = hidden
        .iter()
        .any(|&i| tabs[i].panes.iter().any(|p| p.view.activity));
    if busy {
        p.circle_filled(rect.right_top() + vec2(-8.0, 8.0), 3.5, theme::accent());
    }
    let label = format!("{} more tabs", hidden.len());
    widgets::focus_ring(ui, &resp, round);
    widgets::describe(&resp, egui::Role::Button, &label);
    let resp = resp
        .on_hover_text(&label)
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let mut picked = None;
    egui::Popup::menu(&resp).show(|ui| {
        widgets::scroll_menu(ui, |ui| {
            for &i in hidden {
                let t = &tabs[i];
                let icon = if t.is_local() {
                    Icon::Terminal
                } else {
                    os_icon(t.os())
                };
                if widgets::menu_item(ui, Some(icon), &t.title(), false).clicked() {
                    picked = Some(t.id);
                }
            }
        });
    });
    picked
}

/// Logo and name at the top of the sidebar.
fn brand(ui: &mut egui::Ui) {
    let id = egui::Id::unique("sidebar-logo");
    let tex = ui.ctx().data(|d| d.get_temp::<egui::TextureHandle>(id));
    let tex = tex.unwrap_or_else(|| {
        let img = crate::logo::image(64, crate::logo::Progress::DONE);
        let tex = ui
            .ctx()
            .load_texture("sidebar-logo", img, egui::TextureOptions::LINEAR);
        ui.ctx().data_mut(|d| d.insert_temp(id, tex.clone()));
        tex
    });
    ui.horizontal(|ui| {
        ui.add_space(6.0);
        ui.add(egui::Image::new((tex.id(), vec2(30.0, 30.0))));
        ui.label(RichText::new(portius_core::APP_NAME).font(bold_font(16.0)));
    });
}

/// Rounded surface that floats on the window ground.
pub fn surface() -> egui::Frame {
    egui::Frame::new()
        .fill(theme::panel())
        .stroke(egui::Stroke::new(1.0, theme::border()))
        .corner_radius(theme::SURFACE_RADIUS)
        .inner_margin(egui::Margin::same(12))
}

/// Outer margin of a surface on the right edge.
fn side_margin() -> egui::Margin {
    egui::Margin {
        right: theme::GAP,
        bottom: theme::GAP,
        ..Default::default()
    }
}

/// Width of a [`pill`]; `compact` shows only the icon.
fn pill_width(ui: &egui::Ui, text: &str, menu: bool, compact: bool) -> f32 {
    let main = if compact {
        52.0
    } else {
        16.0 + 20.0 + 10.0 + widgets::text_width(ui, text, &FontId::proportional(15.0)) + 18.0
    };
    main + if menu { 36.0 } else { 0.0 }
}

fn pill(
    ui: &mut egui::Ui,
    ic: Icon,
    text: &str,
    selected: bool,
    menu: bool,
    compact: bool,
) -> (egui::Response, Option<egui::Response>) {
    let font = FontId::proportional(15.0);
    let menu_w = if menu { 36.0 } else { 0.0 };
    let main_w = pill_width(ui, text, menu, compact) - menu_w;
    let (rect, _) = ui.allocate_exact_size(vec2(main_w + menu_w, PILL_H), Sense::hover());
    let main_rect = egui::Rect::from_min_size(rect.min, vec2(main_w, PILL_H));
    let main = ui.interact(main_rect, egui::Id::unique(("pill", text)), Sense::click());
    let arrow = menu.then(|| {
        let r = egui::Rect::from_min_max(pos2(main_rect.max.x, rect.min.y), rect.max);
        ui.interact(r, egui::Id::unique(("pill-menu", text)), Sense::click())
    });
    let ctx = ui.ctx().clone();
    let sel = anim::select(&ctx, main.id, selected);
    let hm = anim::hover(&ctx, main.id, main.hovered());
    let ha = arrow
        .as_ref()
        .map_or(0.0, |a| anim::hover(&ctx, a.id, a.hovered()));
    let p = ui.painter();
    let base = anim::lerp_color(theme::pill(), theme::selected(), sel);
    let round = (PILL_H / 2.0) as u8;
    let (main_round, arrow_round) = if menu {
        (
            egui::CornerRadius {
                ne: 0,
                se: 0,
                ..egui::CornerRadius::same(round)
            },
            egui::CornerRadius {
                nw: 0,
                sw: 0,
                ..egui::CornerRadius::same(round)
            },
        )
    } else {
        (egui::CornerRadius::same(round), egui::CornerRadius::ZERO)
    };
    p.rect_filled(rect, round, base);
    if hm > 0.0 {
        p.rect_filled(
            main_rect,
            main_round,
            anim::lerp_color(base, theme::pill_hover(), hm),
        );
    }
    p.rect_stroke(
        rect,
        round,
        egui::Stroke::new(1.0, theme::border()),
        egui::StrokeKind::Inside,
    );
    let fg = anim::lerp_color(theme::pill_text(), theme::text(), sel.max(hm * 0.6));
    let icon_x = if compact {
        main_rect.center().x
    } else {
        rect.min.x + 26.0
    };
    icons::paint(
        p,
        icons::square(pos2(icon_x, rect.center().y), 20.0),
        ic,
        fg,
        base,
    );
    if !compact {
        p.text(
            pos2(rect.min.x + 46.0, rect.center().y),
            Align2::LEFT_CENTER,
            text,
            font,
            fg,
        );
    }
    if let Some(a) = &arrow {
        if ha > 0.0 {
            p.rect_filled(
                a.rect,
                arrow_round,
                anim::lerp_color(base, theme::pill_hover(), ha),
            );
        }
        p.line_segment(
            [
                pos2(a.rect.min.x, rect.min.y),
                pos2(a.rect.min.x, rect.max.y),
            ],
            egui::Stroke::new(1.0, theme::border()),
        );
        icons::paint(
            p,
            icons::square(a.rect.center() + vec2(0.0, ha * 1.5), 16.0),
            Icon::ChevronDown,
            anim::lerp_color(theme::pill_text(), theme::text(), ha),
            base,
        );
    }
    widgets::focus_ring(ui, &main, round);
    widgets::describe_toggle(&main, text, selected);
    let main = if compact {
        main.on_hover_text(text)
    } else {
        main
    };
    if let Some(a) = &arrow {
        widgets::focus_ring(ui, a, round);
        widgets::describe(a, egui::Role::Button, &format!("{text}: menu"));
    }
    let main = main.on_hover_cursor(egui::CursorIcon::PointingHand);
    let arrow = arrow.map(|a| a.on_hover_cursor(egui::CursorIcon::PointingHand));
    (main, arrow)
}
