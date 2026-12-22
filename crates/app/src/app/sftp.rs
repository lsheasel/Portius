//! SFTP file manager: this computer on the left, the server on the right.
//! Transfer by button, double click, context menu or drag; transfers run in
//! the background and can be cancelled.

use super::edits::{self, EditWatch, remote_stamp};
use super::hostkeys::PromptSource;
use super::route::{self, RouteError};
use super::*;
use portius_ssh::sftp::{
    DirEntry, PART_SUFFIX, format_permissions, join_remote, parent_remote, safe_local_name,
};
use portius_ssh::sftp_session::{SftpCommand, SftpEvent, SftpHandle, SftpParams, spawn_sftp};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

const ROW_H: f32 = 30.0;
/// Maximum number of local entries shown.
const MAX_LOCAL_ENTRIES: usize = 20_000;
/// Finished transfers kept in the list (running ones always stay).
const MAX_FINISHED: usize = 50;
/// Said when a change cannot be uploaded right now.
pub(super) const KEPT_FOR_LATER: &str =
    "Not connected; the change is kept and sent after reconnecting.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ConnState {
    Idle,
    Connecting,
    Connected,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LocalEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum TransferState {
    Running,
    Done,
    Failed(String),
}

pub(super) struct Transfer {
    pub id: u64,
    pub name: String,
    pub upload: bool,
    pub done: u64,
    pub total: u64,
    pub state: TransferState,
    cancel: Arc<AtomicBool>,
}

#[cfg(test)]
impl Transfer {
    pub fn for_test(state: TransferState) -> Self {
        Self {
            id: 0,
            name: "big.iso".into(),
            upload: true,
            done: 0,
            total: 1,
            state,
            cancel: Arc::default(),
        }
    }
}

/// What an open SFTP dialog is asking for.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) enum SftpDialog {
    NewFolder {
        remote: bool,
        name: String,
    },
    Rename {
        remote: bool,
        from: String,
        to: String,
    },
    Delete {
        remote: bool,
        name: String,
        dir: bool,
    },
    Chmod {
        name: String,
        mode: String,
        /// The mode it had
        was: String,
    },
    Overwrite {
        upload: bool,
        name: String,
    },
    /// An opened file was changed locally: upload it again?
    UploadEdited {
        edit: u64,
    },
    /// The server file changed since it was opened: overwrite it?
    Conflict {
        edit: u64,
    },
    /// Changed files are not uploaded yet and would be dropped
    LeaveEdits {
        then: EditsThen,
    },
}

/// What waits for the answer about files that are not uploaded.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) enum EditsThen {
    Disconnect,
    Connect(Id),
}

/// What a browse command was sent for. The server answers them in order,
/// one event each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Browse {
    Plain,
    /// Did the server file of this edit change before uploading?
    Check(u64),
    /// The server file of this edit after uploading it
    Rebase(u64),
}

impl SftpDialog {
    /// Something was typed: kept as a draft, asked about before closing.
    pub(super) fn typed(&self) -> bool {
        match self {
            SftpDialog::NewFolder { name, .. } => !name.is_empty(),
            SftpDialog::Rename { from, to, .. } => from != to,
            SftpDialog::Chmod { mode, was, .. } => mode != was,
            _ => false,
        }
    }

    /// Works on the server (needs the connection).
    pub(super) fn remote(&self) -> bool {
        match self {
            SftpDialog::NewFolder { remote, .. }
            | SftpDialog::Rename { remote, .. }
            | SftpDialog::Delete { remote, .. } => *remote,
            SftpDialog::Chmod { .. } => true,
            _ => false,
        }
    }
}

