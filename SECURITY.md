# Security

Portius manages login details for servers. Please do **not** report vulnerabilities as a public issue.

## Reporting a vulnerability

On GitHub, open the **Security** tab and choose **Report a vulnerability** (a private report). Please describe:

- what is affected (version, feature),
- how to reproduce it,
- what an attacker could do with it.

You will get a reply as soon as the report has been read. A vulnerability is only discussed in public once a fixed version is available.

## What Portius protects

- The vault is encrypted with a master password (Argon2id, XChaCha20-Poly1305). The password is never stored.
- Without a master password, a random key takes its place. On Windows, DPAPI protects it for the user account. On Linux and macOS, it is in a file only the user can read.
- Commands remembered for suggestions are in the encrypted vault. Hidden input is never kept; lines that look like they contain a secret are skipped, but that check can miss something.
- Session recordings and backups are encrypted with the same key.
- Server keys are confirmed on the first connection. If one changes, the connection is stopped.
- Apart from your own connections, Portius only contacts GitHub to look for new versions (Settings › About turns it off). No telemetry, no account, no cloud.
- Updates come only over HTTPS from the Portius project on GitHub and are checked against the SHA-256 checksum of the release. The files are not signed, so whoever controls that GitHub account controls the updates.

## What Portius does not protect against

- Someone who uses your user account, if the vault has no master password.
- A computer that already runs malware (it can read your keystrokes and the unlocked vault).
- Telnet: the protocol is unencrypted. Portius warns you about it, but cannot change it.
