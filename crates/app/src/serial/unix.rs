//! Serial ports on Linux and macOS: a tty in raw mode, never blocking.
//! Error codes are `errno` values.

use super::Step;
use portius_core::model::{FlowControl, Parity, SerialSettings};
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use rustix::termios::{
    ControlModes, InputModes, OptionalActions, QueueSelector, SpecialCodeIndex, Termios,
};
use std::os::fd::{AsFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub const EXAMPLE: &str = if cfg!(target_os = "macos") {
    "/dev/cu.usbserial-10"
} else {
    "/dev/ttyUSB0"
};
pub const NONE_FOUND: &str = "No serial port is visible right now.";

/// Longest wait before the threads check whether the session should end.
const WAIT: Duration = Duration::from_millis(100);

/// Checks the port and returns its path ("ttyUSB0" becomes "/dev/ttyUSB0").
/// Only names below /dev are allowed.
pub fn normalize_port(port: &str) -> Result<String, String> {
    let port = port.trim();
    if port.is_empty() {
        return Err("No port selected.".into());
    }
    let name = port.strip_prefix("/dev/").unwrap_or(port);
    let valid = name.len() <= 200
        && name.split('/').all(|part| {
            part.starts_with(|c: char| c.is_ascii_alphanumeric())
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._-:+@".contains(c))
        });
    if valid {
        Ok(format!("/dev/{name}"))
    } else {
        let shown: String = port.chars().take(40).collect();
        Err(format!(
            "\"{shown}\" is not a valid port (expected something like {EXAMPLE})."
        ))
    }
}

/// The present ports. Only reads folders, opens no port.
pub fn raw_ports() -> Vec<String> {
    let Ok(dir) = std::fs::read_dir("/dev") else {
        return Vec::new();
    };
    dir.flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| is_port(n))
        .collect()
}

fn is_port(name: &str) -> bool {
    if cfg!(target_os = "macos") {
        return name.starts_with("cu.") && name != "cu.Bluetooth-Incoming-Port";
    }
    if name.starts_with("ttyS") {
        // Linux always creates ttyS0 and so on; type 0 means there is no chip
        return std::fs::read_to_string(format!("/sys/class/tty/{name}/type"))
            .is_ok_and(|t| t.trim() != "0");
    }
    ["ttyUSB", "ttyACM", "ttyAMA", "rfcomm"]
        .iter()
        .any(|p| name.starts_with(p))
}

/// Clear message for an `errno` value.
pub fn error_message(port: &str, step: Step, code: u32) -> String {
    let e = Errno::from_raw_os_error(code as i32);
    match (step, e) {
        (Step::Open, Errno::NOENT | Errno::NXIO | Errno::NODEV) => {
            format!("{port} does not exist.")
        }
        (Step::Open, Errno::ACCESS | Errno::PERM) if cfg!(target_os = "linux") => format!(
            "No permission to use {port}. Your user has to be in the group \"dialout\" (on Arch \"uucp\")."
        ),
        (Step::Open, Errno::ACCESS | Errno::PERM) => format!("No permission to use {port}."),
        (Step::Open, Errno::BUSY) => format!("{port} is already open in another program."),
        (Step::Configure, Errno::NOTTY | Errno::NODEV) => format!("{port} is not a serial port."),
        (Step::Configure, Errno::INVAL) => format!(
            "{port} does not support these settings (baud rate, data bits, parity, stop bits or flow control)."
        ),
        (
            Step::Configure | Step::Read | Step::Write,
            Errno::IO | Errno::NXIO | Errno::NODEV | Errno::PIPE,
        ) => format!("Connection to {port} lost. Was the device unplugged?"),
        _ => {
            let os = std::io::Error::from(e);
            match step {
                Step::Open => format!("Could not open {port}: {os}"),
                Step::Configure => format!("Could not configure {port}: {os}"),
                Step::Read => format!("Reading from {port} failed: {os}"),
                Step::Write => format!("Writing to {port} failed: {os}"),
            }
        }
    }
}

fn code(e: Errno) -> u32 {
    e.raw_os_error() as u32
}

/// An open port (or a socket in tests). Closed on drop.
pub struct Port(OwnedFd);

/// A flag to stop, and what one thread waits with.
pub struct Event {
    set: AtomicBool,
    poller: polling::Poller,
}

impl Event {
    pub fn new() -> Result<Self, u32> {
        let poller = polling::Poller::new()
            .map_err(|e| e.raw_os_error().map_or(code(Errno::IO), |c| c as u32))?;
        Ok(Self {
            set: AtomicBool::new(false),
            poller,
        })
    }

    pub fn set(&self) {
        self.set.store(true, Ordering::SeqCst);
    }

    pub fn is_set(&self) -> bool {
        self.set.load(Ordering::SeqCst)
    }

