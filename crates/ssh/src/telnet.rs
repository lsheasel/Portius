//! Telnet session (RFC 854, unencrypted) with the same commands and events
//! as an SSH session ([`SessionCommand`], [`SessionEvent`]).

use crate::connect::Stage;
use crate::proxy;
use crate::session::{EventSink, SessionCommand, SessionEvent, SessionHandle};
use portius_core::model::Proxy;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub struct TelnetParams {
    pub host: String,
    pub port: u16,
    pub cols: u32,
    pub rows: u32,
    pub proxy: Option<Proxy>,
}

// Commands (RFC 854)
const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const SE: u8 = 240;

const OPT_ECHO: u8 = 1;
const OPT_SGA: u8 = 3;
const OPT_TTYPE: u8 = 24;
const OPT_NAWS: u8 = 31;

const TTYPE_IS: u8 = 0;
const TTYPE_SEND: u8 = 1;
const TERMINAL_TYPE: &[u8] = b"XTERM-256COLOR";

/// Longest subnegotiation we keep; the rest is dropped.
const MAX_SUB: usize = 1024;

/// A Telnet command the server sent.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Command {
    Will(u8),
    Wont(u8),
    Do(u8),
    Dont(u8),
    /// Subnegotiation: option and body (IAC IAC already turned into 0xFF)
    Sub(u8, Vec<u8>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum State {
    #[default]
    Data,
    Iac,
    Verb(u8),
    SubOption,
    Sub,
    SubIac,
}

/// Separates payload from Telnet commands. Keeps its state between two reads,
/// so commands may arrive split up in any way.
#[derive(Debug, Default)]
struct Parser {
    state: State,
    sub_option: u8,
    sub: Vec<u8>,
    after_cr: bool,
}

impl Parser {
    fn feed(&mut self, input: &[u8], data: &mut Vec<u8>, commands: &mut Vec<Command>) {
        for &b in input {
            self.state = match self.state {
                State::Data => {
                    if b == IAC {
                        State::Iac
                    } else {
                        // CR NUL means "just CR" (RFC 854)
                        if !(self.after_cr && b == 0) {
                            data.push(b);
                        }
                        self.after_cr = b == b'\r';
                        State::Data
                    }
                }
                State::Iac => match b {
                    IAC => {
                        data.push(IAC);
                        self.after_cr = false;
                        State::Data
                    }
                    WILL | WONT | DO | DONT => State::Verb(b),
                    SB => State::SubOption,
                    // NOP, GA, DM, AYT and friends: meaningless for us
                    _ => State::Data,
                },
                State::Verb(verb) => {
                    commands.push(match verb {
                        WILL => Command::Will(b),
                        WONT => Command::Wont(b),
                        DO => Command::Do(b),
                        _ => Command::Dont(b),
                    });
                    State::Data
                }
                State::SubOption => {
                    self.sub_option = b;
                    self.sub.clear();
                    State::Sub
                }
                State::Sub => {
                    if b == IAC {
                        State::SubIac
                    } else {
                        self.push_sub(b);
                        State::Sub
                    }
                }
                State::SubIac => match b {
                    SE => {
                        commands.push(Command::Sub(self.sub_option, std::mem::take(&mut self.sub)));
                        State::Data
                    }
                    IAC => {
                        self.push_sub(IAC);
                        State::Sub
                    }
                    // Not allowed; ignore and keep waiting for SE
                    _ => State::Sub,
                },
            };
        }
    }

    fn push_sub(&mut self, b: u8) {
        if self.sub.len() < MAX_SUB {
            self.sub.push(b);
        }
    }
}

/// Remembers which options are on and answers requests. We send the window
/// size (NAWS, RFC 1073) and terminal type (TTYPE, RFC 1091) and offer SGA;
/// the server may take on echo (RFC 857) and SGA (RFC 858). We refuse everything
/// else (DO x becomes WONT x, WILL x becomes DONT x).
///
/// Against negotiation loops: no answer to a request for the state the option is
/// already in, and each option is refused at most once.
struct Negotiator {
    /// Options we perform (we said WILL)
    local: [bool; 256],
    /// Options the server performs (we said DO)
    remote: [bool; 256],
    /// Already refused once; not answered again
    local_refused: [bool; 256],
    remote_refused: [bool; 256],
    cols: u16,
    rows: u16,
}

impl Negotiator {
    fn new(cols: u32, rows: u32) -> Self {
        Self {
            local: [false; 256],
            remote: [false; 256],
            local_refused: [false; 256],
            remote_refused: [false; 256],
            cols: clamp_size(cols),
            rows: clamp_size(rows),
        }
    }

    fn handle(&mut self, cmd: Command, out: &mut Vec<u8>) {
        match cmd {
            Command::Do(o) => {
                if matches!(o, OPT_NAWS | OPT_TTYPE | OPT_SGA) {
                    if !self.local[o as usize] {
                        self.local[o as usize] = true;
                        out.extend_from_slice(&[IAC, WILL, o]);
                        if o == OPT_NAWS {
                            self.write_naws(out);
                        }
                    }
                } else if !self.local_refused[o as usize] {
                    self.local_refused[o as usize] = true;
                    out.extend_from_slice(&[IAC, WONT, o]);
                }
            }
            Command::Dont(o) => {
                if self.local[o as usize] {
                    self.local[o as usize] = false;
                    out.extend_from_slice(&[IAC, WONT, o]);
                }
            }
            Command::Will(o) => {
                if matches!(o, OPT_ECHO | OPT_SGA) {
                    if !self.remote[o as usize] {
                        self.remote[o as usize] = true;
                        out.extend_from_slice(&[IAC, DO, o]);
                    }
                } else if !self.remote_refused[o as usize] {
                    self.remote_refused[o as usize] = true;
                    out.extend_from_slice(&[IAC, DONT, o]);
                }
            }
            Command::Wont(o) => {
                if self.remote[o as usize] {
                    self.remote[o as usize] = false;
                    out.extend_from_slice(&[IAC, DONT, o]);
                }
            }
            Command::Sub(OPT_TTYPE, body) => {
                if self.local[OPT_TTYPE as usize] && body.first() == Some(&TTYPE_SEND) {
                    out.extend_from_slice(&[IAC, SB, OPT_TTYPE, TTYPE_IS]);
                    out.extend_from_slice(TERMINAL_TYPE);
                    out.extend_from_slice(&[IAC, SE]);
                }
            }
            Command::Sub(..) => {}
        }
    }

    /// New window size; only sent once NAWS is negotiated.
    fn resize(&mut self, cols: u32, rows: u32, out: &mut Vec<u8>) {
        self.cols = clamp_size(cols);
        self.rows = clamp_size(rows);
        if self.local[OPT_NAWS as usize] {
            self.write_naws(out);
        }
    }

    fn write_naws(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&[IAC, SB, OPT_NAWS]);
        for b in self
            .cols
            .to_be_bytes()
            .into_iter()
            .chain(self.rows.to_be_bytes())
        {
            out.push(b);
            if b == IAC {
                out.push(IAC);
            }
        }
        out.extend_from_slice(&[IAC, SE]);
    }
}

