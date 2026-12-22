//! Serial connection, looking like an SSH session from outside.
//!
//! Three threads: read (opens and configures the port), write, and commands from the UI.
//! A shared stop event cancels hanging operations (e.g. when the device never sets
//! CTS with RTS/CTS). `Closed` only arrives once the port is closed again. What the
//! operating system does lives in `windows.rs` and `unix.rs`.

use portius_core::model::SerialSettings;
use portius_ssh::{SessionCommand, SessionEvent, SessionHandle};
use std::cmp::Ordering;
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

#[cfg_attr(windows, path = "serial/windows.rs")]
#[cfg_attr(unix, path = "serial/unix.rs")]
mod sys;

pub use sys::{EXAMPLE, NONE_FOUND, normalize_port};
use sys::{Event, Port, error_message, open, read_some, write_some};
/// Allowed baud rates (what common drivers and USB adapters can handle).
pub const BAUD_RANGE: RangeInclusive<u32> = 50..=4_000_000;
pub const DATA_BITS_RANGE: RangeInclusive<u8> = 5..=8;

/// How often the write thread checks the stop signal when there is no input.
const WRITE_POLL: Duration = Duration::from_millis(100);
const READ_BUF: usize = 4096;

/// Checks all settings. Returns the cleaned port name
/// or an error message for the UI.
pub fn validate(s: &SerialSettings) -> Result<String, String> {
    let port = normalize_port(&s.port)?;
    if !BAUD_RANGE.contains(&s.baud) {
        return Err(format!(
            "Baud rate {} is not supported (allowed: {} to {}).",
            s.baud,
            BAUD_RANGE.start(),
            BAUD_RANGE.end()
        ));
    }
    if !DATA_BITS_RANGE.contains(&s.data_bits) {
        return Err(format!(
            "{} data bits are not possible (allowed: {} to {}).",
            s.data_bits,
            DATA_BITS_RANGE.start(),
            DATA_BITS_RANGE.end()
        ));
    }
    if !matches!(s.stop_bits, 1 | 2) {
        return Err(format!(
            "{} stop bits are not possible (allowed: 1 or 2).",
            s.stop_bits
        ));
    }
    Ok(port)
}

/// Where an error happened; decides the message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Open,
    Configure,
    Read,
    Write,
}

fn internal(e: impl std::fmt::Display) -> String {
    format!("Internal error: {e}")
}

fn internal_code(code: u32) -> String {
    internal(std::io::Error::from_raw_os_error(code as i32))
}

/// Compares names the way a person counts: COM2 before COM10.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut x = a.chars().peekable();
    let mut y = b.chars().peekable();
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            // Equal except for case or leading zeros:
            // still a fixed order
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let n = take_digits(&mut x);
                let m = take_digits(&mut y);
                let (n, m) = (n.trim_start_matches('0'), m.trim_start_matches('0'));
                let ord = n.len().cmp(&m.len()).then_with(|| n.cmp(m));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(c), Some(d)) => {
                let ord = c.to_ascii_lowercase().cmp(&d.to_ascii_lowercase());
                if ord != Ordering::Equal {
                    return ord;
                }
                x.next();
                y.next();
            }
        }
    }
}

fn take_digits(it: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut s = String::new();
    while let Some(c) = it.next_if(char::is_ascii_digit) {
        s.push(c);
    }
    s
}

/// Sorts naturally and removes duplicate entries.
fn sort_ports(ports: &mut Vec<String>) {
    ports.sort_by(|a, b| natural_cmp(a, b));
    ports.dedup();
}

/// The present ports, sorted naturally (COM2 before COM10). Opens none of
/// them. Names [`spawn_serial`] could not open are left out.
#[allow(dead_code)] // The UI does not wire up the serial connection yet
pub fn list_ports() -> Vec<String> {
    let mut ports: Vec<String> = sys::raw_ports()
        .iter()
        .filter_map(|p| normalize_port(p).ok())
        .collect();
    sort_ports(&mut ports);
    ports
}

/// What all threads of a session share.
struct Shared {
    /// Set means: end the session, cancel hanging I/O.
    stop: Event,
    /// First error of the write thread
    error: Mutex<Option<String>>,
}

impl Shared {
    fn fail(&self, msg: String) {
        let mut slot = self.error.lock().unwrap_or_else(|p| p.into_inner());
        slot.get_or_insert(msg);
        drop(slot);
        self.stop.set();
    }

    fn take_error(&self) -> Option<String> {
        self.error.lock().unwrap_or_else(|p| p.into_inner()).take()
    }
}

