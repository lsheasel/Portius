//! An interactive SSH session (shell with PTY).

use crate::connect::{self, AskHostKey, Endpoint, Extras, Stage};
use crate::hostkey::HostKeyInfo;
use russh::ChannelMsg;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

#[derive(Debug, Clone)]
pub struct ConnectParams {
    pub target: Endpoint,
    /// Jump hosts, first one first
    pub jumps: Vec<Endpoint>,
    pub cols: u32,
    pub rows: u32,
    pub agent_forwarding: bool,
    pub options: crate::connect::SessionOptions,
}

#[derive(Debug)]
pub enum SessionCommand {
    Input(Vec<u8>),
    Resize {
        cols: u32,
        rows: u32,
    },
    /// Ask the server for its load ([`SessionEvent::Stats`])
    Stats,
    Close,
}

#[derive(Debug)]
pub enum SessionEvent {
    /// The server `host:port` (target or jump host) presents its key.
    /// The UI answers through `reply` with `true` (trust) or `false` (cancel).
    /// Dropping `reply` counts as cancel.
    HostKey {
        host: String,
        port: u16,
        info: HostKeyInfo,
        reply: oneshot::Sender<bool>,
    },
    Stage(Stage),
    Connected,
    Data(Vec<u8>),
    /// The command on the server exited with this code.
    ExitStatus(u32),
    /// Output of [`OS_PROBE`](portius_core::model::OS_PROBE), read once after connecting
    /// when [`SessionOptions::detect_os`](crate::SessionOptions::detect_os) is set.
    System(String),
    /// Output of [`PROBE`](portius_core::stats::PROBE); `None` if the server
    /// does not run commands next to the shell.
    Stats(Option<String>),
    /// Session ended; `None` means it ended cleanly.
    Closed(Option<String>),
}

pub struct SessionHandle {
    pub commands: mpsc::UnboundedSender<SessionCommand>,
    pub events: std::sync::mpsc::Receiver<SessionEvent>,
}

impl SessionHandle {
    pub fn send(&self, cmd: SessionCommand) {
        // If the session has already ended, nobody is listening anymore.
        let _ = self.commands.send(cmd);
    }
}

/// `wake` is called after every event, e.g. to repaint the UI.
pub fn spawn_session(
    rt: &tokio::runtime::Handle,
    params: ConnectParams,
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

/// Event channel to the UI that wakes it after every event.
pub(crate) struct EventSink<E> {
    pub tx: std::sync::mpsc::Sender<E>,
    pub wake: Arc<dyn Fn() + Send + Sync>,
}

impl<E> Clone for EventSink<E> {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            wake: self.wake.clone(),
        }
    }
}

impl<E: Send + 'static> EventSink<E> {
    pub fn send(&self, ev: E) {
        if self.tx.send(ev).is_ok() {
            (self.wake)();
        }
    }

    /// Host key question that arrives as its own event in this channel.
    pub fn asker(
        &self,
        make: impl Fn(String, u16, HostKeyInfo, oneshot::Sender<bool>) -> E + Send + Sync + 'static,
    ) -> AskHostKey {
        let sink = self.clone();
        Arc::new(move |host, port, info| {
            let (reply, answer) = oneshot::channel();
            sink.send(make(host, port, info, reply));
            answer
        })
    }
}

/// Only names made of letters, digits and underscore, and no values with a
/// NUL byte. Everything else is silently skipped.
pub(crate) fn env_allowed(name: &str, value: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !value.contains('\0')
}

