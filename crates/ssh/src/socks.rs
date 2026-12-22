//! SOCKS5 server (RFC 1928) for the dynamic forward. Only what browsers and
//! tools need: no authentication, only CONNECT, destination as IPv4, IPv6 or name.

use std::net::{Ipv4Addr, Ipv6Addr};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SocksError {
    Io,
    /// Not SOCKS5 (e.g. SOCKS4 or HTTP)
    Version,
    /// The client wants an authentication we do not offer
    NoMethod,
    /// Not CONNECT (BIND, UDP)
    Command,
    /// Unknown address type or broken name
    Address,
}

impl From<std::io::Error> for SocksError {
    fn from(_: std::io::Error) -> Self {
        SocksError::Io
    }
}

// Reply codes (RFC 1928, section 6)
pub(crate) const REP_OK: u8 = 0x00;
pub(crate) const REP_FAILURE: u8 = 0x01;
const REP_COMMAND: u8 = 0x07;
const REP_ADDRESS: u8 = 0x08;

/// Reads the greeting and the request and returns the requested destination.
/// On error, the client has already been sent a fitting reply.
pub(crate) async fn accept<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
) -> Result<(String, u16), SocksError> {
    let mut head = [0u8; 2];
    s.read_exact(&mut head).await?;
    if head[0] != 5 {
        return Err(SocksError::Version);
    }
    let mut methods = vec![0u8; head[1] as usize];
    s.read_exact(&mut methods).await?;
    if !methods.contains(&0x00) {
        s.write_all(&[5, 0xFF]).await?;
        return Err(SocksError::NoMethod);
    }
    s.write_all(&[5, 0x00]).await?;

    let mut req = [0u8; 4];
    s.read_exact(&mut req).await?;
    if req[0] != 5 {
        return Err(SocksError::Version);
    }
    if req[1] != 0x01 {
        reply(s, REP_COMMAND).await?;
        return Err(SocksError::Command);
    }
    let host = match req[3] {
        0x01 => {
            let mut b = [0u8; 4];
            s.read_exact(&mut b).await?;
            Ipv4Addr::from(b).to_string()
        }
        0x04 => {
            let mut b = [0u8; 16];
            s.read_exact(&mut b).await?;
            Ipv6Addr::from(b).to_string()
        }
        0x03 => {
            let mut len = [0u8; 1];
            s.read_exact(&mut len).await?;
            let mut b = vec![0u8; len[0] as usize];
            s.read_exact(&mut b).await?;
            match domain(&b) {
                Some(d) => d,
                None => {
                    reply(s, REP_ADDRESS).await?;
                    return Err(SocksError::Address);
                }
            }
        }
        _ => {
            reply(s, REP_ADDRESS).await?;
            return Err(SocksError::Address);
        }
    };
    let mut port = [0u8; 2];
    s.read_exact(&mut port).await?;
    Ok((host, u16::from_be_bytes(port)))
}

/// Name from the request: not empty, only visible ASCII characters.
fn domain(b: &[u8]) -> Option<String> {
    if b.is_empty() || !b.iter().all(|c| c.is_ascii_graphic()) {
        return None;
    }
    String::from_utf8(b.to_vec()).ok()
}

/// Reply to the request. The bound address is meaningless for us.
pub(crate) async fn reply<S: AsyncWrite + Unpin>(s: &mut S, code: u8) -> std::io::Result<()> {
    s.write_all(&[5, code, 0, 1, 0, 0, 0, 0, 0, 0]).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
    }

    /// Sends `client_bytes`, runs `accept`, returns the result and the reply.
    fn run(client_bytes: &[u8]) -> (Result<(String, u16), SocksError>, Vec<u8>) {
        rt().block_on(async {
            let (mut client, mut server) = duplex(1024);
            client.write_all(client_bytes).await.unwrap();
            // Close the write side: a truncated request then ends with EOF
            client.shutdown().await.unwrap();
            let res = tokio::time::timeout(std::time::Duration::from_secs(5), accept(&mut server))
                .await
                .expect("accept must not hang");
            drop(server);
            let mut answer = Vec::new();
            client.read_to_end(&mut answer).await.unwrap();
            (res, answer)
        })
    }

    #[test]
    fn connect_to_domain() {
        let mut req = vec![5, 1, 0, 5, 1, 0, 3, 11];
        req.extend_from_slice(b"example.com");
        req.extend_from_slice(&443u16.to_be_bytes());
        let (res, answer) = run(&req);
        assert_eq!(res, Ok(("example.com".to_string(), 443)));
        assert_eq!(answer, vec![5, 0]);
    }

    #[test]
    fn connect_to_ipv4_and_ipv6() {
        let (res, _) = run(&[5, 1, 0, 5, 1, 0, 1, 10, 0, 0, 1, 0, 80]);
        assert_eq!(res, Ok(("10.0.0.1".to_string(), 80)));
        let mut req = vec![5, 1, 0, 5, 1, 0, 4];
        req.extend_from_slice(&Ipv6Addr::LOCALHOST.octets());
        req.extend_from_slice(&[0, 22]);
        assert_eq!(run(&req).0, Ok(("::1".to_string(), 22)));
    }

    #[test]
    fn rejects_auth_only_clients() {
        let (res, answer) = run(&[5, 1, 2]);
        assert_eq!(res, Err(SocksError::NoMethod));
        assert_eq!(answer, vec![5, 0xFF]);
    }

    #[test]
    fn rejects_socks4_and_bind_and_udp() {
        assert_eq!(run(&[4, 1, 0, 80]).0, Err(SocksError::Version));
        let (res, answer) = run(&[5, 1, 0, 5, 2, 0, 1, 1, 2, 3, 4, 0, 80]);
        assert_eq!(res, Err(SocksError::Command));
        assert_eq!(answer[2..4], [5, REP_COMMAND]);
        assert_eq!(run(&[5, 1, 0, 5, 3, 0, 1]).0, Err(SocksError::Command));
    }

    #[test]
    fn rejects_bad_addresses() {
        let (res, answer) = run(&[5, 1, 0, 5, 1, 0, 9]);
        assert_eq!(res, Err(SocksError::Address));
        assert_eq!(answer[2..4], [5, REP_ADDRESS]);
        let mut req = vec![5, 1, 0, 5, 1, 0, 3, 3];
        req.extend_from_slice(b"a\nb");
        req.extend_from_slice(&[0, 80]);
        assert_eq!(run(&req).0, Err(SocksError::Address));
        assert_eq!(
            run(&[5, 1, 0, 5, 1, 0, 3, 0, 0, 80]).0,
            Err(SocksError::Address)
        );
    }

    #[test]
    fn truncated_request_is_an_io_error() {
        assert_eq!(run(&[5, 1, 0, 5, 1]).0, Err(SocksError::Io));
    }
}
