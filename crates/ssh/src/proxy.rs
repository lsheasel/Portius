//! Proxy for the first connection: SOCKS5 (RFC 1928/1929) and HTTP CONNECT with Basic auth.
//! With SOCKS5, names go to the proxy as ATYP 3, so they are resolved there.
//! Error messages only name the address and the reason, never the password.

use crate::CONNECT_TIMEOUT_SECS;
use portius_core::model::{Proxy, ProxyKind};
use std::net::{IpAddr, Ipv6Addr};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

/// Longest response head we read from an HTTP proxy.
const MAX_HTTP_HEAD: usize = 16 * 1024;

pub(crate) async fn open_tcp(
    host: &str,
    port: u16,
    proxy: Option<&Proxy>,
) -> Result<TcpStream, String> {
    match proxy {
        None => tcp_connect(host, port).await,
        Some(p) => connect_via(p, host, port).await,
    }
}

pub(crate) async fn tcp_connect(host: &str, port: u16) -> Result<TcpStream, String> {
    let tcp = tokio::time::timeout(
        Duration::from_secs(CONNECT_TIMEOUT_SECS),
        TcpStream::connect((host, port)),
    )
    .await
    .map_err(|_| format!("Timed out connecting to {host}:{port}"))?
    .map_err(|e| format!("Connection to {host}:{port} failed: {}", crate::io_text(&e)))?;
    let _ = tcp.set_nodelay(true);
    Ok(tcp)
}

/// Connects to `host:port` through the proxy. Connecting and negotiating
/// together may take at most [`CONNECT_TIMEOUT_SECS`].
pub(crate) async fn connect_via(proxy: &Proxy, host: &str, port: u16) -> Result<TcpStream, String> {
    let name = proxy_name(proxy);
    if proxy.host.trim().is_empty() || proxy.port == 0 {
        return Err("The proxy address or port is missing.".into());
    }
    let work = async {
        let mut tcp = TcpStream::connect((proxy.host.as_str(), proxy.port))
            .await
            .map_err(|e| format!("Proxy {name} is unreachable: {}", crate::io_text(&e)))?;
        let _ = tcp.set_nodelay(true);
        match proxy.kind {
            ProxyKind::Socks5 => socks5_connect(&mut tcp, proxy, host, port).await?,
            ProxyKind::Http => http_connect(&mut tcp, proxy, host, port).await?,
        }
        Ok::<_, String>(tcp)
    };
    tokio::time::timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS), work)
        .await
        .map_err(|_| format!("Timed out talking to proxy {name}"))?
}

fn proxy_name(p: &Proxy) -> String {
    host_port(&p.host, p.port)
}