async fn run(
    p: ConnectParams,
    mut commands: mpsc::UnboundedReceiver<SessionCommand>,
    events: &EventSink<SessionEvent>,
) -> Result<(), String> {
    let ask = events.asker(|host, port, info, reply| SessionEvent::HostKey {
        host,
        port,
        info,
        reply,
    });
    let sink = events.clone();
    let extras = Extras {
        agent_forwarding: p.agent_forwarding,
        remote_target: None,
        progress: Some(Arc::new(move |st| sink.send(SessionEvent::Stage(st)))),
        options: p.options.clone(),
    };
    let conn = connect::connect(&p.target, &p.jumps, &ask, extras).await?;
    events.send(SessionEvent::Stage(Stage::StartingShell));

    let mut channel = conn
        .handle
        .channel_open_session()
        .await
        .map_err(|e| format!("Could not open channel: {e}"))?;
    if p.agent_forwarding {
        let _ = channel.agent_forward(false).await;
    }
    channel
        .request_pty(false, "xterm-256color", p.cols, p.rows, 0, 0, &[])
        .await
        .map_err(|e| format!("Could not request terminal: {e}"))?;
    // Environment variables like SendEnv. The server only takes what it allows via
    // AcceptEnv; we do not report rejected variables (no reply requested).
    for (name, value) in p.options.env.iter().filter(|(n, v)| env_allowed(n, v)) {
        channel
            .set_env(false, name.as_str(), value.as_str())
            .await
            .map_err(|e| format!("Could not set environment variable: {e}"))?;
    }
    channel
        .request_shell(false)
        .await
        .map_err(|e| format!("Could not start shell: {e}"))?;
    events.send(SessionEvent::Connected);

    let probe = output_of(&conn.handle, portius_core::model::OS_PROBE);
    tokio::pin!(probe);
    let mut probing = p.options.detect_os;
    let stats = output_of(&conn.handle, portius_core::stats::PROBE);
    tokio::pin!(stats);
    let mut asking = false;
    let mut exited = false;
    let result = loop {
        tokio::select! {
            out = &mut probe, if probing => {
                probing = false;
                if let Some(text) = out {
                    events.send(SessionEvent::System(text));
                }
            }
            out = &mut stats, if asking => {
                asking = false;
                stats.set(output_of(&conn.handle, portius_core::stats::PROBE));
                events.send(SessionEvent::Stats(out));
            }
            msg = channel.wait() => {
                let msg = match msg {
                    Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                        let mut out = data.to_vec();
                        let next = merge_waiting(&mut out, || ready_now(channel.wait()));
                        events.send(SessionEvent::Data(out));
                        match next {
                            Some(msg) => msg,
                            None => continue,
                        }
                    }
                    other => other,
                };
                match msg {
                    Some(ChannelMsg::ExitStatus { exit_status }) => {
                        exited = true;
                        events.send(SessionEvent::ExitStatus(exit_status));
                    }
                    Some(ChannelMsg::Eof | ChannelMsg::Close) => break Ok(()),
                    // russh ends the channel with an explicit Close; without one the
                    // transport is gone (network drop, server killed, keepalive timeout).
                    None if exited => break Ok(()),
                    None => break Err(CONNECTION_LOST.to_string()),
                    Some(_) => {}
                }
            }
            cmd = commands.recv() => match cmd {
                Some(SessionCommand::Input(bytes)) => {
                    channel.data(&bytes[..]).await.map_err(|e| format!("Sending failed: {e}"))?;
                }
                Some(SessionCommand::Resize { cols, rows }) => {
                    let _ = channel.window_change(cols, rows, 0, 0).await;
                }
                Some(SessionCommand::Stats) => asking = true,
                Some(SessionCommand::Close) | None => break Ok(()),
            },
        }
    };
    conn.close().await;
    result
}

/// Most bytes merged into one [`SessionEvent::Data`].
const MERGE_BYTES: usize = 64 * 1024;

/// Text of [`SessionEvent::Closed`] when the connection dropped.
pub const CONNECTION_LOST: &str = "Connection lost";

/// Appends data messages that are already waiting to `out`, so a flood of small
/// packets becomes a few events. `next` gives `None` when nothing is waiting.
/// Returns the first message that is not data, if one was taken.
fn merge_waiting(
    out: &mut Vec<u8>,
    mut next: impl FnMut() -> Option<Option<ChannelMsg>>,
) -> Option<Option<ChannelMsg>> {
    while out.len() < MERGE_BYTES {
        match next()? {
            Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                out.extend_from_slice(&data);
            }
            other => return Some(other),
        }
    }
    None
}

/// Polls `fut` once: its value if it is ready right now, otherwise `None`.
fn ready_now<F: Future>(fut: F) -> Option<F::Output> {
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    match std::pin::pin!(fut).poll(&mut cx) {
        std::task::Poll::Ready(v) => Some(v),
        std::task::Poll::Pending => None,
    }
}

