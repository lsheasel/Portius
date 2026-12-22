//! Designs (colors), spacing and fonts: surfaces that float on a darker ground,
//! with one accent color.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Shadow,
    Stroke, TextStyle, Visuals,
};
use std::cell::Cell;
use std::sync::Arc;

macro_rules! colors {
    ($($(#[$doc:meta])* $name:ident,)*) => {
        /// Colors of the whole app. Terminals have their own themes (see `themes`).
        pub struct Design {
            pub name: &'static str,
            /// Dark text on bright surfaces
            pub light: bool,
            $($(#[$doc])* pub $name: Color32,)*
        }
        $($(#[$doc])* pub fn $name() -> Color32 { design().$name })*
    };
}

colors! {
    /// Window ground, visible in the gaps between the floating surfaces
    bg,
    /// Floating surfaces: sidebar, content, editor
    panel,
    card,
    card_hover,
    /// Selected item and toolbar buttons
    selected,
    selected_hover,
    field,
    border,
    /// Menus and dialogs
    popup,
    text,
    muted,
    /// Text of pills, badges and the left navigation, a bit brighter than muted
    pill_text,
    tab_active_text,
    accent,
    accent_hover,
    /// Text and icons on an accent fill
    on_accent,
    danger,
    /// Muted red background for delete buttons and menu items
    danger_bg,
    danger_hover,
    success,
    warning,
    /// "Waiting for you" (only for the light sweep around the host key prompt)
    brass,
}

const fn rgb(h: u32) -> Color32 {
    Color32::from_rgb((h >> 16) as u8, (h >> 8) as u8, h as u8)
}

/// The first one is the default. The names are saved in the settings.
pub static DESIGNS: [Design; 8] = [
    Design {
        name: "Plum",
        light: false,
        bg: rgb(0x120E17),
        panel: rgb(0x1C1623),
        card: rgb(0x251D2E),
        card_hover: rgb(0x2E2438),
        selected: rgb(0x33283F),
        selected_hover: rgb(0x3D3049),
        field: rgb(0x15101B),
        border: rgb(0x2C2436),
        popup: rgb(0x221A2A),
        text: rgb(0xF3EEF7),
        muted: rgb(0xB9AEC6),
        pill_text: rgb(0xCFC5DA),
        tab_active_text: rgb(0xF5D0FE),
        accent: rgb(0xE879F9),
        accent_hover: rgb(0xF0ABFC),
        on_accent: rgb(0x120E17),
        danger: rgb(0xFB7185),
        danger_bg: rgb(0xBE3455),
        danger_hover: rgb(0xA62B47),
        success: rgb(0x4ADE80),
        warning: rgb(0xFBBF24),
        brass: rgb(0xE2B25A),
    },
    Design {
        name: "Midnight",
        light: false,
        bg: rgb(0x0B1120),
        panel: rgb(0x131B2E),
        card: rgb(0x1B2540),
        card_hover: rgb(0x232F50),
        selected: rgb(0x2A3859),
        selected_hover: rgb(0x34446B),
        field: rgb(0x0D1424),
        border: rgb(0x243150),
        popup: rgb(0x182138),
        text: rgb(0xEAF0FA),
        muted: rgb(0xA3B1CC),
        pill_text: rgb(0xBFCBE2),
        tab_active_text: rgb(0xBAE6FD),
        accent: rgb(0x38BDF8),
        accent_hover: rgb(0x7DD3FC),
        on_accent: rgb(0x0B1120),
        danger: rgb(0xFB7185),
        danger_bg: rgb(0xBE3455),
        danger_hover: rgb(0xA62B47),
        success: rgb(0x4ADE80),
        warning: rgb(0xFBBF24),
        brass: rgb(0xE2B25A),
    },
    Design {
        name: "Graphite",
        light: false,
        bg: rgb(0x111214),
        panel: rgb(0x1B1C1F),
        card: rgb(0x25272B),
        card_hover: rgb(0x2E3035),
        selected: rgb(0x35383E),
        selected_hover: rgb(0x41454C),
        field: rgb(0x141517),
        border: rgb(0x2D3035),
        popup: rgb(0x212327),
        text: rgb(0xF2F3F5),
        muted: rgb(0xAEB3BB),
        pill_text: rgb(0xC6CAD1),
        tab_active_text: rgb(0xFFFFFF),
        accent: rgb(0xE4E6EA),
        accent_hover: rgb(0xFFFFFF),
        on_accent: rgb(0x111214),
        danger: rgb(0xFB7185),
        danger_bg: rgb(0xBE3455),
        danger_hover: rgb(0xA62B47),
        success: rgb(0x4ADE80),
        warning: rgb(0xFBBF24),
        brass: rgb(0xE2B25A),
    },
    Design {
        name: "Forest",
        light: false,
        bg: rgb(0x0C1411),
        panel: rgb(0x14201B),
        card: rgb(0x1C2C25),
        card_hover: rgb(0x243830),
        selected: rgb(0x2A4137),
        selected_hover: rgb(0x345044),
        field: rgb(0x0E1814),
        border: rgb(0x23362E),
        popup: rgb(0x19271F),
        text: rgb(0xECF5F0),
        muted: rgb(0xA5BDB1),
        pill_text: rgb(0xBFD3C8),
        tab_active_text: rgb(0xD9F99D),
        accent: rgb(0xA3E635),
        accent_hover: rgb(0xBEF264),
        on_accent: rgb(0x0C1411),
        danger: rgb(0xFB7185),
        danger_bg: rgb(0xBE3455),
        danger_hover: rgb(0xA62B47),
        success: rgb(0x4ADE80),
        warning: rgb(0xFBBF24),
        brass: rgb(0xE2B25A),
    },
    Design {
        name: "Ember",
        light: false,
        bg: rgb(0x17100D),
        panel: rgb(0x221815),
        card: rgb(0x2E211D),
        card_hover: rgb(0x3A2A25),
        selected: rgb(0x45322B),
        selected_hover: rgb(0x543D35),
        field: rgb(0x1A1210),
        border: rgb(0x37271F),
        popup: rgb(0x291D19),
        text: rgb(0xF8EFEA),
        muted: rgb(0xC7B1A7),
        pill_text: rgb(0xD9C6BD),
        tab_active_text: rgb(0xFED7AA),
        accent: rgb(0xFB923C),
        accent_hover: rgb(0xFDBA74),
        on_accent: rgb(0x17100D),
        danger: rgb(0xFB7185),
        danger_bg: rgb(0xBE3455),
        danger_hover: rgb(0xA62B47),
        success: rgb(0x4ADE80),
        warning: rgb(0xFBBF24),
        brass: rgb(0xE2B25A),
    },
    Design {
        name: "Black",
        light: false,
        bg: rgb(0x000000),
        panel: rgb(0x0C0C0E),
        card: rgb(0x17171A),
        card_hover: rgb(0x202024),
        selected: rgb(0x27272C),
        selected_hover: rgb(0x34343A),
        field: rgb(0x050506),
        border: rgb(0x26262B),
        popup: rgb(0x131316),
        text: rgb(0xF5F5F7),
        muted: rgb(0xA8A8B0),
        pill_text: rgb(0xC4C4CC),
        tab_active_text: rgb(0x99F6E4),
        accent: rgb(0x2DD4BF),
        accent_hover: rgb(0x5EEAD4),
        on_accent: rgb(0x000000),
        danger: rgb(0xFB7185),
        danger_bg: rgb(0xBE3455),
        danger_hover: rgb(0xA62B47),
        success: rgb(0x4ADE80),
        warning: rgb(0xFBBF24),
        brass: rgb(0xE2B25A),
    },
    Design {
        name: "Daylight",
        light: true,
        bg: rgb(0xE9E4EF),
        panel: rgb(0xFBFAFD),
        card: rgb(0xF1ECF6),
        card_hover: rgb(0xE8E0F0),
        selected: rgb(0xDFD3EA),
        selected_hover: rgb(0xD3C4E1),
        field: rgb(0xFFFFFF),
        border: rgb(0xD8CFE2),
        popup: rgb(0xFFFFFF),
        text: rgb(0x221A2A),
        muted: rgb(0x5F5270),
        pill_text: rgb(0x4D415C),
        tab_active_text: rgb(0x701A75),
        accent: rgb(0xA21CAF),
        accent_hover: rgb(0x86198F),
        on_accent: rgb(0xFFFFFF),
        danger: rgb(0xB4233F),
        danger_bg: rgb(0xBE3455),
        danger_hover: rgb(0xA62B47),
        success: rgb(0x15803D),
        warning: rgb(0x92600A),
        brass: rgb(0x8A5F12),
    },
    Design {
        name: "Sand",
        light: true,
        bg: rgb(0xE6DFD2),
        panel: rgb(0xFBF8F2),
        card: rgb(0xF2ECE0),
        card_hover: rgb(0xE9E1D1),
        selected: rgb(0xDFD4BF),
        selected_hover: rgb(0xD2C5AC),
        field: rgb(0xFFFDF9),
        border: rgb(0xD9CFBD),
        popup: rgb(0xFFFDF9),
        text: rgb(0x2A241B),
        muted: rgb(0x655A48),
        pill_text: rgb(0x52483A),
        tab_active_text: rgb(0x134E4A),
        accent: rgb(0x0F766E),
        accent_hover: rgb(0x115E59),
        on_accent: rgb(0xFFFFFF),
        danger: rgb(0xB4233F),
        danger_bg: rgb(0xBE3455),
        danger_hover: rgb(0xA62B47),
        success: rgb(0x15803D),
        warning: rgb(0x92600A),
        brass: rgb(0x8A5F12),
    },
];

thread_local! {
    static CURRENT: Cell<&'static Design> = const { Cell::new(&DESIGNS[0]) };
}

/// The design in use.
pub fn design() -> &'static Design {
    CURRENT.get()
}

/// An unknown or empty name means the default.
pub fn design_by_name(name: &str) -> &'static Design {
    DESIGNS
        .iter()
        .find(|d| d.name == name)
        .unwrap_or(&DESIGNS[0])
}

/// Picks the design for everything drawn from now on. [`apply`] hands it to egui.
pub fn set_design(d: &'static Design) {
    CURRENT.set(d);
}

/// Row with the tabs
pub fn topbar() -> Color32 {
    bg()
}
/// Pills at the top (vaults, SFTP, inactive tabs)
pub fn pill() -> Color32 {
    panel()
}
pub fn pill_hover() -> Color32 {
    card()
}
pub fn tab() -> Color32 {
    panel()
}
pub fn tab_active() -> Color32 {
    selected()
}
pub fn nav_text() -> Color32 {
    pill_text()
}
/// Background of the icons for groups, keys, identities
pub fn icon_tile() -> Color32 {
    selected()
}

/// Ink for text and icons on a colored fill: dark on bright fills, light otherwise.
pub fn ink_on(fill: Color32) -> Color32 {
    let l = 0.299 * fill.r() as f32 + 0.587 * fill.g() as f32 + 0.114 * fill.b() as f32;
    let (dark, bright) = if design().light {
        (text(), Color32::WHITE)
    } else {
        (bg(), text())
    };
    if l > 150.0 { dark } else { bright }
}

/// Shadow under menus, dialogs and cards, softer on a light design.
pub fn shadow(alpha: u8) -> Color32 {
    Color32::from_black_alpha(if design().light { alpha / 3 } else { alpha })
}

/// Corners of the floating surfaces and the gap between them
pub const SURFACE_RADIUS: u8 = 18;
pub const GAP: i8 = 14;

pub const RADIUS: u8 = 8;
/// Card corners
pub const CARD_RADIUS: u8 = 12;
pub const MONO: &str = "mono";
pub const ICONS: &str = "icons";
/// Semibold text font (headings, buttons)
pub const BOLD: &str = "bold";
/// Heavy display font for titles and the welcome, use sparingly
pub const DISPLAY: &str = "display";
pub const DISPLAY_ITALIC: &str = "display-italic";

pub fn display_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(DISPLAY.into()))
}

pub fn display_italic(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(DISPLAY_ITALIC.into()))
}

/// Font files by role, the first one found wins. On Windows they come from its
/// fonts folder.
#[cfg(windows)]
mod files {
    pub const UI: &[&str] = &["segoeui.ttf", "SegUIVar.ttf", "arial.ttf"];
    pub const MONO: &[&str] = &["CascadiaMono.ttf", "consola.ttf", "cour.ttf"];
    pub const ICONS: &[&str] = &["SegoeIcons.ttf", "segmdl2.ttf"];
    pub const SYMBOLS: &[&str] = &["seguisym.ttf"];
    pub const BOLD: &[&str] = &["seguisb.ttf", "segoeuib.ttf"];
    pub const DISPLAY: &[&str] = &["seguibl.ttf", "segoeuib.ttf"];
    pub const DISPLAY_ITALIC: &[&str] = &["seguibli.ttf", "segoeuiz.ttf"];
    /// For what the text fonts lack: Chinese, Japanese, Korean, emoji
    pub const FALLBACKS: [(&str, &[&str]); 4] = [
        ("cjk-sc", &["msyh.ttc", "msyh.ttf"]),
        ("cjk-jp", &["YuGothM.ttc"]),
        ("cjk-kr", &["malgun.ttf"]),
        ("emoji", &["seguiemj.ttf"]),
    ];
}

/// Elsewhere Portius brings its text fonts along (Selawik has the same
/// measurements as Segoe UI). Only the big fallbacks come from the system.
#[cfg(not(windows))]
mod files {
    pub const UI: &[&str] = &["Selawik-Regular.ttf"];
    pub const MONO: &[&str] = &["CascadiaMono-Regular.ttf"];
    pub const ICONS: &[&str] = &["icons.ttf"];
    pub const BOLD: &[&str] = &["Selawik-Semibold.ttf"];
    pub const DISPLAY: &[&str] = &["Selawik-Bold.ttf"];
    pub const DISPLAY_ITALIC: &[&str] = &[];
    pub const SYMBOLS: &[&str] = &[
        "/System/Library/Fonts/Apple Symbols.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
    ];
    pub const FALLBACKS: [(&str, &[&str]); 3] = [
        (
            "cjk-sc",
            &[
                "/System/Library/Fonts/Hiragino Sans GB.ttc",
                "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/google-noto-sans-cjk-fonts/NotoSansCJK-Regular.ttc",
            ],
        ),
        ("cjk-kr", &["/System/Library/Fonts/AppleSDGothicNeo.ttc"]),
        (
            "wide",
            &["/System/Library/Fonts/Supplemental/Arial Unicode.ttf"],
        ),
    ];

    pub fn bundled(name: &str) -> Option<&'static [u8]> {
        Some(match name {
            "Selawik-Regular.ttf" => include_bytes!("../assets/Selawik-Regular.ttf"),
            "Selawik-Semibold.ttf" => include_bytes!("../assets/Selawik-Semibold.ttf"),
            "Selawik-Bold.ttf" => include_bytes!("../assets/Selawik-Bold.ttf"),
            "CascadiaMono-Regular.ttf" => include_bytes!("../assets/CascadiaMono-Regular.ttf"),
            "icons.ttf" => include_bytes!("../assets/icons.ttf"),
            _ => return None,
        })
    }
}