/// Event channel to the UI that wakes it after every event.
#[derive(Clone)]
struct Sink {
    tx: mpsc::Sender<SessionEvent>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Sink {
    fn send(&self, ev: SessionEvent) {
        if self.tx.send(ev).is_ok() {
            (self.wake)();
        }
    }
}

/// Opens the port and starts the session. Returns at once; the
/// opening itself runs in the background (some Bluetooth ports take
/// seconds). Errors, including invalid settings, arrive as
/// `Closed(Some(..))`. `Resize` is ignored.
#[allow(dead_code)] // The UI does not wire up the serial connection yet
pub fn spawn_serial(settings: &SerialSettings, wake: Arc<dyn Fn() + Send + Sync>) -> SessionHandle {
    let settings = settings.clone();
    start(
        move || {
            // Check first, then open: never open a free-form path
            let name = validate(&settings)?;
            let port = open(&name, &settings)?;
            Ok((port, name))
        },
        wake,
    )
}

/// Shared start for real ports and tests: `open` returns the handle
/// and the name for messages.
fn start(
    open: impl FnOnce() -> Result<(Port, String), String> + Send + 'static,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> SessionHandle {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel::<SessionCommand>();
    let (ev_tx, ev_rx) = mpsc::channel::<SessionEvent>();
    let sink = Sink { tx: ev_tx, wake };
    let thread_sink = sink.clone();
    let spawned = std::thread::Builder::new()
        .name("serial-read".into())
        .spawn(move || {
            let result = open().and_then(|(port, name)| run(port, &name, cmd_rx, &thread_sink));
            thread_sink.send(SessionEvent::Closed(result.err()));
        });
    if let Err(e) = spawned {
        sink.send(SessionEvent::Closed(Some(internal(e))));
    }
    SessionHandle {
        commands: cmd_tx,
        events: ev_rx,
    }
}

/// Runs on the read thread until the session ends. The port is closed when
/// this function returns.
fn run(
    port: Port,
    name: &str,
    commands: tokio::sync::mpsc::UnboundedReceiver<SessionCommand>,
    sink: &Sink,
) -> Result<(), String> {
    let port = Arc::new(port);
    let shared = Arc::new(Shared {
        stop: Event::new().map_err(internal_code)?,
        error: Mutex::new(None),
    });
    let read_event = Event::new().map_err(internal_code)?;
    let write_event = Event::new().map_err(internal_code)?;

    let (write_tx, write_rx) = mpsc::channel::<Vec<u8>>();
    let writer = {
        let (port, shared, name) = (port.clone(), shared.clone(), name.to_string());
        std::thread::Builder::new()
            .name("serial-write".into())
            .spawn(move || write_loop(&port, &write_event, &shared, &write_rx, &name))
            .map_err(internal)?
    };
    let forwarder = {
        let shared = shared.clone();
        std::thread::Builder::new()
            .name("serial-input".into())
            .spawn(move || forward(commands, &write_tx, &shared))
    };

    let result = match forwarder {
        Ok(_) => {
            sink.send(SessionEvent::Connected);
            read_loop(&port, &read_event, &shared, name, sink)
        }
        Err(e) => Err(internal(e)),
    };

    // End the write thread (this also cancels a hanging write)
    // and wait, so the port is really closed before `Closed` arrives.
    shared.stop.set();
    let _ = writer.join();
    drop(port);
    result?;
    match shared.take_error() {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

fn read_loop(
    port: &Port,
    event: &Event,
    shared: &Shared,
    name: &str,
    sink: &Sink,
) -> Result<(), String> {
    let mut buf = vec![0u8; READ_BUF];
    loop {
        if shared.stop.is_set() {
            return Ok(());
        }
        match read_some(port, event, &shared.stop, &mut buf) {
            // Timeout without data: just check whether to stop
            Ok(0) => {}
            Ok(n) => {
                let n = (n as usize).min(buf.len());
                sink.send(SessionEvent::Data(buf[..n].to_vec()));
            }
            Err(_) if shared.stop.is_set() => return Ok(()),
            Err(code) => return Err(error_message(name, Step::Read, code)),
        }
    }
}

fn write_loop(
    port: &Port,
    event: &Event,
    shared: &Shared,
    input: &mpsc::Receiver<Vec<u8>>,
    name: &str,
) {
    loop {
        if shared.stop.is_set() {
            return;
        }
        let bytes = match input.recv_timeout(WRITE_POLL) {
            Ok(b) => b,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        };
        let mut rest = &bytes[..];
        while !rest.is_empty() {
            match write_some(port, event, &shared.stop, rest) {
                Ok(n) => {
                    rest = &rest[(n as usize).min(rest.len())..];
                    if n == 0 {
                        // Should not happen without a time limit; do not spin
                        if shared.stop.is_set() {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
                Err(_) if shared.stop.is_set() => return,
                Err(code) => {
                    shared.fail(error_message(name, Step::Write, code));
                    return;
                }
            }
        }
    }
}

/// Takes the commands from the UI. Ends on `Close` or when the UI
/// drops the session, and then sets the stop signal.
fn forward(
    mut commands: tokio::sync::mpsc::UnboundedReceiver<SessionCommand>,
    write: &mpsc::Sender<Vec<u8>>,
    shared: &Shared,
) {
    while let Some(cmd) = commands.blocking_recv() {
        match cmd {
            SessionCommand::Input(bytes) => {
                if write.send(bytes).is_err() {
                    break; // write thread is already done
                }
            }
            // A serial line has no window size
            SessionCommand::Resize { .. } | SessionCommand::Stats => {}
            SessionCommand::Close => break,
        }
    }
    shared.stop.set();
}

#[cfg(test)]
mod tests {
    use super::sys::tests::{BAD_PORTS, LOST, PORT, pipe_pair, port_exists};
    use super::*;
    use std::io::{Read, Write};
    use std::time::Instant;

    fn settings(port: &str) -> SerialSettings {
        SerialSettings {
            port: port.into(),
            ..Default::default()
        }
    }

    #[test]
    fn baud_limits() {
        for baud in [50, 9600, 115_200, 4_000_000] {
            assert!(
                validate(&SerialSettings {
                    baud,
                    ..settings(PORT)
                })
                .is_ok()
            );
        }
        for baud in [0, 49, 4_000_001, u32::MAX] {
            let e = validate(&SerialSettings {
                baud,
                ..settings(PORT)
            })
            .unwrap_err();
            assert!(e.contains("Baud rate"), "{e}");
        }
    }

    #[test]
    fn data_and_stop_bit_limits() {
        for data_bits in 5..=8 {
            assert!(
                validate(&SerialSettings {
                    data_bits,
                    ..settings(PORT)
                })
                .is_ok()
            );
        }
        for data_bits in [0, 4, 9, 255] {
            let e = validate(&SerialSettings {
                data_bits,
                ..settings(PORT)
            })
            .unwrap_err();
            assert!(e.contains("data bits"), "{e}");
        }
        for stop_bits in [0, 3, 255] {
            let e = validate(&SerialSettings {
                stop_bits,
                ..settings(PORT)
            })
            .unwrap_err();
            assert!(e.contains("stop bits"), "{e}");
        }
    }

    #[test]
    fn natural_sort() {
        let mut v: Vec<String> = ["COM10", "COM2", "COM1", "com3", "COM22", "COM2", "COM100"]
            .map(String::from)
            .to_vec();
        sort_ports(&mut v);
        assert_eq!(v, ["COM1", "COM2", "com3", "COM10", "COM22", "COM100"]);
        assert_eq!(natural_cmp("COM9", "COM10"), Ordering::Less);
        assert_eq!(natural_cmp("COM10", "COM9"), Ordering::Greater);
        assert_eq!(natural_cmp("COM1", "COM1"), Ordering::Equal);
        assert_ne!(natural_cmp("COM01", "COM1"), Ordering::Equal);
        assert_eq!(natural_cmp("A", "AB"), Ordering::Less);
        assert_eq!(natural_cmp("", "COM1"), Ordering::Less);
    }

    #[test]
    fn listed_ports_can_be_opened_by_name() {
        let ports = list_ports();
        for p in &ports {
            assert_eq!(normalize_port(p).as_deref(), Ok(p.as_str()));
        }
        let mut sorted = ports.clone();
        sort_ports(&mut sorted);
        assert_eq!(ports, sorted);
    }

    /// Waits for the `Closed` event and returns all events before it.
    fn wait_closed(
        h: &SessionHandle,
        wakes: &mpsc::Receiver<()>,
        limit: Duration,
    ) -> (Vec<SessionEvent>, Option<Option<String>>) {
        let deadline = Instant::now() + limit;
        let mut seen = Vec::new();
        while Instant::now() < deadline {
            let _ = wakes.recv_timeout(Duration::from_millis(50));
            while let Ok(ev) = h.events.try_recv() {
                if let SessionEvent::Closed(e) = ev {
                    return (seen, Some(e));
                }
                seen.push(ev);
            }
        }
        (seen, None)
    }

    fn waker() -> (Arc<dyn Fn() + Send + Sync>, mpsc::Receiver<()>) {
        let (tx, rx) = mpsc::channel::<()>();
        (
            Arc::new(move || {
                let _ = tx.send(());
            }),
            rx,
        )
    }

    #[test]
    fn missing_port_closes_quickly_with_message() {
        let name = PORT;
        if list_ports().iter().any(|p| p == name) || port_exists(name) {
            return; // the port exists here: do not touch it
        }
        let (wake, wakes) = waker();
        let started = Instant::now();
        let h = spawn_serial(&settings(name), wake);
        let (seen, closed) = wait_closed(&h, &wakes, Duration::from_secs(5));
        assert_eq!(closed, Some(Some(format!("{PORT} does not exist."))));
        assert!(
            !seen.iter().any(|e| matches!(e, SessionEvent::Connected)),
            "{seen:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(3));
        // commands after the end do no harm
        h.send(SessionCommand::Input(b"x".to_vec()));
        h.send(SessionCommand::Close);
    }

    #[test]
    fn invalid_settings_never_open_anything() {
        for (s, want) in [
            (settings(BAD_PORTS[0]), "is not a valid port"),
            (settings(BAD_PORTS[1]), "is not a valid port"),
            (
                SerialSettings {
                    baud: 10,
                    ..settings(PORT)
                },
                "Baud rate",
            ),
        ] {
            let (wake, wakes) = waker();
            let h = spawn_serial(&s, wake);
            let (_, closed) = wait_closed(&h, &wakes, Duration::from_secs(5));
            let msg = closed.flatten().expect("error message expected");
            assert!(msg.contains(want), "{msg}");
        }
    }

    fn collect_data(
        h: &SessionHandle,
        wakes: &mpsc::Receiver<()>,
        want: &[u8],
        connected: &mut bool,
    ) -> Vec<u8> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut got = Vec::new();
        while Instant::now() < deadline && got.len() < want.len() {
            let _ = wakes.recv_timeout(Duration::from_millis(50));
            while let Ok(ev) = h.events.try_recv() {
                match ev {
                    SessionEvent::Connected => *connected = true,
                    SessionEvent::Data(d) => got.extend_from_slice(&d),
                    other => panic!("unexpected: {other:?}"),
                }
            }
        }
        got
    }

    #[test]
    fn session_reads_writes_and_closes_cleanly() {
        let (mut server, client) = pipe_pair("rw");
        let (wake, wakes) = waker();
        let h = start(move || Ok((client, "TEST".into())), wake);

        server.write_all(b"hello").unwrap();
        let mut connected = false;
        let got = collect_data(&h, &wakes, b"hello", &mut connected);
        assert!(connected, "Connected missing");
        assert_eq!(got, b"hello");

        h.send(SessionCommand::Resize { cols: 80, rows: 24 });
        h.send(SessionCommand::Input(b"world".to_vec()));
        let (tx, rx) = mpsc::channel();
        let mut reader = server.try_clone().unwrap();
        std::thread::spawn(move || {
            let mut buf = [0u8; 5];
            let _ = tx.send(reader.read_exact(&mut buf).map(|_| buf));
        });
        let echoed = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("input did not arrive");
        assert_eq!(&echoed.unwrap(), b"world");

        // Close cancels the hanging read (a pipe has no time limit)
        let t = Instant::now();
        h.send(SessionCommand::Close);
        let (_, closed) = wait_closed(&h, &wakes, Duration::from_secs(5));
        assert_eq!(closed, Some(None));
        assert!(t.elapsed() < Duration::from_secs(2));
        // port is closed: the other side sees the end
        let mut rest = Vec::new();
        assert_eq!(
            server
                .read_to_end(&mut rest)
                .map(|_| rest.len())
                .unwrap_or(0),
            0
        );
    }

    #[test]
    fn dropping_the_handle_ends_the_session() {
        let (mut server, client) = pipe_pair("drop");
        let (wake, _wakes) = waker();
        let h = start(move || Ok((client, "TEST".into())), wake);
        drop(h);
        // Without a UI the session ends and closes the port
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut rest = Vec::new();
            let _ = tx.send(server.read_to_end(&mut rest).map(|_| rest.len()));
        });
        let res = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("port stayed open");
        assert!(res.map(|n| n == 0).unwrap_or(true));
    }

    #[test]
    fn broken_line_reports_error() {
        let (server, client) = pipe_pair("broken");
        let (wake, wakes) = waker();
        let h = start(move || Ok((client, "TEST".into())), wake);
        drop(server);
        let (_, closed) = wait_closed(&h, &wakes, Duration::from_secs(5));
        let msg = closed.flatten().expect("error message expected");
        assert!(msg.starts_with(LOST), "{msg}");
    }
}
