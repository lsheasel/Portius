# ADR 0002: Growing to the Termius feature set (version 0.2.0)

Status: Dec 21, 2026, accepted

## Context

The spike (0.1.0) becomes Portius with the feature set of Termius Desktop: keychain, jump hosts, port forwarding, SFTP, split view, local terminal, settings. The rules stay the same: little third-party code, exact versions, no cloud, no network traffic except the user's own connections.

## Decisions

1. **Our own SFTP client (protocol v3)** instead of `russh-sftp`. `russh-sftp` 4.0 is widely used and suitably licensed, but requires serde 1.0.229 (the workspace pins 1.0.228) and brings in dashmap, jiff, tokio-util and async-trait. SFTP v3 is small. Our client speaks only what is needed, with fixed limits against malicious servers (packet size, folder size, no panic on broken data) and pipelining (16 requests of 32 KiB). Tested with a fake server and against OpenSSH.
2. **One shared connection setup** (`crates/ssh/src/connect.rs`) for terminal, SFTP and port forwarding. Jump hosts run over `direct-tcpip` channels. Every hop is its own SSH session with its own host key question. The jump host only sees encrypted data.
3. **Port forwarding with its own connection per rule**, so a rule runs and stops independently of terminals. SOCKS5 is built in-house (no authentication, CONNECT only), because that can be reviewed in a few lines.
4. **Local terminal through the ConPTY module of alacritty_terminal**, which is compiled anyway. `polling` becomes a direct dependency in exactly the version alacritty already uses. Only fixed programs are started.
5. **Key generation with ssh-key from russh**. The randomness comes from `getrandom::SysRng` (just one feature on the existing version). Crypto packages are optimized in debug builds too, otherwise RSA 4096 takes very long.
6. **Settings and history in the vault**, not in a separate file. They reveal which servers you work with, so they belong encrypted.
7. **No access to real user data in tests and recordings**: SFTP, key search and import always use a separate `home` folder in tests and when `PORTIUS_DATA_DIR` is set. Paths inside the user folder are shown as `~\...`.
8. **The UI in modules** (`crates/app/src/app/*.rs`) instead of one big file: sessions, host key questions, editors, keychain, snippets, forwards, history, SFTP, settings, import.

## Consequences

- SFTP can do less than OpenSSH `sftp` (no creating links, no resuming interrupted transfers). A canceled transfer leaves a partial file behind.
- When a file is overwritten over SFTP, it keeps its old permissions (SFTP only sets permissions on creation).
- Host certificates are still not checked against a CA (TOFU on the key they contain).
- On the test machine, memory use is above the 60 MB goal (see [docs/project.md](../project.md)). Each additional session costs very little.
