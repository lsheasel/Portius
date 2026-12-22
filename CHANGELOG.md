# Changelog

Format based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), versions follow SemVer.

## [0.2.0] - 2026-12-22

### Changed
- New name: **Portius** (formerly Shease Termius). Program `portius.exe`, data folder `%APPDATA%\Shease\Portius\config`, environment variables `PORTIUS_*`. The vault from `%APPDATA%\Shease\Shease Termius\config` is taken over on first start (copied, the original stays)
- Reconnect replaces the session in the same tab instead of opening a new tab
- Settings and history now live in the encrypted vault
- Ctrl+Plus and Ctrl+Minus now zoom only the terminal font, not the whole UI
- Local paths inside the user folder are shown as `~\...`
- New look with its own identity: dark plum surfaces that float on a darker ground, an orchid accent, round pills for tabs, a new logo in orchid, heavier headings
- All text is now in English: the app, setup, uninstaller, updater, error messages, docs and code
- Common Windows network and file errors read in English on every system language
- The host editor is split into cards: Address, Login, Organize, Advanced (folded until something is set) and Appearance. Address and port sit side by side

### Added
- Portius for Linux (`.deb` and `.tar.gz`) and macOS (one app for Apple silicon and Intel), with the same look. The local terminal starts your shell there, serial ports are found under `/dev`. On macOS, Cmd works for the shortcuts
- Server overview next to the terminal (Ctrl+Shift+I): CPU with a curve, memory, swap, disks, network, load and uptime. It asks over the open SSH connection, only while it is visible, and needs nothing on the server. Complete on Linux, load and disks also on macOS and BSD
- Suggested commands: Portius remembers what you type at a prompt and shows the best match in gray (right arrow takes it) or a list with Ctrl+Space. This host comes first, one-line snippets are included. Hidden input is never kept. Settings › History switches it off or forgets everything
- Automatic updates from GitHub on all three systems: Portius looks for a new version, downloads and checks it, and installs it with one click. Can be turned off under Settings › About
- GitHub builds and publishes the files for all three systems from a tag
- The first start asks whether the vault gets a master password or none. Without one it opens by itself: it stays encrypted, and on Windows its key is protected for your user account. Settings › Security switches between both at any time. A backup of such a vault gets a password of its own
- Designs for the whole app under Settings › Appearance: Plum, Midnight, Graphite, Forest, Ember, Black and the light ones Daylight and Sand. They apply right away, the lock screen too. Terminal themes stay a setting of their own, for all terminals, per host or per tab
- Portius detects the operating system on the first connection and shows its logo on the host (Ubuntu, Debian, CentOS, Red Hat, Fedora, Arch, Alpine, FreeBSD, macOS, Windows, Linux). A choice made in the editor is never overwritten
- Our own setup with animation: logo, welcome, folder and desktop shortcut, steps with progress, a check mark at the end. No admin rights, with an entry in Apps & features. Detects update, repair and older versions. Closes the running app after asking
- Our own uninstaller with animation: keep your data or delete it too, removes itself at the end
- Our own updater: looks for newer setups in the local update folder and updates with one click. The app shows a found update in the top right corner and has "Check for updates" under Settings › About
- `tools\build-setup.ps1` builds the setup with the app, the uninstaller and the updater
- Setup and app run on a fresh Windows, the Visual C++ Redistributable is not needed
- Telnet as a host protocol (with window size and terminal type), with a warning that it is unencrypted
- Serial connections over COM ports: baud rate, data bits, stop bits, parity, flow control (RTS/CTS, XON/XOFF), ports are detected
- Proxy per host or group: SOCKS5 (with login, name resolution on the proxy) and HTTP CONNECT. Also used for SFTP and forwards
- Environment variables per host or group (NAME=value, inherited, the server has to allow them)
- Adjustable keep-alive (off, 15, 30, 60, 120 seconds)
- OpenSSH certificates for keys: log in with a key and a certificate
- Workspaces: save a tab with several hosts and open it again (overview, palette)
- Up to 16 panes per tab, in a grid from five on. Focus mode with a bar (Ctrl+Alt+M). Theme for a single tab. Dragging hosts onto a tab adds them as panes
- Select several hosts with Ctrl+click: connect them together, move them into a group, add them to favorites, delete or drag them
- Connect a whole group (context menu "Connect all")
- Combine tags (all selected tags must match), rename and remove them
- Session logs: every session is recorded encrypted, the newest one per host is kept, plus the ones you star. With a comment, a viewer and export as text
- Snippet packages (folders), run snippets on several hosts in one tab and remember the targets, snippet in all tabs
- SFTP: open a file or use "Open with". After you save, Portius asks whether to upload the file. Drag files from Explorer into the server folder
- Import from CSV (Termius columns), PuTTY (registry or .reg), MobaXterm and SecureCRT, with folders as groups
- Export hosts as ssh_config (with ProxyJump and SetEnv, without passwords) or as CSV
- Ctrl+L opens a local terminal, Ctrl+Alt+B toggles broadcast, Ctrl+. toggles the snippets
- Terminal: right-click opens a menu (Copy, Paste, Select all, Search, Clear terminal). Pasting directly stays available as a setting
- Before pasting several lines, a card shows the text. Enter pastes, Esc cancels (can be turned off)
- Ctrl+click opens links in the terminal in the browser (only http and https)
- Ctrl+mouse wheel changes the terminal font size
- Background tabs show a dot when new output arrives
- Ctrl+1 to Ctrl+9 jumps to a tab, Ctrl+Shift+Tab goes back
- Rename tabs (context menu or double-click) and reorder them by dragging
- If a session in the background drops, a notice says so, with "Go to tab"
- Reconnect automatically after a drop: up to ten attempts, waiting longer each time up to two minutes, with a countdown and "Don't reconnect". Waking from sleep tries again at once
- Asks before closing the window and before locking while connections are open
- Quick connect in the palette: type `user@address:port`
- Without a search, the palette shows the most recently used hosts first
- Copy a host's SSH command (as for OpenSSH, with jump hosts) and address
- In the overview: Ctrl+N new host, F2 edit, Del delete, Ctrl+D duplicate
- Drag hosts into a group, or back onto "All hosts"
- Tags as filters above the overview
- Notes on a host, shown in the card's tooltip and found by search
- Placeholders like `{{path}}` in snippets are asked for before running, with a preview
- Create and restore an encrypted backup of the vault (Settings › Security), with undo
- Welcome: an empty vault shows three clear ways to start (create your first host, take over from `~/.ssh`, local terminal). Empty areas explain themselves in one sentence
- While connecting, a card shows the steps: reach the server, check the server key, log in as ..., start the shell, also for every jump host
- If a connection fails, a card names the cause in plain words (server not responding, login rejected, jump host unreachable ...) and offers Reconnect, Edit host, Copy details
- Favorites are shown at the top of the overview (host context menu)
- Sort hosts by name, address or last connection
- Host cards show when you last connected, a green dot for an open session and a connect button on hover
- New settings: pages with navigation and a search across all options, switches instead of check boxes, theme gallery with preview, font size with preview, reset per page, About page
- Delete and reset can be undone for a few seconds
- Command palette with sections (open tabs, hosts, snippets, actions) and keyboard shortcuts as badges
- Short explanations (?) for tricky terms: jump host, identity, key, startup snippet, bind address, agent forwarding
- Our own logo: a command prompt on an orchid tile, used as the exe icon, in the window, in the taskbar and on the lock screen
- Window start position via `PORTIUS_WINDOW_POS`
- If a chosen shell is missing (for example PowerShell 7), a clear message appears
- Startup animation: the logo draws itself, the name appears letter by letter, then the logo glides into the card. Any key skips it
- Calmer motion everywhere: spring curves, longer entrances and shorter exits, area changes with a direction, a gliding highlight, dialogs and the palette settle in, the editor also glides back out
- The host key question shows a light sweeping once around its edge
- Reduce motion (Settings › Appearance), applies from the next start on
- Keychain: generate SSH keys (Ed25519, ECDSA P-256, RSA 4096, optionally with a passphrase), import them (paste, from a file or from `~/.ssh`), copy the public key, copy a key to a host
- Identities: maintain user, password and key once and use them for many hosts
- Login with key, password and keyboard-interactive. When both are set, the key is tried first
- Jump host (host chaining), also across several jump hosts, every hop with its own host key check
- Agent forwarding through the Windows OpenSSH agent
- Host editor with all settings: key, identity, jump host, agent forwarding, startup snippet, terminal theme, icon
- Edit groups: name, parent group and all inheritable settings
- Duplicate hosts
- Split view: split the terminal side by side or top and bottom, broadcast to all
- Search in the terminal, zoom per tab, 9 terminal themes, cursor as block, bar or underline, blinking if you like
- Local terminal with PowerShell, PowerShell 7, cmd or WSL
- Snippets: create, edit, paste into or run in the terminal, use as startup snippet, run on a host in a new terminal, from the command palette
- Port forwarding: create, start and stop local, remote and dynamic rules (SOCKS5), with status and number of connections. Warning for an open bind address
- Two-pane SFTP: local files on the left, server on the right. Upload and download with a button, double-click, context menu or drag and drop, folders recursively, create folders, rename, delete, change permissions, hidden files, asks before overwriting, transfers with progress and cancel
- Open SFTP right from the terminal or from a host's context menu
- Import from `~/.ssh/config` with preview and notes, optionally with the keys from `IdentityFile`
- Import known servers from `~/.ssh/known_hosts`
- History of all connections (SSH, SFTP, local) with time, duration, result and error, reconnect, remove entries, clear history
- Settings: Appearance, Terminal, Local terminal, Security, History, Keyboard shortcuts, About
- Change the master password
- Lock automatically when idle
- Context menu on terminal tabs: duplicate, split, broadcast, close
- Command palette with local terminal, SFTP, import, settings and snippets
- Several host key questions at the same time wait in a queue

