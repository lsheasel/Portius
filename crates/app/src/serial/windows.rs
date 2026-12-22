//! COM ports over the Win32 API. All I/O is overlapped (`FILE_FLAG_OVERLAPPED`),
//! so reading and writing do not block each other.

use super::Step;
use portius_core::model::{FlowControl, Parity, SerialSettings};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Devices::Communication::{
    COMMTIMEOUTS, DCB, EVENPARITY, GetCommState, NOPARITY, ODDPARITY, ONE5STOPBITS, ONESTOPBIT,
    PURGE_RXABORT, PURGE_RXCLEAR, PURGE_TXABORT, PURGE_TXCLEAR, PurgeComm, SetCommState,
    SetCommTimeouts, TWOSTOPBITS,
};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_BAD_COMMAND, ERROR_DEVICE_NOT_CONNECTED, ERROR_DEVICE_REMOVED,
    ERROR_FILE_NOT_FOUND, ERROR_GEN_FAILURE, ERROR_INVALID_NAME, ERROR_INVALID_PARAMETER,
    ERROR_IO_PENDING, ERROR_MORE_DATA, ERROR_OPERATION_ABORTED, ERROR_PATH_NOT_FOUND,
    ERROR_SEM_TIMEOUT, ERROR_SHARING_VIOLATION, ERROR_SUCCESS, GENERIC_READ, GENERIC_WRITE,
    GetLastError, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, ReadFile, WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, RegCloseKey, RegEnumValueW, RegOpenKeyExW,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};
use windows_sys::core::BOOL;

pub const EXAMPLE: &str = "COM3";
pub const NONE_FOUND: &str = "No COM port is visible right now.";

/// Registry key under which Windows lists the present COM ports.
const SERIALCOMM_KEY: &str = r"HARDWARE\DEVICEMAP\SERIALCOMM";

/// Longest time a read waits when nothing arrives (ms).
/// Then the read thread checks whether the session should end.
const READ_WAIT_MS: u32 = 100;
/// XON and XOFF (Ctrl+Q, Ctrl+S).
const XON: u8 = 0x11;
const XOFF: u8 = 0x13;

/// Bits in `DCB::_bitfield`, in the order of winbase.h.
// Full list; the bits that always stay off are only checked by the tests.
#[cfg_attr(not(test), allow(dead_code))]
mod bits {
    pub const BINARY: u32 = 1 << 0;
    pub const PARITY: u32 = 1 << 1;
    pub const OUTX_CTS_FLOW: u32 = 1 << 2;
    pub const OUTX_DSR_FLOW: u32 = 1 << 3;
    /// `fDtrControl`, two bits
    pub const DTR_SHIFT: u32 = 4;
    pub const DSR_SENSITIVITY: u32 = 1 << 6;
    pub const TX_CONTINUE_ON_XOFF: u32 = 1 << 7;
    pub const OUT_X: u32 = 1 << 8;
    pub const IN_X: u32 = 1 << 9;
    pub const ERROR_CHAR: u32 = 1 << 10;
    pub const NULL: u32 = 1 << 11;
    /// `fRtsControl`, two bits
    pub const RTS_SHIFT: u32 = 12;
    pub const ABORT_ON_ERROR: u32 = 1 << 14;
    /// All bits we set ourselves (0 to 14). The rest (`fDummy2`)
    /// stays as the driver delivers it.
    pub const OURS: u32 = (1 << 15) - 1;

    pub const DTR_CONTROL_ENABLE: u32 = 1;
    pub const RTS_CONTROL_ENABLE: u32 = 1;
    pub const RTS_CONTROL_HANDSHAKE: u32 = 2;
}