/// `host:port`, IPv6 addresses in square brackets.
fn host_port(host: &str, port: u16) -> String {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if bare.parse::<Ipv6Addr>().is_ok() {
        format!("[{bare}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn io_err(name: &str, e: std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::UnexpectedEof {
        format!("Proxy {name} closed the connection early.")
    } else {
        format!("Connection to proxy {name} failed: {}", crate::io_text(&e))
    }
}

/// User and password, if a user is set.
fn credentials(p: &Proxy) -> Option<(&str, &str)> {
    let user = p.username.as_deref().filter(|u| !u.is_empty())?;
    Some((user, p.password.as_ref().map(|s| s.expose()).unwrap_or("")))
}

const SOCKS_NO_AUTH: u8 = 0x00;
const SOCKS_USER_PASS: u8 = 0x02;

/// SOCKS5 negotiation (RFC 1928) on an already open stream.
pub(crate) async fn socks5_connect<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
    proxy: &Proxy,
    host: &str,
    port: u16,
) -> Result<(), String> {
    let name = proxy_name(proxy);
    let io = |e| io_err(&name, e);
    let creds = credentials(proxy);

    // Greeting: no auth, and with a user also user/password
    let greeting: &[u8] = if creds.is_some() {
        &[5, 2, SOCKS_NO_AUTH, SOCKS_USER_PASS]
    } else {
        &[5, 1, SOCKS_NO_AUTH]
    };
    s.write_all(greeting).await.map_err(io)?;
    let mut choice = [0u8; 2];
    s.read_exact(&mut choice).await.map_err(io)?;
    if choice[0] != 5 {
        return Err(format!("Proxy {name} does not speak SOCKS5."));
    }
    match (choice[1], creds) {
        (SOCKS_NO_AUTH, _) => {}
        (SOCKS_USER_PASS, Some((user, pass))) => {
            // RFC 1929: version 1, length and user, length and password
            if user.len() > 255 || pass.len() > 255 {
                return Err(
                    "User or password for the proxy is too long (at most 255 bytes).".into(),
                );
            }
            let mut msg = Vec::with_capacity(3 + user.len() + pass.len());
            msg.push(1);
            msg.push(user.len() as u8);
            msg.extend_from_slice(user.as_bytes());
            msg.push(pass.len() as u8);
            msg.extend_from_slice(pass.as_bytes());
            s.write_all(&msg).await.map_err(io)?;
            let mut status = [0u8; 2];
            s.read_exact(&mut status).await.map_err(io)?;
            if status[1] != 0 {
                return Err(format!(
                    "Proxy {name} refuses: wrong user or password for the proxy."
                ));
            }
        }
        (0xFF, None) | (SOCKS_USER_PASS, None) => {
            return Err(format!(
                "Proxy {name} refuses: it requires a login, but no user is set."
            ));
        }
        (0xFF, Some(_)) => {
            return Err(format!(
                "Proxy {name} refuses: none of the offered login methods is accepted."
            ));
        }
        (other, _) => {
            return Err(format!(
                "Proxy {name} picked an unknown login method ({other:#04x})."
            ));
        }
    }

    // Request: CONNECT to the destination
    let mut req = vec![5, 0x01, 0x00];
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    match bare.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => {
            req.push(0x01);
            req.extend_from_slice(&ip.octets());
        }
        Ok(IpAddr::V6(ip)) => {
            req.push(0x04);
            req.extend_from_slice(&ip.octets());
        }
        Err(_) => {
            if host.is_empty() || host.len() > 255 {
                return Err(format!(
                    "The name {host:?} cannot be resolved through the proxy (empty or longer than 255 bytes)."
                ));
            }
            req.push(0x03);
            req.push(host.len() as u8);
            req.extend_from_slice(host.as_bytes());
        }
    }
    req.extend_from_slice(&port.to_be_bytes());
    s.write_all(&req).await.map_err(io)?;

    let mut head = [0u8; 4];
    s.read_exact(&mut head).await.map_err(io)?;
    if head[0] != 5 {
        return Err(format!("Proxy {name} does not speak SOCKS5."));
    }
    if head[1] != 0 {
        return Err(format!(
            "Proxy {name} refuses: {}",
            socks_reply_text(head[1])
        ));
    }
    // Skip the bound address; after that the stream belongs to the destination
    let rest = match head[3] {
        0x01 => 4 + 2,
        0x04 => 16 + 2,
        0x03 => {
            let mut len = [0u8; 1];
            s.read_exact(&mut len).await.map_err(io)?;
            usize::from(len[0]) + 2
        }
        other => {
            return Err(format!(
                "Proxy {name} replied with an unknown address type ({other:#04x})."
            ));
        }
    };
    let mut skip = vec![0u8; rest];
    s.read_exact(&mut skip).await.map_err(io)?;
    Ok(())
}

/// Text for a SOCKS5 reply code (RFC 1928, section 6).
fn socks_reply_text(code: u8) -> String {
    match code {
        0x01 => "general proxy failure".into(),
        0x02 => "connection not allowed by the proxy's rules".into(),
        0x03 => "network unreachable".into(),
        0x04 => "destination unreachable".into(),
        0x05 => "destination refused the connection".into(),
        0x06 => "timed out (TTL expired)".into(),
        0x07 => "command not supported".into(),
        0x08 => "address type not supported".into(),
        other => format!("unknown error code {other:#04x}"),
    }
}

