//! Port forwarding: local, remote and dynamic (SOCKS5). Each rule has its own
//! SSH connection, so it runs and stops independently of open terminals.

use crate::connect::{self, Connection, Endpoint, Extras, RemoteTarget};
use crate::hostkey::HostKeyInfo;
use crate::session::EventSink;
use crate::socks;
pub use portius_core::model::ForwardKind;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardSpec {
    pub kind: ForwardKind,
    /// Local and dynamic: address on this computer. Remote: on the server.
    pub bind_address: String,
    pub bind_port: u16,
    /// Destination (meaningless for dynamic)
    pub destination_host: String,
    pub destination_port: u16,
}

#[derive(Debug, Clone)]
pub struct ForwardParams {
    pub target: Endpoint,
    pub jumps: Vec<Endpoint>,
    pub spec: ForwardSpec,
    pub options: crate::connect::SessionOptions,
}

#[derive(Debug)]
pub enum ForwardEvent {
    HostKey {
        host: String,
        port: u16,
        info: HostKeyInfo,
        reply: oneshot::Sender<bool>,
    },
    /// The rule is running; for remote rules with port 0, the port the server picked.
    Active { port: u16 },
    /// Number of connections currently open through the tunnel
    Connections(usize),
    /// Ended; `None` means: stopped on request.
    Closed(Option<String>),
}

pub struct ForwardHandle {
    stop: Option<oneshot::Sender<()>>,
    pub events: std::sync::mpsc::Receiver<ForwardEvent>,
}

impl ForwardHandle {
    pub fn stop(&mut self) {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
    }
}

impl Drop for ForwardHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// How often to check whether the SSH connection is still alive.
const ALIVE_CHECK: Duration = Duration::from_secs(5);

pub fn spawn_forward(
    rt: &tokio::runtime::Handle,
    params: ForwardParams,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> ForwardHandle {
    let (stop_tx, stop_rx) = oneshot::channel();
    let (ev_tx, ev_rx) = std::sync::mpsc::channel();
    let events = EventSink { tx: ev_tx, wake };
    rt.spawn(async move {
        let result = run(params, stop_rx, &events).await;
        events.send(ForwardEvent::Closed(result.err()));
    });
    ForwardHandle {
        stop: Some(stop_tx),
        events: ev_rx,
    }
}

async fn run(
    p: ForwardParams,
    mut stop: oneshot::Receiver<()>,
    events: &EventSink<ForwardEvent>,
) -> Result<(), String> {
    let spec = p.spec.clone();
    // Bind local ports first: a port in use shows up right away
    let listener = match spec.kind {
        ForwardKind::Local | ForwardKind::Dynamic => Some(
            TcpListener::bind((spec.bind_address.as_str(), spec.bind_port))
                .await
                .map_err(|e| {
                    format!(
                        "Cannot open {}:{}: {}",
                        spec.bind_address,
                        spec.bind_port,
                        crate::io_text(&e)
                    )
                })?,
        ),
        ForwardKind::Remote => None,
    };

    let ask = events.asker(|host, port, info, reply| ForwardEvent::HostKey {
        host,
        port,
        info,
        reply,
    });
    let extras = Extras {
        agent_forwarding: false,
        remote_target: (spec.kind == ForwardKind::Remote).then(|| RemoteTarget {
            host: spec.destination_host.clone(),
            port: spec.destination_port,
        }),
        progress: None,
        options: p.options.clone(),
    };
    let conn = Arc::new(tokio::select! {
        c = connect::connect(&p.target, &p.jumps, &ask, extras) => c?,
        _ = &mut stop => return Ok(()),
    });

    let open = Arc::new(AtomicUsize::new(0));
    let result = match (spec.kind, listener) {
        (ForwardKind::Remote, _) => {
            let port = conn
                .handle
                .tcpip_forward(spec.bind_address.clone(), u32::from(spec.bind_port))
                .await
                .map_err(|e| format!("The server does not allow the remote forward: {e}"))?;
            let port = if port == 0 {
                spec.bind_port
            } else {
                port as u16
            };
            events.send(ForwardEvent::Active { port });
            let r = wait_until_closed(&conn, &mut stop).await;
            let _ = conn
                .handle
                .cancel_tcpip_forward(spec.bind_address.clone(), u32::from(port))
                .await;
            r
        }
        (kind, Some(listener)) => {
            let port = listener
                .local_addr()
                .map(|a| a.port())
                .unwrap_or(spec.bind_port);
            events.send(ForwardEvent::Active { port });
            loop {
                tokio::select! {
                    _ = &mut stop => break Ok(()),
                    _ = tokio::time::sleep(ALIVE_CHECK) => {
                        if conn.handle.is_closed() {
                            break Err("The connection to the server was lost.".to_string());
                        }
                    }
                    accepted = listener.accept() => {
                        let Ok((tcp, peer)) = accepted else { continue };
                        let conn = conn.clone();
                        let spec = spec.clone();
                        let open = open.clone();
                        let events = events.clone();
                        tokio::spawn(async move {
                            events.send(ForwardEvent::Connections(open.fetch_add(1, Ordering::SeqCst) + 1));
                            match kind {
                                ForwardKind::Dynamic => serve_socks(&conn, tcp, peer).await,
                                _ => serve_local(&conn, tcp, peer, &spec.destination_host, spec.destination_port).await,
                            }
                            events.send(ForwardEvent::Connections(open.fetch_sub(1, Ordering::SeqCst) - 1));
                        });
                    }
                }
            }
        }
        (_, None) => unreachable!("local rules always have a listener"),
    };
    conn.close().await;
    result
}

async fn wait_until_closed(
    conn: &Connection,
    stop: &mut oneshot::Receiver<()>,
) -> Result<(), String> {
    loop {
        tokio::select! {
            _ = &mut *stop => return Ok(()),
            _ = tokio::time::sleep(ALIVE_CHECK) => {
                if conn.handle.is_closed() {
                    return Err("The connection to the server was lost.".to_string());
                }
            }
        }
    }
}

fn origin(peer: SocketAddr) -> (String, u32) {
    (peer.ip().to_string(), u32::from(peer.port()))
}

async fn serve_local(
    conn: &Connection,
    mut tcp: TcpStream,
    peer: SocketAddr,
    host: &str,
    port: u16,
) {
    let (oa, op) = origin(peer);
    if let Ok(channel) = conn
        .handle
        .channel_open_direct_tcpip(host.to_string(), u32::from(port), oa, op)
        .await
    {
        let mut stream = channel.into_stream();
        let _ = tokio::io::copy_bidirectional(&mut tcp, &mut stream).await;
    }
}

async fn serve_socks(conn: &Connection, mut tcp: TcpStream, peer: SocketAddr) {
    let Ok((host, port)) = socks::accept(&mut tcp).await else {
        return;
    };
    let (oa, op) = origin(peer);
    match conn
        .handle
        .channel_open_direct_tcpip(host, u32::from(port), oa, op)
        .await
    {
        Ok(channel) => {
            if socks::reply(&mut tcp, socks::REP_OK).await.is_ok() {
                let mut stream = channel.into_stream();
                let _ = tokio::io::copy_bidirectional(&mut tcp, &mut stream).await;
            }
        }
        Err(_) => {
            let _ = socks::reply(&mut tcp, socks::REP_FAILURE).await;
        }
    }
}
