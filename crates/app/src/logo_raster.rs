//! Rasterizes the logo from distance fields, with no dependencies and no image files. The app
//! (`logo.rs`) and the build script (icon of the exe) share it, so both show exactly
//! the same image.

// The build script does not need everything
#![allow(dead_code)]

/// How far the parts of the logo are drawn (0 = nothing, 1 = done).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    /// Tile (opacity)
    pub tile: f32,
    /// Chevron, along its stroke
    pub chevron: f32,
    /// Cursor, from left to right
    pub cursor: f32,
}

impl Progress {
    pub const DONE: Progress = Progress {
        tile: 1.0,
        chevron: 1.0,
        cursor: 1.0,
    };
}

/// Variants for the comparison sheet (test `logo_sheet`); the app uses [`CHOSEN`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    /// Blue tile, white prompt
    Blue,
    /// Night blue tile, green chevron, blue cursor
    Night,
    /// Gradient from blue to green, white prompt
    BlueGreen,
    /// Blue tile, white chevron, green block cursor
    BlockCursor,
    /// Orchid gradient, dark prompt (matches the plum interface)
    Orchid,
}

/// The chosen variant (after comparing all variants, see tests).
pub const CHOSEN: Variant = Variant::Orchid;

const fn c(h: u32) -> [f32; 3] {
    [
        ((h >> 16) & 0xFF) as f32 / 255.0,
        ((h >> 8) & 0xFF) as f32 / 255.0,
        (h & 0xFF) as f32 / 255.0,
    ]
}

struct Style {
    /// Tile gradient: top left, bottom right
    tile: ([f32; 3], [f32; 3]),
    /// Hairline at the tile edge (opacity), 0 = none
    rim: f32,
    /// Light at the top edge (opacity), fades toward the bottom
    top_light: f32,
    chevron: [f32; 3],
    cursor: [f32; 3],
    /// Block cursor instead of underscore
    block: bool,
}

fn style(v: Variant) -> Style {
    let white = c(0xFFFFFF);
    match v {
        Variant::Blue => Style {
            tile: (c(0x3AA0FF), c(0x1662C4)),
            rim: 0.0,
            top_light: 0.0,
            chevron: white,
            cursor: white,
            block: false,
        },
        Variant::Night => Style {
            tile: (c(0x242A45), c(0x131729)),
            rim: 0.10,
            top_light: 0.0,
            chevron: c(0x21B568),
            cursor: c(0x2091F6),
            block: false,
        },
        Variant::BlueGreen => Style {
            tile: (c(0x2B8FF6), c(0x17A86A)),
            rim: 0.0,
            top_light: 0.22,
            chevron: white,
            cursor: white,
            block: false,
        },
        Variant::BlockCursor => Style {
            tile: (c(0x2091F6), c(0x1664C8)),
            rim: 0.0,
            top_light: 0.0,
            chevron: white,
            cursor: c(0x5BE39B),
            block: true,
        },
        Variant::Orchid => Style {
            tile: (c(0xF0ABFC), c(0xC026D3)),
            rim: 0.0,
            top_light: 0.18,
            chevron: c(0x120E17),
            cursor: c(0x120E17),
            block: false,
        },
    }
}

// Geometry in the unit square (0..1)
const TILE_INSET: f32 = 0.06;
const TILE_RADIUS: f32 = 0.22;
const STROKE: f32 = 0.058;
const CHEVRON: [(f32, f32); 3] = [(0.27, 0.32), (0.47, 0.50), (0.27, 0.68)];
const CURSOR_Y: f32 = 0.68;
const CURSOR_X: (f32, f32) = (0.55, 0.75);

fn sd_round_rect(px: f32, py: f32, inset: f32, r: f32) -> f32 {
    let half = 0.5 - inset;
    let qx = (px - 0.5).abs() - (half - r);
    let qy = (py - 0.5).abs() - (half - r);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - r
}