/// Runs a command on its own channel next to the shell and gives its output,
/// after a few seconds only what is there by then. `None`: the server refuses a
/// second channel or the command.
async fn output_of(
    handle: &russh::client::Handle<connect::Handler>,
    command: &str,
) -> Option<String> {
    let limit = tokio::time::sleep(Duration::from_secs(8));
    tokio::pin!(limit);
    let mut out = Vec::new();
    let run = async {
        let mut channel = handle.channel_open_session().await.ok()?;
        channel.exec(true, command).await.ok()?;
        while let Some(msg) = channel.wait().await {
            match msg {
                ChannelMsg::Data { data } => out.extend_from_slice(&data),
                ChannelMsg::Failure => return None,
                ChannelMsg::Eof | ChannelMsg::Close => break,
                _ => {}
            }
            if out.len() > 64 * 1024 {
                break;
            }
        }
        let _ = channel.close().await;
        Some(())
    };
    tokio::select! {
        done = run => done?,
        () = &mut limit => if out.is_empty() { return None },
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    fn data(bytes: &[u8]) -> ChannelMsg {
        ChannelMsg::Data {
            data: bytes.to_vec().into(),
        }
    }

    /// `None` in the list means: nothing is waiting right now.
    fn source(msgs: Vec<Option<Option<ChannelMsg>>>) -> impl FnMut() -> Option<Option<ChannelMsg>> {
        let mut msgs = VecDeque::from(msgs);
        move || msgs.pop_front().flatten()
    }

    #[test]
    fn waiting_data_is_merged_until_another_message() {
        let mut out = b"a".to_vec();
        let ext = ChannelMsg::ExtendedData {
            data: b"c".to_vec().into(),
            ext: 1,
        };
        let next = merge_waiting(
            &mut out,
            source(vec![
                Some(Some(data(b"b"))),
                Some(Some(ext)),
                Some(Some(ChannelMsg::ExitStatus { exit_status: 3 })),
                Some(Some(data(b"d"))),
            ]),
        );
        assert_eq!(out, b"abc");
        assert!(matches!(
            next,
            Some(Some(ChannelMsg::ExitStatus { exit_status: 3 }))
        ));
    }

    #[test]
    fn merging_stops_when_nothing_waits_or_the_channel_is_gone() {
        let mut out = b"a".to_vec();
        let next = merge_waiting(&mut out, source(vec![Some(Some(data(b"b"))), None]));
        assert_eq!(out, b"ab");
        assert!(next.is_none());

        let mut out = b"a".to_vec();
        let next = merge_waiting(&mut out, source(vec![Some(None)]));
        assert_eq!(out, b"a");
        assert!(matches!(next, Some(None)), "a gone channel is passed on");
    }

    #[test]
    fn merged_events_stay_bounded() {
        let mut out = Vec::new();
        let chunk = vec![7u8; 1000];
        let next = merge_waiting(&mut out, || Some(Some(data(&chunk))));
        assert!(next.is_none());
        assert!(out.len() >= MERGE_BYTES && out.len() < MERGE_BYTES + chunk.len());
    }

    #[tokio::test]
    async fn ready_now_does_not_wait() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<u8>();
        assert_eq!(ready_now(rx.recv()), None);
        tx.send(5).unwrap();
        assert_eq!(ready_now(rx.recv()), Some(Some(5)));
        drop(tx);
        assert_eq!(ready_now(rx.recv()), Some(None));
    }

    #[test]
    fn env_names_and_values_are_checked() {
        assert!(env_allowed("PORTIUS_TEST", "value with spaces"));
        assert!(env_allowed("LANG", "en_US.UTF-8"));
        assert!(env_allowed("_x1", ""));
        assert!(!env_allowed("", "x"));
        assert!(!env_allowed("A-B", "x"));
        assert!(!env_allowed("A=B", "x"));
        assert!(!env_allowed("CAFÉ", "x"));
        assert!(!env_allowed("A B", "x"));
        assert!(!env_allowed("OK", "with\0nul"));
    }
}