/// Checks the port name and returns it in upper case
/// ("com3" becomes "COM3"). Only `COM<number>` with a number from 1 is allowed.
pub fn normalize_port(port: &str) -> Result<String, String> {
    let port = port.trim();
    if port.is_empty() {
        return Err("No port selected.".into());
    }
    let upper = port.to_ascii_uppercase();
    let valid = upper.strip_prefix("COM").is_some_and(|digits| {
        (1..=4).contains(&digits.len())
            && digits.bytes().all(|b| b.is_ascii_digit())
            && !digits.starts_with('0')
    });
    if valid {
        Ok(upper)
    } else {
        let shown: String = port.chars().take(40).collect();
        Err(format!(
            "\"{shown}\" is not a valid port (expected something like COM3)."
        ))
    }
}

/// Applies the settings to a DCB. `base` is what the driver currently
/// reports (`GetCommState`); fields we do not set (e.g.
/// XonLim and XoffLim) stay as they are.
fn build_dcb(base: DCB, s: &SerialSettings) -> Result<DCB, String> {
    super::validate(s)?;
    let mut dcb = base;
    dcb.DCBlength = size_of::<DCB>() as u32;
    dcb.BaudRate = s.baud;
    dcb.ByteSize = s.data_bits;
    dcb.Parity = match s.parity {
        Parity::None => NOPARITY,
        Parity::Odd => ODDPARITY,
        Parity::Even => EVENPARITY,
    };
    dcb.StopBits = match (s.stop_bits, s.data_bits) {
        (1, _) => ONESTOPBIT,
        // Windows rejects 5 data bits with 2 stop bits; in this case the UART
        // sends 1.5 stop bits anyway.
        (_, 5) => ONE5STOPBITS,
        _ => TWOSTOPBITS,
    };

    // Set our bits from scratch: no DSR handshake, no abort on errors
    // (otherwise every error would need ClearCommError), no replacement
    // chars, null bytes are kept. DTR on (many devices want that, as in
    // PuTTY).
    let mut f = (dcb._bitfield & !bits::OURS) | bits::BINARY;
    f |= bits::DTR_CONTROL_ENABLE << bits::DTR_SHIFT;
    if s.parity != Parity::None {
        f |= bits::PARITY;
    }
    match s.flow {
        FlowControl::None => f |= bits::RTS_CONTROL_ENABLE << bits::RTS_SHIFT,
        FlowControl::Hardware => {
            f |= bits::OUTX_CTS_FLOW | (bits::RTS_CONTROL_HANDSHAKE << bits::RTS_SHIFT);
        }
        FlowControl::Software => {
            f |= bits::OUT_X | bits::IN_X | (bits::RTS_CONTROL_ENABLE << bits::RTS_SHIFT);
        }
    }
    dcb._bitfield = f;
    // Set even without XON/XOFF: Windows rejects identical chars
    dcb.XonChar = XON as i8;
    dcb.XoffChar = XOFF as i8;
    dcb.ErrorChar = 0;
    dcb.EofChar = 0;
    dcb.EvtChar = 0;
    // Some drivers report 0; with XON/XOFF that would send XOFF right away
    if s.flow == FlowControl::Software && dcb.XonLim == 0 && dcb.XoffLim == 0 {
        dcb.XonLim = 2048;
        dcb.XoffLim = 512;
    }
    Ok(dcb)
}

/// Device path that also works for COM10 and above.
fn device_path(port: &str) -> String {
    format!(r"\\.\{port}")
}

