//! Connection setup for terminal, SFTP and port forwarding, optionally through
//! jump hosts. Each hop presents its own host key and is checked on its own;
//! a jump host only sees encrypted data of the connection behind it.

use crate::hostkey::HostKeyInfo;
use crate::proxy;
use crate::{CONNECT_TIMEOUT_SECS, KEEPALIVE_SECS};
use portius_core::secret::Secret;
use russh::client::{self, AuthResult, KeyboardInteractiveAuthResponse};
use russh::keys::PublicKeyOrCertificate;
use russh::keys::{
    Certificate, PrivateKey, PrivateKeyWithHashAlg, decode_secret_key, ssh_key::PublicKey,
};
use russh::{Channel, Disconnect};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;

/// Credentials of one hop. If both are set, the key is tried first,
/// then the password (like OpenSSH).
#[derive(Clone, Default)]
pub struct Auth {
    pub key: Option<KeyAuth>,
    pub password: Option<Secret>,
}

#[derive(Clone)]
pub struct KeyAuth {
    /// Private key in OpenSSH format (may be encrypted)
    pub private_openssh: Secret,
    pub passphrase: Option<Secret>,
    /// OpenSSH certificate for the key (one line as in "*-cert.pub")
    pub certificate: Option<String>,
}

/// Further settings of a connection (for terminal, SFTP and forwards).
#[derive(Clone, Debug)]
pub struct SessionOptions {
    /// Proxy for the first connection (target or first jump host)
    pub proxy: Option<portius_core::model::Proxy>,
    /// Environment variables for the shell (like SendEnv; the server must allow them)
    pub env: Vec<(String, String)>,
    /// Keepalive in seconds, 0 = off
    pub keepalive_secs: u32,
    /// After the shell starts, ask once which system the server runs
    /// ([`SessionEvent::System`](crate::SessionEvent::System))
    pub detect_os: bool,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            proxy: None,
            env: Vec::new(),
            keepalive_secs: KEEPALIVE_SECS as u32,
            detect_os: false,
        }
    }
}

impl Auth {
    pub fn password(pw: impl Into<String>) -> Self {
        Self {
            key: None,
            password: Some(Secret::new(pw)),
        }
    }

    pub fn key(private_openssh: Secret, passphrase: Option<Secret>) -> Self {
        Self {
            key: Some(KeyAuth {
                private_openssh,
                passphrase,
                certificate: None,
            }),
            password: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.key.is_none() && self.password.as_ref().is_none_or(|p| p.is_empty())
    }
}

impl std::fmt::Debug for Auth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match (&self.key, &self.password) {
            (Some(_), Some(_)) => "Auth(key ***, password ***)",
            (Some(_), None) => "Auth(key ***)",
            (None, Some(_)) => "Auth(password ***)",
            (None, None) => "Auth(none)",
        })
    }
}

/// One hop of the connection (jump host or target).
#[derive(Debug, Clone)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth: Auth,
}

/// Asks the UI whether a host key is trusted. The answer comes through
/// the receiver; if the sender is dropped, that counts as no.
pub type AskHostKey =
    Arc<dyn Fn(String, u16, HostKeyInfo) -> oneshot::Receiver<bool> + Send + Sync>;

/// Where the connection setup currently is (shown in the UI).
/// With jump hosts, each stage applies to the server in question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage {
    /// TCP connection or tunnel through the previous server
    Reaching { host: String, port: u16 },
    /// The server has presented its key
    Verifying { host: String, port: u16 },
    SigningIn {
        host: String,
        port: u16,
        user: String,
    },
    /// Logged in, the shell is starting
    StartingShell,
}

pub type ProgressFn = Arc<dyn Fn(Stage) + Send + Sync>;

/// Target for remote forwards: connections the server hands in through
/// `tcpip_forward` go there.
#[derive(Debug, Clone)]
pub(crate) struct RemoteTarget {
    pub host: String,
    pub port: u16,
}

pub(crate) struct Handler {
    ask: AskHostKey,
    host: String,
    port: u16,
    agent_forwarding: bool,
    remote_target: Option<RemoteTarget>,
    progress: Option<ProgressFn>,
}

