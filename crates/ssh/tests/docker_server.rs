//! Integration tests against `docker compose -f test/ssh-server/compose.yaml up -d --build`,
//! skipped without `TEST_SSH_PASSWORD`. `127.0.0.1:2222` is the outer server, `inner:22`
//! is only reachable from the Docker network and serves as the target behind the jump host.

use portius_core::model::ForwardKind;
use portius_core::secret::Secret;
use portius_ssh::forward::{ForwardEvent, ForwardParams, ForwardSpec, spawn_forward};
use portius_ssh::keys::{KeyKind, generate};
use portius_ssh::{
    Auth, ConnectParams, Endpoint, SessionCommand, SessionEvent, SessionHandle, spawn_session,
};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn password() -> Option<String> {
    std::env::var("TEST_SSH_PASSWORD")
        .ok()
        .filter(|p| !p.is_empty())
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

fn outer(auth: Auth) -> Endpoint {
    Endpoint {
        host: "127.0.0.1".into(),
        port: 2222,
        username: "tester".into(),
        auth,
    }
}

fn params(target: Endpoint, jumps: Vec<Endpoint>) -> ConnectParams {
    ConnectParams {
        target,
        jumps,
        cols: 80,
        rows: 24,
        agent_forwarding: false,
        options: Default::default(),
    }
}

/// Waits for events, answers host key questions with `trust`, collects
/// output. Returns the output, the end (if it ended) and the hosts asked about.
fn drive(
    h: &SessionHandle,
    trust: bool,
    until: impl Fn(&str, bool) -> bool,
) -> (String, Option<Option<String>>, Vec<String>) {
    let start = Instant::now();
    let mut out = String::new();
    let mut asked = Vec::new();
    let mut connected = false;
    while start.elapsed() < Duration::from_secs(30) {
        match h.events.recv_timeout(Duration::from_millis(200)) {
            Ok(SessionEvent::HostKey {
                host,
                port,
                info,
                reply,
            }) => {
                assert!(info.fingerprint.starts_with("SHA256:"));
                asked.push(format!("{host}:{port}"));
                reply.send(trust).unwrap();
            }
            Ok(SessionEvent::Connected) => connected = true,
            Ok(SessionEvent::Data(d)) => out.push_str(&String::from_utf8_lossy(&d)),
            Ok(
                SessionEvent::ExitStatus(_)
                | SessionEvent::Stage(_)
                | SessionEvent::System(_)
                | SessionEvent::Stats(_),
            ) => {}
            Ok(SessionEvent::Closed(e)) => return (out, Some(e), asked),
            Err(_) => {}
        }
        if until(&out, connected) {
            return (out, None, asked);
        }
    }
    panic!("timed out, output so far: {out:?}");
}

fn run_shell(
    rt: &tokio::runtime::Runtime,
    p: ConnectParams,
    command: &str,
    marker: &str,
) -> String {
    let h = spawn_session(rt.handle(), p, Arc::new(|| {}));
    let (_, closed, _) = drive(&h, true, |_, connected| connected);
    assert!(closed.is_none(), "ended early: {closed:?}");
    h.send(SessionCommand::Input(format!("{command}\n").into_bytes()));
    let (out, _, _) = drive(&h, true, |o, _| o.contains(marker));
    h.send(SessionCommand::Close);
    out
}

#[test]
fn shell_roundtrip_with_trusted_host_key() {
    let Some(pw) = password() else { return };
    let rt = runtime();
    let h = spawn_session(
        rt.handle(),
        params(outer(Auth::password(&pw)), vec![]),
        Arc::new(|| {}),
    );
    let (_, closed, asked) = drive(&h, true, |_, connected| connected);
    assert!(closed.is_none(), "session ended early: {closed:?}");
    assert_eq!(asked, ["127.0.0.1:2222"]);

    h.send(SessionCommand::Input(b"echo SHEASE-$((40+2))\n".to_vec()));
    let (out, _, _) = drive(&h, true, |o, _| o.contains("SHEASE-42"));
    assert!(out.contains("SHEASE-42"));

    h.send(SessionCommand::Resize {
        cols: 120,
        rows: 40,
    });
    h.send(SessionCommand::Input(b"stty size\n".to_vec()));
    let (out, _, _) = drive(&h, true, |o, _| o.contains("40 120"));
    assert!(out.contains("40 120"), "resize did not arrive: {out:?}");

    h.send(SessionCommand::Input(b"exit\n".to_vec()));
    let (_, closed, _) = drive(&h, true, |_, _| false);
    assert_eq!(closed, Some(None), "expected a clean end");
}

#[test]
fn a_killed_server_process_is_a_lost_connection() {
    let Some(pw) = password() else { return };
    let rt = runtime();
    let mut p = params(outer(Auth::password(&pw)), vec![]);
    // Keepalive notices a socket that stays open, but should not be needed here
    p.options.keepalive_secs = 2;
    let h = spawn_session(rt.handle(), p, Arc::new(|| {}));
    let (_, closed, _) = drive(&h, true, |_, connected| connected);
    assert!(closed.is_none(), "ended early: {closed:?}");
    // The parent of the shell is the sshd process that speaks to us
    let started = Instant::now();
    h.send(SessionCommand::Input(b"kill -9 $PPID\n".to_vec()));
    let (_, closed, _) = drive(&h, true, |_, _| false);
    assert_eq!(closed, Some(Some(portius_ssh::CONNECTION_LOST.to_string())));
    println!("noticed after {:.1} s", started.elapsed().as_secs_f64());
}

#[test]
fn the_system_is_detected_next_to_the_shell() {
    let Some(pw) = password() else { return };
    let rt = runtime();
    let mut p = params(outer(Auth::password(&pw)), vec![]);
    p.options.detect_os = true;
    let h = spawn_session(rt.handle(), p, Arc::new(|| {}));
    let start = Instant::now();
    let mut system = None;
    while system.is_none() && start.elapsed() < Duration::from_secs(30) {
        match h.events.recv_timeout(Duration::from_millis(200)) {
            Ok(SessionEvent::HostKey { reply, .. }) => reply.send(true).unwrap(),
            Ok(SessionEvent::System(text)) => system = Some(text),
            Ok(SessionEvent::Closed(e)) => panic!("ended early: {e:?}"),
            _ => {}
        }
    }
    let text = system.expect("no answer from the system probe");
    assert_ne!(
        portius_core::model::OsHint::detect(&text),
        portius_core::model::OsHint::Unknown,
        "{text:?}"
    );

    // So does the question for its load, as often as asked
    for _ in 0..2 {
        h.send(SessionCommand::Stats);
        let answer = loop {
            match h.events.recv_timeout(Duration::from_secs(15)).unwrap() {
                SessionEvent::Stats(a) => break a.expect("no answer"),
                SessionEvent::Closed(e) => panic!("ended early: {e:?}"),
                _ => {}
            }
        };
        let s = portius_core::stats::Sample::parse(&answer).expect("not readable");
        assert!(s.cpu.is_some() && s.memory.is_some() && !s.disks.is_empty());
    }

    // The shell keeps working next to the probe channel
    h.send(SessionCommand::Input(b"echo PROBE-$((40+2))\n".to_vec()));
    let (out, _, _) = drive(&h, true, |o, _| o.contains("PROBE-42"));
    assert!(out.contains("PROBE-42"));
    h.send(SessionCommand::Close);
}

#[test]
fn rejected_host_key_aborts_before_login() {
    let Some(pw) = password() else { return };
    let rt = runtime();
    let h = spawn_session(
        rt.handle(),
        params(outer(Auth::password(&pw)), vec![]),
        Arc::new(|| {}),
    );
    let (_, closed, _) = drive(&h, false, |_, _| false);
    let msg = closed.flatten().expect("expected an error message");
    assert!(msg.contains("not confirmed"), "{msg}");
}

#[test]
fn wrong_password_is_reported() {
    let Some(_) = password() else { return };
    let rt = runtime();
    let h = spawn_session(
        rt.handle(),
        params(outer(Auth::password("definitely-wrong")), vec![]),
        Arc::new(|| {}),
    );
    let (_, closed, _) = drive(&h, true, |_, _| false);
    let msg = closed.flatten().expect("expected an error message");
    assert!(msg.contains("Login failed"), "{msg}");
}

#[test]
fn closed_port_gives_clear_error() {
    let rt = runtime();
    let mut ep = outer(Auth::password("x"));
    ep.port = 1; // closed on localhost
    let h = spawn_session(rt.handle(), params(ep, vec![]), Arc::new(|| {}));
    let (_, closed, _) = drive(&h, true, |_, _| false);
    let msg = closed.flatten().expect("expected an error message");
    assert!(msg.contains("failed") || msg.contains("Timed out"), "{msg}");
}

#[test]
fn generated_key_logs_in_and_falls_back_to_password() {
    let Some(pw) = password() else { return };
    let rt = runtime();
    let key = generate(KeyKind::Ed25519, "docker-test", None).unwrap();
    // Add the public key through a password session
    let cmd = format!(
        "mkdir -p ~/.ssh && chmod 700 ~/.ssh && echo '{}' >> ~/.ssh/authorized_keys && chmod 600 ~/.ssh/authorized_keys && echo KEY-$((1+1))-OK",
        key.public_openssh
    );
    let out = run_shell(
        &rt,
        params(outer(Auth::password(&pw)), vec![]),
        &cmd,
        "KEY-2-OK",
    );
    assert!(out.contains("KEY-2-OK"));

    let only_key = Auth::key(key.private_openssh.clone(), None);
    let out = run_shell(
        &rt,
        params(outer(only_key), vec![]),
        "echo VIA-$((2+2))-KEY",
        "VIA-4-KEY",
    );
    assert!(out.contains("VIA-4-KEY"));

    // A foreign key fails, then the password kicks in
    let other = generate(KeyKind::Ed25519, "foreign", None).unwrap();
    let mut both = Auth::key(other.private_openssh, None);
    both.password = Some(Secret::new(pw));
    let out = run_shell(
        &rt,
        params(outer(both), vec![]),
        "echo FALL-$((3+3))-BACK",
        "FALL-6-BACK",
    );
    assert!(out.contains("FALL-6-BACK"));
}

#[test]
fn jump_host_reaches_inner_server_and_checks_both_keys() {
    let Some(pw) = password() else { return };
    let rt = runtime();
    let inner = Endpoint {
        host: "inner".into(),
        port: 22,
        username: "tester".into(),
        auth: Auth::password(&pw),
    };
    let h = spawn_session(
        rt.handle(),
        params(inner, vec![outer(Auth::password(&pw))]),
        Arc::new(|| {}),
    );
    let (_, closed, asked) = drive(&h, true, |_, connected| connected);
    assert!(closed.is_none(), "{closed:?}");
    assert_eq!(asked, ["127.0.0.1:2222", "inner:22"], "every hop is asked");
    h.send(SessionCommand::Input(b"hostname\n".to_vec()));
    let (out, _, _) = drive(&h, true, |o, _| o.contains("inner"));
    assert!(out.contains("inner"));
    h.send(SessionCommand::Close);
}

#[test]
fn stages_are_reported_for_every_hop_in_order() {
    use portius_ssh::Stage;
    let Some(pw) = password() else { return };
    let rt = runtime();
    let inner = Endpoint {
        host: "inner".into(),
        port: 22,
        username: "tester".into(),
        auth: Auth::password(&pw),
    };
    let h = spawn_session(
        rt.handle(),
        params(inner, vec![outer(Auth::password(&pw))]),
        Arc::new(|| {}),
    );
    let mut stages = Vec::new();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(30) {
        match h.events.recv_timeout(Duration::from_millis(200)) {
            Ok(SessionEvent::HostKey { reply, .. }) => reply.send(true).unwrap(),
            Ok(SessionEvent::Stage(s)) => stages.push(s),
            Ok(SessionEvent::Connected) => break,
            Ok(SessionEvent::Closed(e)) => panic!("ended: {e:?}"),
            _ => {}
        }
    }
    let short: Vec<String> = stages
        .iter()
        .map(|s| match s {
            Stage::Reaching { host, .. } => format!("reach {host}"),
            Stage::Verifying { host, .. } => format!("verify {host}"),
            Stage::SigningIn { host, .. } => format!("login {host}"),
            Stage::StartingShell => "shell".into(),
        })
        .collect();
    assert_eq!(
        short,
        [
            "reach 127.0.0.1",
            "verify 127.0.0.1",
            "login 127.0.0.1",
            "reach inner",
            "verify inner",
            "login inner",
            "shell"
        ]
    );
    h.send(SessionCommand::Close);
}

#[test]
fn rejecting_the_inner_key_aborts_behind_the_jump_host() {
    let Some(pw) = password() else { return };
    let rt = runtime();
    let inner = Endpoint {
        host: "inner".into(),
        port: 22,
        username: "tester".into(),
        auth: Auth::password(&pw),
    };
    let h = spawn_session(
        rt.handle(),
        params(inner, vec![outer(Auth::password(&pw))]),
        Arc::new(|| {}),
    );
    // Accept the outer key, reject the inner one
    let start = Instant::now();
    let mut msg = None;
    while start.elapsed() < Duration::from_secs(30) && msg.is_none() {
        match h.events.recv_timeout(Duration::from_millis(200)) {
            Ok(SessionEvent::HostKey { host, reply, .. }) => {
                reply.send(host != "inner").unwrap();
            }
            Ok(SessionEvent::Closed(e)) => msg = Some(e),
            _ => {}
        }
    }
    let msg = msg.flatten().expect("expected an abort");
    assert!(
        msg.contains("inner:22") && msg.contains("not confirmed"),
        "{msg}"
    );
}

/// Starts a forward, accepts every host key, returns the handle and the port.
fn start_forward(
    rt: &tokio::runtime::Runtime,
    pw: &str,
    spec: ForwardSpec,
) -> (portius_ssh::forward::ForwardHandle, u16) {
    let h = spawn_forward(
        rt.handle(),
        ForwardParams {
            target: outer(Auth::password(pw)),
            jumps: vec![],
            spec,
            options: Default::default(),
        },
        Arc::new(|| {}),
    );
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(30) {
        match h.events.recv_timeout(Duration::from_millis(200)) {
            Ok(ForwardEvent::HostKey { reply, .. }) => reply.send(true).unwrap(),
            Ok(ForwardEvent::Active { port }) => return (h, port),
            Ok(ForwardEvent::Closed(e)) => panic!("forward ended: {e:?}"),
            _ => {}
        }
    }
    panic!("forward does not start");
}

fn banner(mut s: TcpStream) -> String {
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut buf = [0u8; 64];
    let n = s.read(&mut buf).unwrap();
    String::from_utf8_lossy(&buf[..n]).to_string()
}

#[test]
fn local_forward_reaches_a_service_behind_the_server() {
    let Some(pw) = password() else { return };
    let rt = runtime();
    let spec = ForwardSpec {
        kind: ForwardKind::Local,
        bind_address: "127.0.0.1".into(),
        bind_port: 0,
        destination_host: "inner".into(),
        destination_port: 22,
    };
    let (mut h, port) = start_forward(&rt, &pw, spec);
    let b = banner(TcpStream::connect(("127.0.0.1", port)).unwrap());
    assert!(b.starts_with("SSH-2.0-"), "{b:?}");
    h.stop();
}

#[test]
fn dynamic_forward_speaks_socks5() {
    let Some(pw) = password() else { return };
    let rt = runtime();
    let spec = ForwardSpec {
        kind: ForwardKind::Dynamic,
        bind_address: "127.0.0.1".into(),
        bind_port: 0,
        destination_host: String::new(),
        destination_port: 0,
    };
    let (mut h, port) = start_forward(&rt, &pw, spec);
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.write_all(&[5, 1, 0]).unwrap();
    let mut hello = [0u8; 2];
    s.read_exact(&mut hello).unwrap();
    assert_eq!(hello, [5, 0]);
    let mut req = vec![5, 1, 0, 3, 5];
    req.extend_from_slice(b"inner");
    req.extend_from_slice(&22u16.to_be_bytes());
    s.write_all(&req).unwrap();
    let mut rep = [0u8; 10];
    s.read_exact(&mut rep).unwrap();
    assert_eq!(rep[1], 0, "SOCKS reply OK");
    let b = banner(s);
    assert!(b.starts_with("SSH-2.0-"), "{b:?}");
    h.stop();
}

#[test]
fn remote_forward_brings_server_connections_home() {
    let Some(pw) = password() else { return };
    let rt = runtime();
    // Target on this computer
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let local_port = listener.local_addr().unwrap().port();
    let got = std::thread::spawn(move || {
        // Do not wait forever if nothing arrives
        listener.set_nonblocking(true).unwrap();
        let start = Instant::now();
        let mut c = loop {
            match listener.accept() {
                Ok((c, _)) => break c,
                Err(_) if start.elapsed() < Duration::from_secs(20) => {
                    std::thread::sleep(Duration::from_millis(50))
                }
                Err(e) => panic!("no connection through the forward: {e}"),
            }
        };
        c.set_nonblocking(false).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut buf = [0u8; 32];
        let n = c.read(&mut buf).unwrap_or(0);
        String::from_utf8_lossy(&buf[..n]).to_string()
    });
    let spec = ForwardSpec {
        kind: ForwardKind::Remote,
        bind_address: "127.0.0.1".into(),
        bind_port: 0,
        destination_host: "127.0.0.1".into(),
        destination_port: local_port,
    };
    let (mut h, remote_port) = start_forward(&rt, &pw, spec);
    assert_ne!(remote_port, 0, "server picked a port");
    let cmd = format!("echo REMOTE-HI | nc -w 3 127.0.0.1 {remote_port}; echo SENT-$((5+5))-DONE");
    run_shell(
        &rt,
        params(outer(Auth::password(&pw)), vec![]),
        &cmd,
        "SENT-10-DONE",
    );
    assert!(got.join().unwrap().contains("REMOTE-HI"));
    h.stop();
}

#[test]
fn busy_local_port_is_reported_before_connecting() {
    let rt = runtime();
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let h = spawn_forward(
        rt.handle(),
        ForwardParams {
            target: outer(Auth::password("whatever")),
            jumps: vec![],
            spec: ForwardSpec {
                kind: ForwardKind::Local,
                bind_address: "127.0.0.1".into(),
                bind_port: port,
                destination_host: "x".into(),
                destination_port: 1,
            },
            options: Default::default(),
        },
        Arc::new(|| {}),
    );
    match h.events.recv_timeout(Duration::from_secs(10)) {
        Ok(ForwardEvent::Closed(Some(e))) => assert!(e.contains("in use"), "{e}"),
        other => panic!("expected an error for the port in use, got {other:?}"),
    }
}

mod sftp_live {
    use super::*;
    use portius_ssh::sftp_session::{SftpCommand, SftpEvent, SftpHandle, SftpParams, spawn_sftp};
    use std::sync::atomic::AtomicBool;

    fn wait<T>(h: &SftpHandle, mut pick: impl FnMut(SftpEvent) -> Option<T>) -> T {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(120) {
            match h.events.recv_timeout(Duration::from_millis(200)) {
                Ok(SftpEvent::HostKey { reply, .. }) => reply.send(true).unwrap(),
                Ok(SftpEvent::Closed(e)) => panic!("SFTP ended: {e:?}"),
                Ok(ev) => {
                    if let Some(t) = pick(ev) {
                        return t;
                    }
                }
                Err(_) => {}
            }
        }
        panic!("SFTP timed out");
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let d =
            std::env::temp_dir().join(format!("portius-sftp-live-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn upload_and_download_50_mb_arrive_intact() {
        let Some(pw) = password() else { return };
        let rt = runtime();
        let h = spawn_sftp(
            rt.handle(),
            SftpParams {
                target: outer(Auth::password(&pw)),
                jumps: vec![],
                options: Default::default(),
            },
            Arc::new(|| {}),
        );
        let home = wait(&h, |ev| match ev {
            SftpEvent::Connected { home } => Some(home),
            _ => None,
        });
        assert_eq!(home, "/home/tester");

        // 50 MB with a pattern, so shifts stand out
        let up = temp_dir("up");
        let data: Vec<u8> = (0..50 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(up.join("big.bin"), &data).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let started = Instant::now();
        h.send(SftpCommand::Upload {
            id: 1,
            local: up.join("big.bin"),
            remote_dir: home.clone(),
            cancel: cancel.clone(),
        });
        let mut last_progress = 0;
        let sent = wait(&h, |ev| match ev {
            SftpEvent::Progress { id: 1, done, total } => {
                assert_eq!(total, data.len() as u64);
                last_progress = done;
                None
            }
            SftpEvent::TransferDone { id: 1, result } => Some(result),
            _ => None,
        })
        .expect("upload");
        assert_eq!(sent, data.len() as u64);
        assert_eq!(last_progress, data.len() as u64, "progress ends at 100%");
        let up_secs = started.elapsed().as_secs_f64();

        // Only the evaluated output contains the number (the echo of the input does not)
        let expected = format!("SIZE-{}-END", data.len());
        let size = run_shell(
            &rt,
            params(outer(Auth::password(&pw)), vec![]),
            "echo SIZE-$(stat -c %s ~/big.bin)-END",
            &expected,
        );
        assert!(size.contains(&expected), "{size:?}");

        // Download again and compare byte for byte
        let down = temp_dir("down");
        let started = Instant::now();
        h.send(SftpCommand::Download {
            id: 2,
            remote: format!("{home}/big.bin"),
            local_dir: down.clone(),
            cancel,
        });
        let got = wait(&h, |ev| match ev {
            SftpEvent::TransferDone { id: 2, result } => Some(result),
            _ => None,
        })
        .expect("download");
        assert_eq!(got, data.len() as u64);
        assert!(
            std::fs::read(down.join("big.bin")).unwrap() == data,
            "content identical"
        );
        println!(
            "50 MiB: up {up_secs:.1} s, down {:.1} s (debug build)",
            started.elapsed().as_secs_f64()
        );

        // Create a folder, rename it, delete it with its contents
        h.send(SftpCommand::Mkdir(format!("{home}/new")));
        wait(&h, |ev| matches!(ev, SftpEvent::OpDone(_)).then_some(()));
        h.send(SftpCommand::Rename {
            from: format!("{home}/big.bin"),
            to: format!("{home}/new/big.bin"),
        });
        wait(&h, |ev| matches!(ev, SftpEvent::OpDone(_)).then_some(()));
        h.send(SftpCommand::Remove {
            path: format!("{home}/new"),
            dir: true,
        });
        wait(&h, |ev| matches!(ev, SftpEvent::OpDone(_)).then_some(()));
        h.send(SftpCommand::List(home.clone()));
        let entries = wait(&h, |ev| match ev {
            SftpEvent::Listing { entries, .. } => Some(entries),
            _ => None,
        });
        assert!(
            !entries
                .iter()
                .any(|e| e.name == "new" || e.name == "big.bin")
        );
        let _ = std::fs::remove_dir_all(&up);
        let _ = std::fs::remove_dir_all(&down);
    }

    #[test]
    fn cancelled_upload_stops() {
        let Some(pw) = password() else { return };
        let rt = runtime();
        let h = spawn_sftp(
            rt.handle(),
            SftpParams {
                target: outer(Auth::password(&pw)),
                jumps: vec![],
                options: Default::default(),
            },
            Arc::new(|| {}),
        );
        let home = wait(&h, |ev| match ev {
            SftpEvent::Connected { home } => Some(home),
            _ => None,
        });
        let up = temp_dir("cancel");
        std::fs::write(up.join("cancel.bin"), vec![7u8; 30 * 1024 * 1024]).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        h.send(SftpCommand::Upload {
            id: 9,
            local: up.join("cancel.bin"),
            remote_dir: home.clone(),
            cancel: cancel.clone(),
        });
        let result = wait(&h, |ev| match ev {
            SftpEvent::Progress { id: 9, done, .. } if done > 0 => {
                cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                None
            }
            SftpEvent::TransferDone { id: 9, result } => Some(result),
            _ => None,
        });
        assert!(result.unwrap_err().contains("canceled"));
        h.send(SftpCommand::Remove {
            path: format!("{home}/cancel.bin"),
            dir: false,
        });
        let _ = std::fs::remove_dir_all(&up);
    }

    fn open_outer(rt: &tokio::runtime::Runtime, pw: &str) -> (SftpHandle, String) {
        let h = spawn_sftp(
            rt.handle(),
            SftpParams {
                target: outer(Auth::password(pw)),
                jumps: vec![],
                options: Default::default(),
            },
            Arc::new(|| {}),
        );
        let home = wait(&h, |ev| match ev {
            SftpEvent::Connected { home } => Some(home),
            _ => None,
        });
        (h, home)
    }

    /// Starts a transfer and cancels it once the first bytes moved.
    fn cancel_midway(h: &SftpHandle, id: u64, cmd: impl FnOnce(Arc<AtomicBool>) -> SftpCommand) {
        let cancel = Arc::new(AtomicBool::new(false));
        h.send(cmd(cancel.clone()));
        let result = wait(h, |ev| match ev {
            SftpEvent::Progress { id: i, done, .. } if i == id && done > 0 => {
                cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                None
            }
            SftpEvent::TransferDone { id: i, result } if i == id => Some(result),
            _ => None,
        });
        assert!(result.unwrap_err().contains("canceled"));
    }

    fn finish(h: &SftpHandle, id: u64, cmd: SftpCommand) -> u64 {
        h.send(cmd);
        wait(h, |ev| match ev {
            SftpEvent::TransferDone { id: i, result } if i == id => Some(result),
            _ => None,
        })
        .expect("transfer")
    }

    fn remote_names(h: &SftpHandle, dir: &str) -> Vec<String> {
        h.send(SftpCommand::List(dir.to_string()));
        wait(h, |ev| match ev {
            SftpEvent::Listing { entries, .. } => Some(entries),
            _ => None,
        })
        .into_iter()
        .map(|e| e.name)
        .collect()
    }

    /// Also the edit flow: the edited file is uploaded over its original.
    #[test]
    fn canceled_transfers_leave_the_old_file_and_no_part_file() {
        let Some(pw) = password() else { return };
        let rt = runtime();
        let (h, home) = open_outer(&rt, &pw);
        let dir = format!("{home}/keep-{}", std::process::id());
        let shell = |cmd: &str| {
            let out = run_shell(
                &rt,
                params(outer(Auth::password(&pw)), vec![]),
                &format!("{cmd}; echo DONE-$((40+2))"),
                "DONE-42",
            );
            out.split("DONE-42").next().unwrap_or_default().to_string()
        };
        let big = 30 * 1024 * 1024;
        shell(&format!(
            "mkdir -p {dir} && printf old > {dir}/f.bin && chmod 664 {dir}/f.bin \
             && head -c {big} /dev/urandom > {dir}/big.bin"
        ));

        // Upload over the old file, canceled: the server still has the old file
        let local = temp_dir("keep-up");
        let data: Vec<u8> = (0..big as u32).map(|i| (i % 253) as u8).collect();
        std::fs::write(local.join("f.bin"), &data).unwrap();
        let upload = |id, cancel| SftpCommand::Upload {
            id,
            local: local.join("f.bin"),
            remote_dir: dir.clone(),
            cancel,
        };
        cancel_midway(&h, 1, |cancel| upload(1, cancel));
        let names = remote_names(&h, &dir);
        assert!(names.contains(&"f.bin".to_string()), "{names:?}");
        assert!(
            !names.iter().any(|n| n.ends_with(".portius-part")),
            "{names:?}"
        );
        let back = temp_dir("keep-back");
        let fetch = |id, name: &str| SftpCommand::Download {
            id,
            remote: format!("{dir}/{name}"),
            local_dir: back.clone(),
            cancel: Arc::new(AtomicBool::new(false)),
        };
        assert_eq!(finish(&h, 2, fetch(2, "f.bin")), 3);
        assert_eq!(std::fs::read(back.join("f.bin")).unwrap(), b"old");

        // Finished: the full content under the real name, the mode stays. A larger
        // stale part file from an earlier drop is overwritten.
        shell(&format!(
            "head -c 32000000 /dev/zero > {dir}/f.bin.portius-part"
        ));
        assert_eq!(finish(&h, 3, upload(3, Arc::default())), data.len() as u64);
        let mode = shell(&format!("stat -c MODE-%a-%s {dir}/f.bin"));
        assert!(
            mode.contains(&format!("MODE-664-{}", data.len())),
            "{mode:?}"
        );
        assert!(
            !remote_names(&h, &dir)
                .iter()
                .any(|n| n.ends_with(".portius-part"))
        );

        // Download over an old local file, canceled: the local file stays as it was
        std::fs::write(back.join("big.bin"), b"old local").unwrap();
        cancel_midway(&h, 4, |cancel| SftpCommand::Download {
            id: 4,
            remote: format!("{dir}/big.bin"),
            local_dir: back.clone(),
            cancel,
        });
        assert_eq!(std::fs::read(back.join("big.bin")).unwrap(), b"old local");
        let local_names: Vec<_> = std::fs::read_dir(&back)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            !local_names.iter().any(|n| n.ends_with(".portius-part")),
            "{local_names:?}"
        );

        // Finished: the whole file, also over a larger stale part file
        std::fs::write(back.join("big.bin.portius-part"), vec![1u8; 32_000_000]).unwrap();
        assert_eq!(finish(&h, 5, fetch(5, "big.bin")), big as u64);
        assert_eq!(
            std::fs::metadata(back.join("big.bin")).unwrap().len(),
            big as u64
        );

        shell(&format!("rm -rf {dir}"));
        let _ = std::fs::remove_dir_all(&local);
        let _ = std::fs::remove_dir_all(&back);
    }

    /// OpenSSH offers posix-rename, so an upload over a file replaces it in one step.
    /// A shell on the server watches the file the whole time.
    #[test]
    fn the_target_never_disappears_during_uploads() {
        let Some(pw) = password() else { return };
        let rt = runtime();
        let (h, home) = open_outer(&rt, &pw);
        let dir = format!("{home}/swap-{}", std::process::id());
        let watch = spawn_session(
            rt.handle(),
            params(outer(Auth::password(&pw)), vec![]),
            Arc::new(|| {}),
        );
        drive(&watch, true, |_, connected| connected);
        watch.send(SessionCommand::Input(
            format!(
                "mkdir -p {dir} && echo old > {dir}/f && echo READY-$((3+3)); \
                 while [ ! -e {dir}/stop ]; do [ -e {dir}/f ] || {{ echo GONE-$((1+1)); break; }}; done; \
                 echo END-$((2+2))\n"
            )
            .into_bytes(),
        ));
        let (mut out, _, _) = drive(&watch, true, |o, _| o.contains("READY-6"));

        let local = temp_dir("swap");
        std::fs::write(local.join("f"), b"new content").unwrap();
        std::fs::write(local.join("stop"), b"").unwrap();
        for id in 0..20 {
            let sent = finish(
                &h,
                id,
                SftpCommand::Upload {
                    id,
                    local: local.join("f"),
                    remote_dir: dir.clone(),
                    cancel: Arc::default(),
                },
            );
            assert_eq!(sent, 11);
        }
        finish(
            &h,
            99,
            SftpCommand::Upload {
                id: 99,
                local: local.join("stop"),
                remote_dir: dir.clone(),
                cancel: Arc::default(),
            },
        );
        let (rest, _, _) = drive(&watch, true, |o, _| o.contains("END-4"));
        out.push_str(&rest);
        assert!(!out.contains("GONE-2"), "the file was missing for a moment");
        watch.send(SessionCommand::Input(
            format!("rm -rf {dir} && echo CLEAN-$((5+5))\n").into_bytes(),
        ));
        drive(&watch, true, |o, _| o.contains("CLEAN-10"));
        watch.send(SessionCommand::Close);
        let _ = std::fs::remove_dir_all(&local);
    }

    /// OpenSSH allows 10 channels per connection by default (MaxSessions).
    #[test]
    fn thirty_transfers_at_once_all_finish() {
        let Some(pw) = password() else { return };
        let rt = runtime();
        let (h, home) = open_outer(&rt, &pw);
        let dir = format!("{home}/many-{}", std::process::id());
        h.send(SftpCommand::Mkdir(dir.clone()));
        wait(&h, |ev| matches!(ev, SftpEvent::OpDone(_)).then_some(()));
        let local = temp_dir("many");
        for id in 0..30u64 {
            let file = local.join(format!("f{id}.txt"));
            std::fs::write(&file, vec![b'x'; 200_000 + id as usize]).unwrap();
            h.send(SftpCommand::Upload {
                id,
                local: file,
                remote_dir: dir.clone(),
                cancel: Arc::new(AtomicBool::new(false)),
            });
        }
        let mut results = std::collections::HashMap::new();
        let mut waited = 0;
        while results.len() < 30 {
            wait(&h, |ev| match ev {
                SftpEvent::Progress {
                    done: 0, total: 0, ..
                } => {
                    waited += 1;
                    Some(())
                }
                SftpEvent::TransferDone { id, result } => {
                    results.insert(id, result);
                    Some(())
                }
                _ => None,
            });
        }
        for (id, result) in &results {
            assert_eq!(*result, Ok(200_000 + id), "transfer {id}");
        }
        assert!(
            waited >= 30 - 4,
            "queued transfers report waiting ({waited})"
        );
        assert_eq!(remote_names(&h, &dir).len(), 30);
        h.send(SftpCommand::Remove {
            path: dir,
            dir: true,
        });
        wait(&h, |ev| matches!(ev, SftpEvent::OpDone(_)).then_some(()));
        let _ = std::fs::remove_dir_all(&local);
    }

    #[test]
    fn sftp_works_behind_a_jump_host() {
        let Some(pw) = password() else { return };
        let rt = runtime();
        let inner = Endpoint {
            host: "inner".into(),
            port: 22,
            username: "tester".into(),
            auth: Auth::password(&pw),
        };
        let h = spawn_sftp(
            rt.handle(),
            SftpParams {
                target: inner,
                jumps: vec![outer(Auth::password(&pw))],
                options: Default::default(),
            },
            Arc::new(|| {}),
        );
        let home = wait(&h, |ev| match ev {
            SftpEvent::Connected { home } => Some(home),
            _ => None,
        });
        assert_eq!(home, "/home/tester");
        // Create a file on the inner server and read it back
        let up = temp_dir("jump");
        std::fs::write(up.join("behind-the-jump.txt"), b"hello inner").unwrap();
        h.send(SftpCommand::Upload {
            id: 7,
            local: up.join("behind-the-jump.txt"),
            remote_dir: home.clone(),
            cancel: Arc::new(AtomicBool::new(false)),
        });
        let sent = wait(&h, |ev| match ev {
            SftpEvent::TransferDone { id: 7, result } => Some(result),
            _ => None,
        });
        assert_eq!(sent, Ok(11));
        h.send(SftpCommand::List(home.clone()));
        let entries = wait(&h, |ev| match ev {
            SftpEvent::Listing { entries, .. } => Some(entries),
            _ => None,
        });
        assert!(entries.iter().any(|e| e.name == "behind-the-jump.txt"));
        h.send(SftpCommand::Remove {
            path: format!("{home}/behind-the-jump.txt"),
            dir: false,
        });
        let _ = std::fs::remove_dir_all(&up);
    }
}

/// Proxy, environment variables and certificates against the test servers.
mod options_live {
    use super::*;
    use portius_core::model::{Proxy, ProxyKind};
    use portius_ssh::sftp_session::{SftpEvent, SftpParams, spawn_sftp};
    use portius_ssh::{KeyAuth, SessionOptions};
    use std::net::TcpListener;
    use std::sync::Mutex;

    /// Pipes two sockets in both directions until one side closes.
    fn pipe(a: TcpStream, b: TcpStream) {
        let (mut a2, mut b2) = (a.try_clone().unwrap(), b.try_clone().unwrap());
        let (mut a, mut b) = (a, b);
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut a2, &mut b2);
            let _ = b2.shutdown(std::net::Shutdown::Write);
        });
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut b, &mut a);
            let _ = a.shutdown(std::net::Shutdown::Write);
        });
    }

    fn read_n(s: &mut TcpStream, n: usize) -> Vec<u8> {
        let mut b = vec![0u8; n];
        s.read_exact(&mut b).unwrap();
        b
    }

    /// Name only the fake proxy knows: proves that the name reaches the proxy
    /// unresolved.
    const PROXY_ONLY_NAME: &str = "ssh-behind-the-proxy.test";

    fn resolve_at_proxy(host: &str) -> String {
        if host == PROXY_ONLY_NAME {
            "127.0.0.1".into()
        } else {
            host.into()
        }
    }

    /// Fake SOCKS5 proxy with mandatory login. Returns the port and the requested targets.
    fn fake_socks5(user: &'static str, pass: &'static str) -> (u16, Arc<Mutex<Vec<String>>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen2 = seen.clone();
        std::thread::spawn(move || {
            for c in l.incoming() {
                let Ok(mut c) = c else { continue };
                let seen = seen2.clone();
                std::thread::spawn(move || {
                    let head = read_n(&mut c, 2);
                    let methods = read_n(&mut c, head[1] as usize);
                    if !methods.contains(&2) {
                        let _ = c.write_all(&[5, 0xFF]);
                        return;
                    }
                    c.write_all(&[5, 2]).unwrap();
                    let v = read_n(&mut c, 2);
                    let u = read_n(&mut c, v[1] as usize);
                    let pl = read_n(&mut c, 1);
                    let p = read_n(&mut c, pl[0] as usize);
                    if u != user.as_bytes() || p != pass.as_bytes() {
                        let _ = c.write_all(&[1, 1]);
                        return;
                    }
                    c.write_all(&[1, 0]).unwrap();
                    let req = read_n(&mut c, 4);
                    assert_eq!(req[..3], [5, 1, 0]);
                    let host = match req[3] {
                        1 => std::net::Ipv4Addr::from(
                            <[u8; 4]>::try_from(read_n(&mut c, 4)).unwrap(),
                        )
                        .to_string(),
                        3 => {
                            let l = read_n(&mut c, 1);
                            String::from_utf8(read_n(&mut c, l[0] as usize)).unwrap()
                        }
                        other => panic!("address type {other}"),
                    };
                    let pb = read_n(&mut c, 2);
                    let tport = u16::from_be_bytes([pb[0], pb[1]]);
                    seen.lock().unwrap().push(format!("{host}:{tport}"));
                    match TcpStream::connect((resolve_at_proxy(&host).as_str(), tport)) {
                        Ok(t) => {
                            c.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0]).unwrap();
                            pipe(c, t);
                        }
                        Err(_) => {
                            let _ = c.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]);
                        }
                    }
                });
            }
        });
        (port, seen)
    }

    /// Fake HTTP CONNECT proxy that requires `Proxy-Authorization: Basic <expect>`.
    fn fake_http(expect_basic: &'static str) -> (u16, Arc<Mutex<Vec<String>>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen2 = seen.clone();
        std::thread::spawn(move || {
            for c in l.incoming() {
                let Ok(mut c) = c else { continue };
                let seen = seen2.clone();
                std::thread::spawn(move || {
                    let mut head = Vec::new();
                    let mut b = [0u8; 1];
                    while !head.ends_with(b"\r\n\r\n") {
                        c.read_exact(&mut b).unwrap();
                        head.push(b[0]);
                    }
                    let head = String::from_utf8(head).unwrap();
                    let target = head
                        .strip_prefix("CONNECT ")
                        .and_then(|r| r.split(' ').next())
                        .unwrap()
                        .to_string();
                    seen.lock().unwrap().push(target.clone());
                    let auth = format!("\r\nProxy-Authorization: Basic {expect_basic}\r\n");
                    if !head.contains(&auth) {
                        let _ = c.write_all(
                            b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic\r\n\r\n",
                        );
                        return;
                    }
                    let (host, tport) = target.rsplit_once(':').unwrap();
                    let tport: u16 = tport.parse().unwrap();
                    match TcpStream::connect((resolve_at_proxy(host).as_str(), tport)) {
                        Ok(t) => {
                            c.write_all(
                                b"HTTP/1.1 200 Connection established\r\nVia: fake\r\n\r\n",
                            )
                            .unwrap();
                            pipe(c, t);
                        }
                        Err(_) => {
                            let _ = c.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n");
                        }
                    }
                });
            }
        });
        (port, seen)
    }

    fn proxy(kind: ProxyKind, port: u16, user: &str, pass: &str) -> Proxy {
        Proxy {
            kind,
            host: "127.0.0.1".into(),
            port,
            username: Some(user.into()),
            password: Some(Secret::new(pass)),
        }
    }

    fn behind_proxy(pw: &str) -> Endpoint {
        Endpoint {
            host: PROXY_ONLY_NAME.into(),
            port: 2222,
            username: "tester".into(),
            auth: Auth::password(pw),
        }
    }

    fn with_options(target: Endpoint, jumps: Vec<Endpoint>, o: SessionOptions) -> ConnectParams {
        let mut p = params(target, jumps);
        p.options = o;
        p
    }

    #[test]
    fn env_vars_arrive_in_the_shell() {
        let Some(pw) = password() else { return };
        let rt = runtime();
        let options = SessionOptions {
            env: vec![
                ("PORTIUS_GREETING".into(), "hello world".into()),
                ("PORTIUS_TWO".into(), "2".into()),
                // invalid: silently skipped, the session still runs
                ("SHEASE-BROKEN".into(), "x".into()),
                ("PORTIUS_NUL".into(), "a\0b".into()),
                // Not allowed by the server (AcceptEnv PORTIUS_*): does not arrive
                ("FOREIGN_VAR".into(), "no".into()),
            ],
            ..Default::default()
        };
        let out = run_shell(
            &rt,
            with_options(outer(Auth::password(&pw)), vec![], options),
            "echo \"ENV<$PORTIUS_GREETING|$PORTIUS_TWO|$PORTIUS_NUL|$FOREIGN_VAR>\"",
            "ENV<hello world|2||>",
        );
        assert!(out.contains("ENV<hello world|2||>"), "{out:?}");
    }

    #[test]
    fn env_vars_reach_the_target_behind_a_jump_host() {
        let Some(pw) = password() else { return };
        let rt = runtime();
        let inner = Endpoint {
            host: "inner".into(),
            port: 22,
            username: "tester".into(),
            auth: Auth::password(&pw),
        };
        let options = SessionOptions {
            env: vec![("PORTIUS_INNER".into(), "arrived".into())],
            ..Default::default()
        };
        let out = run_shell(
            &rt,
            with_options(inner, vec![outer(Auth::password(&pw))], options),
            "echo \"$(hostname)-$PORTIUS_INNER-END\"",
            "inner-arrived-END",
        );
        assert!(out.contains("inner-arrived-END"));
    }

    #[test]
    fn ssh_through_socks5_proxy_with_login() {
        let Some(pw) = password() else { return };
        let rt = runtime();
        let (port, seen) = fake_socks5("proxy-user", "proxy-secret");
        let options = SessionOptions {
            proxy: Some(proxy(ProxyKind::Socks5, port, "proxy-user", "proxy-secret")),
            ..Default::default()
        };
        let out = run_shell(
            &rt,
            with_options(behind_proxy(&pw), vec![], options),
            "echo SOCKS-$((6*7))-OK",
            "SOCKS-42-OK",
        );
        assert!(out.contains("SOCKS-42-OK"));
        assert_eq!(*seen.lock().unwrap(), [format!("{PROXY_ONLY_NAME}:2222")]);
    }

    #[test]
    fn socks5_proxy_with_wrong_password_is_reported() {
        let Some(pw) = password() else { return };
        let rt = runtime();
        let (port, _) = fake_socks5("proxy-user", "proxy-secret");
        let options = SessionOptions {
            proxy: Some(proxy(ProxyKind::Socks5, port, "proxy-user", "wrong")),
            ..Default::default()
        };
        let h = spawn_session(
            rt.handle(),
            with_options(behind_proxy(&pw), vec![], options),
            Arc::new(|| {}),
        );
        let (_, closed, asked) = drive(&h, true, |_, _| false);
        let msg = closed.flatten().expect("expected an error");
        assert!(
            msg.starts_with(&format!("Proxy 127.0.0.1:{port} refuses")),
            "{msg}"
        );
        assert!(asked.is_empty(), "no host key without a connection");
    }

    #[test]
    fn ssh_through_http_connect_proxy_then_jump_host() {
        let Some(pw) = password() else { return };
        let rt = runtime();
        let (port, seen) = fake_http("cHJveHktdXNlcjpwcm94eS1zZWNyZXQ=");
        let options = SessionOptions {
            proxy: Some(proxy(ProxyKind::Http, port, "proxy-user", "proxy-secret")),
            ..Default::default()
        };
        // The proxy only applies to the first hop (the jump host); inner goes through the tunnel
        let inner = Endpoint {
            host: "inner".into(),
            port: 22,
            username: "tester".into(),
            auth: Auth::password(&pw),
        };
        let out = run_shell(
            &rt,
            with_options(inner, vec![behind_proxy(&pw)], options),
            "echo \"$(hostname)-HTTP-$((2+3))\"",
            "inner-HTTP-5",
        );
        assert!(out.contains("inner-HTTP-5"));
        assert_eq!(*seen.lock().unwrap(), [format!("{PROXY_ONLY_NAME}:2222")]);
    }

    #[test]
    fn http_proxy_without_login_is_rejected_clearly() {
        let Some(pw) = password() else { return };
        let rt = runtime();
        let (port, _) = fake_http("cHJveHktdXNlcjpwcm94eS1zZWNyZXQ=");
        let mut p = proxy(ProxyKind::Http, port, "", "");
        p.username = None;
        p.password = None;
        let options = SessionOptions {
            proxy: Some(p),
            ..Default::default()
        };
        let h = spawn_session(
            rt.handle(),
            with_options(behind_proxy(&pw), vec![], options),
            Arc::new(|| {}),
        );
        let (_, closed, _) = drive(&h, true, |_, _| false);
        let msg = closed.flatten().expect("expected an error");
        assert!(msg.contains("refuses") && msg.contains("login"), "{msg}");
    }

    #[test]
    fn dynamic_forward_serves_as_socks5_proxy_for_the_inner_server() {
        let Some(pw) = password() else { return };
        let rt = runtime();
        // Our own dynamic forward through the outer server as the proxy:
        // "inner" can only be resolved there, so the name must be resolved at the proxy.
        let spec = ForwardSpec {
            kind: ForwardKind::Dynamic,
            bind_address: "127.0.0.1".into(),
            bind_port: 0,
            destination_host: String::new(),
            destination_port: 0,
        };
        let (mut fwd, socks_port) = start_forward(&rt, &pw, spec);
        let options = SessionOptions {
            proxy: Some(Proxy {
                kind: ProxyKind::Socks5,
                host: "127.0.0.1".into(),
                port: socks_port,
                username: None,
                password: None,
            }),
            ..Default::default()
        };
        let inner = Endpoint {
            host: "inner".into(),
            port: 22,
            username: "tester".into(),
            auth: Auth::password(&pw),
        };
        let out = run_shell(
            &rt,
            with_options(inner, vec![], options),
            "echo \"$(hostname)-VIA-SOCKS\"",
            "inner-VIA-SOCKS",
        );
        assert!(out.contains("inner-VIA-SOCKS"));
        fwd.stop();
    }

    #[test]
    fn sftp_and_local_forward_use_the_proxy_too() {
        let Some(pw) = password() else { return };
        let rt = runtime();
        let (port, seen) = fake_socks5("proxy-user", "proxy-secret");
        let options = SessionOptions {
            proxy: Some(proxy(ProxyKind::Socks5, port, "proxy-user", "proxy-secret")),
            keepalive_secs: 5,
            ..Default::default()
        };

        let h = spawn_sftp(
            rt.handle(),
            SftpParams {
                target: behind_proxy(&pw),
                jumps: vec![],
                options: options.clone(),
            },
            Arc::new(|| {}),
        );
        let start = Instant::now();
        let home = loop {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "SFTP does not start"
            );
            match h.events.recv_timeout(Duration::from_millis(200)) {
                Ok(SftpEvent::HostKey { reply, .. }) => reply.send(true).unwrap(),
                Ok(SftpEvent::Connected { home }) => break home,
                Ok(SftpEvent::Closed(e)) => panic!("SFTP ended: {e:?}"),
                _ => {}
            }
        };
        assert_eq!(home, "/home/tester");

        let fwd = spawn_forward(
            rt.handle(),
            ForwardParams {
                target: behind_proxy(&pw),
                jumps: vec![],
                spec: ForwardSpec {
                    kind: ForwardKind::Local,
                    bind_address: "127.0.0.1".into(),
                    bind_port: 0,
                    destination_host: "inner".into(),
                    destination_port: 22,
                },
                options,
            },
            Arc::new(|| {}),
        );
        let start = Instant::now();
        let local = loop {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "forward does not start"
            );
            match fwd.events.recv_timeout(Duration::from_millis(200)) {
                Ok(ForwardEvent::HostKey { reply, .. }) => reply.send(true).unwrap(),
                Ok(ForwardEvent::Active { port }) => break port,
                Ok(ForwardEvent::Closed(e)) => panic!("forward ended: {e:?}"),
                _ => {}
            }
        };
        let b = banner(TcpStream::connect(("127.0.0.1", local)).unwrap());
        assert!(b.starts_with("SSH-2.0-"), "{b:?}");
        assert_eq!(
            seen.lock().unwrap().len(),
            2,
            "SFTP and the forward went through the proxy"
        );
        drop(h);
        drop(fwd);
    }

    #[test]
    fn keepalive_off_still_connects() {
        let Some(pw) = password() else { return };
        let rt = runtime();
        let options = SessionOptions {
            keepalive_secs: 0,
            ..Default::default()
        };
        let out = run_shell(
            &rt,
            with_options(outer(Auth::password(&pw)), vec![], options),
            "echo KA-$((0+0))-OFF",
            "KA-0-OFF",
        );
        assert!(out.contains("KA-0-OFF"));
    }

    /// Has the test CA in the container issue a certificate for `public`.
    fn sign_on_server(
        rt: &tokio::runtime::Runtime,
        pw: &str,
        public: &str,
        principal: &str,
    ) -> String {
        let id = format!("{}-{principal}", std::process::id());
        let cmd = format!(
            "echo '{public}' > /tmp/k-{id}.pub && ssh-keygen -q -s /etc/ssh/test_user_ca -I shease-test -n {principal} -V -5m:+1h /tmp/k-{id}.pub && echo \"CERT=$(cat /tmp/k-{id}-cert.pub)=Z$((1+1))Z\"; rm -f /tmp/k-{id}*"
        );
        let out = run_shell(rt, params(outer(Auth::password(pw)), vec![]), &cmd, "=Z2Z");
        let start = out.find("CERT=ssh-").expect("certificate in the output") + 5;
        let rest = &out[start..];
        rest[..rest.find("=Z2Z").unwrap()].to_string()
    }

    fn cert_auth(key: &portius_ssh::keys::NewKey, cert: &str, pw: Option<&str>) -> Auth {
        Auth {
            key: Some(KeyAuth {
                private_openssh: key.private_openssh.clone(),
                passphrase: None,
                certificate: Some(cert.to_string()),
            }),
            password: pw.map(Secret::new),
        }
    }

    #[test]
    fn certificate_login_and_fallbacks() {
        let Some(pw) = password() else { return };
        let rt = runtime();
        // Fresh key, NOT in authorized_keys: only the certificate lets it in
        let key = generate(KeyKind::Ed25519, "cert-test", None).unwrap();
        let cert = sign_on_server(&rt, &pw, &key.public_openssh, "tester");
        assert!(
            cert.starts_with("ssh-ed25519-cert-v01@openssh.com "),
            "{cert}"
        );

        let out = run_shell(
            &rt,
            params(outer(cert_auth(&key, &cert, None)), vec![]),
            "echo CERT-$((7*6))-LOGIN",
            "CERT-42-LOGIN",
        );
        assert!(out.contains("CERT-42-LOGIN"));

        // Without the certificate the same key does not get in
        let h = spawn_session(
            rt.handle(),
            params(outer(Auth::key(key.private_openssh.clone(), None)), vec![]),
            Arc::new(|| {}),
        );
        let (_, closed, _) = drive(&h, true, |_, _| false);
        assert!(
            closed
                .flatten()
                .expect("expected a rejection")
                .contains("Login failed")
        );

        // Certificate for another user: rejected, the password kicks in
        let wrong = sign_on_server(&rt, &pw, &key.public_openssh, "someone-else");
        let out = run_shell(
            &rt,
            params(outer(cert_auth(&key, &wrong, Some(&pw))), vec![]),
            "echo AFTER-$((1+2))-PASSWORD",
            "AFTER-3-PASSWORD",
        );
        assert!(out.contains("AFTER-3-PASSWORD"));

        // Certificate does not match the key: clear message before login
        let other = generate(KeyKind::Ed25519, "foreign", None).unwrap();
        let h = spawn_session(
            rt.handle(),
            params(outer(cert_auth(&other, &cert, Some(&pw))), vec![]),
            Arc::new(|| {}),
        );
        let (_, closed, _) = drive(&h, true, |_, _| false);
        let msg = closed.flatten().expect("expected an error");
        assert!(msg.contains("does not belong to this key"), "{msg}");

        // Broken certificate
        let h = spawn_session(
            rt.handle(),
            params(
                outer(cert_auth(
                    &key,
                    "ssh-ed25519-cert-v01@openssh.com AAAAbroken",
                    None,
                )),
                vec![],
            ),
            Arc::new(|| {}),
        );
        let (_, closed, _) = drive(&h, true, |_, _| false);
        let msg = closed.flatten().expect("expected an error");
        assert!(msg.contains("certificate cannot be read"), "{msg}");
    }
}