/// Clear message for a Windows error code.
pub fn error_message(port: &str, step: Step, code: u32) -> String {
    match (step, code) {
        (Step::Open, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_INVALID_NAME) => {
            format!("{port} does not exist.")
        }
        (Step::Open, ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION) => {
            format!("{port} is already open in another program.")
        }
        (Step::Configure, ERROR_INVALID_PARAMETER) => format!(
            "{port} does not support these settings (baud rate, data bits, parity, stop bits or flow control)."
        ),
        (_, ERROR_SEM_TIMEOUT) => format!("{port} is not responding (timeout)."),
        (Step::Open, ERROR_GEN_FAILURE | ERROR_DEVICE_NOT_CONNECTED | ERROR_DEVICE_REMOVED) => {
            format!("The device on {port} does not respond. Is it plugged in?")
        }
        (
            Step::Configure | Step::Read | Step::Write,
            ERROR_GEN_FAILURE
            | ERROR_BAD_COMMAND
            | ERROR_DEVICE_NOT_CONNECTED
            | ERROR_DEVICE_REMOVED
            | ERROR_OPERATION_ABORTED
            | ERROR_ACCESS_DENIED
            | ERROR_FILE_NOT_FOUND,
        ) => format!("Connection to {port} lost. Was the device unplugged?"),
        _ => {
            let os = std::io::Error::from_raw_os_error(code as i32);
            match step {
                Step::Open => format!("Could not open {port}: {os}"),
                Step::Configure => format!("Could not configure {port}: {os}"),
                Step::Read => format!("Reading from {port} failed: {os}"),
                Step::Write => format!("Writing to {port} failed: {os}"),
            }
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last_error() -> u32 {
    // SAFETY: only reads the error code of the current thread
    unsafe { GetLastError() }
}

/// Closes a registry key on drop.
struct RegKey(HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        // SAFETY: the key was opened by RegOpenKeyExW and belongs to us
        unsafe { RegCloseKey(self.0) };
    }
}

/// Values under HKLM\HARDWARE\DEVICEMAP\SERIALCOMM: the name is the driver path
/// (e.g. \Device\Serial0), the data is the port name (e.g. COM1).
pub fn raw_ports() -> Vec<String> {
    let path = wide(SERIALCOMM_KEY);
    let mut raw: HKEY = null_mut();
    // SAFETY: path is null-terminated, raw is a valid output pointer
    let rc = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.as_ptr(), 0, KEY_READ, &mut raw) };
    if rc != ERROR_SUCCESS {
        // If the key is missing, there is no COM port right now
        return Vec::new();
    }
    let key = RegKey(raw);
    let mut out = Vec::new();
    // Value names are at most 16383 chars long
    let mut name = vec![0u16; 16_384];
    let mut data = vec![0u16; 256];
    let mut index = 0u32;
    while index < 4096 {
        let mut name_len = name.len() as u32;
        let mut data_len = (data.len() * 2) as u32;
        let mut kind = 0u32;
        // SAFETY: all buffers live past the call, lengths match them
        let rc = unsafe {
            RegEnumValueW(
                key.0,
                index,
                name.as_mut_ptr(),
                &mut name_len,
                null(),
                &mut kind,
                data.as_mut_ptr().cast(),
                &mut data_len,
            )
        };
        match rc {
            ERROR_SUCCESS => {
                if kind == REG_SZ {
                    let units = &data[..(data_len as usize / 2).min(data.len())];
                    let text = String::from_utf16_lossy(units);
                    out.push(text.trim_end_matches('\0').trim().to_string());
                }
                index += 1;
            }
            // Buffer too small: retry larger (port names are short, so this is rare)
            ERROR_MORE_DATA if data.len() < 32_768 => data.resize(data.len() * 4, 0),
            ERROR_MORE_DATA => index += 1,
            // ERROR_NO_MORE_ITEMS or another error: done
            _ => break,
        }
    }
    out
}

/// An open port (or a pipe in tests). Closed on drop.
pub struct Port(OwnedHandle);

impl Port {
    fn raw(&self) -> HANDLE {
        self.0.as_raw_handle()
    }
}

/// A Windows event (manual reset), e.g. for overlapped I/O.
pub struct Event(OwnedHandle);

impl Event {
    pub fn new() -> Result<Self, u32> {
        // SAFETY: no pointers except null; the handle belongs to us afterwards
        let h = unsafe { CreateEventW(null(), 1, 0, null()) };
        if h.is_null() {
            Err(last_error())
        } else {
            // SAFETY: h is a freshly created, valid handle
            Ok(Self(unsafe { OwnedHandle::from_raw_handle(h) }))
        }
    }