impl client::Handler for Handler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        offered: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        // Host certificates are not checked against a CA; what counts is the
        // key inside, just like a normal host key (TOFU).
        let key = match offered {
            PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
            PublicKeyOrCertificate::Certificate(cert) => PublicKey::from(cert.public_key().clone()),
        };
        if let Some(p) = &self.progress {
            p(Stage::Verifying {
                host: self.host.clone(),
                port: self.port,
            });
        }
        let answer = (self.ask)(self.host.clone(), self.port, HostKeyInfo::from_key(&key));
        Ok(answer.await.unwrap_or(false))
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: Channel<client::Msg>,
        _connected_address: &str,
        _connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        // Only accept if we requested a forward ourselves
        let Some(target) = self.remote_target.clone() else {
            return Ok(()); // dropping = rejecting
        };
        reply.accept().await;
        tokio::spawn(async move {
            let addr = (target.host.as_str(), target.port);
            let connect = tokio::time::timeout(
                Duration::from_secs(CONNECT_TIMEOUT_SECS),
                tokio::net::TcpStream::connect(addr),
            );
            if let Ok(Ok(mut tcp)) = connect.await {
                let mut stream = channel.into_stream();
                let _ = tokio::io::copy_bidirectional(&mut stream, &mut tcp).await;
            }
        });
        Ok(())
    }

    async fn server_channel_open_agent_forward(
        &mut self,
        channel: Channel<client::Msg>,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        if !self.agent_forwarding {
            return Ok(()); // not requested: reject
        }
        match open_local_agent().await {
            Some(mut agent) => {
                reply.accept().await;
                tokio::spawn(async move {
                    let mut stream = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut stream, &mut agent).await;
                });
            }
            None => drop(reply),
        }
        Ok(())
    }
}

#[cfg(windows)]
async fn open_local_agent() -> Option<tokio::net::windows::named_pipe::NamedPipeClient> {
    tokio::net::windows::named_pipe::ClientOptions::new()
        .open(r"\\.\pipe\openssh-ssh-agent")
        .ok()
}

#[cfg(not(windows))]
async fn open_local_agent() -> Option<tokio::net::UnixStream> {
    let path = std::env::var_os("SSH_AUTH_SOCK")?;
    tokio::net::UnixStream::connect(path).await.ok()
}

/// What the last hop should be able to do on top.
#[derive(Clone, Default)]
pub(crate) struct Extras {
    pub agent_forwarding: bool,
    pub remote_target: Option<RemoteTarget>,
    pub progress: Option<ProgressFn>,
    /// Proxy (only for the first hop) and keepalive (for all hops)
    pub options: SessionOptions,
}

/// A fully logged-in connection. Keeps the jump hosts alive.
pub(crate) struct Connection {
    pub handle: client::Handle<Handler>,
    jumps: Vec<client::Handle<Handler>>,
}

impl Connection {
    pub async fn close(&self) {
        let _ = self
            .handle
            .disconnect(Disconnect::ByApplication, "", "en")
            .await;
        for j in self.jumps.iter().rev() {
            let _ = j.disconnect(Disconnect::ByApplication, "", "en").await;
        }
    }
}

/// russh settings; `keepalive_secs` 0 turns keepalive off.
fn config(keepalive_secs: u32) -> Arc<client::Config> {
    Arc::new(client::Config {
        keepalive_interval: keepalive_interval(keepalive_secs),
        keepalive_max: 3,
        inactivity_timeout: None,
        ..Default::default()
    })
}

fn keepalive_interval(secs: u32) -> Option<Duration> {
    (secs > 0).then(|| Duration::from_secs(u64::from(secs)))
}

