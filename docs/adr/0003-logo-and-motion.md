# ADR 0003: Logo and motion

Status: Dec 21, 2026, accepted

## Context

The window showed the default eframe logo, and the lock screen a generic safe icon. The animations were short (140 to 450 ms) and uniformly fast. The guideline for motion: calm rather than fast, tokens, spring curves, long entrances and short exits, only opacity and movement, reduced motion, a guard test, frame-by-frame review.

## Decisions

1. **The idea behind the logo: the command prompt `>_`.** Portius opens protected terminals. The arrow is the connection, the cursor is the shell that is waiting. Four variants were compared side by side at 256, 32 and 16 px on dark and light backgrounds (test `logo_sheet`). Chosen: a gradient from blue (active) to green (terminal). Rejected: plain blue (too close to the PowerShell icon), night blue (disappears on a dark taskbar), block cursor (bumps into the arrow tip).
2. **The logo is rasterized in code** (distance fields with anti-aliasing), no image files, no new dependency. The same geometry provides the window icon, the lock screen and every frame of the startup animation.
3. **Motion through tokens in `anim.rs`**, with one set of values (durations, spring as sampled values, Bézier curves, staggers, distances). A guard test reads the source code and rejects durations without a token and direct egui animations outside `anim.rs`. Rules about the durations themselves are checked by the compiler.
4. **Reduced motion as its own switch**, stored in the vault and also as a small marker file next to the vault, so that even the lock screen starts without motion on the next start.

## Consequences

- A build script writes the exe icon itself as a `.res` file (8 sizes from 16 to 256 px), and the MSVC linker embeds it. No new dependency, no `rc.exe` needed.
- egui menus, combo boxes and tooltips fade in with the menu duration (380 ms), but without spring and movement, because egui offers no hook for that.
- Blur from the CSS template does not exist in egui. Entrances use opacity and movement.