    fn raw(&self) -> HANDLE {
        self.0.as_raw_handle()
    }

    pub fn set(&self) {
        // SAFETY: valid event handle
        unsafe { SetEvent(self.raw()) };
    }

    pub fn is_set(&self) -> bool {
        // SAFETY: valid event handle, timeout 0
        unsafe { WaitForSingleObject(self.raw(), 0) == WAIT_OBJECT_0 }
    }
}

/// Waits for a started overlapped operation to finish. If `stop` is
/// set, it is cancelled. Only returns once Windows no longer uses the buffer
/// and the OVERLAPPED.
fn finish(port: &Port, ov: &OVERLAPPED, started: BOOL, stop: &Event) -> Result<u32, u32> {
    if started == 0 {
        let code = last_error();
        if code != ERROR_IO_PENDING {
            // Never started: nothing pending
            return Err(code);
        }
        let handles = [ov.hEvent, stop.raw()];
        // SAFETY: both handles are valid while this call runs
        let woke = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
        if woke != WAIT_OBJECT_0 {
            // Stop (or waiting failed): cancel only this operation.
            // If it just finished, this changes nothing.
            // SAFETY: port and OVERLAPPED are valid
            unsafe { CancelIoEx(port.raw(), ov) };
        }
    }
    let mut n = 0u32;
    // SAFETY: bWait = TRUE waits until the operation (even cancelled) has ended
    let ok = unsafe { GetOverlappedResult(port.raw(), ov, &mut n, 1) };
    if ok == 0 { Err(last_error()) } else { Ok(n) }
}

fn new_overlapped(event: &Event) -> OVERLAPPED {
    // SAFETY: OVERLAPPED is only numbers and pointers; zero is valid
    let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
    ov.hEvent = event.raw();
    ov
}

pub fn read_some(port: &Port, event: &Event, stop: &Event, buf: &mut [u8]) -> Result<u32, u32> {
    let mut ov = new_overlapped(event);
    let len = buf.len().min(u32::MAX as usize) as u32;
    // SAFETY: buf and ov stay valid and unmoved until `finish` has waited
    // for the operation to end
    let started = unsafe { ReadFile(port.raw(), buf.as_mut_ptr(), len, null_mut(), &mut ov) };
    finish(port, &ov, started, stop)
}

pub fn write_some(port: &Port, event: &Event, stop: &Event, data: &[u8]) -> Result<u32, u32> {
    let mut ov = new_overlapped(event);
    let len = data.len().min(u32::MAX as usize) as u32;
    // SAFETY: as in read_some
    let started = unsafe { WriteFile(port.raw(), data.as_ptr(), len, null_mut(), &mut ov) };
    finish(port, &ov, started, stop)
}