/// Sets up the connection: first `jumps` in order, then `target`.
/// A proxy from `extras.options` only applies to the first hop.
pub(crate) async fn connect(
    target: &Endpoint,
    jumps: &[Endpoint],
    ask: &AskHostKey,
    extras: Extras,
) -> Result<Connection, String> {
    let mut handles: Vec<client::Handle<Handler>> = Vec::new();
    let stages: Vec<&Endpoint> = jumps.iter().chain(std::iter::once(target)).collect();
    let last = stages.len() - 1;
    let keepalive = extras.options.keepalive_secs;
    for (i, ep) in stages.into_iter().enumerate() {
        let is_target = i == last;
        let handler = Handler {
            ask: ask.clone(),
            host: ep.host.clone(),
            port: ep.port,
            agent_forwarding: is_target && extras.agent_forwarding,
            remote_target: if is_target {
                extras.remote_target.clone()
            } else {
                None
            },
            progress: extras.progress.clone(),
        };
        let report = |st: Stage| {
            if let Some(p) = &extras.progress {
                p(st);
            }
        };
        report(Stage::Reaching {
            host: ep.host.clone(),
            port: ep.port,
        });
        let stage = async {
            let mut session = match handles.last() {
                None => {
                    let tcp =
                        proxy::open_tcp(&ep.host, ep.port, extras.options.proxy.as_ref()).await?;
                    client::connect_stream(config(keepalive), tcp, handler)
                        .await
                        .map_err(handshake_error)?
                }
                Some(prev) => {
                    let channel = tokio::time::timeout(
                        Duration::from_secs(CONNECT_TIMEOUT_SECS),
                        prev.channel_open_direct_tcpip(
                            ep.host.clone(),
                            u32::from(ep.port),
                            "127.0.0.1",
                            0,
                        ),
                    )
                    .await
                    .map_err(|_| "Timed out opening the tunnel through the jump host".to_string())?
                    .map_err(|e| format!("The jump host does not allow the connection: {e}"))?;
                    client::connect_stream(config(keepalive), channel.into_stream(), handler)
                        .await
                        .map_err(handshake_error)?
                }
            };
            report(Stage::SigningIn {
                host: ep.host.clone(),
                port: ep.port,
                user: ep.username.clone(),
            });
            authenticate(&mut session, ep).await?;
            Ok::<_, String>(session)
        };
        match stage.await {
            Ok(s) => handles.push(s),
            Err(e) if is_target && jumps.is_empty() => return Err(e),
            Err(e) if is_target => return Err(format!("{}:{}: {e}", ep.host, ep.port)),
            Err(e) => return Err(format!("Jump host {}:{}: {e}", ep.host, ep.port)),
        }
    }
    let handle = handles.pop().expect("at least one hop");
    Ok(Connection {
        handle,
        jumps: handles,
    })
}

fn handshake_error(e: russh::Error) -> String {
    match e {
        russh::Error::UnknownKey => "The host key was not confirmed.".to_string(),
        other => format!("SSH connection failed: {other}"),
    }
}

const AUTH_FAILED: &str = "Login failed: wrong user, password or key.";

async fn authenticate(session: &mut client::Handle<Handler>, ep: &Endpoint) -> Result<(), String> {
    if ep.auth.is_empty() {
        return Err("No password or key is set for this connection.".into());
    }
    tokio::time::timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS), async {
        if let Some(k) = &ep.auth.key {
            let key = decode_secret_key(
                k.private_openssh.expose(),
                k.passphrase.as_ref().map(|s| s.expose()),
            )
            .map_err(|_| {
                "The key cannot be opened (wrong passphrase or unknown format).".to_string()
            })?;
            let cert = k
                .certificate
                .as_deref()
                .filter(|c| !c.trim().is_empty())
                .map(|c| parse_certificate(c, &key))
                .transpose()?;
            let key = Arc::new(key);
            let hash = session
                .best_supported_rsa_hash()
                .await
                .map_err(|e| format!("Login failed: {e}"))?
                .flatten();
            // First with the certificate, then with the key alone (like OpenSSH)
            if let Some(cert) = cert {
                let r = session
                    .authenticate_openssh_cert(
                        &ep.username,
                        PrivateKeyWithHashAlg::new(key.clone(), hash),
                        cert,
                    )
                    .await
                    .map_err(|e| format!("Login failed: {e}"))?;
                if matches!(r, AuthResult::Success) {
                    return Ok(());
                }
            }
            let r = session
                .authenticate_publickey(&ep.username, PrivateKeyWithHashAlg::new(key, hash))
                .await
                .map_err(|e| format!("Login failed: {e}"))?;
            if matches!(r, AuthResult::Success) {
                return Ok(());
            }
        }
        if let Some(pw) = ep.auth.password.as_ref().filter(|p| !p.is_empty()) {
            let r = session
                .authenticate_password(&ep.username, pw.expose())
                .await
                .map_err(|e| format!("Login failed: {e}"))?;
            if matches!(r, AuthResult::Success) {
                return Ok(());
            }
            // Many servers only allow passwords through "keyboard-interactive"
            if keyboard_interactive(session, &ep.username, pw).await {
                return Ok(());
            }
        }
        Err(AUTH_FAILED.to_string())
    })
    .await
    .map_err(|_| "Timed out while logging in".to_string())?
}