/// Opens a file with the default program or lets the user choose one.
fn open_with_system(path: &Path, choose: bool) -> std::io::Result<()> {
    #[cfg(test)]
    {
        OPENED_FILES.with(|o| o.borrow_mut().push((path.to_path_buf(), choose)));
        Ok(())
    }
    #[cfg(not(test))]
    {
        if choose {
            crate::platform::open_with(path)
        } else {
            crate::platform::open(path.as_os_str())
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Files opened in tests (instead of a program)
    pub(super) static OPENED_FILES: std::cell::RefCell<Vec<(PathBuf, bool)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Dragged entry (dragging between the columns).
#[derive(Clone, Debug)]
struct DragItem {
    remote: bool,
    name: String,
}

pub(super) struct SftpState {
    pub host: Option<Id>,
    pub label: String,
    handle: Option<SftpHandle>,
    pub conn: ConnState,
    pub remote_path: String,
    pub remote: Vec<DirEntry>,
    pub remote_sel: Option<String>,
    pub local_path: PathBuf,
    pub local: Vec<LocalEntry>,
    /// Entries in the local folder, also those beyond the shown ones
    pub local_total: usize,
    pub local_sel: Option<String>,
    pub local_error: Option<String>,
    pub show_hidden: bool,
    pub transfers: Vec<Transfer>,
    next_id: u64,
    pub dialog: Option<SftpDialog>,
    history: Option<Id>,
    pub host_filter: String,
    /// Path in the input field (local) until Enter is pressed
    pub local_input: String,
    pub remote_input: String,
    /// Server files opened locally (edit and upload again)
    pub edits: Vec<EditWatch>,
    /// Last check of the opened files
    edits_checked: f64,
    /// Where opened files are kept
    pub edit_root: PathBuf,
    /// What earlier sessions left there was cleaned up
    swept: bool,
    /// Browse commands sent and not answered yet
    browse: VecDeque<Browse>,
    /// Dialogs that wait until the open one is closed
    queued: VecDeque<SftpDialog>,
    /// After unlocking, a restored dialog connects to this host again
    pub resume_host: Option<Id>,
    /// and opens this folder once connected
    pub resume_path: Option<String>,
}

impl Default for SftpState {
    fn default() -> Self {
        let home = super::user_home()
            .unwrap_or_else(|| PathBuf::from(if cfg!(windows) { "C:\\" } else { "/" }));
        // In a custom data folder (tests, development) "home" does not exist at first
        let _ = std::fs::create_dir_all(&home);
        Self {
            host: None,
            label: String::new(),
            handle: None,
            conn: ConnState::Idle,
            remote_path: String::new(),
            remote: Vec::new(),
            remote_sel: None,
            local_input: display_local(&home, super::user_home().as_deref()),
            local_path: home,
            local: Vec::new(),
            local_sel: None,
            local_error: None,
            local_total: 0,
            show_hidden: false,
            transfers: Vec::new(),
            next_id: 1,
            dialog: None,
            history: None,
            host_filter: String::new(),
            remote_input: String::new(),
            edits: Vec::new(),
            edits_checked: 0.0,
            edit_root: if cfg!(test) {
                // Each test its own: they run at the same time
                std::env::temp_dir()
                    .join("portius-ui-tests")
                    .join(format!("edits-{}", Id::new().as_str()))
            } else {
                std::env::temp_dir().join(edits::EDIT_DIR)
            },
            swept: false,
            browse: VecDeque::new(),
            queued: VecDeque::new(),
            resume_host: None,
            resume_path: None,
        }
    }
}

/// Reads a local folder: folders first, then by name. Returns the first
/// [`MAX_LOCAL_ENTRIES`] and how many there are in all.
pub(super) fn read_local(dir: &Path, hidden: bool) -> Result<(Vec<LocalEntry>, usize), String> {
    read_local_at_most(dir, hidden, MAX_LOCAL_ENTRIES)
}

fn read_local_at_most(
    dir: &Path,
    hidden: bool,
    limit: usize,
) -> Result<(Vec<LocalEntry>, usize), String> {
    let shown = display_local(dir, super::user_home().as_deref());
    let rd = std::fs::read_dir(dir)
        .map_err(|e| format!("Could not read {shown}: {}", portius_ssh::io_text(&e)))?;
    let mut out = Vec::new();
    for e in rd.filter_map(|e| e.ok()) {
        let Some(name) = e.file_name().to_str().map(str::to_string) else {
            continue;
        };
        // Half-written downloads keep their part name until they are complete
        if (!hidden && name.starts_with('.')) || name.ends_with(PART_SUFFIX) {
            continue;
        }
        let meta = e.metadata().ok();
        out.push(LocalEntry {
            name,
            is_dir: meta.as_ref().is_some_and(|m| m.is_dir()),
            size: meta.map(|m| m.len()).unwrap_or(0),
        });
    }
    // Sorted before the cut, so the first entries are really the first
    out.sort_by_cached_key(|e| (!e.is_dir, e.name.to_lowercase()));
    let total = out.len();
    out.truncate(limit);
    Ok((out, total))
}

/// Says that a folder shows only part of its entries.
pub(super) fn cut_note(shown: usize, total: usize) -> Option<String> {
    let n = |x: usize| super::settings::fmt_thousands(x as u32);
    (total > shown).then(|| format!("Showing the first {} of {} entries.", n(shown), n(total)))
}

/// Path for display: under the home folder as "~\\...", so the user name
/// does not show on screen.
pub(super) fn display_local(path: &Path, home: Option<&Path>) -> String {
    if let Some(h) = home
        && let Ok(rest) = path.strip_prefix(h)
    {
        let rest = rest.display().to_string();
        return if rest.is_empty() {
            "~".into()
        } else {
            format!("{}{rest}", crate::platform::TILDE)
        };
    }
    path.display().to_string()
}

/// Reads a typed path; "~" stands for the home folder.
pub(super) fn parse_local(input: &str, home: Option<&Path>) -> PathBuf {
    let t = input.trim().trim_matches('"');
    match (t.strip_prefix('~'), home) {
        (Some(rest), Some(h)) => h.join(rest.trim_start_matches(['\\', '/'])),
        _ => PathBuf::from(t),
    }
}

/// Readable size: "512 B", "1.5 KB", "12.3 MB".
pub(super) fn human_size(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    format!("{v:.1} {}", UNITS[u])
}

/// Permissions from "755" or "0644".
pub(super) fn parse_mode(s: &str) -> Option<u32> {
    let s = s.trim();
    if s.is_empty() || s.len() > 4 || !s.chars().all(|c| ('0'..='7').contains(&c)) {
        return None;
    }
    u32::from_str_radix(s, 8).ok()
}

/// New name for a folder or a rename: no path separators, not "." or "..".
pub(super) fn valid_entry_name(name: &str) -> Option<String> {
    let n = name.trim();
    if n.is_empty()
        || n == "."
        || n == ".."
        || n.contains('/')
        || n.contains('\\')
        || n.chars().any(|c| c.is_control())
    {
        return None;
    }
    Some(n.to_string())
}

/// Keeps every running transfer and the newest finished ones.
pub(super) fn trim_transfers(list: &mut Vec<Transfer>) {
    let mut finished = 0;
    list.retain(|t| {
        if t.state == TransferState::Running {
            return true;
        }
        finished += 1;
        finished <= MAX_FINISHED
    });
}

/// A transfer still waiting for a free slot (the server allows a few at once).
pub(super) fn waiting(t: &Transfer) -> bool {
    t.state == TransferState::Running && t.done == 0 && t.total == 0
}

#[cfg(test)]
pub(super) struct FakeServer {
    pub commands: tokio::sync::mpsc::UnboundedReceiver<SftpCommand>,
    pub events: std::sync::mpsc::Sender<SftpEvent>,
}

#[cfg(test)]
impl FakeServer {
    /// Commands sent so far.
    pub fn sent(&mut self) -> Vec<SftpCommand> {
        let mut out = Vec::new();
        while let Ok(c) = self.commands.try_recv() {
            out.push(c);
        }
        out
    }
}

#[cfg(test)]
impl SftpState {
    /// Connected to a server the test plays.
    pub(super) fn fake_connected(&mut self, host: Option<Id>, path: &str) -> FakeServer {
        let (cmd_tx, commands) = tokio::sync::mpsc::unbounded_channel();
        let (events, ev_rx) = std::sync::mpsc::channel();
        self.handle = Some(SftpHandle {
            commands: cmd_tx,
            events: ev_rx,
        });
        self.host = host;
        self.conn = ConnState::Connected;
        self.label = "Test server".into();
        self.remote_path = path.into();
        self.browse.clear();
        FakeServer { commands, events }
    }
}

impl Workspace {
    fn sftp_send(&mut self, cmd: SftpCommand) -> bool {
        self.sftp_send_as(cmd, Browse::Plain)
    }

    /// Never without a connection: a command that goes nowhere would leave
    /// its transfer "running" forever.
    fn sftp_send_as(&mut self, cmd: SftpCommand, purpose: Browse) -> bool {
        let Some(h) = &self.sftp.handle else {
            return false;
        };
        if !matches!(
            cmd,
            SftpCommand::Download { .. } | SftpCommand::Upload { .. } | SftpCommand::Close
        ) {
            self.sftp.browse.push_back(purpose);
        }
        h.send(cmd);
        true
    }

    fn sftp_ready(&self) -> bool {
        self.sftp.conn == ConnState::Connected && self.sftp.handle.is_some()
    }

    /// Opened files changed here and not uploaded yet.
    pub(super) fn unsent_edits(&self) -> usize {
        self.sftp.edits.iter().filter(|e| e.unsent()).count()
    }

    /// Opens SFTP to a host. Switching hosts asks first if changed files
    /// were not uploaded yet.
    pub(super) fn request_sftp(
        &mut self,
        ctx: &egui::Context,
        rt: &tokio::runtime::Handle,
        host_id: &Id,
    ) {
        let same = self.sftp.host.as_ref() == Some(host_id);
        let open = matches!(self.sftp.conn, ConnState::Connected | ConnState::Connecting);
        if same && open {
            // Already open (or opening): connecting again would cancel its transfers
            self.active = Active::Sftp;
            return;
        }
        if !same && self.unsent_edits() > 0 {
            self.sftp.dialog = Some(SftpDialog::LeaveEdits {
                then: EditsThen::Connect(host_id.clone()),
            });
            self.active = Active::Sftp;
            return;
        }
        self.sftp_connect(ctx, rt, host_id);
    }

    /// The disconnect button: asks first if changed files were not uploaded yet.
    fn request_sftp_disconnect(&mut self) {
        if self.unsent_edits() > 0 {
            self.sftp.dialog = Some(SftpDialog::LeaveEdits {
                then: EditsThen::Disconnect,
            });
        } else {
            self.sftp_disconnect();
        }
    }

    /// Connects (again). Opened files of the same host stay and are sent
    /// once connected; those of another host are dropped.
    pub(super) fn sftp_connect(
        &mut self,
        ctx: &egui::Context,
        rt: &tokio::runtime::Handle,
        host_id: &Id,
    ) {
        let Some(host) = self.data.host(host_id).cloned() else {
            return;
        };
        let (target, jumps) = match route::route(&self.data, host_id) {
            Ok(r) => r,
            Err(RouteError::Incomplete { host, message }) => {
                self.toast(ctx, message, false);
                self.open_editor(Some(host));
                return;
            }
            Err(e) => {
                self.toast(ctx, e.message().to_string(), false);
                return;
            }
        };
        if self.sftp.host.as_ref() != Some(host_id) {
            self.forget_edits(false);
        }
        self.close_sftp();
        let history = self.history_start(
            "sftp",
            Some(host_id),
            &host.label,
            &target.host,
            target.port,
            &target.username,
        );
        let ctx2 = ctx.clone();
        let handle = spawn_sftp(
            rt,
            SftpParams {
                target,
                jumps,
                options: route::options(&self.data, host_id),
            },
            Arc::new(move || ctx2.request_repaint()),
        );
        let st = &mut self.sftp;
        st.handle = Some(handle);
        st.host = Some(host_id.clone());
        st.label = host.label;
        st.conn = ConnState::Connecting;
        st.remote.clear();
        st.remote_sel = None;
        st.history = history;
        self.active = Active::Sftp;
    }

    /// Ends the connection; opened files stay.
    fn close_sftp(&mut self) {
        for t in &mut self.sftp.transfers {
            t.cancel.store(true, Ordering::Relaxed);
            if t.state == TransferState::Running {
                t.state = TransferState::Failed("Canceled".into());
            }
        }
        if let Some(h) = self.sftp.history.take() {
            self.history_end(&h, None);
        }
        self.sftp.handle = None;
        self.sftp.conn = ConnState::Idle;
        self.sftp.remote.clear();
        self.sftp.browse.clear();
        self.drop_prompts(|s| *s != PromptSource::Sftp);
    }

    /// Stops watching the opened files. Their folders go, except changed
    /// ones (unless `discard`): those are offered again next time.
    fn forget_edits(&mut self, discard: bool) {
        for e in std::mem::take(&mut self.sftp.edits) {
            if discard || !e.unsent() {
                e.remove_files();
            }
        }
        self.sftp.queued.clear();
        if matches!(
            self.sftp.dialog,
            Some(SftpDialog::UploadEdited { .. } | SftpDialog::Conflict { .. })
        ) {
            self.sftp.dialog = None;
        }
    }

    pub(super) fn sftp_disconnect(&mut self) {
        self.close_sftp();
        self.forget_edits(false);
        self.sftp.host = None;
    }

    /// Uploads every changed file (after the quit, lock or leave question).
    pub(super) fn upload_all_edits(&mut self, ctx: &egui::Context) {
        let keys: Vec<u64> = self
            .sftp
            .edits
            .iter()
            .filter(|e| e.unsent() && e.upload.is_none())
            .map(|e| e.transfer)
            .collect();
        for k in keys {
            self.upload_edit(ctx, k, true);
        }
    }

    /// Downloads a server file into its own temp folder and opens it afterwards.
    pub(super) fn open_remote_file(&mut self, name: &str, choose_app: bool) {
        let Some(host) = self.sftp.host.clone().filter(|_| self.sftp_ready()) else {
            return;
        };
        let Some(file) = safe_local_name(name) else {
            return;
        };
        let dir = self.sftp.edit_root.join(Id::new().as_str());
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        let id = self.sftp.next_id;
        self.sftp.next_id += 1;
        let cancel = Arc::new(AtomicBool::new(false));
        let remote_dir = self.sftp.remote_path.clone();
        let mut edit = EditWatch::new(
            id,
            host,
            dir.clone(),
            &file,
            remote_dir.clone(),
            name.to_string(),
        );
        edit.choose_app = choose_app;
        edit.remote = self
            .sftp
            .remote
            .iter()
            .find(|e| e.name == name)
            .map(|e| remote_stamp(&e.attrs));
        let sent = self.sftp_send(SftpCommand::Download {
            id,
            remote: join_remote(&remote_dir, name),
            local_dir: dir,
            cancel: cancel.clone(),
        });
        if !sent {
            edit.remove_files();
            return;
        }
        self.sftp.edits.push(edit);
        self.sftp.transfers.insert(
            0,
            Transfer {
                id,
                name: name.to_string(),
                upload: false,
                done: 0,
                total: 0,
                state: TransferState::Running,
                cancel,
            },
        );
        trim_transfers(&mut self.sftp.transfers);
    }

    /// Uploads a local file or folder (full path) into a server folder.
    /// Returns the transfer, or `None` without a connection.
    pub(super) fn upload_path(&mut self, local: PathBuf, remote_dir: String) -> Option<u64> {
        let id = self.sftp.next_id;
        let cancel = Arc::new(AtomicBool::new(false));
        let name = local
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let sent = self.sftp_send(SftpCommand::Upload {
            id,
            local,
            remote_dir,
            cancel: cancel.clone(),
        });
        if !sent {
            return None;
        }
        self.sftp.next_id += 1;
        self.sftp.transfers.insert(
            0,
            Transfer {
                id,
                name,
                upload: true,
                done: 0,
                total: 0,
                state: TransferState::Running,
                cancel,
            },
        );
        trim_transfers(&mut self.sftp.transfers);
        Some(id)
    }

    /// Sends a changed file back. With `check`, first looks whether the
    /// server file changed since it was opened.
    fn upload_edit(&mut self, ctx: &egui::Context, key: u64, check: bool) {
        let ready = self.sftp_ready();
        let Some(e) = self.sftp.edits.iter_mut().find(|e| e.transfer == key) else {
            return;
        };
        if !ready {
            e.pending = true;
            self.toast(ctx, KEPT_FOR_LATER, false);
            return;
        }
        e.pending = false;
        let (local, dir) = (e.local.clone(), e.remote_dir.clone());
        let sent_state = e.modified();
        if check && e.remote.is_some() {
            self.sftp_send_as(SftpCommand::List(dir), Browse::Check(key));
            return;
        }
        let upload = self.upload_path(local, dir);
        if let Some(e) = self.sftp.edits.iter_mut().find(|e| e.transfer == key) {
            e.upload = upload.zip(sent_state);
        }
    }

    /// The listing for an upload check came: upload, or ask first.
    fn edit_checked(&mut self, ctx: &egui::Context, key: u64, entries: &[DirEntry]) {
        let Some(e) = self.sftp.edits.iter().find(|e| e.transfer == key) else {
            return;
        };
        let now = entries
            .iter()
            .find(|x| x.name == e.name)
            .map(|x| remote_stamp(&x.attrs));
        if now == e.remote {
            self.upload_edit(ctx, key, false);
        } else {
            self.show_sftp_dialog(SftpDialog::Conflict { edit: key });
        }
    }

    /// Opens a dialog now, or after the one that is open.
    fn show_sftp_dialog(&mut self, d: SftpDialog) {
        if self.sftp.dialog.is_none() {
            self.sftp.dialog = Some(d);
        } else {
            self.sftp.queued.push_back(d);
        }
    }

    /// Earlier sessions left changed files of this host: offer them again.
    fn recover_edits(&mut self) {
        let Some(host) = self.sftp.host.clone() else {
            return;
        };
        for mut w in edits::leftovers(&self.sftp.edit_root) {
            if w.host != host || self.sftp.edits.iter().any(|e| e.dir == w.dir) {
                continue;
            }
            if !w.unsent() {
                w.remove_files();
                continue;
            }
            w.transfer = self.sftp.next_id;
            self.sftp.next_id += 1;
            w.recovered = true;
            self.sftp.edits.push(w);
        }
    }

    /// Checks once per second whether an opened file was saved.
    fn check_edits(&mut self, now: f64) {
        if self.sftp.dialog.is_some() {
            return;
        }
        if let Some(d) = self.sftp.queued.pop_front() {
            self.sftp.dialog = Some(d);
            return;
        }
        if self.sftp.edits.is_empty() || now - self.sftp.edits_checked < 1.0 {
            return;
        }
        self.sftp.edits_checked = now;
        for e in &mut self.sftp.edits {
            if e.upload.is_some() || e.pending || !e.unsent() {
                continue;
            }
            let m = e.modified();
            if m != e.seen {
                e.seen = m;
                self.sftp.dialog = Some(SftpDialog::UploadEdited { edit: e.transfer });
                break;
            }
        }
    }

    pub(super) fn refresh_local(&mut self) {
        match read_local(&self.sftp.local_path, self.sftp.show_hidden) {
            Ok((v, total)) => {
                self.sftp.local = v;
                self.sftp.local_total = total;
                self.sftp.local_error = None;
            }
            Err(e) => {
                self.sftp.local.clear();
                self.sftp.local_total = 0;
                self.sftp.local_error = Some(e);
            }
        }
        self.sftp.local_input = display_local(&self.sftp.local_path, super::user_home().as_deref());
    }

    fn open_local_dir(&mut self, path: PathBuf) {
        if path.is_dir() {
            self.sftp.local_path = path;
            self.sftp.local_sel = None;
            self.refresh_local();
        } else {
            let shown = display_local(&path, super::user_home().as_deref());
            self.sftp.local_error = Some(format!("{shown} is not a folder."));
        }
    }

    fn list_remote(&mut self, path: String) {
        self.sftp.remote_sel = None;
        self.sftp_send(SftpCommand::List(path));
    }

    fn show_listing(&mut self, path: String, entries: Vec<DirEntry>) {
        let hidden = self.sftp.show_hidden;
        self.sftp.remote = entries
            .into_iter()
            .filter(|e| hidden || !e.name.starts_with('.'))
            .filter(|e| !e.name.ends_with(PART_SUFFIX))
            .collect();
        self.sftp.remote_input = path.clone();
        self.sftp.remote_path = path;
    }

    pub(super) fn pump_sftp(&mut self, ctx: &egui::Context) {
        if !self.sftp.swept {
            self.sftp.swept = true;
            edits::sweep(&self.sftp.edit_root);
        }
        if !self.sftp.edits.is_empty() || !self.sftp.queued.is_empty() {
            let now = ctx.input(|i| i.time);
            self.check_edits(now);
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
        let mut events = Vec::new();
        if let Some(h) = &self.sftp.handle {
            while let Ok(ev) = h.events.try_recv() {
                events.push(ev);
            }
        }
        for ev in events {
            match ev {
                SftpEvent::HostKey {
                    host,
                    port,
                    info,
                    reply,
                } => {
                    self.handle_host_key(PromptSource::Sftp, host, port, info, reply);
                }
                SftpEvent::Connected { home } => {
                    self.sftp.conn = ConnState::Connected;
                    let path = self
                        .sftp
                        .resume_path
                        .take()
                        .filter(|p| !p.is_empty())
                        .unwrap_or(home);
                    self.list_remote(path);
                    self.recover_edits();
                    let waiting: Vec<u64> = self
                        .sftp
                        .edits
                        .iter()
                        .filter(|e| e.pending)
                        .map(|e| e.transfer)
                        .collect();
                    for k in waiting {
                        self.upload_edit(ctx, k, true);
                    }
                }
                SftpEvent::Listing { path, entries } => {
                    let purpose = self.sftp.browse.pop_front().unwrap_or(Browse::Plain);
                    match purpose {
                        Browse::Check(key) => self.edit_checked(ctx, key, &entries),
                        Browse::Rebase(key) => {
                            if let Some(e) = self.sftp.edits.iter_mut().find(|e| e.transfer == key)
                            {
                                e.remote = entries
                                    .iter()
                                    .find(|x| x.name == e.name)
                                    .map(|x| remote_stamp(&x.attrs));
                                e.save_record();
                            }
                        }
                        Browse::Plain => {}
                    }
                    // A check of another folder does not change what is shown
                    if purpose == Browse::Plain || path == self.sftp.remote_path {
                        self.show_listing(path, entries);
                    }
                }
                SftpEvent::OpDone(msg) => {
                    self.sftp.browse.pop_front();
                    self.toast(ctx, msg, true);
                    let p = self.sftp.remote_path.clone();
                    self.sftp_send(SftpCommand::List(p));
                }
                SftpEvent::OpFailed(msg) => {
                    let purpose = self.sftp.browse.pop_front();
                    let edit = match purpose {
                        Some(Browse::Check(k)) => self.sftp.edits.iter().find(|e| e.transfer == k),
                        _ => None,
                    };
                    match edit {
                        Some(e) => {
                            let text = format!(
                                "\"{}\" was not uploaded: {msg} The change is kept.",
                                validate::sanitize_display(&e.name)
                            );
                            self.toast(ctx, text, false);
                        }
                        None => self.toast(ctx, msg, false),
                    }
                }
                SftpEvent::Progress { id, done, total } => {
                    if let Some(t) = self.sftp.transfers.iter_mut().find(|t| t.id == id) {
                        t.done = done;
                        t.total = total;
                    }
                }
                SftpEvent::TransferDone { id, result } => self.transfer_done(ctx, id, result),
                SftpEvent::Closed(err) => {
                    if let Some(h) = self.sftp.history.take() {
                        self.history_end(&h, err.clone());
                    }
                    // Nothing more comes from this connection
                    let why = err.clone().unwrap_or_else(|| "Connection closed".into());
                    for t in &mut self.sftp.transfers {
                        if t.state == TransferState::Running {
                            t.state = TransferState::Failed(why.clone());
                        }
                    }
                    for e in &mut self.sftp.edits {
                        if e.upload.take().is_some() {
                            e.pending = true;
                        }
                    }
                    self.sftp.handle = None;
                    self.sftp.browse.clear();
                    self.sftp.conn = match err {
                        Some(e) => ConnState::Failed(e),
                        None => ConnState::Idle,
                    };
                }
            }
        }
    }

    fn transfer_done(&mut self, ctx: &egui::Context, id: u64, result: Result<u64, String>) {
        let ok = result.is_ok();
        let mut upload = false;
        if let Some(t) = self.sftp.transfers.iter_mut().find(|t| t.id == id) {
            upload = t.upload;
            t.state = match result {
                Ok(n) => {
                    t.done = n;
                    t.total = t.total.max(n);
                    TransferState::Done
                }
                Err(e) => TransferState::Failed(e),
            };
        }
        // The download of an opened file: open it in its program
        if let Some(i) = self.sftp.edits.iter().position(|e| e.transfer == id) {
            if ok {
                let e = &mut self.sftp.edits[i];
                e.stamp = e.modified();
                e.seen = e.stamp;
                e.save_record();
                if let Err(err) = open_with_system(&e.local, e.choose_app) {
                    self.toast(ctx, format!("Opening failed: {err}"), false);
                }
            } else {
                self.sftp.edits.remove(i).remove_files();
            }
        }
        // The upload of an opened file: it matches the server from now on
        let mut rebase = None;
        if let Some(e) = self
            .sftp
            .edits
            .iter_mut()
            .find(|e| e.upload.is_some_and(|(t, _)| t == id))
        {
            let (_, sent) = e.upload.take().unwrap_or((id, std::time::UNIX_EPOCH));
            if ok {
                e.stamp = Some(sent);
                e.save_record();
                rebase = Some((e.transfer, e.remote_dir.clone()));
            } else {
                let text = format!(
                    "\"{}\" was not uploaded. The change is kept, save the file again to retry.",
                    validate::sanitize_display(&e.name)
                );
                self.toast(ctx, text, false);
            }
        }
        if let Some((key, dir)) = rebase {
            self.sftp_send_as(SftpCommand::List(dir), Browse::Rebase(key));
        } else if upload {
            let p = self.sftp.remote_path.clone();
            self.sftp_send(SftpCommand::List(p));
        } else {
            self.refresh_local();
        }
    }

    fn start_transfer(&mut self, ctx: &egui::Context, upload: bool, name: &str) {
        let id = self.sftp.next_id;
        let cancel = Arc::new(AtomicBool::new(false));
        let cmd = if upload {
            SftpCommand::Upload {
                id,
                local: self.sftp.local_path.join(name),
                remote_dir: self.sftp.remote_path.clone(),
                cancel: cancel.clone(),
            }
        } else {
            SftpCommand::Download {
                id,
                remote: join_remote(&self.sftp.remote_path, name),
                local_dir: self.sftp.local_path.clone(),
                cancel: cancel.clone(),
            }
        };
        if !self.sftp_send(cmd) {
            self.toast(ctx, "Not connected to the server.", false);
            return;
        }
        self.sftp.next_id += 1;
        self.sftp.transfers.insert(
            0,
            Transfer {
                id,
                name: name.to_string(),
                upload,
                done: 0,
                total: 0,
                state: TransferState::Running,
                cancel,
            },
        );
        trim_transfers(&mut self.sftp.transfers);
    }

    /// Transfers, asking first if the target already exists.
    fn request_transfer(&mut self, ctx: &egui::Context, upload: bool, name: &str) {
        if self.sftp.conn != ConnState::Connected {
            return;
        }
        let exists = if upload {
            self.sftp.remote.iter().any(|e| e.name == name)
        } else {
            self.sftp
                .local
                .iter()
                .any(|e| e.name.eq_ignore_ascii_case(name))
        };
        if exists {
            self.sftp.dialog = Some(SftpDialog::Overwrite {
                upload,
                name: name.to_string(),
            });
        } else {
            self.start_transfer(ctx, upload, name);
        }
    }

    pub(super) fn sftp_screen(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        rt: &tokio::runtime::Handle,
    ) {
        if self.sftp.local.is_empty() && self.sftp.local_error.is_none() {
            self.refresh_local();
        }
        // Files from Explorer: upload to the server folder
        let dropped_files: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        });
        if !dropped_files.is_empty() {
            if self.sftp_ready() {
                let dir = self.sftp.remote_path.clone();
                for f in dropped_files {
                    self.upload_path(f, dir.clone());
                }
            } else {
                self.toast(ctx, "Connect to a server first, then drag files in.", false);
            }
        }
        let mut drop_to: Option<(bool, DragItem)> = None;
        // Transfers at the bottom
        if !self.sftp.transfers.is_empty() {
            self.transfers_panel(ui);
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().inner_margin(egui::Margin {
                left: theme::GAP,
                right: theme::GAP,
                top: 0,
                bottom: theme::GAP,
            }))
            .show(ui, |ui| {
                let area = ui.available_rect_before_wrap();
                let gap = theme::GAP as f32;
                let w = (area.width() - gap) / 2.0;
                let left = egui::Rect::from_min_size(area.min, vec2(w, area.height()));
                let right = egui::Rect::from_min_size(
                    pos2(area.min.x + w + gap, area.min.y),
                    vec2(w, area.height()),
                );
                ui.scope_builder(egui::UiBuilder::new().max_rect(left), |ui| {
                    if let Some(d) = self.sftp_local_pane(ui) {
                        drop_to = Some((false, d));
                    }
                });
                ui.scope_builder(egui::UiBuilder::new().max_rect(right), |ui| {
                    if self.sftp.conn == ConnState::Connected {
                        if let Some(d) = self.sftp_remote_pane(ui) {
                            drop_to = Some((true, d));
                        }
                    } else {
                        self.host_chooser(ctx, ui, rt);
                    }
                });
            });
        // Dragged and dropped on the other side: transfer
        if let Some((to_remote, item)) = drop_to
            && item.remote != to_remote
        {
            self.request_transfer(ctx, to_remote, &item.name);
        }
    }

    fn pane_frame<R>(
        ui: &mut egui::Ui,
        add: impl FnOnce(&mut egui::Ui) -> R,
    ) -> egui::InnerResponse<R> {
        super::surface().show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            add(ui)
        })
    }

    /// Left column. Returns an entry that was dragged here from the right.
    fn sftp_local_pane(&mut self, ui: &mut egui::Ui) -> Option<DragItem> {
        let mut go: Option<PathBuf> = None;
        let mut transfer: Option<String> = None;
        let mut dialog: Option<SftpDialog> = None;
        let mut refresh = false;
        let connected = self.sftp.conn == ConnState::Connected;
        let resp = Self::pane_frame(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("This computer").font(bold_font(15.0)));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::icon_button(ui, Icon::Plus, 14.0, "New folder (local)").clicked() {
                        dialog = Some(SftpDialog::NewFolder {
                            remote: false,
                            name: String::new(),
                        });
                    }
                    if widgets::icon_button(ui, Icon::Refresh, 14.0, "Reload (local)").clicked() {
                        refresh = true;
                    }
                    if let Some(p) = self.sftp.local_path.parent()
                        && widgets::icon_button(ui, Icon::Up, 14.0, "Parent folder (local)")
                            .clicked()
                    {
                        go = Some(p.to_path_buf());
                    }
                    if connected
                        && let Some(sel) = self.sftp.local_sel.clone()
                        && widgets::button(ui, Kind::Primary, "Upload", None, true).clicked()
                    {
                        transfer = Some(sel);
                    }
                });
            });
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.sftp.local_input)
                    .hint_text("Local path")
                    .desired_width(f32::INFINITY)
                    .margin(vec2(10.0, 6.0)),
            );
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                go = Some(parse_local(
                    &self.sftp.local_input,
                    super::user_home().as_deref(),
                ));
            }
            if let Some(e) = &self.sftp.local_error {
                widgets::banner(ui, e, theme::danger());
            }
            if let Some(note) = cut_note(self.sftp.local.len(), self.sftp.local_total) {
                widgets::line(ui, RichText::new(note).size(12.5).color(theme::muted()));
            }
            ui.add_space(4.0);
            let entries = &self.sftp.local;
            egui::ScrollArea::vertical()
                .id_salt("local-list")
                .auto_shrink([false, false])
                .show_rows(ui, ROW_H, entries.len().max(1), |ui, range| {
                    for e in entries.iter().skip(range.start).take(range.len()) {
                        let sel = self.sftp.local_sel.as_deref() == Some(&e.name);
                        let size = if e.is_dir {
                            String::new()
                        } else {
                            human_size(e.size)
                        };
                        let row = file_row(ui, false, &e.name, e.is_dir, &size, "", sel);
                        if row.clicked() {
                            self.sftp.local_sel = Some(e.name.clone());
                        }
                        if row.double_clicked() {
                            if e.is_dir {
                                go = Some(self.sftp.local_path.join(&e.name));
                            } else if connected {
                                transfer = Some(e.name.clone());
                            }
                        }
                        row.context_menu(|ui| {
                            if connected
                                && widgets::menu_item(ui, Some(Icon::Upload), "Upload", false)
                                    .clicked()
                            {
                                transfer = Some(e.name.clone());
                                ui.close();
                            }
                            if widgets::menu_item(ui, Some(Icon::Edit), "Rename", false).clicked() {
                                dialog = Some(SftpDialog::Rename {
                                    remote: false,
                                    from: e.name.clone(),
                                    to: e.name.clone(),
                                });
                                ui.close();
                            }
                            ui.separator();
                            if widgets::menu_item(ui, Some(Icon::Trash), "Delete", true).clicked() {
                                dialog = Some(SftpDialog::Delete {
                                    remote: false,
                                    name: e.name.clone(),
                                    dir: e.is_dir,
                                });
                                ui.close();
                            }
                        });
                    }
                    if entries.is_empty() && self.sftp.local_error.is_none() {
                        ui.label(RichText::new("This folder is empty.").color(theme::muted()));
                    }
                });
        });
        let dropped = resp
            .response
            .dnd_release_payload::<DragItem>()
            .map(|d| (*d).clone());
        if refresh {
            self.refresh_local();
        }
        if let Some(p) = go {
            self.open_local_dir(p);
        }
        if let Some(name) = transfer {
            let ctx = ui.ctx().clone();
            self.request_transfer(&ctx, true, &name);
        }
        if dialog.is_some() {
            self.sftp.dialog = dialog;
        }
        dropped
    }

    fn sftp_remote_pane(&mut self, ui: &mut egui::Ui) -> Option<DragItem> {
        let mut go: Option<String> = None;
        let mut transfer: Option<String> = None;
        let mut open_file: Option<(String, bool)> = None;
        let mut dialog: Option<SftpDialog> = None;
        let mut disconnect = false;
        let mut hidden_changed = false;
        let resp = Self::pane_frame(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&self.sftp.label).font(bold_font(15.0)));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::icon_button(ui, Icon::Close, 13.0, "Disconnect SFTP").clicked() {
                        disconnect = true;
                    }
                    if widgets::icon_button(ui, Icon::Plus, 14.0, "New folder (server)").clicked() {
                        dialog = Some(SftpDialog::NewFolder {
                            remote: true,
                            name: String::new(),
                        });
                    }
                    if widgets::icon_button(ui, Icon::Refresh, 14.0, "Reload (server)").clicked() {
                        go = Some(self.sftp.remote_path.clone());
                    }
                    if self.sftp.remote_path != "/"
                        && widgets::icon_button(ui, Icon::Up, 14.0, "Parent folder (server)")
                            .clicked()
                    {
                        go = Some(parent_remote(&self.sftp.remote_path));
                    }
                    if widgets::icon_toggle(
                        ui,
                        Icon::Eye,
                        14.0,
                        "Show hidden files",
                        self.sftp.show_hidden,
                    )
                    .clicked()
                    {
                        self.sftp.show_hidden = !self.sftp.show_hidden;
                        hidden_changed = true;
                    }
                    if let Some(sel) = self.sftp.remote_sel.clone()
                        && widgets::button(ui, Kind::Primary, "Download", None, true).clicked()
                    {
                        transfer = Some(sel);
                    }
                });
            });
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.sftp.remote_input)
                    .hint_text("Path on the server")
                    .desired_width(f32::INFINITY)
                    .margin(vec2(10.0, 6.0)),
            );
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                go = Some(self.sftp.remote_input.trim().to_string());
            }
            ui.add_space(4.0);
            let entries = &self.sftp.remote;
            egui::ScrollArea::vertical()
                .id_salt("remote-list")
                .auto_shrink([false, false])
                .show_rows(ui, ROW_H, entries.len().max(1), |ui, range| {
                    for e in entries.iter().skip(range.start).take(range.len()) {
                        let sel = self.sftp.remote_sel.as_deref() == Some(&e.name);
                        let is_dir = e.attrs.is_dir();
                        let size = if is_dir {
                            String::new()
                        } else {
                            e.attrs.size.map(human_size).unwrap_or_default()
                        };
                        let perms = e
                            .attrs
                            .permissions
                            .map(format_permissions)
                            .unwrap_or_default();
                        let shown = validate::sanitize_display(&e.name);
                        let row = file_row(ui, true, &shown, is_dir, &size, &perms, sel);
                        if row.clicked() {
                            self.sftp.remote_sel = Some(e.name.clone());
                        }
                        if row.double_clicked() {
                            if is_dir {
                                go = Some(join_remote(&self.sftp.remote_path, &e.name));
                            } else {
                                transfer = Some(e.name.clone());
                            }
                        }
                        row.context_menu(|ui| {
                            if !is_dir {
                                if widgets::menu_item(ui, Some(Icon::Edit), "Open", false).clicked()
                                {
                                    open_file = Some((e.name.clone(), false));
                                    ui.close();
                                }
                                if crate::platform::CAN_CHOOSE_PROGRAM
                                    && widgets::menu_item(
                                        ui,
                                        Some(Icon::Folder),
                                        "Open with …",
                                        false,
                                    )
                                    .clicked()
                                {
                                    open_file = Some((e.name.clone(), true));
                                    ui.close();
                                }
                            }
                            if widgets::menu_item(ui, Some(Icon::Download), "Download", false)
                                .clicked()
                            {
                                transfer = Some(e.name.clone());
                                ui.close();
                            }
                            if widgets::menu_item(ui, Some(Icon::Edit), "Rename", false).clicked() {
                                dialog = Some(SftpDialog::Rename {
                                    remote: true,
                                    from: e.name.clone(),
                                    to: e.name.clone(),
                                });
                                ui.close();
                            }
                            if widgets::menu_item(ui, Some(Icon::Lock), "Change permissions", false)
                                .clicked()
                            {
                                let mode = e
                                    .attrs
                                    .permissions
                                    .map(|p| format!("{:o}", p & 0o7777))
                                    .unwrap_or_default();
                                dialog = Some(SftpDialog::Chmod {
                                    name: e.name.clone(),
                                    was: mode.clone(),
                                    mode,
                                });
                                ui.close();
                            }
                            ui.separator();
                            if widgets::menu_item(ui, Some(Icon::Trash), "Delete", true).clicked() {
                                dialog = Some(SftpDialog::Delete {
                                    remote: true,
                                    name: e.name.clone(),
                                    dir: is_dir,
                                });
                                ui.close();
                            }
                        });
                    }
                    if entries.is_empty() {
                        ui.label(RichText::new("This folder is empty.").color(theme::muted()));
                    }
                });
        });
        let dropped = resp
            .response
            .dnd_release_payload::<DragItem>()
            .map(|d| (*d).clone());
        if disconnect {
            self.request_sftp_disconnect();
            return None;
        }
        if hidden_changed {
            go = Some(self.sftp.remote_path.clone());
            self.refresh_local();
        }
        if let Some(p) = go {
            self.list_remote(p);
        }
        if let Some(name) = transfer {
            let ctx = ui.ctx().clone();
            self.request_transfer(&ctx, false, &name);
        }
        if let Some((name, choose)) = open_file {
            self.open_remote_file(&name, choose);
        }
        if dialog.is_some() {
            self.sftp.dialog = dialog;
        }
        dropped
    }

    fn host_chooser(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        rt: &tokio::runtime::Handle,
    ) {
        let mut connect: Option<Id> = None;
        let unsent = self.unsent_edits();
        let last = self
            .sftp
            .host
            .clone()
            .filter(|h| self.data.host(h).is_some());
        Self::pane_frame(ui, |ui| {
            ui.label(RichText::new("Server").font(bold_font(15.0)));
            if let Some(h) = &last
                && self.sftp.conn != ConnState::Connecting
            {
                ui.add_space(6.0);
                if unsent > 0 {
                    let what = if unsent == 1 {
                        "1 changed file waits".to_string()
                    } else {
                        format!("{unsent} changed files wait")
                    };
                    widgets::banner(
                        ui,
                        &format!("{what} to be uploaded once connected."),
                        theme::warning(),
                    );
                }
                if widgets::button(
                    ui,
                    Kind::Primary,
                    &format!("Reconnect to {}", self.sftp.label),
                    None,
                    true,
                )
                .clicked()
                {
                    connect = Some(h.clone());
                }
            }
            match &self.sftp.conn {
                ConnState::Connecting => {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(16.0));
                        ui.label(format!("Connecting to {} …", self.sftp.label));
                    });
                    return;
                }
                ConnState::Failed(e) => {
                    ui.add_space(6.0);
                    widgets::banner(ui, e, theme::danger());
                }
                _ => {}
            }
            ui.add_space(6.0);
            ui.label(RichText::new("Choose a host to see its files.").color(theme::muted()));
            ui.add(
                egui::TextEdit::singleline(&mut self.sftp.host_filter)
                    .hint_text("Search hosts")
                    .desired_width(f32::INFINITY)
                    .margin(vec2(10.0, 6.0)),
            );
            ui.add_space(6.0);
            let hosts: Vec<Host> = self
                .data
                .search_hosts(&self.sftp.host_filter)
                .into_iter()
                .cloned()
                .collect();
            egui::ScrollArea::vertical()
                .id_salt("sftp-hosts")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for h in &hosts {
                        let sub = format!("sftp, {}", h.address);
                        let resp = Card {
                            icon: os_icon(h.os),
                            icon_bg: os_color(h.os),
                            title: &h.label,
                            subtitle: &sub,
                            selected: false,
                            width: ui.available_width(),
                            appear: 1.0,
                            status: None,
                            action: None,
                        }
                        .show(ui);
                        if resp.clicked() {
                            connect = Some(h.id.clone());
                        }
                        ui.add_space(4.0);
                    }
                    if hosts.is_empty() {
                        ui.label(RichText::new("No hosts found.").color(theme::muted()));
                    }
                });
        });
        if let Some(id) = connect {
            self.request_sftp(ctx, rt, &id);
        }
    }

    fn transfers_panel(&mut self, ui: &mut egui::Ui) {
        let mut clear = false;
        egui::Panel::bottom("sftp-transfers")
            .exact_size(164.0)
            .show_separator_line(false)
            .frame(
                super::surface()
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .outer_margin(egui::Margin {
                        left: theme::GAP,
                        right: theme::GAP,
                        top: 0,
                        bottom: theme::GAP,
                    }),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Transfers").font(bold_font(14.0)));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self
                            .sftp
                            .transfers
                            .iter()
                            .any(|t| t.state != TransferState::Running)
                            && widgets::secondary_button(ui, "Clear finished").clicked()
                        {
                            clear = true;
                        }
                    });
                });
                egui::ScrollArea::vertical()
                    .id_salt("transfers")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for t in &self.sftp.transfers {
                            ui.horizontal(|ui| {
                                let icon = if t.upload {
                                    Icon::Upload
                                } else {
                                    Icon::Download
                                };
                                let (ir, _) =
                                    ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                                icons::paint(
                                    ui.painter(),
                                    ir,
                                    icon,
                                    theme::muted(),
                                    theme::panel(),
                                );
                                ui.add_sized(
                                    vec2(200.0, 18.0),
                                    egui::Label::new(validate::sanitize_display(&t.name))
                                        .truncate(),
                                );
                                let frac = if t.total > 0 {
                                    t.done as f32 / t.total as f32
                                } else {
                                    0.0
                                };
                                match &t.state {
                                    TransferState::Running if waiting(t) => {
                                        ui.label(RichText::new("Waiting").color(theme::muted()));
                                        if widgets::icon_button(
                                            ui,
                                            Icon::Stop,
                                            12.0,
                                            &format!("Cancel: {}", t.name),
                                        )
                                        .clicked()
                                        {
                                            t.cancel.store(true, Ordering::Relaxed);
                                        }
                                    }
                                    TransferState::Running => {
                                        ui.add(
                                            egui::ProgressBar::new(frac)
                                                .desired_width(220.0)
                                                .show_percentage(),
                                        );
                                        ui.label(
                                            RichText::new(format!(
                                                "{} of {}",
                                                human_size(t.done),
                                                human_size(t.total)
                                            ))
                                            .size(12.5)
                                            .color(theme::muted()),
                                        );
                                        if widgets::icon_button(
                                            ui,
                                            Icon::Stop,
                                            12.0,
                                            &format!("Cancel: {}", t.name),
                                        )
                                        .clicked()
                                        {
                                            t.cancel.store(true, Ordering::Relaxed);
                                        }
                                    }
                                    TransferState::Done => {
                                        ui.label(
                                            RichText::new(format!("Done, {}", human_size(t.done)))
                                                .color(theme::success()),
                                        );
                                    }
                                    TransferState::Failed(e) => {
                                        ui.label(RichText::new(e).color(theme::danger()));
                                    }
                                }
                            });
                        }
                    });
            });
        if clear {
            self.sftp
                .transfers
                .retain(|t| t.state == TransferState::Running);
        }
    }

    /// File manager dialogs (folder, rename, delete, permissions, overwrite).
    pub(super) fn sftp_dialogs(&mut self, ctx: &egui::Context) {
        let motion = if self.sftp.dialog.is_some() {
            self.dialog_t(ctx, "sftp-dialog")
        } else {
            1.0
        };
        let typed = self.sftp.dialog.as_ref().is_some_and(SftpDialog::typed);
        let restored = self.restored_dialogs.contains(&"sftp-dialog");
        let unsent = self.unsent_edits();
        let Some(dialog) = &mut self.sftp.dialog else {
            return;
        };
        let mut ok = false;
        let mut cancel = false;
        let mut discard = false;
        let (title, icon, danger) = match dialog {
            SftpDialog::NewFolder { .. } => ("New folder", Icon::Folder, false),
            SftpDialog::Rename { .. } => ("Rename", Icon::Edit, false),
            SftpDialog::Delete { .. } => ("Delete?", Icon::Trash, true),
            SftpDialog::Chmod { .. } => ("Change permissions", Icon::Lock, false),
            SftpDialog::Overwrite { .. } => ("Overwrite?", Icon::Warning, true),
            SftpDialog::UploadEdited { .. } => ("Upload changed file?", Icon::Upload, false),
            SftpDialog::Conflict { .. } => ("Changed on the server", Icon::Warning, true),
            SftpDialog::LeaveEdits { .. } => ("Files not uploaded", Icon::Upload, false),
        };
        let modal = egui::Modal::new(egui::Id::unique("sftp-dialog"))
            .frame(widgets::dialog_frame())
            .show(ctx, |ui| {
                ui.multiply_opacity(motion);
                widgets::dialog_body(ui, 420.0, |ui| {
                let tile = if danger {
                    theme::danger_bg()
                } else {
                    theme::icon_tile()
                };
                widgets::dialog_header(ui, icon, tile, title);
                if restored {
                    super::drafts::restored_note(ui);
                }
                let enter = |ui: &egui::Ui, r: &egui::Response| {
                    r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
                };
                match dialog {
                    SftpDialog::NewFolder { name, .. } => {
                        let r = widgets::field(ui, "Name", name, "e.g. backup");
                        if name.is_empty() && !r.has_focus() {
                            r.request_focus();
                        }
                        ok |= enter(ui, &r);
                    }
                    SftpDialog::Rename { to, .. } => {
                        let r = widgets::field(ui, "New name", to, "Name");
                        ok |= enter(ui, &r);
                    }
                    SftpDialog::Delete { name, dir, .. } => {
                        let what = if *dir {
                            "The folder and everything in it"
                        } else {
                            "The file"
                        };
                        ui.label(format!(
                            "{what} \"{}\" will be deleted.",
                            validate::sanitize_display(name)
                        ));
                        ui.label(
                            RichText::new("This cannot be undone.")
                                .color(theme::muted()),
                        );
                    }
                    SftpDialog::Chmod { name, mode, .. } => {
                        ui.label(validate::sanitize_display(name));
                        let r = widgets::field(ui, "Permissions (octal)", mode, "e.g. 644 or 755");
                        if let Some(m) = parse_mode(mode) {
                            ui.label(
                                RichText::new(format_permissions(m))
                                    .monospace()
                                    .color(theme::muted()),
                            );
                        }
                        ok |= enter(ui, &r);
                    }
                    SftpDialog::UploadEdited { edit } => {
                        let e = self.sftp.edits.iter().find(|e| e.transfer == *edit);
                        let name = e
                            .map(|e| validate::sanitize_display(&e.name))
                            .unwrap_or_default();
                        if e.is_some_and(|e| e.recovered) {
                            ui.label(format!("Unsent changes to \"{name}\", upload now?"));
                        } else {
                            ui.label(format!(
                                "\"{name}\" was saved on this computer. Upload it to the server and replace the file there?"
                            ));
                        }
                    }
                    SftpDialog::Conflict { edit } => {
                        let name = self
                            .sftp
                            .edits
                            .iter()
                            .find(|e| e.transfer == *edit)
                            .map(|e| validate::sanitize_display(&e.name))
                            .unwrap_or_default();
                        ui.label(format!(
                            "\"{name}\": the file changed on the server since you opened it. Overwrite it with your version?"
                        ));
                    }
                    SftpDialog::LeaveEdits { .. } => {
                        let text = if unsent == 1 {
                            "1 changed file is not uploaded yet.".to_string()
                        } else {
                            format!("{unsent} changed files are not uploaded yet.")
                        };
                        ui.label(text);
                    }
                    SftpDialog::Overwrite { name, upload } => {
                        let side = if *upload {
                            "on the server"
                        } else {
                            "on this computer"
                        };
                        ui.label(format!(
                            "\"{}\" already exists {side}. Overwrite?",
                            validate::sanitize_display(name)
                        ));
                    }
                }
                widgets::dialog_buttons(ui, |ui| {
                    let label = match dialog {
                        SftpDialog::Delete { .. } => "Delete",
                        SftpDialog::Overwrite { .. } | SftpDialog::Conflict { .. } => "Overwrite",
                        SftpDialog::UploadEdited { .. } | SftpDialog::LeaveEdits { .. } => "Upload",
                        SftpDialog::NewFolder { .. } => "Create",
                        _ => "Apply",
                    };
                    let kind = if danger { Kind::Danger } else { Kind::Primary };
                    ok |= widgets::button(ui, kind, label, None, true).clicked();
                    if matches!(dialog, SftpDialog::LeaveEdits { .. }) {
                        discard = widgets::button(ui, Kind::Danger, "Discard", None, true).clicked();
                    }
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
        if self.dialog_closes("sftp-dialog", modal.should_close(), typed) {
            cancel = true;
        }
        let not_yet = self.sftp.dialog.as_ref().is_some_and(SftpDialog::remote)
            && self.sftp.conn != ConnState::Connected;
        if ok && not_yet {
            self.toast(ctx, "Not connected to the server yet.", false);
            return;
        }
        if discard && let Some(SftpDialog::LeaveEdits { then }) = self.sftp.dialog.take() {
            self.forget_edits(true);
            match then {
                EditsThen::Disconnect => self.sftp_disconnect(),
                EditsThen::Connect(host) => self.sftp.resume_host = Some(host),
            }
            return;
        }
        if !ok {
            if cancel {
                // A changed file that is not uploaded is asked about again at its next save
                self.sftp.dialog = None;
            }
            return;
        }
        let Some(dialog) = self.sftp.dialog.take() else {
            return;
        };
        let remote_dir = self.sftp.remote_path.clone();
        let local_dir = self.sftp.local_path.clone();
        match dialog {
            SftpDialog::NewFolder { remote, name } => match valid_entry_name(&name) {
                None => self.toast(ctx, "The name is not valid.", false),
                Some(n) if remote => {
                    self.sftp_op(ctx, SftpCommand::Mkdir(join_remote(&remote_dir, &n)))
                }
                Some(n) => match std::fs::create_dir(local_dir.join(&n)) {
                    Ok(()) => self.refresh_local(),
                    Err(e) => self.toast(
                        ctx,
                        format!("Could not create the folder: {}", portius_ssh::io_text(&e)),
                        false,
                    ),
                },
            },
            SftpDialog::Rename { remote, from, to } => match valid_entry_name(&to) {
                None => self.toast(ctx, "The name is not valid.", false),
                Some(n) if n == from => {}
                Some(n) if remote => self.sftp_op(
                    ctx,
                    SftpCommand::Rename {
                        from: join_remote(&remote_dir, &from),
                        to: join_remote(&remote_dir, &n),
                    },
                ),
                Some(n) => match std::fs::rename(local_dir.join(&from), local_dir.join(&n)) {
                    Ok(()) => self.refresh_local(),
                    Err(e) => self.toast(
                        ctx,
                        format!("Renaming failed: {}", portius_ssh::io_text(&e)),
                        false,
                    ),
                },
            },
            SftpDialog::Delete { remote, name, dir } => {
                if remote {
                    self.sftp_op(
                        ctx,
                        SftpCommand::Remove {
                            path: join_remote(&remote_dir, &name),
                            dir,
                        },
                    );
                } else {
                    let p = local_dir.join(&name);
                    let r = if dir {
                        std::fs::remove_dir_all(&p)
                    } else {
                        std::fs::remove_file(&p)
                    };
                    match r {
                        Ok(()) => self.refresh_local(),
                        Err(e) => self.toast(
                            ctx,
                            format!("Deleting failed: {}", portius_ssh::io_text(&e)),
                            false,
                        ),
                    }
                }
            }
            SftpDialog::Chmod { name, mode, .. } => match parse_mode(&mode) {
                Some(m) => self.sftp_op(
                    ctx,
                    SftpCommand::Chmod {
                        path: join_remote(&remote_dir, &name),
                        mode: m,
                    },
                ),
                None => self.toast(
                    ctx,
                    "Please enter permissions as an octal number like 644.",
                    false,
                ),
            },
            SftpDialog::Overwrite { upload, name } => self.start_transfer(ctx, upload, &name),
            SftpDialog::UploadEdited { edit } => self.upload_edit(ctx, edit, true),
            SftpDialog::Conflict { edit } => self.upload_edit(ctx, edit, false),
            SftpDialog::LeaveEdits { .. } => self.upload_all_edits(ctx),
        }
    }

    /// A change on the server (folder, rename, delete, permissions).
    fn sftp_op(&mut self, ctx: &egui::Context, cmd: SftpCommand) {
        if !self.sftp_send(cmd) {
            self.toast(ctx, "Not connected to the server.", false);
        }
    }
}

/// A row in the file manager. Folders can be dragged like files.
fn file_row(
    ui: &mut egui::Ui,
    remote: bool,
    name: &str,
    dir: bool,
    size: &str,
    extra: &str,
    selected: bool,
) -> egui::Response {
    let (rect, resp) =
        ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click_and_drag());
    if resp.drag_started() {
        resp.dnd_set_drag_payload(DragItem {
            remote,
            name: name.to_string(),
        });
    }
    let h = anim::hover(ui.ctx(), resp.id, resp.hovered());
    let bg = if selected {
        theme::selected()
    } else {
        anim::lerp_color(Color32::TRANSPARENT, theme::card_hover(), h)
    };
    let p = ui.painter();
    p.rect_filled(rect, 6.0, bg);
    let icon = if dir { Icon::Folder } else { Icon::File };
    let color = if dir { theme::accent() } else { theme::muted() };
    icons::paint(
        p,
        icons::square(pos2(rect.min.x + 16.0, rect.center().y), 16.0),
        icon,
        color,
        bg,
    );
    let right_w = 190.0;
    let shown = widgets::elide(
        ui,
        name,
        FontId::proportional(14.0),
        (rect.width() - 40.0 - right_w).max(20.0),
    );
    p.text(
        pos2(rect.min.x + 34.0, rect.center().y),
        Align2::LEFT_CENTER,
        shown,
        FontId::proportional(14.0),
        theme::text(),
    );
    p.text(
        pos2(rect.max.x - 10.0, rect.center().y),
        Align2::RIGHT_CENTER,
        size,
        FontId::proportional(12.5),
        theme::muted(),
    );
    if !extra.is_empty() {
        p.text(
            pos2(rect.max.x - 90.0, rect.center().y),
            Align2::RIGHT_CENTER,
            extra,
            FontId::monospace(11.5),
            theme::muted(),
        );
    }
    widgets::describe_toggle(&resp, name, selected);
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_is_shown_as_tilde_and_read_back() {
        let home = Path::new("C:\\Users\\someone");
        assert_eq!(display_local(home, Some(home)), "~");
        assert_eq!(
            display_local(&home.join("Downloads"), Some(home)),
            format!("{}Downloads", crate::platform::TILDE)
        );
        assert_eq!(display_local(Path::new("D:\\data"), Some(home)), "D:\\data");
        assert_eq!(
            parse_local("~\\Downloads", Some(home)),
            home.join("Downloads")
        );
        assert_eq!(parse_local("~", Some(home)), home.to_path_buf());
        assert_eq!(
            parse_local(" \"D:\\x\" ", Some(home)),
            PathBuf::from("D:\\x")
        );
    }

    #[test]
    fn sizes_are_human_readable() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(5 * 1024 * 1024), "5.0 MB");
    }

    #[test]
    fn modes_are_octal_only() {
        assert_eq!(parse_mode("755"), Some(0o755));
        assert_eq!(parse_mode("0644"), Some(0o644));
        assert_eq!(parse_mode("888"), None);
        assert_eq!(parse_mode("rwx"), None);
        assert_eq!(parse_mode("77777"), None);
        assert_eq!(parse_mode(""), None);
    }

    #[test]
    fn entry_names_cannot_escape_the_folder() {
        assert_eq!(valid_entry_name(" new "), Some("new".into()));
        for bad in ["", ".", "..", "../x", "a/b", "a\\b", "x\ny"] {
            assert_eq!(valid_entry_name(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn local_listing_sorts_folders_first_and_hides_dotfiles() {
        let dir = std::env::temp_dir().join(format!("portius-sftp-test-{}", Id::new().as_str()));
        std::fs::create_dir_all(dir.join("Zfolder")).unwrap();
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        std::fs::write(dir.join(".hidden"), "x").unwrap();
        let (v, _) = read_local(&dir, false).unwrap();
        let names: Vec<_> = v.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["Zfolder", "a.txt"]);
        assert_eq!(read_local(&dir, true).unwrap().0.len(), 3);
        assert!(read_local(&dir.join("missing"), false).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_huge_folder_shows_its_first_entries_and_says_so() {
        let dir = std::env::temp_dir().join(format!("portius-sftp-test-{}", Id::new().as_str()));
        std::fs::create_dir_all(dir.join("zz folder")).unwrap();
        for i in 0..9 {
            std::fs::write(dir.join(format!("a{i}.txt")), "x").unwrap();
        }
        let (v, total) = read_local_at_most(&dir, false, 3).unwrap();
        let names: Vec<_> = v.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["zz folder", "a0.txt", "a1.txt"], "sorted, then cut");
        assert_eq!(total, 10);
        assert_eq!(
            cut_note(20_000, 25_000).as_deref(),
            Some("Showing the first 20,000 of 25,000 entries.")
        );
        assert_eq!(cut_note(10, 10), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
