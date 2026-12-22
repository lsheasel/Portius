# Expansion plan: Portius (version 0.2.0)

Status: Dec 21, 2026, approved and done (acceptance in the report and in [`docs/project.md`](project.md))

## Goal

The spike "ERP Termius" (0.1.0) becomes **Portius**: a local SSH client that follows Termius Desktop in layout, handling and features. Its own name, its own logo, no copied graphics, no account, no cloud, no telemetry.

## Process

Agile, in waves, because the biggest risk (a smooth terminal in a lean GUI) was already settled and measured in the spike, and the Termius feature set is known. Each wave is finished on its own (code, unit tests, headless UI tests, screenshot, docs) and is shown before the next one starts.

## Starting point (verified)

| Area | Status |
|---|---|
| Vault, hosts, groups, search, known hosts, palette, tabs, terminal, title bar | done |
| Data model for keys, identities, snippets, port forwarding, jump host | present, but without UI and without function |
| Keychain, port forwarding, snippets, history | only a "Planned" placeholder |
| SFTP | pill without function |
| Login with a key | present in `crates/ssh`, not reachable from the UI |
| Split view, broadcast, terminal themes, settings, local terminal | missing |

## Out of scope

Not included (as in the project brief): cloud sync, team vaults, account, AI autocomplete, mobile, telemetry. Mosh, Telnet and serial only as nice-to-haves at the end.

## Waves

### Wave 0: Rename to Portius (must)
- Crates `portius`, `portius-core`, `portius-ssh`, program `portius.exe`, `APP_NAME = "Portius"`.
- Environment variables `PORTIUS_*`, data folder `%APPDATA%\Shease\Portius\config`, vault file `vault.stv`.
- Vault magic `SHTVLT01`. Assumption: old spike vaults (`ERPTVLT1`) do not need to stay readable, because 0.1.0 was never shipped.
- README, CHANGELOG, project brief, ADR, test server, tools, demo data without "ERP".

Acceptance: `grep -ri erp` finds nothing in the repo (without `target/` and `Cargo.lock`) except the changelog entry about the rename. Build and all tests green. Window title "Portius".

### Wave 1: Keychain and a complete host editor (must)
- **Keychain**: generate SSH keys (Ed25519, ECDSA P-256, RSA 4096), import them (file or paste, with passphrase), copy the public key, rename, delete after asking. Create, edit and delete identities (user + password and/or key).
- **Host editor** like Termius: address, label, group, tags, port, user, password, key, identity, jump host (host chaining), agent forwarding, startup snippet, terminal theme. Group editor with the same inheritable fields.
- **Connect with key and identity**, jump host over `direct-tcpip` (also multi-hop, with loop protection).
- **Import** from `~/.ssh/config` (Host, HostName, User, Port, IdentityFile, ProxyJump) and `~/.ssh/known_hosts` (read only, with preview).

Acceptance (excerpt):
- Given a generated Ed25519 key, when I choose "Copy public key", then a line `ssh-ed25519 AAAA...` is on the clipboard.
- Given a host with a key, when I connect, then the Docker test server logs me in with the public key.
- Given host B with jump host A, when I connect to B, then the connection runs through A, and both host keys are checked.
- Given a `~/.ssh/config` with `ProxyCommand`, when I import, then the entry is taken over without the ProxyCommand and the reason is shown (never run it).

### Wave 2: Snippets, history, port forwarding (must)
- **Snippets**: create, edit, delete, search. Paste or run them in the terminal through a snippet panel and the palette. Startup snippet after connecting.
- **History (logs)**: every connection with host, user, time, duration, result. Reconnect. Clear history.
- **Port forwarding**: create, start and stop local, remote and dynamic (SOCKS5) rules, status per rule. Bind only to `127.0.0.1` by default.

Acceptance (excerpt):
- Given a local rule `127.0.0.1:15432 -> db:5432`, when I start it, then a client on port 15432 reaches the service behind the server.
- Given a rule on `0.0.0.0`, when I save, then the editor warns that other computers on the network can use the port.

### Wave 3: SFTP (must)
- Two panes like Termius: local on the left, remote on the right, path bar, sorting, hidden files on and off.
- Upload, download (button and dragging between the panes), create folders, rename, delete after asking, change permissions.
- Transfer list with progress, cancel, error message per file.
- New dependency `russh-sftp` (review first: maintenance, license, RustSec, minimum age). Decided: our own lean client, see [ADR 0002](adr/0002-feature-expansion-0-2.md).

Acceptance (excerpt):
- Given a 50 MB file, when I upload it, then the list shows the progress, and the checksum on the server matches.
- Given a remote file name `../../x`, when I download, then the file never ends up outside the target folder.

### Wave 4: A terminal like Termius (must/should)
- Must: **split view** (side by side, top and bottom), focus by click and keyboard shortcut, **broadcast** to several panes.
- Must: **terminal themes** (several schemes of our own, selectable per host), font size, zoom with Ctrl+Plus/Minus, search in the scrollback (Ctrl+Shift+F).
- Should: **local terminal** (PowerShell, cmd, WSL over ConPTY) in the "+" menu.
- Should: **settings**: appearance, terminal (font, scrollback, cursor, copy on select), view keyboard shortcuts, security (lock automatically when idle).

Acceptance (excerpt):
- Given two panes with broadcast on, when I type `uname`, then it appears in both.
- Given 10 minutes idle and auto-lock set to 10 minutes, then the vault is locked, and all secrets are gone from memory.

### Wave 5: Wrap-up (must)
- New screenshots for the README, new measurement (memory, CPU), CHANGELOG 0.2.0, supply chain check green.

### Could (after checking back)
Session logs (recording), selecting several hosts, duplicating a host, export/import of the vault as a file, Telnet, serial.

## Non-functional requirements (unchanged)

- Under 60 MB private working set with one idle session, CPU close to 0 % when idle, window in under 1 s.
- No network traffic except the user's own connections.
- Everything reachable with the keyboard, every new button in the headless test (function, position, contrast).

## Estimate

| Wave | Effort |
|---|---|
| 0 Rename | 0.5 days |
| 1 Keychain, editor, jump host, import | 2 days |
| 2 Snippets, history, port forwarding | 1.5 days |
| 3 SFTP | 2 days |
| 4 Split view, broadcast, themes, settings, local terminal | 2.5 days |
| 5 Wrap-up | 0.5 days |
| **Total** | **9 days** |

## Risks

- **SFTP library** (`russh-sftp`): maturity and fit with the pinned russh version. Review it first, otherwise SFTP over a channel of our own with a lean protocol layer.
- **Local terminal** on Windows (ConPTY): depends on `alacritty_terminal::tty` with Windows features. If that is too hard, postpone this should-have.
- **Jump host**: the host key check has to apply to every hop, otherwise a man-in-the-middle through the jump host is possible.
- **Name**: "Termius" is a trademark. Portius uses its own name, logo and colors and says in the README that it is not affiliated with Termius.