/// Reads an OpenSSH certificate (one line as in "*-cert.pub") and checks
/// that it belongs to the private key.
fn parse_certificate(text: &str, key: &PrivateKey) -> Result<Certificate, String> {
    let cert = Certificate::from_openssh(text.trim()).map_err(|_| {
        "The certificate cannot be read (expected one line as in \"*-cert.pub\").".to_string()
    })?;
    if cert.public_key() != key.public_key().key_data() {
        return Err("The certificate does not belong to this key.".into());
    }
    Ok(cert)
}

/// Answers hidden prompts with the password, visible ones with an empty string.
/// At most five rounds, so a server cannot keep asking forever.
async fn keyboard_interactive(
    session: &mut client::Handle<Handler>,
    user: &str,
    pw: &Secret,
) -> bool {
    let Ok(mut resp) = session
        .authenticate_keyboard_interactive_start(user, None)
        .await
    else {
        return false;
    };
    for _ in 0..5 {
        match resp {
            KeyboardInteractiveAuthResponse::Success => return true,
            KeyboardInteractiveAuthResponse::Failure { .. } => return false,
            KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                let answers =
                    keyboard_answers(&prompts.iter().map(|p| p.echo).collect::<Vec<_>>(), pw);
                match session
                    .authenticate_keyboard_interactive_respond(answers)
                    .await
                {
                    Ok(r) => resp = r,
                    Err(_) => return false,
                }
            }
        }
    }
    false
}

/// Answers for one "keyboard-interactive" round: the password only for
/// hidden prompts (echo = false), never for visible ones.
fn keyboard_answers(echo: &[bool], pw: &Secret) -> Vec<String> {
    echo.iter()
        .map(|e| {
            if *e {
                String::new()
            } else {
                pw.expose().to_string()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_shows_secrets() {
        let mut a = Auth::password("hunter2");
        a.key = Some(KeyAuth {
            private_openssh: Secret::new("PRIVATE"),
            passphrase: Some(Secret::new("pass")),
            certificate: None,
        });
        let s = format!("{a:?}");
        assert!(!s.contains("hunter2") && !s.contains("PRIVATE") && !s.contains("pass\""));
        assert_eq!(s, "Auth(key ***, password ***)");
    }

    #[test]
    fn empty_auth_is_detected() {
        assert!(Auth::default().is_empty());
        assert!(Auth::password("").is_empty());
        assert!(!Auth::password("x").is_empty());
        assert!(!Auth::key(Secret::new("k"), None).is_empty());
    }

    #[test]
    fn keepalive_zero_means_off() {
        assert_eq!(keepalive_interval(0), None);
        assert_eq!(keepalive_interval(15), Some(Duration::from_secs(15)));
        assert_eq!(SessionOptions::default().keepalive_secs, 30);
    }

    #[test]
    fn broken_certificate_gives_clear_error() {
        use crate::keys::{KeyKind, generate};
        let k = generate(KeyKind::Ed25519, "cert-test", None).unwrap();
        let key = decode_secret_key(k.private_openssh.expose(), None).unwrap();
        for text in [
            "not a certificate",
            "ssh-ed25519-cert-v01@openssh.com AAAA broken",
            k.public_openssh.as_str(),
        ] {
            let e = parse_certificate(text, &key).unwrap_err();
            assert!(e.contains("certificate cannot be read"), "{e}");
        }
    }

    #[test]
    fn password_only_answers_hidden_prompts() {
        let pw = Secret::new("secret");
        assert_eq!(
            keyboard_answers(&[false, true, false], &pw),
            vec!["secret".to_string(), String::new(), "secret".to_string()]
        );
        assert!(keyboard_answers(&[], &pw).is_empty());
    }
}
