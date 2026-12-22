"""Builds a GIF from the single frames of an autopilot clip.

The frames are named <clip>-<number>-<milliseconds>ms.bmp. The time in the name
decides how long each frame is shown. Needs ffmpeg in the PATH.

    python -I tools/make-gif.py <frames folder> <clip> <target.gif> [width]
"""

import re
import subprocess
import sys
import tempfile
from pathlib import Path


def main() -> None:
    if len(sys.argv) < 4:
        sys.exit(__doc__)
    folder, clip, target = Path(sys.argv[1]), sys.argv[2], Path(sys.argv[3])
    width = int(sys.argv[4]) if len(sys.argv) > 4 else 1280
    pattern = re.compile(rf"^{re.escape(clip)}-(\d+)-(\d+)ms\.bmp$")
    frames = sorted(
        (int(m.group(1)), int(m.group(2)), f)
        for f in folder.iterdir()
        if (m := pattern.match(f.name))
    )
    if len(frames) < 2:
        sys.exit(f"Not enough frames for {clip} in {folder}")

    lines = []
    for (_, ms, f), (_, next_ms, _) in zip(frames, frames[1:]):
        lines.append(f"file '{f.as_posix()}'\nduration {max(next_ms - ms, 10) / 1000:.3f}")
    # The last frame stays a little longer before the GIF starts over
    lines.append(f"file '{frames[-1][2].as_posix()}'\nduration 1.500")
    lines.append(f"file '{frames[-1][2].as_posix()}'")

    with tempfile.TemporaryDirectory() as tmp:
        listing = Path(tmp) / "frames.txt"
        listing.write_text("\n".join(lines), encoding="utf-8")
        # 50 frames per second: the most browsers play for GIFs.
        # One palette for the whole clip, and each frame only stores what has
        # changed: sharp, no dithering dots, and still small.
        filters = (
            f"fps=50,scale={width}:-1:flags=lanczos,split[a][b];"
            "[a]palettegen=stats_mode=full[p];"
            "[b][p]paletteuse=dither=none:diff_mode=rectangle"
        )
        subprocess.run(
            ["ffmpeg", "-y", "-loglevel", "error", "-f", "concat", "-safe", "0",
             "-i", str(listing), "-vf", filters, "-loop", "0", str(target)],
            check=True,
        )
    print(f"{target} ({target.stat().st_size / 1024 / 1024:.1f} MB, {len(frames)} frames)")


if __name__ == "__main__":
    main()
