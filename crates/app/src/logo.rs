//! The Portius logo: a prompt `>_` on a tile. The idea: the chevron stands for the
//! connection, the cursor for the waiting shell. So the startup animation draws the
//! chevron first, then the cursor grows to the right.

use eframe::egui;

pub use crate::logo_raster::*;

pub fn window_icon() -> egui::IconData {
    let size = 256;
    egui::IconData {
        rgba: render(size, CHOSEN, Progress::DONE),
        width: size as u32,
        height: size as u32,
    }
}

pub fn image(size: usize, p: Progress) -> egui::ColorImage {
    let rgba = render(size, CHOSEN, p);
    egui::ColorImage::from_rgba_unmultiplied([size, size], &rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha_at(img: &[u8], size: usize, x: usize, y: usize) -> u8 {
        img[(y * size + x) * 4 + 3]
    }

    #[test]
    fn corners_are_transparent_and_center_is_opaque() {
        for v in [
            Variant::Blue,
            Variant::Night,
            Variant::BlueGreen,
            Variant::BlockCursor,
            Variant::Orchid,
        ] {
            let img = render(64, v, Progress::DONE);
            assert_eq!(img.len(), 64 * 64 * 4);
            assert_eq!(alpha_at(&img, 64, 0, 0), 0, "{v:?}: corner clear");
            assert_eq!(alpha_at(&img, 64, 63, 63), 0);
            assert_eq!(alpha_at(&img, 64, 32, 32), 255, "{v:?}: center filled");
        }
    }

    #[test]
    fn prompt_is_visible_even_at_16_px() {
        // Chevron and cursor must stand out from the tile
        let img = render(16, CHOSEN, Progress::DONE);
        let tile_only = render(
            16,
            CHOSEN,
            Progress {
                tile: 1.0,
                chevron: 0.0,
                cursor: 0.0,
            },
        );
        let differs = img
            .chunks(4)
            .zip(tile_only.chunks(4))
            .filter(|(a, b)| a != b)
            .count();
        assert!(differs >= 12, "only {differs} pixels show the prompt");
    }

    #[test]
    fn progress_draws_parts_in_order() {
        let none = render(
            48,
            CHOSEN,
            Progress {
                tile: 0.0,
                chevron: 0.0,
                cursor: 0.0,
            },
        );
        assert!(none.chunks(4).all(|p| p[3] == 0), "nothing drawn");
        let half = render(
            48,
            CHOSEN,
            Progress {
                tile: 0.0,
                chevron: 0.5,
                cursor: 0.0,
            },
        );
        let full = render(
            48,
            CHOSEN,
            Progress {
                tile: 0.0,
                chevron: 1.0,
                cursor: 0.0,
            },
        );
        let ink = |img: &[u8]| img.chunks(4).filter(|p| p[3] > 0).count();
        assert!(ink(&half) > 0 && ink(&half) < ink(&full), "chevron grows");
    }

    #[test]
    fn window_icon_has_the_right_size() {
        let i = window_icon();
        assert_eq!((i.width, i.height), (256, 256));
        assert_eq!(i.rgba.len(), 256 * 256 * 4);
    }

    /// Comparison sheet of all variants (256, 32, 16 px on dark and light).
    /// Only on request: `PORTIUS_LOGO_SHEET=<file.bmp> cargo test logo_sheet -- --ignored`
    #[test]
    #[ignore]
    fn logo_sheet() {
        let Some(path) = std::env::var_os("PORTIUS_LOGO_SHEET") else {
            return;
        };
        let variants = [
            Variant::Blue,
            Variant::Night,
            Variant::BlueGreen,
            Variant::BlockCursor,
            Variant::Orchid,
        ];
        let (cell_w, cell_h) = (360usize, 360usize);
        let (w, h) = (cell_w * variants.len(), cell_h * 2);
        let mut sheet = vec![0u8; w * h * 4];
        let bgs = [[0x12, 0x0E, 0x17], [0xF4, 0xF5, 0xF8]];
        for (row, bg) in bgs.iter().enumerate() {
            for (col, v) in variants.iter().enumerate() {
                for y in 0..cell_h {
                    for x in 0..cell_w {
                        let i = ((row * cell_h + y) * w + col * cell_w + x) * 4;
                        sheet[i..i + 4].copy_from_slice(&[bg[0], bg[1], bg[2], 255]);
                    }
                }
                let mut place = |size: usize, ox: usize, oy: usize| {
                    let img = render(size, *v, Progress::DONE);
                    for y in 0..size {
                        for x in 0..size {
                            let s = &img[(y * size + x) * 4..][..4];
                            let a = s[3] as f32 / 255.0;
                            let i = ((row * cell_h + oy + y) * w + col * cell_w + ox + x) * 4;
                            for k in 0..3 {
                                sheet[i + k] =
                                    (s[k] as f32 * a + sheet[i + k] as f32 * (1.0 - a)) as u8;
                            }
                        }
                    }
                };
                place(256, 52, 20);
                place(32, 120, 300);
                place(16, 200, 308);
            }
        }
        // Write BMP (top to bottom)
        let mut out = Vec::new();
        let data = w * h * 4;
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&((54 + data) as u32).to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&(w as i32).to_le_bytes());
        out.extend_from_slice(&(-(h as i32)).to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&(data as u32).to_le_bytes());
        out.extend_from_slice(&[0; 16]);
        for p in sheet.chunks(4) {
            out.extend_from_slice(&[p[2], p[1], p[0], 255]);
        }
        std::fs::write(path, out).unwrap();
    }
}
