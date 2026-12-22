//! Terminal color schemes. The well-known ones (Dracula, Solarized, Nord,
//! Gruvbox, Monokai, One Dark) follow the published colors of their projects.

use eframe::egui::Color32;

/// A terminal color scheme (16 base colors, foreground and background).
#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub fg: Color32,
    pub bg: Color32,
    pub cursor: Color32,
    pub selection: Color32,
    pub ansi: [Color32; 16],
}

const fn c(h: u32) -> Color32 {
    Color32::from_rgb((h >> 16) as u8, (h >> 8) as u8, h as u8)
}

const fn pal(fg: u32, bg: u32, cursor: u32, selection: u32, ansi: [u32; 16]) -> Palette {
    let mut a = [Color32::BLACK; 16];
    let mut i = 0;
    while i < 16 {
        a[i] = c(ansi[i]);
        i += 1;
    }
    Palette {
        fg: c(fg),
        bg: c(bg),
        cursor: c(cursor),
        selection: c(selection),
        ansi: a,
    }
}

/// Name as it is saved, and the scheme.
pub const THEMES: [(&str, Palette); 9] = [
    (
        "Portius Dark",
        pal(
            0xE9E3F0,
            0x1C1623,
            0xE879F9,
            0x4A2F57,
            [
                0x2E2438, 0xFB7185, 0x4ADE80, 0xFBBF24, 0x60A5FA, 0xE879F9, 0x5EEAD4, 0xCFC5DA,
                0x7A6A8C, 0xFDA4AF, 0x86EFAC, 0xFDE68A, 0x93C5FD, 0xF0ABFC, 0x99F6E4, 0xFFFFFF,
            ],
        ),
    ),
    (
        "Portius Light",
        pal(
            0x1F1D2B,
            0xFBFAFD,
            0xA21CAF,
            0xF5D0FE,
            [
                0x1F2335, 0xC8323C, 0x177A4B, 0x8A6100, 0x1F5FBF, 0xA23B7A, 0x0F7490, 0x6B7087,
                0x4B5068, 0xD9434D, 0x1F8F5A, 0x9C6F00, 0x2A6FD6, 0xB04A89, 0x167F9E, 0x2A2E42,
            ],
        ),
    ),
    (
        "Dracula",
        pal(
            0xF8F8F2,
            0x282A36,
            0xF8F8F2,
            0x44475A,
            [
                0x21222C, 0xFF5555, 0x50FA7B, 0xF1FA8C, 0xBD93F9, 0xFF79C6, 0x8BE9FD, 0xF8F8F2,
                0x6272A4, 0xFF6E6E, 0x69FF94, 0xFFFFA5, 0xD6ACFF, 0xFF92DF, 0xA4FFFF, 0xFFFFFF,
            ],
        ),
    ),
    (
        "Solarized Dark",
        pal(
            0x93A1A1,
            0x002B36,
            0x93A1A1,
            0x073642,
            [
                0x073642, 0xDC322F, 0x859900, 0xB58900, 0x268BD2, 0xD33682, 0x2AA198, 0xEEE8D5,
                0x586E75, 0xCB4B16, 0x93A1A1, 0x839496, 0x93A1A1, 0x6C71C4, 0x93A1A1, 0xFDF6E3,
            ],
        ),
    ),
    (
        "Solarized Light",
        pal(
            0x3D4D53,
            0xFDF6E3,
            0x3D4D53,
            0xEEE8D5,
            [
                0x073642, 0xDC322F, 0x5F7000, 0x8A6900, 0x1F6FA8, 0xD33682, 0x1D7A73, 0xEEE8D5,
                0x002B36, 0xCB4B16, 0x586E75, 0x657B83, 0x4F6069, 0x6C71C4, 0x4F6069, 0xFDF6E3,
            ],
        ),
    ),
    (
        "Nord",
        pal(
            0xD8DEE9,
            0x2E3440,
            0xD8DEE9,
            0x434C5E,
            [
                0x3B4252, 0xBF616A, 0xA3BE8C, 0xEBCB8B, 0x81A1C1, 0xB48EAD, 0x88C0D0, 0xE5E9F0,
                0x4C566A, 0xBF616A, 0xA3BE8C, 0xEBCB8B, 0x81A1C1, 0xB48EAD, 0x8FBCBB, 0xECEFF4,
            ],
        ),
    ),
    (
        "Gruvbox Dark",
        pal(
            0xEBDBB2,
            0x282828,
            0xEBDBB2,
            0x504945,
            [
                0x282828, 0xCC241D, 0x98971A, 0xD79921, 0x458588, 0xB16286, 0x689D6A, 0xA89984,
                0x928374, 0xFB4934, 0xB8BB26, 0xFABD2F, 0x83A598, 0xD3869B, 0x8EC07C, 0xEBDBB2,
            ],
        ),
    ),
    (
        "Monokai",
        pal(
            0xF8F8F2,
            0x272822,
            0xF8F8F0,
            0x49483E,
            [
                0x272822, 0xF92672, 0xA6E22E, 0xF4BF75, 0x66D9EF, 0xAE81FF, 0xA1EFE4, 0xF8F8F2,
                0x75715E, 0xF92672, 0xA6E22E, 0xF4BF75, 0x66D9EF, 0xAE81FF, 0xA1EFE4, 0xF9F8F5,
            ],
        ),
    ),
    (
        "One Dark",
        pal(
            0xABB2BF,
            0x282C34,
            0x528BFF,
            0x3E4451,
            [
                0x282C34, 0xE06C75, 0x98C379, 0xE5C07B, 0x61AFEF, 0xC678DD, 0x56B6C2, 0xABB2BF,
                0x5C6370, 0xE06C75, 0x98C379, 0xE5C07B, 0x61AFEF, 0xC678DD, 0x56B6C2, 0xFFFFFF,
            ],
        ),
    ),
];

