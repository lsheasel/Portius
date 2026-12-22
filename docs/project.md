# Project: Portius

Goal: a local SSH client that looks and works like Termius, but runs without a cloud and needs as little memory and CPU time as possible.

Users: admins and developers who manage servers over SSH on a regular basis (Windows, Linux, macOS).

Process: spiral first, then agile. The biggest risk (a smooth, correct terminal in a custom, lean GUI) is settled and measured first with a prototype. After that, the work is built in small pieces that are each fully finished.

Out of scope: cloud sync, team vaults, accounts and logins with a service, AI autocomplete, mobile apps, telemetry. Possible later: session logs, broadcast, serial, Telnet, Mosh.

Risks:
- Terminal emulation and rendering in egui (speed, Unicode, colors, keyboard).
- Vault security (using crypto correctly, not leaving secrets in memory).
- Host key check: a mistake here opens the door to man-in-the-middle attacks.
- Supply chain: every library is someone else's code.

Technology: Rust (stable), egui/eframe (GUI), russh (SSH), our own SFTP client (see [ADR 0002](adr/0002-feature-expansion-0-2.md)), tokio (network), alacritty_terminal (terminal emulation and ConPTY), argon2 and chacha20poly1305 (vault), zeroize (wiping memory).

Systems: Windows is the main one. What differs on Linux and macOS is in `platform.rs`, `serial/`, `local_pty.rs` and `keyfile.rs` of the app. The packages come from `tools/build-*` and `.github/workflows/release.yml`.

Updates: `app/release.rs` in the app reads the latest release of `lsheasel/portius` on GitHub with the `curl` of the system. The file names there have to stay as the packaging scripts write them.

Layout: a workspace with four parts. `core` holds the domain logic without any platform code (hosts, groups, the vault as one encrypted file, known hosts, import), `ssh` the connections, `app` the UI, `setup` the setup, updater and uninstaller.

Environments:
- Development: `PORTIUS_DATA_DIR` points to a separate folder with test data.
- Test: local SSH test server in Docker (official Alpine image with OpenSSH), separate data folder.
- Production: release build, data in `%APPDATA%\Shease\Portius\config` (Linux `~/.config/portius`, macOS `~/Library/Application Support/de.Shease.Portius`), release approved by the user.

Test strategy: unit tests for vault crypto, the data model, group inheritance, known hosts and import (security cases first: wrong password, tampered file, changed host key, path traversal). Integration tests against the Docker SSH server. The UI is tested headless through the AccessKit tree and checked with screenshots.

Supply chain: every dependency is reviewed before it is added (official source, exact name, adoption, maintenance, license), only versions at least 14 days old, `cargo deny check` (RustSec, licenses, crates.io as the only source) before every release, `Cargo.lock` in the repo.

## User stories (must have)

1. As an admin I want to create a host with address, port, user and password or key, so that I can connect with a double-click.
   Given a saved host, when I double-click it, then a new tab opens with a shell on the server.
   Given a wrong password, when I connect, then I see "Login rejected" and the tab stays open with a "Reconnect" button.
2. As an admin I want my login details to be stored encrypted, so that nobody can read them from the file.
   Given a vault with a master password, when someone opens the file without the password, then passwords and keys cannot be read.
   Given a wrong master password, when I unlock, then the vault stays locked and I see "Wrong password".
   Given a tampered vault file, when I unlock, then it is rejected instead of being read wrongly.
3. As an admin I want to be warned when a server's key changes, so that I do not fall for an attacker.
   Given a new server, when I connect for the first time, then I see the fingerprint and have to confirm it.
   Given a known server with a changed key, when I connect, then the connection is stopped and a clear warning appears.
4. As an admin I want to organize hosts in groups that pass their settings down, so that I maintain login details only once.
5. As an admin I want to open several connections in tabs and side by side, and find them quickly with Ctrl+K.
6. As an admin I want to upload and download files over SFTP.
7. As an admin I want to save and start port forwarding (local, remote, dynamic) per host.
8. As an admin I want to save commands as snippets and run them in a session.

## Non-functional requirements

- Memory: under 60 MB when idle with one open session (release build, measured with the Task Manager value "Memory (private working set)").
- CPU: close to 0 % when idle without output.
- Startup: window visible in under 1 second.
- No network traffic except the user's own SSH connections.
- Usable with the keyboard (tabs, palette, connecting).

## Status 0.2.0 (Dec 21, 2026)

| Story | Status | Verified by |
|---|---|---|
| 1 Create host and connect, wrong password | done | UI tests, Docker test `wrong_password_is_reported` |
| 2 Encrypted login details, wrong master password, tampered file | done | core tests (crypto), UI test for unlocking |
| 3 Warning on a changed host key | done, also for every hop of a jump host | UI tests, Docker tests for jump hosts |
| 4 Groups with inheritance | done, groups can now be edited too | core and UI tests |
| 5 Tabs, side by side, Ctrl+K | done (split view with up to 16 panes, broadcast) | UI tests |
| 6 SFTP upload and download | done | Docker test with 50 MiB there and back |
| 7 Port forwarding local, remote, dynamic | done | Docker tests for all three kinds |
| 8 Snippets | done | UI tests |

Not reached: memory under 60 MB when idle (measured 78 to 81 MB on the test machine with `tools/measure.ps1`).
