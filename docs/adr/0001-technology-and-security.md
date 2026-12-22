# ADR 0001: Technology and security model

Status: Dec 21, 2026, accepted

## Context

The goal is a local SSH client in the style of Termius that needs as few resources as possible and stays on the safe side.

Research on Termius (the maker's documentation and blog):
- Since 2024 the desktop app uses horizontal tabs (Vaults, SFTP, connections) instead of a sidebar, has a command palette, and keeps all data (hosts, keychain, known hosts, snippets) under one vault tab.
- Features: hosts, groups with inheritance, tags, identities, SSH keys (also FIDO2), known hosts, port forwarding (local, remote, dynamic), snippets, SFTP, workspaces with broadcast, session logs, post-quantum cryptography.
- Security: libsodium (X25519, XSalsa20-Poly1305), Argon2id for the password, end-to-end encrypted cloud sync, locally a key in the system keychain. An Electron application.

## Decision

1. **Rust with egui/eframe (OpenGL)** instead of Electron or Tauri. Measured: 56 MB private working set with an open session, 0 % CPU when idle. Tauri would be closer to Termius in design, but needs WebView2 (much more memory).
2. **russh with ring** for SSH, without CBC, SHA1 and compression, with ML-KEM. **alacritty_terminal** for terminal emulation (proven in Alacritty).
3. **The vault as one encrypted file** instead of a database: Argon2id, a random data key, XChaCha20-Poly1305, authenticated header, written atomically with a backup copy. Less third-party code than SQLite, and the amount of data is small. Same principle as Termius (the password derives the key, the data is encrypted), but without a cloud.
4. **Known hosts in the vault**, strict TOFU: a changed key or key type stops the connection. A key is only replaced by deliberately removing the entry.
5. **No downloads at runtime**: fonts and icons come from Windows 11, no network traffic except the SSH connections.
6. **Custom title bar**: the window runs without the Windows frame. The tab bar handles dragging, double-click to maximize and the window buttons, and the edges resize the window. winit keeps the window styles Windows needs for snapping to the edge, shadows and rounded corners. No extra dependency.
7. **Animations** only while they run: hover, selection, page changes and fade-ins request frames only during the transition. When idle, the app redraws nothing (verified with egui's repaint causes).
8. **Test the UI headless**: the app builds its frame in `App::frame` without eframe. Tests feed in made-up input and read from the AccessKit tree which buttons sit where. No extra dependency (AccessKit already comes with eframe) and no simulated input sent to Windows. Side effect: screen readers get a name and state for every button.
9. **Supply chain**: exact versions, `cargo deny` (RustSec, licenses, sources), our own script for checksums and a minimum age of 14 days. Exceptions only for security fixes, after reading the diff.

## Consequences

- The look is rebuilt in egui, not taken from Termius. Our own logo, and our own name in the code in one place (`APP_NAME`).
- No sync between computers. If you need that, copy the vault file (it is encrypted).
- Host certificates are not checked against a CA. What counts is the key they contain (TOFU).
- Possibly later: the data key in the Windows Credential Manager for "remember on this device" (keyring), automatic locking when idle.