/// Opens the port exclusively and configures it. On error the
/// handle is closed again.
pub fn open(name: &str, settings: &SerialSettings) -> Result<Port, String> {
    let path = wide(&device_path(name));
    // SAFETY: path is null-terminated; no security attributes, no template
    let h = unsafe {
        CreateFileW(
            path.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0, // exclusive
            null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        return Err(error_message(name, Step::Open, last_error()));
    }
    // SAFETY: h is a freshly opened, valid handle; from here Drop closes it
    let port = Port(unsafe { OwnedHandle::from_raw_handle(h) });
    let fail = |code| error_message(name, Step::Configure, code);

    let mut dcb = DCB {
        DCBlength: size_of::<DCB>() as u32,
        ..Default::default()
    };
    // SAFETY: valid handle, dcb is a valid output buffer
    if unsafe { GetCommState(port.raw(), &mut dcb) } == 0 {
        return Err(fail(last_error()));
    }
    let dcb = build_dcb(dcb, settings)?;
    // SAFETY: valid handle and valid DCB
    if unsafe { SetCommState(port.raw(), &dcb) } == 0 {
        return Err(fail(last_error()));
    }
    // Read: return at once if something is there; otherwise wait for the first
    // byte, at most READ_WAIT_MS. Write: no time limit (with RTS/CTS the
    // device may throttle); cancelling goes through the stop event.
    let timeouts = COMMTIMEOUTS {
        ReadIntervalTimeout: u32::MAX,
        ReadTotalTimeoutMultiplier: u32::MAX,
        ReadTotalTimeoutConstant: READ_WAIT_MS,
        WriteTotalTimeoutMultiplier: 0,
        WriteTotalTimeoutConstant: 0,
    };
    // SAFETY: valid handle and valid struct
    if unsafe { SetCommTimeouts(port.raw(), &timeouts) } == 0 {
        return Err(fail(last_error()));
    }
    // Discard old data in the driver
    // SAFETY: valid handle
    if unsafe {
        PurgeComm(
            port.raw(),
            PURGE_RXABORT | PURGE_RXCLEAR | PURGE_TXABORT | PURGE_TXCLEAR,
        )
    } == 0
    {
        return Err(fail(last_error()));
    }
    Ok(port)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const PORT: &str = "COM255";
    pub const BAD_PORTS: [&str; 2] = ["LPT1", r"\\.\pipe\x"];
    pub const LOST: &str = "Reading from TEST failed";

    fn settings(port: &str) -> SerialSettings {
        SerialSettings {
            port: port.into(),
            ..Default::default()
        }
    }

    fn dcb(s: &SerialSettings) -> DCB {
        build_dcb(DCB::default(), s).expect("valid settings")
    }

    fn dtr(f: u32) -> u32 {
        (f >> bits::DTR_SHIFT) & 0b11
    }

    fn rts(f: u32) -> u32 {
        (f >> bits::RTS_SHIFT) & 0b11
    }

    #[test]
    fn default_is_9600_8n1_without_flow_control() {
        let d = dcb(&settings("COM3"));
        assert_eq!(d.DCBlength as usize, size_of::<DCB>());
        assert_eq!(d.BaudRate, 9600);
        assert_eq!(d.ByteSize, 8);
        assert_eq!(d.Parity, NOPARITY);
        assert_eq!(d.StopBits, ONESTOPBIT);
        let f = d._bitfield;
        assert_ne!(f & bits::BINARY, 0, "fBinary must be 1");
        assert_eq!(f & bits::PARITY, 0);
        assert_eq!(f & bits::OUTX_CTS_FLOW, 0);
        assert_eq!(f & bits::OUTX_DSR_FLOW, 0);
        assert_eq!(f & (bits::OUT_X | bits::IN_X), 0);
        assert_eq!(dtr(f), bits::DTR_CONTROL_ENABLE);
        assert_eq!(rts(f), bits::RTS_CONTROL_ENABLE);
        assert_eq!(f, 0b0001_0000_0001_0001, "exactly BINARY, DTR on, RTS on");
        assert_eq!(d.XonChar as u8, XON);
        assert_eq!(d.XoffChar as u8, XOFF);
    }

    #[test]
    fn hardware_flow_uses_rts_cts() {
        let s = SerialSettings {
            flow: FlowControl::Hardware,
            ..settings("COM3")
        };
        let f = dcb(&s)._bitfield;
        assert_ne!(f & bits::OUTX_CTS_FLOW, 0);
        assert_eq!(rts(f), bits::RTS_CONTROL_HANDSHAKE);
        assert_eq!(f & (bits::OUT_X | bits::IN_X), 0);
        assert_eq!(f & bits::OUTX_DSR_FLOW, 0);
        assert_eq!(dtr(f), bits::DTR_CONTROL_ENABLE);
    }

    #[test]
    fn software_flow_uses_xon_xoff() {
        let s = SerialSettings {
            flow: FlowControl::Software,
            ..settings("COM3")
        };
        let d = dcb(&s);
        let f = d._bitfield;
        assert_ne!(f & bits::OUT_X, 0);
        assert_ne!(f & bits::IN_X, 0);
        assert_eq!(f & bits::OUTX_CTS_FLOW, 0);
        assert_eq!(rts(f), bits::RTS_CONTROL_ENABLE);
        assert_eq!(d.XonChar, 0x11);
        assert_eq!(d.XoffChar, 0x13);
        // driver reported 0: sensible thresholds
        assert_eq!((d.XonLim, d.XoffLim), (2048, 512));
        // values from the driver stay
        let base = DCB {
            XonLim: 100,
            XoffLim: 200,
            ..Default::default()
        };
        let d = build_dcb(base, &s).unwrap();
        assert_eq!((d.XonLim, d.XoffLim), (100, 200));
    }

    #[test]
    fn parity_sets_field_and_check_bit() {
        for (p, want) in [(Parity::Odd, ODDPARITY), (Parity::Even, EVENPARITY)] {
            let d = dcb(&SerialSettings {
                parity: p,
                data_bits: 7,
                ..settings("COM1")
            });
            assert_eq!(d.Parity, want);
            assert_eq!(d.ByteSize, 7);
            assert_ne!(d._bitfield & bits::PARITY, 0);
        }
    }

    #[test]
    fn stop_bits_map() {
        let two = |data_bits| {
            dcb(&SerialSettings {
                stop_bits: 2,
                data_bits,
                ..settings("COM1")
            })
            .StopBits
        };
        assert_eq!(two(8), TWOSTOPBITS);
        assert_eq!(two(6), TWOSTOPBITS);
        // Windows only supports 5 data bits with 1 or 1.5 stop bits
        assert_eq!(two(5), ONE5STOPBITS);
        let one = dcb(&SerialSettings {
            data_bits: 5,
            ..settings("COM1")
        });
        assert_eq!(one.StopBits, ONESTOPBIT);
    }

    #[test]
    fn our_bits_are_reset_driver_bits_kept() {
        let base = DCB {
            _bitfield: u32::MAX,
            ErrorChar: 1,
            EofChar: 2,
            EvtChar: 3,
            ..Default::default()
        };
        let d = build_dcb(base, &settings("COM1")).unwrap();
        let f = d._bitfield;
        // fDummy2 (bits 15 to 31) unchanged
        assert_eq!(f & !bits::OURS, !bits::OURS);
        for bit in [
            bits::PARITY,
            bits::OUTX_CTS_FLOW,
            bits::OUTX_DSR_FLOW,
            bits::DSR_SENSITIVITY,
            bits::TX_CONTINUE_ON_XOFF,
            bits::OUT_X,
            bits::IN_X,
            bits::ERROR_CHAR,
            bits::NULL,
            bits::ABORT_ON_ERROR,
        ] {
            assert_eq!(f & bit, 0, "bit {bit:#x} must be off");
        }
        assert_eq!(f & bits::OURS, 0b0001_0000_0001_0001);
        assert_eq!((d.ErrorChar, d.EofChar, d.EvtChar), (0, 0, 0));
    }

    #[test]
    fn port_names() {
        assert_eq!(normalize_port("COM3").unwrap(), "COM3");
        assert_eq!(normalize_port(" com12 ").unwrap(), "COM12");
        assert_eq!(normalize_port("COM255").unwrap(), "COM255");
        assert_eq!(normalize_port("COM4096").unwrap(), "COM4096");
        assert_eq!(normalize_port("").unwrap_err(), "No port selected.");
        assert_eq!(normalize_port("   ").unwrap_err(), "No port selected.");
        for bad in [
            "COM",
            "COM0",
            "COM03",
            "COMx",
            "COM-1",
            "COM12345",
            "LPT1",
            "COM1;x",
            "COM 1",
            r"\\.\COM3",
            r"..\..\Windows",
            "COM３",
        ] {
            let e = normalize_port(bad).unwrap_err();
            assert!(e.contains("is not a valid port"), "{bad}: {e}");
        }
        // Very long input is shortened in the message
        let long = "x".repeat(500);
        assert!(normalize_port(&long).unwrap_err().len() < 120);
    }

    #[test]
    fn paths_work_above_com9() {
        assert_eq!(device_path("COM1"), r"\\.\COM1");
        assert_eq!(device_path("COM10"), r"\\.\COM10");
        assert_eq!(*wide("COM1").last().unwrap(), 0);
    }

    #[test]
    fn error_messages() {
        assert_eq!(
            error_message("COM7", Step::Open, ERROR_FILE_NOT_FOUND),
            "COM7 does not exist."
        );
        assert_eq!(
            error_message("COM7", Step::Open, ERROR_PATH_NOT_FOUND),
            "COM7 does not exist."
        );
        for code in [ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION] {
            assert_eq!(
                error_message("COM3", Step::Open, code),
                "COM3 is already open in another program."
            );
        }
        assert!(
            error_message("COM3", Step::Configure, ERROR_INVALID_PARAMETER)
                .starts_with("COM3 does not support these settings")
        );
        for code in [
            ERROR_GEN_FAILURE,
            ERROR_BAD_COMMAND,
            ERROR_DEVICE_NOT_CONNECTED,
            ERROR_DEVICE_REMOVED,
            ERROR_OPERATION_ABORTED,
            ERROR_ACCESS_DENIED,
        ] {
            for step in [Step::Read, Step::Write] {
                assert_eq!(
                    error_message("COM5", step, code),
                    "Connection to COM5 lost. Was the device unplugged?",
                    "{step:?} {code}"
                );
            }
        }
        assert!(error_message("COM5", Step::Open, ERROR_GEN_FAILURE).contains("Is it plugged in?"));
        assert_eq!(
            error_message("COM5", Step::Write, ERROR_SEM_TIMEOUT),
            "COM5 is not responding (timeout)."
        );
        // Unknown codes: step and system text with code
        let e = error_message("COM9", Step::Open, 1450);
        assert!(e.starts_with("Could not open COM9: "), "{e}");
        assert!(e.contains("1450"), "{e}");
        assert!(error_message("COM9", Step::Read, 1450).starts_with("Reading from COM9"));
        assert!(error_message("COM9", Step::Write, 1450).starts_with("Writing to COM9"));
        assert!(
            error_message("COM9", Step::Configure, 1450).starts_with("Could not configure COM9")
        );
    }

    /// Does the device name exist (even without an entry under SERIALCOMM)?
    pub fn port_exists(name: &str) -> bool {
        use windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW;
        let n = wide(name);
        let mut buf = vec![0u16; 4096];
        // SAFETY: n is null-terminated, buf is large enough for the given length
        unsafe { QueryDosDeviceW(n.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) != 0 }
    }

    /// Pipe pair: server (synchronous, for the test) and client (overlapped, like
    /// an open COM port).
    pub fn pipe_pair(tag: &str) -> (std::fs::File, Port) {
        use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
        use windows_sys::Win32::System::Pipes::CreateNamedPipeW;
        let name = wide(&format!(
            r"\\.\pipe\portius-serial-test-{}-{tag}",
            std::process::id()
        ));
        // SAFETY: name is null-terminated; mode 0 = byte pipe, blocking
        let server = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                0,
                1,
                4096,
                4096,
                0,
                null(),
            )
        };
        assert!(server != INVALID_HANDLE_VALUE, "Pipe: {}", last_error());
        // SAFETY: freshly created handle
        let server = std::fs::File::from(unsafe { OwnedHandle::from_raw_handle(server) });
        // SAFETY: as in open()
        let client = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                null_mut(),
            )
        };
        assert!(client != INVALID_HANDLE_VALUE, "Client: {}", last_error());
        // SAFETY: freshly opened handle
        (
            server,
            Port(unsafe { OwnedHandle::from_raw_handle(client) }),
        )
    }
}
