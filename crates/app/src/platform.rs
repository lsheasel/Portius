//! What differs between Windows, Linux and macOS outside the terminal and the
//! serial ports: opening files, message boxes, the running window, a few words.

use std::path::Path;
use std::process::Command;

/// Home folder in displayed paths.
pub const TILDE: &str = if cfg!(windows) { "~\\" } else { "~/" };

/// How a vault without a master password is protected.
pub mod no_password {
    pub const SETTING: &str = if cfg!(windows) {
        "Portius asks for it at every start. Without it, the vault opens by itself, but only in your Windows account."
    } else {
        "Portius asks for it at every start. Without it, the vault opens by itself. Its key is then in a file only your user account can read."
    };
    pub const CREATE: &str = if cfg!(windows) {
        "Portius opens right away, without asking. The vault is still encrypted and only opens in your Windows account on this PC."
    } else {
        "Portius opens right away, without asking. The key of the vault is in a file next to it that only your user account can read."
    };
    pub const NOTE: &str = if cfg!(windows) {
        "Anyone who uses your Windows account can open it. You can set a password later under Settings › Security."
    } else {
        "Anyone who uses your user account can open it. You can set a password later under Settings › Security."
    };
    pub const REMOVE: &str = if cfg!(windows) {
        "The vault then opens by itself. It stays encrypted, but anyone who uses your Windows account can open it. On another PC or after reinstalling Windows it does not open, so keep a backup."
    } else {
        "The vault then opens by itself. Its key is in a file next to it, so anyone who can read your files can open it."
    };
    pub const UNREADABLE: &str = if cfg!(windows) {
        "This vault has no master password and only opens in the Windows account that created it. If you did set a password, enter it here."
    } else {
        "This vault has no master password, and its key file cannot be read. If you did set a password, enter it here."
    };
}

/// Opens a file or a checked link with the default program.
#[cfg_attr(test, allow(dead_code))]
pub fn open(what: &std::ffi::OsStr) -> std::io::Result<()> {
    let program = if cfg!(windows) {
        "explorer.exe"
    } else if cfg!(target_os = "macos") {
        "/usr/bin/open"
    } else {
        "xdg-open"
    };
    start(Command::new(program).arg(what))
}

/// Lets the user choose the program (Windows only).
pub const CAN_CHOOSE_PROGRAM: bool = cfg!(windows);

#[cfg_attr(test, allow(dead_code))]
pub fn open_with(file: &Path) -> std::io::Result<()> {
    start(
        Command::new("rundll32.exe")
            .arg("shell32.dll,OpenAs_RunDLL")
            .arg(file),
    )
}

#[cfg_attr(test, allow(dead_code))]
fn start(command: &mut Command) -> std::io::Result<()> {
    let mut child = command.spawn()?;
    // Somebody has to collect the exit status, or a zombie stays on Unix
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// A GUI app has no console: problems before the window opens go in a box.
#[cfg(windows)]
pub fn message_box(text: &str, error: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MessageBoxW,
    };
    let icon = if error {
        MB_ICONERROR
    } else {
        MB_ICONINFORMATION
    };
    let (text, title) = (wide(text), wide(portius_core::APP_NAME));
    // SAFETY: both strings are null terminated and live until the call returns
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | icon,
        )
    };
}

#[cfg(target_os = "macos")]
pub fn message_box(text: &str, _error: bool) {
    eprintln!("{text}");
    // The text is an argument, never part of the script
    let script = "on run a\ndisplay alert (item 1 of a) message (item 2 of a)\nend run";
    let _ = Command::new("/usr/bin/osascript")
        .args(["-e", script, portius_core::APP_NAME, text])
        .output();
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn message_box(text: &str, error: bool) {
    eprintln!("{text}");
    let title = format!("--title={}", portius_core::APP_NAME);
    let kind = if error { "--error" } else { "--info" };
    let zenity = Command::new("zenity")
        .args([kind, "--no-markup", &title])
        .arg(format!("--text={text}"))
        .output();
    if zenity.is_err() {
        let kind = if error { "--error" } else { "--msgbox" };
        let _ = Command::new("kdialog").args([&title, kind, text]).output();
    }
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Only Windows lets a program look for the window of another one.
#[cfg(not(windows))]
pub fn show_running_window() -> bool {
    false
}

/// Brings the window of the Portius that is already running to the front.
/// Returns `false` if there is none to be found.
#[cfg(windows)]
pub fn show_running_window() -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, GetWindowThreadProcessId, IsIconic, SW_RESTORE, SetForegroundWindow,
        ShowWindow,
    };
    let own = std::env::current_exe().ok();
    let own_name = own.as_deref().and_then(Path::file_name);
    let title = wide(portius_core::APP_NAME);
    // SAFETY: plain Win32 calls with valid, null terminated buffers; the
    // process handle is closed again
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        if hwnd.is_null() {
            return false;
        }
        // Only our own program, not e.g. an Explorer window named "Portius"
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return false;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut len) != 0;
        CloseHandle(process);
        let path = std::path::PathBuf::from(String::from_utf16_lossy(&buf[..len as usize]));
        if !ok || path.file_name() != own_name {
            return false;
        }
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        SetForegroundWindow(hwnd) != 0
    }
}