/// HTTP CONNECT negotiation on an already open stream. Reads the response
/// byte by byte up to the empty line, so no data from the destination gets lost.
pub(crate) async fn http_connect<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
    proxy: &Proxy,
    host: &str,
    port: u16,
) -> Result<(), String> {
    let name = proxy_name(proxy);
    let io = |e| io_err(&name, e);
    if host.is_empty()
        || host
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return Err(format!("Invalid destination name {host:?} for the proxy."));
    }
    let target = host_port(host, port);
    let mut req = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n");
    if let Some((user, pass)) = credentials(proxy) {
        req.push_str("Proxy-Authorization: Basic ");
        req.push_str(&base64(format!("{user}:{pass}").as_bytes()));
        req.push_str("\r\n");
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).await.map_err(io)?;

    let mut head = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= MAX_HTTP_HEAD {
            return Err(format!("Proxy {name} sent a response that is too long."));
        }
        s.read_exact(&mut byte).await.map_err(io)?;
        head.push(byte[0]);
        // Stop early if this is not HTTP
        if head.len() == 5 && &head[..] != b"HTTP/" {
            return Err(format!("Proxy {name} does not respond like an HTTP proxy."));
        }
    }
    let text = String::from_utf8_lossy(&head);
    let status_line = text.lines().next().unwrap_or("");
    let mut parts = status_line.splitn(3, ' ');
    let (version, code, reason) = (
        parts.next().unwrap_or(""),
        parts.next().unwrap_or(""),
        parts.next().unwrap_or("").trim(),
    );
    let code: u16 = match code.parse() {
        Ok(c) if version.starts_with("HTTP/") && (100..600).contains(&c) => c,
        _ => return Err(format!("Proxy {name} does not respond like an HTTP proxy.")),
    };
    if (200..300).contains(&code) {
        return Ok(());
    }
    let why = match code {
        407 if credentials(proxy).is_some() => "wrong user or password for the proxy".to_string(),
        407 => "it requires a login, but no user is set".to_string(),
        _ if reason.is_empty() => format!("Status {code}"),
        _ => format!("{code} {reason}"),
    };
    Err(format!("Proxy {name} refuses: {why}"))
}