fn sd_segment(px: f32, py: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let (bax, bay) = (b.0 - a.0, b.1 - a.1);
    let (pax, pay) = (px - a.0, py - a.1);
    let len2 = bax * bax + bay * bay;
    let h = if len2 > 0.0 {
        ((pax * bax + pay * bay) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    ((pax - bax * h).powi(2) + (pay - bay * h).powi(2)).sqrt()
}

/// Distance to the chevron, drawn up to `t` of its length.
fn sd_chevron(px: f32, py: f32, t: f32) -> f32 {
    if t <= 0.0 {
        return f32::INFINITY;
    }
    let [a, b, cc] = CHEVRON;
    // Both legs are the same length: first half on top, second below
    let first = (t * 2.0).min(1.0);
    let end1 = (a.0 + (b.0 - a.0) * first, a.1 + (b.1 - a.1) * first);
    let mut d = sd_segment(px, py, a, end1) - STROKE;
    if t > 0.5 {
        let second = (t - 0.5) * 2.0;
        let end2 = (b.0 + (cc.0 - b.0) * second, b.1 + (cc.1 - b.1) * second);
        d = d.min(sd_segment(px, py, b, end2) - STROKE);
    }
    d
}

fn sd_cursor(px: f32, py: f32, t: f32, block: bool) -> f32 {
    if t <= 0.0 {
        return f32::INFINITY;
    }
    let x1 = CURSOR_X.0 + (CURSOR_X.1 - CURSOR_X.0) * t;
    if block {
        // Block from the baseline to the middle of the chevron
        let (x0, y0, y1) = (CURSOR_X.0 - STROKE, CHEVRON[1].1 - 0.02, CURSOR_Y + STROKE);
        let cx = (x0 + x1 + STROKE) / 2.0;
        let cy = (y0 + y1) / 2.0;
        let hx = (x1 + STROKE - x0) / 2.0;
        let hy = (y1 - y0) / 2.0;
        let qx = (px - cx).abs() - hx + 0.02;
        let qy = (py - cy).abs() - hy + 0.02;
        (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - 0.02
    } else {
        sd_segment(px, py, (CURSOR_X.0, CURSOR_Y), (x1, CURSOR_Y)) - STROKE
    }
}

/// Coverage from a distance (in units) at `size` pixels edge length.
fn coverage(d: f32, size: f32) -> f32 {
    (0.5 - d * size).clamp(0.0, 1.0)
}

fn over(dst: [f32; 4], src: [f32; 3], a: f32) -> [f32; 4] {
    let out_a = a + dst[3] * (1.0 - a);
    if out_a <= 0.0 {
        return [0.0; 4];
    }
    let mix = |s: f32, d: f32| (s * a + d * dst[3] * (1.0 - a)) / out_a;
    [
        mix(src[0], dst[0]),
        mix(src[1], dst[1]),
        mix(src[2], dst[2]),
        out_a,
    ]
}

/// Rasterizes the logo as RGBA (not premultiplied), `size` x `size` pixels.
pub fn render(size: usize, variant: Variant, p: Progress) -> Vec<u8> {
    let st = style(variant);
    let s = size as f32;
    // A bit bolder at small sizes so the prompt stays readable
    let bold = if size <= 20 { 0.012 } else { 0.0 };
    let mut out = Vec::with_capacity(size * size * 4);
    for y in 0..size {
        for x in 0..size {
            // 4 samples per pixel for clean edges
            let mut acc = [0.0f32; 4];
            for (ox, oy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                let px = (x as f32 + ox) / s;
                let py = (y as f32 + oy) / s;
                let mut col = [0.0f32; 4];
                let tile = coverage(sd_round_rect(px, py, TILE_INSET, TILE_RADIUS), s * 2.0);
                if tile > 0.0 {
                    let g = ((px + py) / 2.0).clamp(0.0, 1.0);
                    let (a, b) = st.tile;
                    let fill = [
                        a[0] + (b[0] - a[0]) * g,
                        a[1] + (b[1] - a[1]) * g,
                        a[2] + (b[2] - a[2]) * g,
                    ];
                    col = over(col, fill, tile * p.tile);
                    if st.top_light > 0.0 {
                        // 1 px light at the top edge, like the floating material of the UI
                        let inner = sd_round_rect(px, py, TILE_INSET + 1.2 / s, TILE_RADIUS);
                        let edge = coverage(-inner, s * 2.0).min(1.0)
                            * (1.0 - coverage(inner + 1.0 / s, s * 2.0));
                        let fade = (1.0 - (py - TILE_INSET) * 3.0).clamp(0.0, 1.0);
                        col = over(col, c(0xFFFFFF), edge * fade * st.top_light * p.tile);
                    }
                    if st.rim > 0.0 {
                        let rim_d = sd_round_rect(px, py, TILE_INSET, TILE_RADIUS).abs() - 0.006;
                        col = over(col, c(0xFFFFFF), coverage(rim_d, s * 2.0) * st.rim * p.tile);
                    }
                }
                let ch = coverage(sd_chevron(px, py, p.chevron) - bold, s * 2.0);
                col = over(col, st.chevron, ch);
                let cu = coverage(sd_cursor(px, py, p.cursor, st.block) - bold, s * 2.0);
                col = over(col, st.cursor, cu);
                for k in 0..3 {
                    acc[k] += col[k] * col[3] / 4.0;
                }
                acc[3] += col[3] / 4.0;
            }
            // Average colors weighted by coverage
            let a = acc[3];
            let rgb = |v: f32| {
                if a > 0.0 {
                    (v / a * 255.0).round().clamp(0.0, 255.0) as u8
                } else {
                    0
                }
            };
            out.extend_from_slice(&[
                rgb(acc[0]),
                rgb(acc[1]),
                rgb(acc[2]),
                (a * 255.0).round() as u8,
            ]);
        }
    }
    out
}