    /// Waits until the port is ready, at most [`WAIT`].
    fn wait(&self, port: &Port, interest: polling::Event) -> std::io::Result<()> {
        // SAFETY: the port outlives the registration, which ends below
        unsafe { self.poller.add(&port.0, interest)? };
        let result = self.poller.wait(&mut polling::Events::new(), Some(WAIT));
        self.poller.delete(port.0.as_fd())?;
        match result {
            Err(e) if e.kind() != std::io::ErrorKind::Interrupted => Err(e),
            _ => Ok(()),
        }
    }
}

/// Reads what is there. `Ok(0)`: nothing arrived for a moment.
pub fn read_some(port: &Port, event: &Event, stop: &Event, buf: &mut [u8]) -> Result<u32, u32> {
    transfer(port, event, stop, polling::Event::readable(1), || {
        // The end of a tty means the device is gone
        match rustix::io::read(&port.0, &mut *buf)? {
            0 => Err(Errno::IO),
            n => Ok(n),
        }
    })
}

/// Writes a part. `Ok(0)`: the device throttles right now.
pub fn write_some(port: &Port, event: &Event, stop: &Event, data: &[u8]) -> Result<u32, u32> {
    transfer(port, event, stop, polling::Event::writable(1), || {
        rustix::io::write(&port.0, data)
    })
}

fn transfer(
    port: &Port,
    event: &Event,
    stop: &Event,
    interest: polling::Event,
    mut io: impl FnMut() -> rustix::io::Result<usize>,
) -> Result<u32, u32> {
    for wait in [true, false] {
        match io() {
            Ok(n) => return Ok(n as u32),
            Err(Errno::AGAIN | Errno::INTR) if wait && !stop.is_set() => event
                .wait(port, interest)
                .map_err(|e| e.raw_os_error().map_or(code(Errno::IO), |c| c as u32))?,
            Err(Errno::AGAIN | Errno::INTR) => {}
            Err(e) => return Err(code(e)),
        }
    }
    Ok(0)
}

fn configure(t: &mut Termios, s: &SerialSettings) -> rustix::io::Result<()> {
    t.make_raw();
    t.set_speed(s.baud)?;
    let c = &mut t.control_modes;
    // CLOCAL: do not wait for a modem
    *c |= ControlModes::CREAD | ControlModes::CLOCAL;
    c.remove(
        ControlModes::CSIZE
            | ControlModes::CSTOPB
            | ControlModes::PARENB
            | ControlModes::PARODD
            | ControlModes::CRTSCTS,
    );
    *c |= match s.data_bits {
        5 => ControlModes::CS5,
        6 => ControlModes::CS6,
        7 => ControlModes::CS7,
        _ => ControlModes::CS8,
    };
    if s.stop_bits == 2 {
        *c |= ControlModes::CSTOPB;
    }
    match s.parity {
        Parity::None => {}
        Parity::Even => *c |= ControlModes::PARENB,
        Parity::Odd => *c |= ControlModes::PARENB | ControlModes::PARODD,
    }
    let i = &mut t.input_modes;
    i.remove(InputModes::IXON | InputModes::IXOFF | InputModes::IXANY | InputModes::INPCK);
    if s.parity != Parity::None {
        *i |= InputModes::INPCK;
    }
    match s.flow {
        FlowControl::None => {}
        FlowControl::Hardware => t.control_modes |= ControlModes::CRTSCTS,
        FlowControl::Software => *i |= InputModes::IXON | InputModes::IXOFF,
    }
    t.special_codes[SpecialCodeIndex::VMIN] = 1;
    t.special_codes[SpecialCodeIndex::VTIME] = 0;
    Ok(())
}

