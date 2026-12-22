"""Supply chain check for Cargo.lock.

Checks every package from crates.io against the crates.io API:
  1. Checksum in Cargo.lock == checksum on crates.io (a second source next to the index)
  2. The version is not yanked
  3. The version is at least MIN_AGE_DAYS old (freshly hijacked versions are
     usually caught within the first few days)
Exceptions for security fixes are listed in ALLOW_YOUNG, with a reason.

Usage:  python -I tools/check-crates.py          (check)
        python -I tools/check-crates.py --fix    (move packages that are too young
            to the newest version that is old enough, with cargo update --precise)
Results are cached in target/crate-check-cache.json, so a second run only asks
about new packages. At most one request per second (crates.io rule).
"""

from __future__ import annotations

import json
import subprocess
import sys
import time
import tomllib
import urllib.request
from datetime import datetime, timedelta, timezone
from pathlib import Path

MIN_AGE_DAYS = 14
USER_AGENT = "local-dependency-vetting-script"
CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"

# name@version -> reason
ALLOW_YOUNG: dict[str, str] = {
    "serde_json@1.0.157": "security fix RUSTSEC-2026-0649 and RUSTSEC-2026-0650",
    "ecdsa@0.17.1": "security fix for P-521 prehash (RustCrypto #1451), diff against 0.17.0 read, no build script",
    "p521@0.14.1": "security fix for P-521 prehash (RustCrypto #2010), diff against 0.14.0 read, no build script",
}


def fetch(name: str, version: str) -> dict:
    url = f"https://crates.io/api/v1/crates/{name}/{version}"
    req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    with urllib.request.urlopen(req, timeout=30) as resp:
        v = json.load(resp)["version"]
    return {
        "checksum": v["checksum"],
        "yanked": v["yanked"],
        "created_at": v["created_at"],
        "license": v.get("license"),
    }


def all_versions(name: str) -> list[dict]:
    url = f"https://crates.io/api/v1/crates/{name}"
    req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    with urllib.request.urlopen(req, timeout=30) as resp:
        return json.load(resp)["versions"]


def fix_young(root: Path, young_keys: list[str]) -> None:
    """Moves every package that is too young to the newest version that is old enough."""
    cutoff = datetime.now(timezone.utc) - timedelta(days=MIN_AGE_DAYS)
    for key in young_keys:
        name, current = key.split("@", 1)
        time.sleep(1.0)
        candidates = [
            v["num"]
            for v in all_versions(name)
            if not v["yanked"]
            and "-" not in v["num"]
            and datetime.fromisoformat(v["created_at"].replace("Z", "+00:00")) < cutoff
        ][:4]
        done = False
        for cand in candidates:
            r = subprocess.run(
                ["cargo", "update", "-p", f"{name}@{current}", "--precise", cand],
                cwd=root, capture_output=True, text=True, encoding="utf-8", errors="replace",
            )
            if r.returncode == 0:
                print(f"  {name}: {current} -> {cand}")
                done = True
                break
        if not done:
            print(f"  {name}@{current}: no suitable older version (a dependency requires the new one)")


def main() -> int:
    sys.stdout.reconfigure(encoding="utf-8")
    root = Path(__file__).resolve().parent.parent
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    do_fix = "--fix" in sys.argv
    lock_path = Path(args[0]) if args else root / "Cargo.lock"
    cache_path = root / "target" / "crate-check-cache.json"
    cache: dict = json.loads(cache_path.read_text("utf-8")) if cache_path.exists() else {}

    lock = tomllib.loads(lock_path.read_text("utf-8"))
    packages = [p for p in lock["package"] if p.get("source") == CRATES_IO]
    foreign = [p for p in lock["package"] if p.get("source") not in (None, CRATES_IO)]

    now = datetime.now(timezone.utc)
    problems: list[str] = []
    for p in foreign:
        problems.append(f"{p['name']}@{p['version']}: unknown source {p['source']}")

    todo = [p for p in packages if f"{p['name']}@{p['version']}" not in cache]
    print(f"{len(packages)} packages from crates.io, {len(todo)} new to look up")
    for i, p in enumerate(todo, 1):
        key = f"{p['name']}@{p['version']}"
        for attempt in range(3):
            try:
                cache[key] = fetch(p["name"], p["version"])
                break
            except Exception as exc:  # noqa: BLE001 (collect network errors and report them together)
                if attempt == 2:
                    problems.append(f"{key}: lookup failed ({exc})")
                time.sleep(3)
        time.sleep(1.0)
        if i % 50 == 0:
            print(f"  {i}/{len(todo)}")
            cache_path.parent.mkdir(exist_ok=True)
            cache_path.write_text(json.dumps(cache, indent=1), "utf-8")

    cache_path.parent.mkdir(exist_ok=True)
    cache_path.write_text(json.dumps(cache, indent=1), "utf-8")

    young: list[str] = []
    for p in packages:
        key = f"{p['name']}@{p['version']}"
        info = cache.get(key)
        if info is None:
            continue
        if info["checksum"] != p.get("checksum"):
            problems.append(f"{key}: CHECKSUM MISMATCH (lock {p.get('checksum')}, crates.io {info['checksum']})")
        if info["yanked"]:
            problems.append(f"{key}: yanked")
        created = datetime.fromisoformat(info["created_at"].replace("Z", "+00:00"))
        age = now - created
        if age < timedelta(days=MIN_AGE_DAYS):
            line = f"{key}: only {age.days} days old ({info['created_at'][:10]})"
            if key in ALLOW_YOUNG:
                print(f"  Exception: {line}, {ALLOW_YOUNG[key]}")
            else:
                young.append(line)

    if do_fix and young:
        print(f"Moving back {len(young)} packages that are too young:")
        fix_young(root, [line.split(":", 1)[0] for line in young])
        print("Please check again (without --fix).")
        return 1

    for line in young:
        problems.append(line)
    if problems:
        print(f"\n{len(problems)} problems found:")
        for line in problems:
            print("  " + line)
        return 1
    print("All good: checksums match, nothing yanked, everything old enough.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
