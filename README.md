<p align="center">
  <img src="docs/images/logo.png" width="96" alt="Portius logo">
</p>

<h1 align="center">Portius</h1>

<p align="center">
  An SSH client for Windows, Linux and macOS that feels calm and tidy.<br>
  Your servers, keys and commands in one place, encrypted on your own computer. No account, no cloud.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Windows-10%20%7C%2011-2091F6" alt="Windows 10 and 11">
  <img src="https://img.shields.io/badge/Linux-x86__64-E95420" alt="Linux x86_64">
  <img src="https://img.shields.io/badge/macOS-11%2B-6B7280" alt="macOS 11 or newer">
  <img src="https://img.shields.io/badge/License-MIT-21B568" alt="MIT license">
  <img src="https://img.shields.io/badge/Rust-2024-E2B25A" alt="Rust 2024">
</p>

<p align="center">
  <img src="docs/images/start.gif" width="800" alt="Startup animation: the logo draws itself and the name appears">
</p>

## What Portius does

**Connect**
- SSH with a password, key, certificate or agent, through jump hosts and proxies (SOCKS5, HTTP)
- Telnet and serial connections for switches and routers
- While connecting, a card shows each step. If something goes wrong, it tells you why in plain words
- If a connection drops, Portius tries again on its own

**Work in the terminal**
- Tabs, split view with up to 16 panes, broadcast to all panes, focus mode
- Workspaces: save several hosts in one tab and open them again with one click
- Server overview next to the terminal: CPU, memory, disks, network, load. Nothing has to be installed on the server
- Suggests commands you typed before, in gray at the cursor or as a list with Ctrl+Space
- Search, nine terminal themes, zoom with Ctrl+mouse wheel, open links with Ctrl+click
- Asks before pasting several lines at once

**Stay organized**
- Groups with inherited settings, tags, favorites, notes
- Keychain for keys and identities. Generate keys and copy them to your servers
- Snippets with placeholders like `{{path}}`, also on several hosts at once
- Port forwarding (local, remote, dynamic) and two-pane SFTP
- History, encrypted session recordings, backups of the whole vault
- Import from OpenSSH, PuTTY, MobaXterm, SecureCRT and CSV. Export as ssh_config or CSV

<p align="center">
  <img src="docs/images/connect.gif" width="800" alt="Connecting: the steps, confirming the server key, the terminal">
</p>

## Install