#[cfg(windows)]
fn read_font(file: &str) -> Option<FontData> {
    let dir = std::env::var_os("WINDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "C:\\Windows".into());
    // A collection (.ttc) is read from its first font
    let bytes = std::fs::read(dir.join("Fonts").join(file)).ok()?;
    Some(FontData::from_owned(bytes))
}

#[cfg(not(windows))]
fn read_font(file: &str) -> Option<FontData> {
    if let Some(bytes) = files::bundled(file) {
        return Some(FontData::from_static(bytes));
    }
    std::fs::read(file).ok().map(FontData::from_owned)
}

/// Read once per process (the fallbacks for Chinese, Japanese and Korean are big).
fn load_font(file: &str) -> Option<Arc<FontData>> {
    type Cache = std::sync::Mutex<std::collections::HashMap<String, Option<Arc<FontData>>>>;
    static CACHE: std::sync::OnceLock<Cache> = std::sync::OnceLock::new();
    let mut cache = CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    cache
        .entry(file.to_owned())
        .or_insert_with(|| read_font(file).map(Arc::new))
        .clone()
}

/// Loads the fonts (no downloads).
/// Returns an error message if no text font was found.
pub fn install_fonts(ctx: &egui::Context) -> Result<(), String> {
    let mut fonts = FontDefinitions::empty();
    let mut add = |name: &str, files: &[&str]| -> bool {
        for f in files {
            if let Some(font) = load_font(f) {
                fonts.font_data.insert(name.to_owned(), font);
                return true;
            }
        }
        false
    };
    let has_ui = add("ui", files::UI);
    let has_mono = add("mono", files::MONO);
    let has_icons = add("icons", files::ICONS);
    let has_symbols = add("symbols", files::SYMBOLS);
    let has_bold = add("bold", files::BOLD);
    let has_display = add("display", files::DISPLAY);
    let has_display_i = add("display-italic", files::DISPLAY_ITALIC);
    let fallbacks: Vec<String> = files::FALLBACKS
        .into_iter()
        .filter(|(name, files)| add(name, files))
        .map(|(name, _)| name.to_owned())
        .collect();
    if !has_ui || !has_mono {
        return Err("The Windows fonts Segoe UI or Cascadia Mono/Consolas are missing.".into());
    }
    let mut ui = vec!["ui".to_owned()];
    let mut mono = vec!["mono".to_owned()];
    if cfg!(not(windows)) {
        // Selawik only covers Latin
        ui.push("mono".into());
    }
    if has_symbols {
        ui.push("symbols".into());
        mono.push("symbols".into());
    }
    if has_icons {
        ui.push("icons".into());
        fonts
            .families
            .insert(FontFamily::Name(ICONS.into()), vec!["icons".into()]);
    } else {
        fonts
            .families
            .insert(FontFamily::Name(ICONS.into()), ui.clone());
    }
    let mut bold = if has_bold {
        vec!["bold".to_owned()]
    } else {
        Vec::new()
    };
    bold.extend(ui.iter().cloned());
    fonts
        .families
        .insert(FontFamily::Name(BOLD.into()), bold.clone());
    let mut display = if has_display {
        vec!["display".to_owned()]
    } else {
        Vec::new()
    };
    display.extend(bold.iter().cloned());
    fonts
        .families
        .insert(FontFamily::Name(DISPLAY.into()), display.clone());
    let mut display_i = if has_display_i {
        vec!["display-italic".to_owned()]
    } else {
        Vec::new()
    };
    display_i.extend(display);
    fonts
        .families
        .insert(FontFamily::Name(DISPLAY_ITALIC.into()), display_i);
    ui.extend(fallbacks.iter().cloned());
    mono.extend(fallbacks);
    fonts.families.insert(FontFamily::Proportional, ui);
    fonts.families.insert(FontFamily::Monospace, mono.clone());
    fonts.families.insert(FontFamily::Name(MONO.into()), mono);
    ctx.set_fonts(fonts);
    Ok(())
}

pub fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(ICONS.into()))
}