fn clamp_size(v: u32) -> u16 {
    u16::try_from(v).unwrap_or(u16::MAX)
}

/// Prepares user input for the wire: 0xFF becomes IAC IAC, Enter (CR) becomes
/// CR LF, the "Telnet New Line" from RFC 854. PuTTY and BSD telnet do the same,
/// and telnetd turns it back into a single CR. An LF right after a CR (say,
/// when pasting text with CR LF) is not sent twice.
#[derive(Debug, Default)]
struct InputEncoder {
    skip_lf: bool,
}

impl InputEncoder {
    fn encode(&mut self, input: &[u8], out: &mut Vec<u8>) {
        for &b in input {
            let skip = self.skip_lf && b == b'\n';
            self.skip_lf = false;
            match b {
                _ if skip => {}
                IAC => out.extend_from_slice(&[IAC, IAC]),
                b'\r' => {
                    out.extend_from_slice(b"\r\n");
                    self.skip_lf = true;
                }
                _ => out.push(b),
            }
        }
    }
}

/// `wake` is called after every event. Events: [`SessionEvent::Stage`] with
/// [`Stage::Reaching`], then [`SessionEvent::Connected`], [`SessionEvent::Data`]
/// and finally [`SessionEvent::Closed`].
pub fn spawn_telnet(
    rt: &tokio::runtime::Handle,
    params: TelnetParams,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> SessionHandle {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (ev_tx, ev_rx) = std::sync::mpsc::channel();
    let events = EventSink { tx: ev_tx, wake };
    rt.spawn(async move {
        let result = run(params, cmd_rx, &events).await;
        events.send(SessionEvent::Closed(result.err()));
    });
    SessionHandle {
        commands: cmd_tx,
        events: ev_rx,
    }
}

async fn run(
    p: TelnetParams,
    mut commands: mpsc::UnboundedReceiver<SessionCommand>,
    events: &EventSink<SessionEvent>,
) -> Result<(), String> {
    events.send(SessionEvent::Stage(Stage::Reaching {
        host: p.host.clone(),
        port: p.port,
    }));
    let tcp = proxy::open_tcp(&p.host, p.port, p.proxy.as_ref()).await?;
    let (mut rd, mut wr) = tcp.into_split();
    events.send(SessionEvent::Connected);

    let mut parser = Parser::default();
    let mut neg = Negotiator::new(p.cols, p.rows);
    let mut enc = InputEncoder::default();
    let mut buf = vec![0u8; 16 * 1024];
    let send_err = |e: std::io::Error| format!("Sending failed: {}", crate::io_text(&e));
    loop {
        tokio::select! {
            n = rd.read(&mut buf) => match n {
                Ok(0) => break,
                Ok(n) => {
                    let (mut data, mut cmds, mut out) = (Vec::new(), Vec::new(), Vec::new());
                    parser.feed(&buf[..n], &mut data, &mut cmds);
                    for c in cmds {
                        neg.handle(c, &mut out);
                    }
                    if !out.is_empty() {
                        wr.write_all(&out).await.map_err(send_err)?;
                    }
                    if !data.is_empty() {
                        events.send(SessionEvent::Data(data));
                    }
                }
                Err(e) => return Err(format!("The connection was lost: {e}")),
            },
            cmd = commands.recv() => match cmd {
                Some(SessionCommand::Input(bytes)) => {
                    let mut out = Vec::with_capacity(bytes.len() + 2);
                    enc.encode(&bytes, &mut out);
                    wr.write_all(&out).await.map_err(send_err)?;
                }
                Some(SessionCommand::Resize { cols, rows }) => {
                    let mut out = Vec::new();
                    neg.resize(cols, rows, &mut out);
                    if !out.is_empty() {
                        wr.write_all(&out).await.map_err(send_err)?;
                    }
                }
                Some(SessionCommand::Stats) => {}
                Some(SessionCommand::Close) | None => break,
            },
        }
    }
    let _ = wr.shutdown().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::time::{Duration, Instant};

    fn parse_all(chunks: &[&[u8]]) -> (Vec<u8>, Vec<Command>) {
        let mut p = Parser::default();
        let (mut data, mut cmds) = (Vec::new(), Vec::new());
        for c in chunks {
            p.feed(c, &mut data, &mut cmds);
        }
        (data, cmds)
    }

    #[test]
    fn parser_strips_commands_from_data() {
        let (data, cmds) = parse_all(&[&[
            b'a', IAC, DO, OPT_NAWS, b'b', IAC, WILL, OPT_ECHO, IAC, 241, b'c',
        ]]);
        assert_eq!(data, b"abc");
        assert_eq!(cmds, [Command::Do(OPT_NAWS), Command::Will(OPT_ECHO)]);
    }

    #[test]
    fn parser_handles_sequences_split_across_reads() {
        // Try every possible split point
        let whole: &[u8] = &[
            b'x', IAC, DO, OPT_TTYPE, IAC, SB, OPT_TTYPE, TTYPE_SEND, IAC, SE, b'y', IAC, IAC, b'z',
        ];
        for cut in 0..=whole.len() {
            let (data, cmds) = parse_all(&[&whole[..cut], &whole[cut..]]);
            assert_eq!(data, [b'x', b'y', 0xFF, b'z'], "split at {cut}");
            assert_eq!(
                cmds,
                [
                    Command::Do(OPT_TTYPE),
                    Command::Sub(OPT_TTYPE, vec![TTYPE_SEND])
                ],
                "split at {cut}"
            );
        }
        let chunks: Vec<&[u8]> = whole.chunks(1).collect();
        let (data, cmds) = parse_all(&chunks);
        assert_eq!(data, [b'x', b'y', 0xFF, b'z']);
        assert_eq!(cmds.len(), 2);
    }

    #[test]
    fn parser_iac_iac_is_a_literal_ff() {
        let (data, cmds) = parse_all(&[&[IAC, IAC, IAC], &[IAC, b'q']]);
        assert_eq!(data, [0xFF, 0xFF, b'q']);
        assert!(cmds.is_empty());
    }

    #[test]
    fn parser_subnegotiation_unescapes_and_is_bounded() {
        let (data, cmds) = parse_all(&[&[IAC, SB, 99, 1, IAC, IAC, 2, IAC, SE, b'!']]);
        assert_eq!(data, b"!");
        assert_eq!(cmds, [Command::Sub(99, vec![1, 0xFF, 2])]);

        // An overlong subnegotiation is truncated, then things go on normally
        let mut long = vec![IAC, SB, 42];
        long.extend(std::iter::repeat_n(7u8, MAX_SUB * 3));
        long.extend_from_slice(&[IAC, SE, b'o', b'k']);
        let (data, cmds) = parse_all(&[&long]);
        assert_eq!(data, b"ok");
        match &cmds[..] {
            [Command::Sub(42, body)] => assert_eq!(body.len(), MAX_SUB),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn parser_turns_cr_nul_into_cr() {
        let (data, _) = parse_all(&[b"a\r", &[0], b"b\r\nc\0d"]);
        assert_eq!(data, b"a\rb\r\nc\0d");
    }

    fn answers(cmds: &[Command]) -> Vec<u8> {
        let mut n = Negotiator::new(80, 24);
        let mut out = Vec::new();
        for c in cmds {
            n.handle(c.clone(), &mut out);
        }
        out
    }

    #[test]
    fn negotiation_accepts_what_we_support() {
        assert_eq!(
            answers(&[Command::Do(OPT_NAWS)]),
            [
                IAC, WILL, OPT_NAWS, IAC, SB, OPT_NAWS, 0, 80, 0, 24, IAC, SE
            ]
        );
        assert_eq!(answers(&[Command::Do(OPT_TTYPE)]), [IAC, WILL, OPT_TTYPE]);
        assert_eq!(answers(&[Command::Do(OPT_SGA)]), [IAC, WILL, OPT_SGA]);
        assert_eq!(answers(&[Command::Will(OPT_ECHO)]), [IAC, DO, OPT_ECHO]);
        assert_eq!(answers(&[Command::Will(OPT_SGA)]), [IAC, DO, OPT_SGA]);
    }

    #[test]
    fn negotiation_refuses_everything_else_once() {
        // 39 = NEW-ENVIRON, 0 = BINARY
        assert_eq!(
            answers(&[Command::Do(39), Command::Do(39)]),
            [IAC, WONT, 39]
        );
        assert_eq!(
            answers(&[Command::Will(0), Command::Will(0)]),
            [IAC, DONT, 0]
        );
        // DONT / WONT for options that are off anyway: no answer
        assert!(answers(&[Command::Dont(39), Command::Wont(OPT_ECHO)]).is_empty());
    }

    #[test]
    fn negotiation_never_loops() {
        // Repeated requests in the same state stay unanswered
        assert_eq!(
            answers(&[
                Command::Will(OPT_ECHO),
                Command::Will(OPT_ECHO),
                Command::Wont(OPT_ECHO),
                Command::Wont(OPT_ECHO),
            ]),
            [IAC, DO, OPT_ECHO, IAC, DONT, OPT_ECHO]
        );
        assert_eq!(
            answers(&[
                Command::Do(OPT_TTYPE),
                Command::Do(OPT_TTYPE),
                Command::Dont(OPT_TTYPE),
                Command::Dont(OPT_TTYPE),
            ]),
            [IAC, WILL, OPT_TTYPE, IAC, WONT, OPT_TTYPE]
        );
    }

    #[test]
    fn terminal_type_only_after_will_ttype() {
        let send = Command::Sub(OPT_TTYPE, vec![TTYPE_SEND]);
        assert!(answers(std::slice::from_ref(&send)).is_empty());
        let mut want = vec![IAC, WILL, OPT_TTYPE, IAC, SB, OPT_TTYPE, TTYPE_IS];
        want.extend_from_slice(b"XTERM-256COLOR");
        want.extend_from_slice(&[IAC, SE]);
        assert_eq!(answers(&[Command::Do(OPT_TTYPE), send]), want);
        // Anything other than SEND is ignored
        assert_eq!(
            answers(&[
                Command::Do(OPT_TTYPE),
                Command::Sub(OPT_TTYPE, vec![TTYPE_IS])
            ]),
            [IAC, WILL, OPT_TTYPE]
        );
    }

    #[test]
    fn naws_escapes_ff_and_waits_for_negotiation() {
        let mut n = Negotiator::new(80, 24);
        let mut out = Vec::new();
        n.resize(100, 30, &mut out);
        assert!(out.is_empty(), "no size without DO NAWS");
        n.handle(Command::Do(OPT_NAWS), &mut out);
        out.clear();
        n.resize(255, 0x1FF, &mut out);
        assert_eq!(out, [IAC, SB, OPT_NAWS, 0, IAC, IAC, 1, IAC, IAC, IAC, SE]);
        out.clear();
        n.resize(100_000, 10, &mut out);
        assert_eq!(out, [IAC, SB, OPT_NAWS, IAC, IAC, IAC, IAC, 0, 10, IAC, SE]);
    }

    #[test]
    fn input_escapes_iac_and_sends_cr_lf() {
        let mut e = InputEncoder::default();
        let mut out = Vec::new();
        e.encode(&[b'a', 0xFF, b'b', b'\r'], &mut out);
        e.encode(b"\nx\r\r\n\n", &mut out);
        assert_eq!(
            out,
            [
                b'a', IAC, IAC, b'b', b'\r', b'\n', b'x', b'\r', b'\n', b'\r', b'\n', b'\n'
            ]
        );
    }

    /// Reads from the fake server until `want` bytes have arrived.
    fn read_exactly(s: &mut std::net::TcpStream, want: usize) -> Vec<u8> {
        let start = Instant::now();
        let mut got = Vec::new();
        let mut buf = [0u8; 256];
        while got.len() < want && start.elapsed() < Duration::from_secs(10) {
            match s.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => got.extend_from_slice(&buf[..n]),
                Err(_) => {}
            }
        }
        got
    }

    #[test]
    fn session_against_fake_telnet_server() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_millis(200)))
                .unwrap();
            // Negotiation, split across several writes
            let hello: Vec<u8> = vec![
                IAC, DO, OPT_NAWS, IAC, DO, OPT_TTYPE, IAC, WILL, OPT_ECHO, IAC, WILL, OPT_SGA,
                IAC, DO, 39, IAC, SB, OPT_TTYPE, TTYPE_SEND, IAC, SE,
            ];
            for part in hello.chunks(4) {
                s.write_all(part).unwrap();
                s.flush().unwrap();
                std::thread::sleep(Duration::from_millis(5));
            }
            let mut want = vec![
                IAC, WILL, OPT_NAWS, IAC, SB, OPT_NAWS, 0, 80, 0, 24, IAC, SE, IAC, WILL,
                OPT_TTYPE, IAC, DO, OPT_ECHO, IAC, DO, OPT_SGA, IAC, WONT, 39, IAC, SB, OPT_TTYPE,
                TTYPE_IS,
            ];
            want.extend_from_slice(b"XTERM-256COLOR");
            want.extend_from_slice(&[IAC, SE]);
            let got = read_exactly(&mut s, want.len());
            assert_eq!(got, want, "answers to the negotiation");

            // Data with an IAC IAC split across two writes
            s.write_all(&[b'H', b'e', b'l', b'l', b'o', IAC]).unwrap();
            std::thread::sleep(Duration::from_millis(20));
            s.write_all(&[IAC, b'!', b'\r', b'\n']).unwrap();

            // User input, then the resize (TCP may deliver both at once)
            let got = read_exactly(&mut s, 15);
            assert_eq!(got[..6], [b'l', b's', IAC, IAC, b'\r', b'\n']);
            assert_eq!(got[6..], [IAC, SB, OPT_NAWS, 0, 132, 0, 50, IAC, SE]);
            s.write_all(b"Bye\r\n").unwrap();
            // Server closes the connection
        });

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let h = spawn_telnet(
            rt.handle(),
            TelnetParams {
                host: "127.0.0.1".into(),
                port,
                cols: 80,
                rows: 24,
                proxy: None,
            },
            Arc::new(|| {}),
        );
        let mut out = Vec::new();
        let mut reached = false;
        let mut connected = false;
        let mut sent_input = false;
        let start = Instant::now();
        let closed = loop {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "timed out: {out:?}"
            );
            match h.events.recv_timeout(Duration::from_millis(100)) {
                Ok(SessionEvent::Stage(Stage::Reaching { host, port: p })) => {
                    assert_eq!((host.as_str(), p), ("127.0.0.1", port));
                    reached = true;
                }
                Ok(SessionEvent::Connected) => connected = true,
                Ok(SessionEvent::Data(d)) => out.extend_from_slice(&d),
                Ok(SessionEvent::Closed(e)) => break e,
                Ok(other) => panic!("unexpected: {other:?}"),
                Err(_) => {}
            }
            if !sent_input && out.ends_with(b"!\r\n") {
                sent_input = true;
                h.send(SessionCommand::Input(vec![b'l', b's', 0xFF, b'\r']));
                h.send(SessionCommand::Resize {
                    cols: 132,
                    rows: 50,
                });
            }
        };
        server.join().unwrap();
        assert!(reached && connected);
        assert_eq!(closed, None, "clean end when the server closes");
        assert_eq!(out, b"Hello\xff!\r\nBye\r\n");
    }

    #[test]
    fn unreachable_telnet_server_reports_error() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let h = spawn_telnet(
            rt.handle(),
            TelnetParams {
                host: "127.0.0.1".into(),
                port,
                cols: 80,
                rows: 24,
                proxy: None,
            },
            Arc::new(|| {}),
        );
        let start = Instant::now();
        loop {
            assert!(start.elapsed() < Duration::from_secs(20));
            if let Ok(SessionEvent::Closed(e)) = h.events.recv_timeout(Duration::from_millis(100)) {
                let e = e.expect("expected an error");
                assert!(e.contains("failed"), "{e}");
                break;
            }
        }
    }
}
