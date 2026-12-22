//! Local terminal over ConPTY or a Unix pty, looking like an SSH session from
//! outside (`SessionCommand` in, `SessionEvent` out). Only fixed, known programs are
//! started, never a free-form command.

use alacritty_terminal::event::{OnResize, WindowSize};
use alacritty_terminal::tty::{self, ChildEvent, EventedPty, EventedReadWrite, Options, Shell};
use polling::{Event, Events, PollMode, Poller};
use portius_ssh::{SessionCommand, SessionEvent, SessionHandle};
use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::sync::Arc;
use std::sync::mpsc;

#[cfg(windows)]
use tty::{PTY_CHILD_EVENT_TOKEN, PTY_READ_WRITE_TOKEN};
// alacritty_terminal keeps them to itself on Unix
#[cfg(unix)]
const PTY_READ_WRITE_TOKEN: usize = 0;
#[cfg(unix)]
const PTY_CHILD_EVENT_TOKEN: usize = 1;

/// The offered shells: (key in the settings, display name, short name).
/// The first one is the default.
#[cfg(windows)]
pub const SHELLS: [(&str, &str, &str); 4] = [
    ("powershell", "Windows PowerShell", "PowerShell"),
    ("pwsh", "PowerShell 7", "PowerShell 7"),
    ("cmd", "Command Prompt (cmd)", "cmd"),
    ("wsl", "WSL (default distribution)", "WSL"),
];
#[cfg(unix)]
pub const SHELLS: [(&str, &str, &str); 4] = [
    ("default", "Default shell", "Default"),
    ("bash", "bash", "bash"),
    ("zsh", "zsh", "zsh"),
    ("fish", "fish", "fish"),
];

/// Program and arguments for a key from [`SHELLS`]. Anything unknown is the
/// login shell of the user.
#[cfg(unix)]
pub fn shell_command(key: &str) -> (String, Vec<String>) {
    let program = match key {
        "bash" | "zsh" | "fish" => key.to_string(),
        _ => std::env::var("SHELL")
            .ok()
            .filter(|s| s.starts_with('/') && std::path::Path::new(s).is_file())
            .unwrap_or_else(|| "/bin/sh".into()),
    };
    // Apps on macOS start with a bare PATH, only a login shell sets it up
    let args = if cfg!(target_os = "macos") {
        vec!["-l".into()]
    } else {
        vec![]
    };
    (program, args)
}

/// Program and arguments for a key from [`SHELLS`]. Anything unknown
/// falls back to Windows PowerShell.
#[cfg(windows)]
pub fn shell_command(key: &str) -> (String, Vec<String>) {
    match key {
        "pwsh" => ("pwsh.exe".into(), vec!["-NoLogo".into()]),
        "cmd" => ("cmd.exe".into(), vec![]),
        "wsl" => ("wsl.exe".into(), vec!["~".into()]),
        _ => ("powershell.exe".into(), vec!["-NoLogo".into()]),
    }
}

pub fn shell_label(key: &str) -> &'static str {
    SHELLS
        .iter()
        .find(|(k, ..)| *k == key)
        .map(|(_, l, _)| *l)
        .unwrap_or(SHELLS[0].1)
}

fn size(cols: u32, rows: u32) -> WindowSize {
    WindowSize {
        num_lines: rows.clamp(1, u16::MAX as u32) as u16,
        num_cols: cols.clamp(2, u16::MAX as u32) as u16,
        cell_width: 8,
        cell_height: 16,
    }
}

