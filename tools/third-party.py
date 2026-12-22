"""Writes THIRD-PARTY-NOTICES.md: every library that goes into Portius
for Windows, Linux or macOS, with version, license and source (from cargo tree).

    python -I tools/third-party.py
"""

import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


# The setup only exists for Windows
TARGETS = {
    "x86_64-pc-windows-msvc": ["--workspace"],
    "x86_64-unknown-linux-gnu": ["-p", "portius"],
    "aarch64-apple-darwin": ["-p", "portius"],
}


def main() -> None:
    out = "".join(subprocess.run(
        ["cargo", "tree", *what, "-e", "normal,build", "--target", target,
         "--prefix", "none", "-f", "{p}|{l}|{r}"],
        cwd=ROOT, check=True, capture_output=True, text=True, encoding="utf-8",
    ).stdout for target, what in TARGETS.items())
    seen = {}
    for line in out.splitlines():
        parts = line.replace(" (*)", "").split("|")
        if len(parts) != 3:
            continue
        pkg, license_, repo = (x.strip() for x in parts)
        name, _, version = pkg.partition(" ")
        if name.startswith("portius") or "(" in version:
            continue
        seen[(name, version)] = (license_ or "unknown", repo)

    rows = [
        f"| {name} | {version.lstrip('v')} | {lic} | {repo} |"
        for (name, version), (lic, repo) in sorted(seen.items())
    ]
    text = "\n".join([
        "# Third-party libraries",
        "",
        "Portius is released under the MIT license (see LICENSE). It is built on",
        "these libraries, and each of them has its own license. The license texts",
        "are included in the source of each library.",
        "",
        f"Generated from `Cargo.lock`: {len(rows)} libraries for Windows, Linux and macOS.",
        "To regenerate: `python -I tools/third-party.py`",
        "",
        "| Library | Version | License | Source |",
        "|---|---|---|---|",
        *rows,
        "",
        "## Fonts",
        "",
        "Portius for Linux and macOS brings these fonts along (`crates/app/assets`,",
        "with their licenses). On Windows it uses the fonts of the system.",
        "",
        "- [Selawik](https://github.com/microsoft/Selawik) 1.01 (SIL Open Font License 1.1)",
        "- [Cascadia Mono](https://github.com/microsoft/cascadia-code) 2407.24 (SIL Open Font License 1.1)",
        "- Icons from [Fluent UI System Icons](https://github.com/microsoft/fluentui-system-icons) (MIT)",
        "",
        "## Operating system logos",
        "",
        "The logos of Linux distributions, FreeBSD and macOS on the host icons come",
        "from [Simple Icons](https://simpleicons.org) 16.41.0 (CC0 1.0). The marks",
        "themselves belong to their owners and are only used to show which system",
        "a server runs.",
        "",
    ])
    (ROOT / "THIRD-PARTY-NOTICES.md").write_text(text, encoding="utf-8")
    print(f"{len(rows)} libraries")


if __name__ == "__main__":
    main()