/// Opens the port exclusively and configures it.
pub fn open(name: &str, settings: &SerialSettings) -> Result<Port, String> {
    let flags = OFlags::RDWR | OFlags::NOCTTY | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = rustix::fs::open(name, flags, Mode::empty())
        .map_err(|e| error_message(name, Step::Open, code(e)))?;
    let fail = |e: Errno| error_message(name, Step::Configure, code(e));
    let mut t = rustix::termios::tcgetattr(&fd).map_err(fail)?;
    rustix::termios::ioctl_tiocexcl(&fd).map_err(fail)?;
    configure(&mut t, settings).map_err(fail)?;
    rustix::termios::tcsetattr(&fd, OptionalActions::Now, &t).map_err(fail)?;
    // Discard old data in the driver
    rustix::termios::tcflush(&fd, QueueSelector::IOFlush).map_err(fail)?;
    Ok(Port(fd))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const PORT: &str = "/dev/ttyUSB250";
    pub const BAD_PORTS: [&str; 2] = ["/etc/passwd", "/dev/../etc/passwd"];
    pub const LOST: &str = "Connection to TEST lost";

    pub fn port_exists(name: &str) -> bool {
        std::path::Path::new(name).exists()
    }

    /// A socket pair stands in for the line.
    pub fn pipe_pair(_tag: &str) -> (std::fs::File, Port) {
        let (server, client) = std::os::unix::net::UnixStream::pair().unwrap();
        client.set_nonblocking(true).unwrap();
        (
            std::fs::File::from(OwnedFd::from(server)),
            Port(client.into()),
        )
    }

    fn settings() -> SerialSettings {
        SerialSettings {
            port: "ttyUSB0".into(),
            ..Default::default()
        }
    }

    #[test]
    fn port_names() {
        assert_eq!(normalize_port(" ttyUSB0 ").unwrap(), "/dev/ttyUSB0");
        assert_eq!(normalize_port("/dev/ttyACM1").unwrap(), "/dev/ttyACM1");
        assert_eq!(
            normalize_port("/dev/serial/by-id/usb-FTDI_1-if00-port0").unwrap(),
            "/dev/serial/by-id/usb-FTDI_1-if00-port0"
        );
        for bad in [
            "", "  ", "/", "/dev/", "/dev/..", "../x", "/dev//x", "a b", "a\nb", "/etc/x y",
        ] {
            assert!(normalize_port(bad).is_err(), "{bad:?}");
        }
        assert_eq!(normalize_port("/etc/passwd").ok(), None);
    }

    /// A pseudo terminal: the far end and the name of the port.
    fn tty() -> (OwnedFd, String) {
        use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
        let main = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
        grantpt(&main).unwrap();
        unlockpt(&main).unwrap();
        let name = ptsname(&main, Vec::new()).unwrap().into_string().unwrap();
        (main, normalize_port(&name).unwrap())
    }

    #[test]
    fn a_real_tty_is_configured_and_carries_data() {
        let (main, name) = tty();
        let s = SerialSettings {
            baud: 115_200,
            ..settings()
        };
        let port = open(&name, &s).unwrap();
        let t = rustix::termios::tcgetattr(&port.0).unwrap();
        assert_eq!(t.output_speed(), 115_200);
        assert!(!t.input_modes.contains(InputModes::IXON));

        let (event, stop) = (Event::new().unwrap(), Event::new().unwrap());
        let mut buf = [0u8; 16];
        assert_eq!(read_some(&port, &event, &stop, &mut buf), Ok(0), "quiet");
        rustix::io::write(&main, b"\x03hi\r").unwrap();
        // Nothing is swallowed or translated
        assert_eq!(read_some(&port, &event, &stop, &mut buf), Ok(4));
        assert_eq!(&buf[..4], b"\x03hi\r");
        assert_eq!(write_some(&port, &event, &stop, b"yo\n"), Ok(3));
        assert_eq!(rustix::io::read(&main, &mut buf).unwrap(), 3);
        assert_eq!(&buf[..3], b"yo\n");
        // Unplugged
        drop(main);
        let gone = read_some(&port, &event, &stop, &mut buf).unwrap_err();
        assert!(error_message(&name, Step::Read, gone).contains("lost"));
    }

    #[test]
    fn a_file_is_not_a_serial_port() {
        let e = open("/dev/null", &settings()).err().unwrap();
        assert!(e.contains("is not a serial port"), "{e}");
    }

    #[test]
    fn settings_become_flags() {
        // macOS only answers on the port itself, not at the far end
        let (_main, name) = tty();
        let port = open(&name, &settings()).unwrap();
        let t = rustix::termios::tcgetattr(&port.0).unwrap();
        let set = |s: SerialSettings| {
            let mut t = t.clone();
            configure(&mut t, &s).unwrap();
            t
        };
        let a = set(SerialSettings {
            data_bits: 7,
            stop_bits: 2,
            parity: Parity::Odd,
            flow: FlowControl::Hardware,
            ..settings()
        });
        assert_eq!(a.control_modes & ControlModes::CSIZE, ControlModes::CS7);
        assert!(a.control_modes.contains(
            ControlModes::CSTOPB
                | ControlModes::PARENB
                | ControlModes::PARODD
                | ControlModes::CRTSCTS
        ));
        let b = set(SerialSettings {
            parity: Parity::Even,
            flow: FlowControl::Software,
            ..settings()
        });
        assert!(!b.control_modes.contains(ControlModes::PARODD));
        assert!(!b.control_modes.contains(ControlModes::CRTSCTS));
        assert!(b.input_modes.contains(InputModes::IXON | InputModes::IXOFF));
    }

    #[test]
    fn missing_permission_says_what_to_do() {
        let m = error_message("/dev/ttyUSB0", Step::Open, code(Errno::ACCESS));
        assert!(m.starts_with("No permission to use /dev/ttyUSB0"), "{m}");
        let m = error_message("/dev/ttyUSB0", Step::Open, code(Errno::BUSY));
        assert!(m.contains("already open"), "{m}");
    }
}
