//! Filled icons in the style of Termius from a few vector shapes, without image files.
//! Where the Windows symbol font has a matching glyph, it is used.

use crate::theme;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontFamily, FontId, Painter, Pos2, Rect, Shape, Stroke,
    StrokeKind, epaint::CircleShape, epaint::RectShape, pos2, vec2,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    /// Server case (hosts)
    Server,
    Key,
    Forward,
    Snippets,
    Fingerprint,
    History,
    /// Tiles (groups)
    Group,
    /// Safe (vault)
    Vault,
    Folder,
    Terminal,
    ChevronDown,
    Search,
    Grid,
    List,
    Close,
    Plus,
    Lock,
    Trash,
    Edit,
    /// Connect (arrow to the right in a circle)
    Connect,
    Check,
    Warning,
    ChevronUp,
    /// Two panes side by side
    SplitH,
    /// Two panes stacked
    SplitV,
    /// Input to all panes
    Broadcast,
    /// Gear (settings)
    Settings,
    /// Arrow up out of a tray (upload)
    Upload,
    /// Arrow down (download)
    Download,
    /// Two sheets (copy)
    Copy,
    /// Person (identity)
    Identity,
    /// Circle with arrow (reload)
    Refresh,
    /// Arrow up (parent folder)
    Up,
    Play,
    Stop,
    File,
    /// Arrow into a tray (import)
    Import,
    /// Eye (show)
    Eye,
    /// Star (favorite)
    Star,
    Sort,
    Paste,
    SelectAll,
    Backup,
    /// Session log
    Log,
    /// Pulse line (server overview)
    Pulse,
    // Operating systems: real logos (see os_logos.rs), Windows as four squares
    Linux,
    Ubuntu,
    Debian,
    Centos,
    Redhat,
    Fedora,
    Arch,
    Alpine,
    Windows,
    Freebsd,
    Macos,
}

/// All icons made of shapes (for tests).
#[cfg(test)]
const SHAPE_ICONS: [Icon; 19] = [
    Icon::Server,
    Icon::Key,
    Icon::Forward,
    Icon::History,
    Icon::Group,
    Icon::Vault,
    Icon::Folder,
    Icon::Terminal,
    Icon::ChevronDown,
    Icon::Grid,
    Icon::List,
    Icon::ChevronUp,
    Icon::SplitH,
    Icon::SplitV,
    Icon::Identity,
    Icon::Up,
    Icon::Stop,
    Icon::File,
    Icon::Windows,
];