### Safety
- Nothing you type is lost when the app or the PC goes down: unsaved hosts, groups, snippets, forwards, keys and identities are kept as drafts inside the encrypted vault and come back after the next unlock (the master password and backup passwords are never part of a draft)
- The vault is saved before quitting and before locking. If saving fails, a banner says so and Portius keeps trying. Quitting or locking with unsaved changes asks first
- Only one Portius runs per data folder. A second start brings the first window to the front
- If the vault file was changed by another program, Portius warns before saving over it
- The `.bak` copy is never overwritten by a damaged file, and the lock screen offers to open the backup if the vault cannot be read
- A vault from a newer Portius is not opened, so it cannot be damaged by an older version
- Moving the data from Shease Termius happens in one step, an interrupted move starts over cleanly
- SFTP uploads and downloads go to a temporary `.portius-part` file first and replace the target in one step, so a dropped connection never leaves a half file. At most four transfers run at once, the rest wait in line
- Editing a server file over SFTP keeps your copy when the connection drops, warns if the file changed on the server in the meantime and offers leftover edits again after a crash
- Deleting a jump host or a group says first what happens to the hosts that use it (they connect directly, or move up with the group's settings). Undo restores exactly what was deleted
- Locking automatically waits for running transfers and says why
- Forwards start again by themselves after a dropped connection, and the same port cannot be forwarded twice
- The setup checks the files it installs, replaces the program in one step and has a repair mode. It warns before installing an older version. The uninstaller removes only its own files
- If a power loss cuts off an update, the next setup finds the leftovers and repairs the install
- Notices queue up instead of covering each other; equal notices are merged, and "Undo" keeps its own place
- Times in the future (a wrong clock, imported data) no longer sort above everything else

### Limits
- Works down to a window of 760 × 430: the sidebar scrolls, settings pages turn into icons, dialogs and cards fit the window, the editor takes the whole width when space is short
- Hundreds of hosts and tags, dozens of tabs and very long names stay usable: tags take two rows and a "+N more" chip, the tab bar has a scrolling "+N" menu, long text is shortened and shows in full on hover, the palette keeps every section visible
- A flood of terminal output is drawn over several frames instead of freezing the window
- Server folders with 100,000 entries and huge local folders open quickly; local folders show the first 20,000 entries and say so
- Chinese, Japanese, Korean and emoji are drawn with fallback fonts, combining marks stay on their letter
- The scrollback setting states how much memory it uses

### Fixed
- Changing the master password could overwrite a vault file that another program had changed
- The `.bak` copy still opened with the old master password right after a change
- A settings page opened scrolled down when the page before it was
- Running session logs showed an empty length; they now say "recording"
- One Esc closed both the group picker and the editor
- The umlauts in the comments of the terminal module were double-encoded
- The highlight in the sidebar stayed on "Hosts" when "Settings" at the bottom was selected

## [0.1.0] (not released)

### Added
- Encrypted vault with a master password (Argon2id, XChaCha20-Poly1305)
- Create, edit, delete and search hosts, groups with inherited settings
- SSH terminal in tabs with colors, scrollback, selection to copy, paste and resizing
- Host key check: fingerprint on the first connection, connection stopped if the key changed, Known hosts view
- Command palette to connect and switch between tabs
- Quick connect with `user@address:port` in the toolbar search field (Ctrl+F)
- UI in the style of Termius: dark blue colors, pills for vaults and SFTP, toolbar with New host, grid or list, filled icons
- Custom title bar: the tab bar replaces the Windows title bar, with minimize, maximize and close
- Smooth animations: hover transitions, a gliding highlight in the sidebar, fading in of views and cards, new tabs grow in, the editor glides in from the right, palette and notices fade in, the lock screen shakes on a wrong password
- Consistent controls: three kinds of buttons (primary, secondary, delete), menus with icons, dialogs with an icon tile, notice bars, a blue focus ring for the keyboard
- Lock screen as a card with a show-password eye, a strength meter when creating, and a spinner while Argon2 is working
- Editor with General and Connection sections, show-password eye, Esc closes
- Delete groups from the context menu, after asking. New group as a dialog
- Command palette with actions (New host, New group, Lock vault) and key hints
- Lock vault at the bottom of the sidebar
- Empty states with an explanation
- Area name in the toolbar, counts next to the headings
- All controls report their name and state to AccessKit (screen readers)
- Headless tests for every button: function, position, size, overlap and contrast
- Supply chain check with `cargo deny` and `tools/check-crates.py`

### Fixed
- "Reconnect" found the host by its name. With equal or changed names it hit the wrong host or none. Now it uses the host id, with a notice if the host was deleted
- Groups were deleted without asking
- The field for a new group grabbed the focus back on every frame
- Two rows in the command palette could be highlighted at the same time
- The password field on the lock screen took the focus away from the confirm field
- Number badges had too little contrast (3.4:1, now 6.2:1)
