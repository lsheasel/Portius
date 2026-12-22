"""Prints the notes for a release: the part of CHANGELOG.md for that version.
Fails if the tag, Cargo.toml and CHANGELOG.md do not fit together.

    python -I tools/release-notes.py v0.2.0
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

INSTALL = """
## Which file

- **Windows 10 and 11:** `Portius-Setup-{v}.exe`
- **Debian, Ubuntu, Mint:** `portius_{v}_amd64.deb`
- **Other Linux:** `portius-{v}-linux-x86_64.tar.gz`
- **macOS 11 or newer:** `Portius-{v}-macos.dmg`

The files are not signed by Microsoft or Apple. The README says how to open
them the first time. Checksums are in `SHA256SUMS.txt`.
"""


def main() -> None:
    sys.stdout.reconfigure(encoding="utf-8")
    version = sys.argv[1].removeprefix("v")
    cargo = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    found = re.search(r'^version = "([^"]+)"', cargo, re.M).group(1)
    if found != version:
        sys.exit(f"The tag says {version}, Cargo.toml says {found}.")
    log = (ROOT / "CHANGELOG.md").read_text(encoding="utf-8")
    part = re.search(rf"^## \[{re.escape(version)}\]([^\n]*)\n(.*?)(?=^## \[|\Z)", log, re.M | re.S)
    if not part:
        sys.exit(f"CHANGELOG.md has no part for {version}.")
    print(INSTALL.format(v=version).strip())
    print()
    print(part.group(2).strip())


main()