pub fn apply(ctx: &egui::Context) {
    let mut v = if design().light {
        Visuals::light()
    } else {
        Visuals::dark()
    };
    v.panel_fill = bg();
    v.window_fill = popup();
    v.window_stroke = Stroke::new(1.0, border());
    v.window_corner_radius = CornerRadius::same(12);
    v.window_shadow = Shadow {
        offset: [0, 12],
        blur: 32,
        spread: 0,
        color: shadow(140),
    };
    v.popup_shadow = Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: shadow(120),
    };
    v.menu_corner_radius = CornerRadius::same(10);
    v.extreme_bg_color = field();
    v.faint_bg_color = card();
    v.override_text_color = Some(text());
    v.hyperlink_color = accent_hover();
    v.selection.bg_fill = accent().gamma_multiply(0.45);
    // Focus ring of input fields
    v.selection.stroke = Stroke::new(1.5, accent());
    v.text_cursor.stroke = Stroke::new(2.0, accent_hover());

    let r = CornerRadius::same(RADIUS);
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = r;
        w.bg_stroke = Stroke::NONE;
        w.fg_stroke = Stroke::new(1.0, text());
        w.expansion = 0.0;
    }
    v.widgets.noninteractive.bg_fill = panel();
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, border());
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, muted());

    // Input fields and dropdowns: dark with a thin border, brighter on hover
    v.widgets.inactive.bg_fill = field();
    v.widgets.inactive.weak_bg_fill = field();
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, border());
    v.widgets.hovered.bg_fill = field();
    v.widgets.hovered.weak_bg_fill = card_hover();
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, selected_hover());
    v.widgets.active.bg_fill = field();
    v.widgets.active.weak_bg_fill = selected();
    v.widgets.active.bg_stroke = Stroke::new(1.0, accent());
    v.widgets.open.bg_fill = field();
    v.widgets.open.weak_bg_fill = card_hover();
    v.widgets.open.bg_stroke = Stroke::new(1.0, accent());
    ctx.set_visuals(v);
    // Ctrl+Plus/Minus zooms the terminal font, not the whole UI
    ctx.options_mut(|o| o.zoom_with_keyboard = false);

    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(14.0, 7.0);
        s.spacing.interact_size.y = 32.0;
        s.spacing.window_margin = Margin::same(20);
        s.spacing.menu_margin = Margin::same(6);
        s.spacing.combo_height = 320.0;
        s.spacing.tooltip_width = 320.0;
        // Thin scroll bars that only get wider on hover
        s.spacing.scroll = egui::style::ScrollStyle {
            bar_width: 8.0,
            floating_width: 3.0,
            floating_allocated_width: 0.0,
            bar_inner_margin: 4.0,
            bar_outer_margin: 2.0,
            ..egui::style::ScrollStyle::floating()
        };
        s.interaction.tooltip_delay = 0.35;
        s.interaction.show_tooltips_only_when_still = true;
        s.text_styles = [
            (
                TextStyle::Heading,
                FontId::new(20.0, FontFamily::Name(BOLD.into())),
            ),
            (TextStyle::Body, FontId::new(14.0, FontFamily::Proportional)),
            (
                TextStyle::Button,
                FontId::new(14.0, FontFamily::Proportional),
            ),
            (
                TextStyle::Small,
                FontId::new(12.0, FontFamily::Proportional),
            ),
            (
                TextStyle::Monospace,
                FontId::new(14.0, FontFamily::Monospace),
            ),
        ]
        .into();
        // Menus, dropdowns and tooltips fade in with the menu duration
        s.animation_time = crate::anim::dur::D2 as f32;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chinese_japanese_korean_and_emoji_have_glyphs() {
        let ctx = egui::Context::default();
        install_fonts(&ctx).expect("fonts");
        let mut frame = ctx.run_ui(Default::default(), |ui| {
            for (name, text) in [
                ("cjk-sc", "中文服务器"),
                ("cjk-jp", "サーバー"),
                ("cjk-kr", "서버"),
                ("emoji", "🚀"),
            ] {
                // Only where the system has the font
                let known = files::FALLBACKS.iter().find(|(n, _)| *n == name);
                if !known.is_some_and(|(_, f)| f.iter().any(|f| load_font(f).is_some())) {
                    continue;
                }
                for family in [FontFamily::Proportional, FontFamily::Monospace] {
                    let font = FontId::new(14.0, family.clone());
                    let has = ui.fonts_mut(|f| f.has_glyphs(&font, text));
                    assert!(has, "{text} in {family:?}");
                }
            }
        });
        frame.textures_delta.clear();
    }

    /// Relative luminance per WCAG 2.2.
    fn luminance(c: Color32) -> f64 {
        let channel = |v: u8| {
            let v = v as f64 / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f64 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    #[test]
    fn contrast_formula_matches_known_values() {
        assert!((contrast(Color32::WHITE, Color32::BLACK) - 21.0).abs() < 0.01);
        assert!((contrast(Color32::RED, Color32::RED) - 1.0).abs() < 0.001);
    }

    #[test]
    fn text_is_readable_in_every_design() {
        // WCAG AA for normal text: at least 4.5 : 1
        for d in &DESIGNS {
            set_design(d);
            let pairs = [
                ("text on background", text(), bg()),
                ("text on panel", text(), panel()),
                ("text on card", text(), card()),
                ("text on hovered card", text(), card_hover()),
                ("text on selection", text(), selected()),
                ("text on menu", text(), popup()),
                ("text in a field", text(), field()),
                ("gray on background", muted(), bg()),
                ("gray on panel", muted(), panel()),
                ("gray on card", muted(), card()),
                ("gray on menu", muted(), popup()),
                ("gray in a field", muted(), field()),
                ("navigation on panel", nav_text(), panel()),
                ("badge", nav_text(), selected()),
                ("pills at the top", pill_text(), pill()),
                ("active tab", tab_active_text(), tab_active()),
                ("red in menu", danger(), popup()),
                ("red on a surface", danger(), panel()),
                ("delete button", ink_on(danger_bg()), danger_bg()),
                (
                    "delete button, hovered",
                    ink_on(danger_bg()),
                    danger_hover(),
                ),
                ("check mark", ink_on(success()), success()),
                ("text on the accent", on_accent(), accent()),
                ("text on the accent, hovered", on_accent(), accent_hover()),
                ("accent text on a surface", accent(), panel()),
            ];
            for (what, fg, bg) in pairs {
                let c = contrast(fg, bg);
                assert!(c >= 4.5, "{}, {what}: only {c:.2} : 1", d.name);
            }
        }
    }
}