Download the file for your system from **[Releases](https://github.com/lsheasel/portius/releases)**. `SHA256SUMS.txt` there has the checksums. The files are not signed by Microsoft or Apple, so Windows and macOS warn you the first time.

**Windows 10 and 11:** run `Portius-Setup-<version>.exe`. It installs for your user only, without admin rights, to `%LOCALAPPDATA%\Programs\Portius`. If SmartScreen appears, choose **More info** and **Run anyway**.

**Debian, Ubuntu, Mint** (Ubuntu 22.04, Debian 12 or newer):

```sh
sudo apt install ./portius_<version>_amd64.deb
```

**Other Linux:** unpack `portius-<version>-linux-x86_64.tar.gz` and start `portius`. For serial ports, your user has to be in the group `dialout` (on Arch `uucp`).

**macOS 11 or newer** (Apple silicon and Intel): open `Portius-<version>-macos.dmg` and drag Portius to Applications. The first start is blocked. Allow it under **System Settings › Privacy & Security › Open Anyway**.

On first start you choose a master password, or none if you do not want to type one. The vault is encrypted either way, and you can change this later under Settings › Security.

To uninstall on Windows, use **Apps & features** or `uninstall.exe` in the program folder. Your data stays unless you choose otherwise.

<p align="center">
  <img src="docs/images/setup.gif" width="600" alt="Setup: welcome, steps, done">
</p>

## Updates

Portius asks GitHub now and then whether there is a new version, downloads it and checks it against the checksum from the release. Then **Update to x.y.z** appears in the top right corner. One click: Portius closes, installs the new version and opens again. If something is still open, it asks first.

This works with the Windows setup, the `.deb` (it asks for your password), the unpacked `.tar.gz` and the macOS app. You can turn it off under Settings › About.

For computers without internet, the Windows version also looks in the folder you last installed from. Put a newer setup there and it is offered in the same way.

## Screenshots

Eight designs for the app, six dark and two light. Terminal themes are chosen separately.

<p align="center">
  <img src="docs/images/designs.png" width="800" alt="The designs Midnight, Forest, Ember and Daylight">
</p>

| | |
|---|---|
| ![Hosts with workspaces, tags and favorites](docs/images/26-hosts.png) | ![Terminal with tabs](docs/images/06-terminal.png) |
| ![Nine panes in a grid](docs/images/25-grid.png) | ![Two-pane SFTP](docs/images/15-sftp.png) |
| ![Settings](docs/images/14-settings.png) | ![Error card with the cause](docs/images/21-error-card.png) |
| ![Server overview, with a suggested command in gray](docs/images/30-server.png) | ![List of suggested commands](docs/images/31-suggestions.png) |
| ![Check before pasting](docs/images/22-paste-check.png) | ![Session recordings](docs/images/28-logs.png) |

## Security

- **Vault:** one file, encrypted with XChaCha20-Poly1305. The key is derived from your master password with Argon2id (64 MiB, 3 passes). The password is never stored and cannot be recovered.
- **Without a master password:** a random key takes its place. On Windows, it is protected for your user account (DPAPI). A copied vault file stays closed, but anyone using your Windows account can open it. On another PC or after reinstalling Windows it does not open, so keep a backup (it gets its own password). On Linux and macOS, the key is in a file next to the vault that only your user can read, like an SSH key without a passphrase. Whoever copies both files can open the vault.
- **Server keys:** on the first connection Portius shows the fingerprint and asks you. If a key changes later, the connection is stopped. With jump hosts, every hop is checked.
- **SSH:** no CBC ciphers, no SHA1, no compression. Post-quantum key exchange (ML-KEM) included.
- **Remembered commands:** they are in the encrypted vault, never sent anywhere. Portius keeps only what is visible at a prompt, so passwords typed at a question are not included. Lines that start with a space or look like they contain a password or token are skipped. That last check is a guess and can miss something. You can forget single commands or all of them, or switch it off under Settings › History.
- **Import:** `ProxyCommand` and other commands from imported files are never taken over or run.
- **Network:** apart from your own connections, Portius only asks GitHub for new versions. It sends nothing about you or your servers, and you can turn it off. No telemetry.

Please report vulnerabilities privately, see [SECURITY.md](SECURITY.md).

## Keyboard shortcuts

| Keys | What it does |
|---|---|
| Ctrl+K (Ctrl+Shift+K in the terminal) | Command palette: hosts, tabs, snippets, actions, `user@server:port` |
| Ctrl+L (Ctrl+Shift+L in the terminal) | Local terminal |
| Ctrl+Tab, Ctrl+1 to 9 | Switch between tabs |
| Ctrl+Shift+D, Ctrl+Shift+E | Split the terminal side by side, top and bottom |
| Ctrl+Alt+B, Ctrl+Alt+M | Broadcast, focus mode |
| Ctrl+Shift+F | Search in the terminal |
| Ctrl+Shift+I | Server overview |
| Ctrl+Space, Right arrow | List of suggested commands, take the gray one |
| Ctrl+. | Snippets in the terminal |
| Ctrl+N, F2, Del | New host, edit, delete |

On macOS, Cmd works too: Cmd+K, Cmd+T, Cmd+W, Cmd+F and so on.

You can find more shortcuts in the app under Settings › Keyboard shortcuts.

## Build it yourself

You need [Rust](https://rustup.rs) (stable) and a C compiler: the Visual Studio Build Tools with "Desktop development with C++" on Windows, `gcc` on Linux, the Xcode command line tools on macOS.

```sh
cargo run -p portius --release
```

To build the packages:

```sh
powershell -ExecutionPolicy Bypass -File tools\build-setup.ps1   # Windows
sh tools/build-linux.sh                                          # Linux
sh tools/build-mac.sh                                            # macOS
```

The result lands in `dist`. How to publish a release is in [CONTRIBUTING.md](CONTRIBUTING.md).

## Tests

```powershell
cargo test --workspace
```

The UI is tested without a window: the tests find every button through the screen reader tree and click it at its real position. They check what a click does, and that every button has a name, sits inside the window and overlaps nothing.

For the tests against real SSH servers (jump host, proxy, certificates, SFTP) there are two Docker servers:

```powershell
copy test\ssh-server\.env.example test\ssh-server\.env   # enter your own password
docker compose -f test/ssh-server/compose.yaml up -d --build
$env:TEST_SSH_PASSWORD = "<your password from the .env>"
cargo test -p portius-ssh --test docker_server
```

New dependencies are checked with `cargo deny check` (licenses, known vulnerabilities, sources).

## Layout of the code

```
crates/core    data model, vault, known hosts, import and export, updates
crates/ssh     SSH, jump hosts, proxy, Telnet, port forwarding, SFTP
crates/app     egui UI, terminal, local terminal, serial ports
crates/setup   setup, updater and uninstaller
test/          Docker servers for the tests
tools/         build the setup, make GIFs, license list, supply chain check
docs/          decisions (docs/adr) and pictures
```

## Your data

The vault lives in `%APPDATA%\Shease\Portius\config`. If you used "Shease Termius" before: the old vault is copied on first start, and the original stays where it is.

For development and tests you can point the folder elsewhere with `PORTIUS_DATA_DIR`. The setup has a dry run that changes nothing on your system: `PORTIUS_SETUP_ROOT=<folder>`.

## License

[MIT](LICENSE). The libraries Portius uses and their licenses are listed in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

Portius is an independent project. It is inspired by Termius, but it is not affiliated with Termius or its maker, and it uses none of their code or graphics.

The operating system logos on the host icons come from [Simple Icons](https://simpleicons.org) (CC0). The logos are trademarks of their owners and are only shown to tell which system a server runs.