/// Base64 (standard alphabet with padding) for Basic auth.
fn base64(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use portius_core::secret::Secret;
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    fn proxy(kind: ProxyKind, port: u16, user: Option<(&str, &str)>) -> Proxy {
        Proxy {
            kind,
            host: "127.0.0.1".into(),
            port,
            username: user.map(|u| u.0.to_string()),
            password: user.map(|u| Secret::new(u.1)),
        }
    }

    /// Fake proxy: accepts one connection, runs `script` and returns
    /// what the client sent.
    async fn fake<F, Fut>(script: F) -> (u16, tokio::task::JoinHandle<Vec<u8>>)
    where
        F: FnOnce(TcpStream) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Vec<u8>> + Send,
    {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let h = tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            script(s).await
        });
        (port, h)
    }

    async fn read_n(s: &mut TcpStream, n: usize) -> Vec<u8> {
        let mut b = vec![0u8; n];
        s.read_exact(&mut b).await.unwrap();
        b
    }

    async fn read_http_head(s: &mut TcpStream) -> String {
        let mut head = Vec::new();
        let mut b = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            s.read_exact(&mut b).await.unwrap();
            head.push(b[0]);
        }
        String::from_utf8(head).unwrap()
    }

    #[test]
    fn base64_matches_rfc4648_examples() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(
            base64(b"Aladdin:open sesame"),
            "QWxhZGRpbjpvcGVuIHNlc2FtZQ=="
        );
    }

    #[test]
    fn host_port_brackets_ipv6() {
        assert_eq!(host_port("::1", 22), "[::1]:22");
        assert_eq!(host_port("[::1]", 22), "[::1]:22");
        assert_eq!(host_port("example.org", 80), "example.org:80");
    }

    #[tokio::test]
    async fn socks5_without_auth_sends_domain_name() {
        let (port, server) = fake(|mut s| async move {
            let hello = read_n(&mut s, 3).await;
            s.write_all(&[5, 0]).await.unwrap();
            let mut req = read_n(&mut s, 5).await;
            let len = req[4] as usize;
            req.extend(read_n(&mut s, len + 2).await);
            s.write_all(&[5, 0, 0, 1, 10, 0, 0, 1, 0, 80])
                .await
                .unwrap();
            s.write_all(b"DEST").await.unwrap();
            [hello, req].concat()
        })
        .await;
        let mut tcp = connect_via(&proxy(ProxyKind::Socks5, port, None), "server.example", 22)
            .await
            .unwrap();
        let mut got = [0u8; 4];
        tcp.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"DEST", "data from the destination is not lost");
        let sent = server.await.unwrap();
        let mut want = vec![5, 1, 0, 5, 1, 0, 3, 14];
        want.extend_from_slice(b"server.example");
        want.extend_from_slice(&22u16.to_be_bytes());
        assert_eq!(sent, want);
    }

    #[tokio::test]
    async fn socks5_ip_targets_use_ip_address_types() {
        for (host, atyp, len) in [("10.1.2.3", 1u8, 4usize), ("::1", 4, 16), ("[::1]", 4, 16)] {
            let (port, server) = fake(move |mut s| async move {
                read_n(&mut s, 3).await;
                s.write_all(&[5, 0]).await.unwrap();
                let req = read_n(&mut s, 4 + len + 2).await;
                // Bound address as a name, must be skipped correctly
                s.write_all(&[5, 0, 0, 3, 3, b'a', b'b', b'c', 0, 1])
                    .await
                    .unwrap();
                req
            })
            .await;
            connect_via(&proxy(ProxyKind::Socks5, port, None), host, 2222)
                .await
                .unwrap();
            let req = server.await.unwrap();
            assert_eq!(req[3], atyp, "{host}");
            assert_eq!(&req[4 + len..], &2222u16.to_be_bytes());
        }
    }

    #[tokio::test]
    async fn socks5_with_user_and_password() {
        let (port, server) = fake(|mut s| async move {
            let hello = read_n(&mut s, 4).await;
            s.write_all(&[5, 2]).await.unwrap();
            let mut auth = read_n(&mut s, 2).await;
            let ulen = auth[1] as usize;
            auth.extend(read_n(&mut s, ulen + 1).await);
            let plen = *auth.last().unwrap() as usize;
            auth.extend(read_n(&mut s, plen).await);
            s.write_all(&[1, 0]).await.unwrap();
            read_n(&mut s, 4 + 4 + 2).await;
            s.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
            [hello, auth].concat()
        })
        .await;
        connect_via(
            &proxy(ProxyKind::Socks5, port, Some(("anna", "secret"))),
            "1.2.3.4",
            22,
        )
        .await
        .unwrap();
        let sent = server.await.unwrap();
        assert_eq!(&sent[..4], &[5, 2, 0, 2]);
        assert_eq!(&sent[4..], b"\x01\x04anna\x06secret");
    }

    #[tokio::test]
    async fn socks5_wrong_password_is_reported_without_the_password() {
        let (port, _server) = fake(|mut s| async move {
            read_n(&mut s, 4).await;
            s.write_all(&[5, 2]).await.unwrap();
            let mut b = [0u8; 64];
            let _ = s.read(&mut b).await;
            s.write_all(&[1, 1]).await.unwrap();
            Vec::new()
        })
        .await;
        let e = connect_via(
            &proxy(ProxyKind::Socks5, port, Some(("anna", "top-secret"))),
            "x",
            22,
        )
        .await
        .unwrap_err();
        assert!(e.contains("refuses") && e.contains("wrong"), "{e}");
        assert!(!e.contains("top-secret"));
    }

    #[tokio::test]
    async fn socks5_demands_auth_but_none_configured() {
        let (port, _server) = fake(|mut s| async move {
            read_n(&mut s, 3).await;
            s.write_all(&[5, 0xFF]).await.unwrap();
            Vec::new()
        })
        .await;
        let e = connect_via(&proxy(ProxyKind::Socks5, port, None), "x", 22)
            .await
            .unwrap_err();
        assert!(
            e.starts_with(&format!("Proxy 127.0.0.1:{port} refuses:")),
            "{e}"
        );
        assert!(e.contains("login"), "{e}");
    }

    #[tokio::test]
    async fn socks5_connect_rejected_with_reason() {
        let (port, _server) = fake(|mut s| async move {
            read_n(&mut s, 3).await;
            s.write_all(&[5, 0]).await.unwrap();
            let mut b = [0u8; 64];
            let _ = s.read(&mut b).await;
            s.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
            Vec::new()
        })
        .await;
        let e = connect_via(&proxy(ProxyKind::Socks5, port, None), "closed.example", 22)
            .await
            .unwrap_err();
        assert_eq!(
            e,
            format!("Proxy 127.0.0.1:{port} refuses: destination refused the connection")
        );
    }

    #[tokio::test]
    async fn socks5_garbage_and_early_close() {
        let (port, _server) = fake(|mut s| async move {
            read_n(&mut s, 3).await;
            s.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n")
                .await
                .unwrap();
            Vec::new()
        })
        .await;
        let e = connect_via(&proxy(ProxyKind::Socks5, port, None), "x", 22)
            .await
            .unwrap_err();
        assert!(e.contains("does not speak SOCKS5"), "{e}");

        let (port, _server) = fake(|mut s| async move {
            read_n(&mut s, 3).await;
            Vec::new() // closes without replying
        })
        .await;
        let e = connect_via(&proxy(ProxyKind::Socks5, port, None), "x", 22)
            .await
            .unwrap_err();
        assert!(e.contains("closed the connection early"), "{e}");
    }

    #[tokio::test]
    async fn unreachable_proxy_and_missing_address() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let e = connect_via(&proxy(ProxyKind::Http, port, None), "x", 22)
            .await
            .unwrap_err();
        assert!(e.contains("unreachable"), "{e}");
        let mut p = proxy(ProxyKind::Socks5, 0, None);
        p.port = 0;
        assert!(
            connect_via(&p, "x", 22)
                .await
                .unwrap_err()
                .contains("missing")
        );
    }

    #[tokio::test]
    async fn http_connect_success_keeps_following_data() {
        let (port, server) = fake(|mut s| async move {
            let head = read_http_head(&mut s).await;
            s.write_all(b"HTTP/1.1 200 Connection established\r\nVia: fake\r\n\r\nSSH-2.0-x\r\n")
                .await
                .unwrap();
            head.into_bytes()
        })
        .await;
        let mut tcp = connect_via(&proxy(ProxyKind::Http, port, None), "target.example", 2222)
            .await
            .unwrap();
        let mut got = [0u8; 9];
        tcp.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"SSH-2.0-x");
        let head = String::from_utf8(server.await.unwrap()).unwrap();
        assert_eq!(
            head,
            "CONNECT target.example:2222 HTTP/1.1\r\nHost: target.example:2222\r\n\r\n"
        );
    }

    #[tokio::test]
    async fn http_connect_sends_basic_auth_and_brackets_ipv6() {
        let (port, server) = fake(|mut s| async move {
            let head = read_http_head(&mut s).await;
            s.write_all(b"HTTP/1.0 200 OK\r\n\r\n").await.unwrap();
            head.into_bytes()
        })
        .await;
        connect_via(
            &proxy(ProxyKind::Http, port, Some(("Aladdin", "open sesame"))),
            "::1",
            22,
        )
        .await
        .unwrap();
        let head = String::from_utf8(server.await.unwrap()).unwrap();
        assert!(head.starts_with("CONNECT [::1]:22 HTTP/1.1\r\n"), "{head}");
        assert!(
            head.contains("\r\nProxy-Authorization: Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ==\r\n"),
            "{head}"
        );
    }

    #[tokio::test]
    async fn http_connect_rejections() {
        for (answer, user, want) in [
            (
                &b"HTTP/1.1 403 Forbidden\r\n\r\n"[..],
                None,
                "refuses: 403 Forbidden",
            ),
            (
                b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n",
                None,
                "requires a login",
            ),
            (
                b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n",
                Some(("a", "b")),
                "wrong user or password for the proxy",
            ),
            (b"HTTP/1.1 502\r\n\r\n", None, "refuses: Status 502"),
            (
                b"SSH-2.0-OpenSSH\r\n\r\n",
                None,
                "not respond like an HTTP proxy",
            ),
            (
                b"HTTP/1.1 abc\r\n\r\n",
                None,
                "not respond like an HTTP proxy",
            ),
            (b"HTTP/1.1 200 OK\r\n", None, "closed the connection early"),
        ] {
            let answer = answer.to_vec();
            let (port, _server) = fake(move |mut s| async move {
                read_http_head(&mut s).await;
                s.write_all(&answer).await.unwrap();
                Vec::new()
            })
            .await;
            let e = connect_via(&proxy(ProxyKind::Http, port, user), "x", 22)
                .await
                .unwrap_err();
            assert!(e.starts_with(&format!("Proxy 127.0.0.1:{port} ")), "{e}");
            assert!(e.contains(want), "{e} should contain {want:?}");
        }
    }

    #[tokio::test]
    async fn http_connect_rejects_endless_headers() {
        let (port, _server) = fake(|mut s| async move {
            read_http_head(&mut s).await;
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\n").await;
            let line = b"X-Filler: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\r\n";
            for _ in 0..1000 {
                if s.write_all(line).await.is_err() {
                    break;
                }
            }
            Vec::new()
        })
        .await;
        let e = connect_via(&proxy(ProxyKind::Http, port, None), "x", 22)
            .await
            .unwrap_err();
        assert!(e.contains("too long"), "{e}");
    }

    #[tokio::test]
    async fn http_connect_rejects_bad_target_names() {
        let mut s = tokio::io::duplex(64).0;
        let p = proxy(ProxyKind::Http, 1, None);
        assert!(
            http_connect(&mut s, &p, "a b", 22)
                .await
                .unwrap_err()
                .contains("Invalid")
        );
        assert!(http_connect(&mut s, &p, "a\r\nX: y", 22).await.is_err());
    }
}