/// Starts the shell. Errors (program missing) arrive as `Closed` with a message.
pub fn spawn_local(
    shell_key: &str,
    cols: u32,
    rows: u32,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> SessionHandle {
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<SessionCommand>();
    let (ev_tx, ev_rx) = mpsc::channel::<SessionEvent>();
    let send = {
        let wake = wake.clone();
        move |tx: &mpsc::Sender<SessionEvent>, ev: SessionEvent| {
            if tx.send(ev).is_ok() {
                wake();
            }
        }
    };

    let (program, args) = shell_command(shell_key);
    let label = shell_label(shell_key);
    let options = Options {
        shell: Some(Shell::new(program, args)),
        working_directory: std::env::home_dir(),
        drain_on_exit: true,
        env: HashMap::from([("TERM".to_string(), "xterm-256color".to_string())]),
        #[cfg(windows)]
        escape_args: true,
    };
    let pty = match tty::new(&options, size(cols, rows), 0) {
        Ok(p) => p,
        Err(e) => {
            send(
                &ev_tx,
                SessionEvent::Closed(Some(format!("{label} could not be started: {e}"))),
            );
            return SessionHandle {
                commands: cmd_tx,
                events: ev_rx,
            };
        }
    };
    let poller = match Poller::new() {
        Ok(p) => Arc::new(p),
        Err(e) => {
            send(
                &ev_tx,
                SessionEvent::Closed(Some(format!("Internal error: {e}"))),
            );
            return SessionHandle {
                commands: cmd_tx,
                events: ev_rx,
            };
        }
    };

    // The PTY thread blocks in the poller: commands come through a separate channel,
    // then the poller is woken.
    let (in_tx, in_rx) = mpsc::channel::<SessionCommand>();
    {
        let poller = poller.clone();
        std::thread::Builder::new()
            .name("local-pty-input".into())
            .spawn(move || {
                while let Some(cmd) = cmd_rx.blocking_recv() {
                    let close = matches!(cmd, SessionCommand::Close);
                    if in_tx.send(cmd).is_err() {
                        break;
                    }
                    let _ = poller.notify();
                    if close {
                        break;
                    }
                }
                // UI gone: let the loop end
                let _ = in_tx.send(SessionCommand::Close);
                let _ = poller.notify();
            })
            .ok();
    }

    let tx = ev_tx.clone();
    std::thread::Builder::new()
        .name("local-pty".into())
        .spawn(move || {
            send(&tx, SessionEvent::Connected);
            let result = run(pty, &poller, &in_rx, &|ev| send(&tx, ev));
            send(&tx, SessionEvent::Closed(result.err()));
        })
        .ok();

    SessionHandle {
        commands: cmd_tx,
        events: ev_rx,
    }
}

fn run(
    mut pty: tty::Pty,
    poller: &Arc<Poller>,
    commands: &mpsc::Receiver<SessionCommand>,
    send: &dyn Fn(SessionEvent),
) -> Result<(), String> {
    let mut interest = Event::readable(0);
    // SAFETY: The poller outlives the registration; it is deregistered below.
    unsafe { pty.register(poller, interest, PollMode::Level) }
        .map_err(|e| format!("Internal error: {e}"))?;
    let mut events = Events::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut pending: Vec<u8> = Vec::new();
    let result = 'outer: loop {
        events.clear();
        if let Err(e) = poller.wait(&mut events, None)
            && e.kind() != ErrorKind::Interrupted
        {
            break Err(format!("Internal error: {e}"));
        }
        loop {
            match commands.try_recv() {
                Ok(SessionCommand::Input(bytes)) => pending.extend_from_slice(&bytes),
                Ok(SessionCommand::Resize { cols, rows }) => pty.on_resize(size(cols, rows)),
                Ok(SessionCommand::Stats) => {}
                Ok(SessionCommand::Close) | Err(mpsc::TryRecvError::Disconnected) => {
                    break 'outer Ok(());
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        for ev in events.iter() {
            match ev.key {
                PTY_CHILD_EVENT_TOKEN => {
                    if let Some(ChildEvent::Exited(status)) = pty.next_child_event() {
                        drain(&mut pty, &mut buf, send);
                        if let Some(code) = status.and_then(|s| s.code()) {
                            send(SessionEvent::ExitStatus(code as u32));
                        }
                        break 'outer Ok(());
                    }
                }
                PTY_READ_WRITE_TOKEN if !ev.is_interrupt() => {
                    if ev.readable
                        && let Err(e) = read_some(&mut pty, &mut buf, send)
                    {
                        break 'outer Err(format!("Read failed: {e}"));
                    }
                }
                _ => {}
            }
        }
        if !pending.is_empty() {
            match pty.writer().write(&pending) {
                Ok(n) => {
                    pending.drain(..n);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => break Err(format!("Write failed: {e}")),
            }
        }
        let needs_write = !pending.is_empty();
        if needs_write != interest.writable {
            interest.writable = needs_write;
            let _ = pty.reregister(poller, interest, PollMode::Level);
        }
    };
    let _ = pty.deregister(poller);
    result
}

/// Reads until nothing is left for now.
fn read_some(
    pty: &mut tty::Pty,
    buf: &mut [u8],
    send: &dyn Fn(SessionEvent),
) -> std::io::Result<()> {
    loop {
        match pty.reader().read(buf) {
            Ok(0) => return Ok(()),
            Ok(n) => send(SessionEvent::Data(buf[..n].to_vec())),
            Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(()),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            // Linux reports the end of the shell like this; its exit follows
            #[cfg(unix)]
            Err(e) if e.raw_os_error() == Some(rustix::io::Errno::IO.raw_os_error()) => {
                return Ok(());
            }
            Err(e) => return Err(e),
        }
    }
}

/// Output often still arrives after the program ends: keep reading briefly.
fn drain(pty: &mut tty::Pty, buf: &mut [u8], send: &dyn Fn(SessionEvent)) {
    for _ in 0..5 {
        let _ = read_some(pty, buf, send);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn only_known_shells_are_started() {
        assert_eq!(shell_command("cmd").0, "cmd.exe");
        assert_eq!(shell_command("wsl").0, "wsl.exe");
        assert_eq!(shell_command("pwsh").0, "pwsh.exe");
        // Anything unknown (even an injected command) becomes PowerShell
        assert_eq!(shell_command("").0, "powershell.exe");
        assert_eq!(shell_command("calc.exe & del *").0, "powershell.exe");
        assert_eq!(shell_label("unknown"), "Windows PowerShell");
    }

    #[test]
    fn size_is_clamped() {
        let s = size(0, 0);
        assert_eq!((s.num_cols, s.num_lines), (2, 1));
        let s = size(u32::MAX, u32::MAX);
        assert_eq!((s.num_cols, s.num_lines), (u16::MAX, u16::MAX));
    }

    #[test]
    #[cfg(windows)]
    fn cmd_runs_and_echoes() {
        let (tx, rx) = mpsc::channel::<()>();
        let h = spawn_local(
            "cmd",
            80,
            24,
            Arc::new(move || {
                let _ = tx.send(());
            }),
        );
        let mut out = String::new();
        let mut closed = None;
        let pump = |out: &mut String, closed: &mut Option<Option<String>>| {
            let _ = rx.recv_timeout(std::time::Duration::from_millis(200));
            while let Ok(ev) = h.events.try_recv() {
                match ev {
                    SessionEvent::Data(d) => out.push_str(&String::from_utf8_lossy(&d)),
                    SessionEvent::Closed(e) => *closed = Some(e),
                    _ => {}
                }
            }
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        // Wait until cmd is ready (prompt with ">")
        while std::time::Instant::now() < deadline && !out.contains('>') {
            pump(&mut out, &mut closed);
        }
        h.send(SessionCommand::Input(
            b"echo SHEASE-LOCAL-%NUMBER_OF_PROCESSORS%X\r".to_vec(),
        ));
        // Expanded means: a digit follows the marker, not "%"
        let done = |o: &str| {
            o.match_indices("SHEASE-LOCAL-")
                .any(|(i, m)| o[i + m.len()..].starts_with(|c: char| c.is_ascii_digit()))
        };
        while std::time::Instant::now() < deadline && !done(&out) {
            pump(&mut out, &mut closed);
        }
        assert!(done(&out), "output: {out:?}");
        h.send(SessionCommand::Input(b"exit\r".to_vec()));
        while std::time::Instant::now() < deadline && closed.is_none() {
            pump(&mut out, &mut closed);
        }
        assert_eq!(closed, Some(None), "clean exit");
    }

    /// Starts a shell, sends a line, collects output until `done` or the end.
    fn run_shell(
        key: &str,
        line: &[u8],
        done: impl Fn(&str) -> bool,
    ) -> (String, Option<Option<String>>) {
        let (tx, rx) = mpsc::channel::<()>();
        let h = spawn_local(
            key,
            100,
            30,
            Arc::new(move || {
                let _ = tx.send(());
            }),
        );
        let mut out = String::new();
        let mut closed = None;
        let mut sent = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while std::time::Instant::now() < deadline && closed.is_none() && !done(&out) {
            let _ = rx.recv_timeout(std::time::Duration::from_millis(200));
            while let Ok(ev) = h.events.try_recv() {
                match ev {
                    SessionEvent::Data(d) => out.push_str(&String::from_utf8_lossy(&d)),
                    SessionEvent::Closed(e) => closed = Some(e),
                    _ => {}
                }
            }
            if !sent && (cfg!(unix) || out.contains('>')) {
                h.send(SessionCommand::Input(line.to_vec()));
                sent = true;
            }
        }
        h.send(SessionCommand::Close);
        (out, closed)
    }

    #[test]
    #[cfg(unix)]
    fn only_known_shells_are_started_on_unix() {
        assert_eq!(shell_command("zsh").0, "zsh");
        for key in ["", "powershell", "rm -rf /"] {
            let (program, _) = shell_command(key);
            assert!(std::path::Path::new(&program).is_file(), "{program}");
        }
        assert_eq!(shell_label("powershell"), "Default shell");
    }

    #[test]
    #[cfg(unix)]
    fn the_default_shell_runs_and_exits() {
        let (out, _) = run_shell("default", b"echo PORTIUS-$((6*7))\r", |o| {
            o.contains("PORTIUS-42")
        });
        assert!(out.contains("PORTIUS-42"), "output: {out:?}");
        let (out, closed) = run_shell("default", b"exit\r", |_| false);
        assert_eq!(closed, Some(None), "output: {out:?}");
    }

    #[test]
    #[cfg(windows)]
    fn windows_powershell_runs() {
        // Only the shell computes 6*7; the echo of the input contains "6*7"
        let (out, closed) = run_shell("powershell", b"'PS-' + (6*7)\r", |o| o.contains("PS-42"));
        assert!(out.contains("PS-42"), "output: {out:?}, end: {closed:?}");
    }

    #[test]
    fn missing_shell_gives_a_clear_message() {
        let (find, key, label) = if cfg!(windows) {
            ("where", "pwsh", "PowerShell 7")
        } else {
            ("which", "fish", "fish")
        };
        let installed = std::process::Command::new(find)
            .arg(key)
            .output()
            .is_ok_and(|o| o.status.success());
        if installed {
            return; // it exists on this machine: nothing to check
        }
        let (_, closed) = run_shell(key, b"exit\r", |_| false);
        let msg = closed.flatten().expect("error message expected");
        assert!(
            msg.contains(&format!("{label} could not be started")),
            "{msg}"
        );
    }
}