pub const DEFAULT: &str = "Portius Dark";

/// Maps earlier names of saved themes to the current ones.
fn current_name(name: &str) -> &str {
    match name {
        "Shease Dark" => "Portius Dark",
        "Shease Light" => "Portius Light",
        other => other,
    }
}

/// Unknown names give the default scheme.
pub fn by_name(name: &str) -> &'static Palette {
    let name = current_name(name);
    THEMES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, p)| p)
        .unwrap_or(&THEMES[0].1)
}

/// Display name for a saved name (empty = default).
pub fn display_name(name: &str) -> &'static str {
    let name = current_name(name);
    THEMES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(n, _)| *n)
        .unwrap_or(DEFAULT)
}

impl Palette {
    pub fn indexed(&self, i: u8) -> Color32 {
        match i {
            0..=15 => self.ansi[i as usize],
            16..=231 => {
                let i = i - 16;
                let step = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
                Color32::from_rgb(step(i / 36), step((i / 6) % 6), step(i % 6))
            }
            _ => {
                let v = 8 + (i - 232) * 10;
                Color32::from_rgb(v, v, v)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Color32) -> f64 {
        let ch = |v: u8| {
            let v = v as f64 / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(c.r()) + 0.7152 * ch(c.g()) + 0.0722 * ch(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f64 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    #[test]
    fn every_theme_has_readable_text() {
        for (name, p) in &THEMES {
            let c = contrast(p.fg, p.bg);
            assert!(c >= 4.5, "{name}: text only {c:.2} : 1");
        }
    }

    #[test]
    fn names_are_unique_and_lookup_falls_back() {
        let mut names: Vec<_> = THEMES.iter().map(|(n, _)| *n).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), THEMES.len());
        assert_eq!(by_name("does not exist"), &THEMES[0].1);
        assert_eq!(by_name("Nord").bg, c(0x2E3440));
        assert_eq!(display_name(""), DEFAULT);
    }

    #[test]
    fn indexed_palette_cube_and_grays() {
        let p = by_name(DEFAULT);
        assert_eq!(p.indexed(16), Color32::from_rgb(0, 0, 0));
        assert_eq!(p.indexed(231), Color32::from_rgb(255, 255, 255));
        assert_eq!(p.indexed(232), Color32::from_rgb(8, 8, 8));
        assert_eq!(p.indexed(1), p.ansi[1]);
    }
}

#[cfg(test)]
mod rename_tests {
    use super::*;

    #[test]
    fn themes_saved_under_the_old_name_still_work() {
        assert_eq!(display_name("Shease Light"), "Portius Light");
        assert!(std::ptr::eq(
            by_name("Shease Dark"),
            by_name("Portius Dark")
        ));
    }
}