enum Draw {
    Shapes(Vec<Shape>),
    /// Glyph of the Windows symbol font with a size factor
    Glyph(&'static str, f32),
    /// Monospace text with a size factor
    Mono(&'static str, f32),
    /// SVG path of an operating system logo
    Logo(&'static str),
}

fn build(rect: Rect, icon: Icon, color: Color32, cut: Color32) -> Draw {
    let s = rect.width().min(rect.height());
    let o = rect.center() - vec2(s / 2.0, s / 2.0);
    // Map a point in the unit square (0..1) onto the rect
    let at = |x: f32, y: f32| pos2(o.x + x * s, o.y + y * s);
    let r = |x0: f32, y0: f32, x1: f32, y1: f32| Rect::from_min_max(at(x0, y0), at(x1, y1));
    let cr = |f: f32| CornerRadius::same((f * s).round().clamp(0.0, 255.0) as u8);
    let fill = |rect: Rect, f: f32, c: Color32| Shape::Rect(RectShape::filled(rect, cr(f), c));
    let circle = |c: Pos2, rad: f32, col: Color32| Shape::Circle(CircleShape::filled(c, rad, col));
    let line = (s * 0.11).max(1.2);
    let mut v: Vec<Shape> = Vec::new();
    match icon {
        Icon::Snippets => return Draw::Mono("{}", 0.95),
        // Code points of Segoe Fluent Icons
        Icon::Fingerprint => return Draw::Glyph("\u{E928}", 1.0),
        Icon::Search => return Draw::Glyph("\u{E721}", 0.9),
        Icon::Close => return Draw::Glyph("\u{E711}", 0.75),
        Icon::Plus => return Draw::Glyph("\u{E710}", 0.85),
        Icon::Lock => return Draw::Glyph("\u{E72E}", 0.9),
        Icon::Trash => return Draw::Glyph("\u{E74D}", 0.9),
        Icon::Edit => return Draw::Glyph("\u{E70F}", 0.9),
        Icon::Connect => return Draw::Glyph("\u{E768}", 0.85),
        Icon::Check => return Draw::Glyph("\u{E73E}", 0.85),
        Icon::Warning => return Draw::Glyph("\u{E7BA}", 0.9),
        Icon::Broadcast => return Draw::Glyph("\u{E789}", 0.9),
        Icon::Settings => return Draw::Glyph("\u{E713}", 0.9),
        Icon::Upload => return Draw::Glyph("\u{E898}", 0.9),
        Icon::Download => return Draw::Glyph("\u{E896}", 0.9),
        Icon::Copy => return Draw::Glyph("\u{E8C8}", 0.9),
        Icon::Refresh => return Draw::Glyph("\u{E72C}", 0.85),
        Icon::Play => return Draw::Glyph("\u{E768}", 0.85),
        Icon::Import => return Draw::Glyph("\u{E8B5}", 0.9),
        Icon::Eye => return Draw::Glyph("\u{E7B3}", 0.9),
        Icon::Star => return Draw::Glyph("\u{E735}", 0.9),
        Icon::Sort => return Draw::Glyph("\u{E8CB}", 0.9),
        Icon::Paste => return Draw::Glyph("\u{E77F}", 0.9),
        Icon::SelectAll => return Draw::Glyph("\u{E8B3}", 0.9),
        Icon::Backup => return Draw::Glyph("\u{E896}", 0.9),
        Icon::Log => return Draw::Glyph("\u{E7C3}", 0.9),
        Icon::ChevronUp => {
            v.push(Shape::line(
                vec![at(0.22, 0.62), at(0.5, 0.36), at(0.78, 0.62)],
                Stroke::new(line * 0.9, color),
            ));
        }
        Icon::SplitH => {
            v.push(fill(r(0.08, 0.14, 0.46, 0.86), 0.08, color));
            v.push(fill(r(0.54, 0.14, 0.92, 0.86), 0.08, color));
        }
        Icon::SplitV => {
            v.push(fill(r(0.1, 0.1, 0.9, 0.46), 0.08, color));
            v.push(fill(r(0.1, 0.54, 0.9, 0.9), 0.08, color));
        }
        Icon::Identity => {
            v.push(circle(at(0.5, 0.32), s * 0.2, color));
            v.push(fill(r(0.16, 0.58, 0.84, 0.92), 0.2, color));
        }
        Icon::Pulse => {
            v.push(Shape::line(
                vec![
                    at(0.06, 0.54),
                    at(0.28, 0.54),
                    at(0.42, 0.16),
                    at(0.58, 0.86),
                    at(0.72, 0.54),
                    at(0.94, 0.54),
                ],
                Stroke::new(line * 0.9, color),
            ));
        }
        Icon::Up => {
            let st = Stroke::new(line * 0.9, color);
            v.push(Shape::line_segment([at(0.5, 0.84), at(0.5, 0.18)], st));
            v.push(Shape::line(
                vec![at(0.24, 0.42), at(0.5, 0.16), at(0.76, 0.42)],
                st,
            ));
        }
        Icon::Stop => {
            v.push(fill(r(0.2, 0.2, 0.8, 0.8), 0.1, color));
        }
        Icon::File => {
            v.push(fill(r(0.2, 0.08, 0.8, 0.92), 0.1, color));
            v.push(fill(r(0.32, 0.4, 0.68, 0.47), 0.02, cut));
            v.push(fill(r(0.32, 0.58, 0.68, 0.65), 0.02, cut));
        }
        Icon::Server => {
            for (y0, y1) in [(0.12, 0.46), (0.54, 0.88)] {
                v.push(fill(r(0.08, y0, 0.92, y1), 0.08, color));
                let cy = (y0 + y1) / 2.0;
                v.push(fill(r(0.2, cy - 0.05, 0.44, cy + 0.05), 0.03, cut));
                v.push(circle(at(0.74, cy), s * 0.055, cut));
            }
        }
        Icon::Key => {
            v.push(circle(at(0.5, 0.3), s * 0.25, color));
            v.push(circle(at(0.5, 0.27), s * 0.085, cut));
            v.push(fill(r(0.42, 0.45, 0.58, 0.94), 0.03, color));
            v.push(fill(r(0.58, 0.66, 0.72, 0.75), 0.02, color));
            v.push(fill(r(0.58, 0.8, 0.68, 0.88), 0.02, color));
        }
        Icon::Forward => {
            v.push(Shape::convex_polygon(
                vec![
                    at(0.56, 0.38),
                    at(0.56, 0.16),
                    at(0.96, 0.5),
                    at(0.56, 0.84),
                    at(0.56, 0.62),
                ],
                color,
                Stroke::NONE,
            ));
            v.push(Shape::convex_polygon(
                vec![
                    at(0.06, 0.62),
                    at(0.36, 0.38),
                    at(0.56, 0.38),
                    at(0.56, 0.62),
                ],
                color,
                Stroke::NONE,
            ));
        }
        Icon::History => {
            v.push(circle(at(0.5, 0.5), s * 0.44, color));
            let st = Stroke::new(line * 0.9, cut);
            v.push(Shape::line_segment([at(0.5, 0.5), at(0.5, 0.24)], st));
            v.push(Shape::line_segment([at(0.5, 0.5), at(0.68, 0.6)], st));
        }
        Icon::Group => {
            let st = Stroke::new(line * 0.8, color);
            for rr in [r(0.1, 0.1, 0.45, 0.45), r(0.58, 0.08, 0.9, 0.4)] {
                v.push(Shape::Rect(RectShape::stroke(
                    rr,
                    cr(0.06),
                    st,
                    StrokeKind::Inside,
                )));
            }
            v.push(fill(r(0.1, 0.55, 0.45, 0.9), 0.06, color));
            v.push(fill(r(0.55, 0.55, 0.9, 0.9), 0.06, color));
        }
        Icon::Vault => {
            v.push(fill(r(0.04, 0.16, 0.96, 0.84), 0.12, color));
            v.push(circle(at(0.42, 0.5), s * 0.2, cut));
            v.push(circle(at(0.42, 0.5), s * 0.08, color));
            v.push(fill(r(0.75, 0.32, 0.84, 0.44), 0.02, cut));
            v.push(fill(r(0.75, 0.56, 0.84, 0.68), 0.02, cut));
        }
        Icon::Folder => {
            v.push(fill(r(0.06, 0.18, 0.46, 0.4), 0.06, color));
            v.push(fill(r(0.06, 0.28, 0.94, 0.84), 0.08, color));
        }
        Icon::Terminal => {
            let st = Stroke::new(line * 0.75, color);
            v.push(Shape::Rect(RectShape::stroke(
                r(0.06, 0.14, 0.94, 0.86),
                cr(0.1),
                st,
                StrokeKind::Inside,
            )));
            v.push(Shape::line(
                vec![at(0.26, 0.36), at(0.42, 0.5), at(0.26, 0.64)],
                st,
            ));
            v.push(Shape::line_segment([at(0.5, 0.66), at(0.72, 0.66)], st));
        }
        Icon::ChevronDown => {
            v.push(Shape::line(
                vec![at(0.22, 0.38), at(0.5, 0.64), at(0.78, 0.38)],
                Stroke::new(line * 0.9, color),
            ));
        }
        Icon::Grid => {
            for (x, y) in [(0.08, 0.08), (0.56, 0.08), (0.08, 0.56), (0.56, 0.56)] {
                v.push(fill(r(x, y, x + 0.36, y + 0.36), 0.06, color));
            }
        }
        Icon::List => {
            for y in [0.18, 0.44, 0.7] {
                v.push(fill(r(0.08, y, 0.92, y + 0.13), 0.04, color));
            }
        }
        Icon::Windows => {
            for (x, y) in [(0.14, 0.14), (0.55, 0.14), (0.14, 0.55), (0.55, 0.55)] {
                v.push(fill(r(x, y, x + 0.31, y + 0.31), 0.0, color));
            }
        }
        Icon::Linux
        | Icon::Ubuntu
        | Icon::Debian
        | Icon::Centos
        | Icon::Redhat
        | Icon::Fedora
        | Icon::Arch
        | Icon::Alpine
        | Icon::Freebsd
        | Icon::Macos => return Draw::Logo(logo_path(icon)),
    }
    Draw::Shapes(v)
}

fn logo_path(icon: Icon) -> &'static str {
    use crate::os_logos::*;
    match icon {
        Icon::Ubuntu => UBUNTU,
        Icon::Debian => DEBIAN,
        Icon::Centos => CENTOS,
        Icon::Redhat => REDHAT,
        Icon::Fedora => FEDORA,
        Icon::Arch => ARCH,
        Icon::Alpine => ALPINE,
        Icon::Freebsd => FREEBSD,
        Icon::Macos => APPLE,
        _ => LINUX,
    }
}

/// Logo as a white texture in the pixel size it is shown at, made once.
fn logo_texture(ctx: &egui::Context, d: &'static str, px: usize) -> egui::TextureHandle {
    let id = egui::Id::unique(("os-logo", d.as_ptr() as usize, px));
    if let Some(tex) = ctx.data(|m| m.get_temp::<egui::TextureHandle>(id)) {
        return tex;
    }
    let rgba: Vec<u8> = crate::os_logos::rasterize(d, px)
        .into_iter()
        .flat_map(|a| [255, 255, 255, a])
        .collect();
    let img = egui::ColorImage::from_rgba_unmultiplied([px, px], &rgba);
    let tex = ctx.load_texture("os-logo", img, egui::TextureOptions::LINEAR);
    ctx.data_mut(|m| m.insert_temp(id, tex.clone()));
    tex
}

/// Draws `icon` in `rect`. `cut` is the color behind it (for cutouts).
pub fn paint(p: &Painter, rect: Rect, icon: Icon, color: Color32, cut: Color32) {
    let s = rect.width().min(rect.height());
    match build(rect, icon, color, cut) {
        Draw::Shapes(shapes) => p.extend(shapes),
        Draw::Glyph(ch, f) => {
            p.text(
                rect.center(),
                Align2::CENTER_CENTER,
                ch,
                theme::icon_font(s * f),
                color,
            );
        }
        Draw::Logo(d) => {
            let px = ((s * p.ctx().pixels_per_point()).ceil() as usize).clamp(8, 256);
            let tex = logo_texture(p.ctx(), d, px);
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            p.image(tex.id(), square(rect.center(), s), uv, color);
        }
        Draw::Mono(t, f) => {
            p.text(
                rect.center(),
                Align2::CENTER_CENTER,
                t,
                FontId::new(s * f, FontFamily::Monospace),
                color,
            );
        }
    }
}

pub fn square(center: Pos2, size: f32) -> Rect {
    Rect::from_center_size(center, vec2(size, size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn square_is_centered() {
        let r = square(pos2(10.0, 20.0), 8.0);
        assert_eq!(r.min, pos2(6.0, 16.0));
        assert_eq!(r.max, pos2(14.0, 24.0));
    }

    #[test]
    fn shape_icons_stay_inside_their_rect() {
        for size in [12.0_f32, 18.0, 40.0] {
            let rect = Rect::from_min_size(pos2(100.0, 50.0), vec2(size, size));
            for icon in SHAPE_ICONS {
                let Draw::Shapes(shapes) = build(rect, icon, Color32::WHITE, Color32::BLACK) else {
                    panic!("{icon:?} should be made of shapes");
                };
                assert!(!shapes.is_empty(), "{icon:?} is empty");
                for sh in shapes {
                    let b = sh.visual_bounding_rect();
                    assert!(
                        rect.expand(1.0).contains_rect(b),
                        "{icon:?} at {size}: {b:?} is outside {rect:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn non_square_rect_uses_shorter_side_and_stays_centered() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(40.0, 20.0));
        let Draw::Shapes(shapes) = build(rect, Icon::Grid, Color32::WHITE, Color32::BLACK) else {
            panic!();
        };
        let all = shapes
            .iter()
            .map(|s| s.visual_bounding_rect())
            .reduce(|a, b| a.union(b))
            .unwrap();
        assert!(all.width() <= 20.5);
        assert!((all.center().x - 20.0).abs() < 0.5);
    }

    #[test]
    fn glyph_icons_use_the_symbol_font() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(16.0, 16.0));
        let glyphs = [
            Icon::Fingerprint,
            Icon::Search,
            Icon::Close,
            Icon::Plus,
            Icon::Lock,
            Icon::Trash,
            Icon::Edit,
            Icon::Connect,
            Icon::Check,
            Icon::Warning,
            Icon::Broadcast,
            Icon::Settings,
            Icon::Upload,
            Icon::Download,
            Icon::Copy,
            Icon::Refresh,
            Icon::Play,
            Icon::Import,
            Icon::Eye,
            Icon::Star,
            Icon::Sort,
            Icon::Paste,
            Icon::SelectAll,
            Icon::Backup,
            Icon::Log,
        ];
        for icon in glyphs {
            assert!(matches!(
                build(rect, icon, Color32::WHITE, Color32::BLACK),
                Draw::Glyph(..)
            ));
        }
        assert!(matches!(
            build(rect, Icon::Snippets, Color32::WHITE, Color32::BLACK),
            Draw::Mono("{}", _)
        ));
    }
}
