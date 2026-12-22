//! Writes a `.res` with the program icon for the build script, which the MSVC linker
//! accepts directly (no `rc.exe`). Layout per "Resource File Formats": empty header, one
//! `RT_ICON` per size (32-bit DIB with AND mask), and last the `RT_GROUP_ICON` listing them.

#![allow(dead_code)]

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
/// MOVEABLE | PURE | DISCARDABLE, as rc.exe writes it for icons
const FLAGS_ICON: u16 = 0x1010;
const FLAGS_GROUP: u16 = 0x1030;
/// Language neutral
const LANG: u16 = 0;

fn header(out: &mut Vec<u8>, data_len: u32, kind: u16, id: u16, flags: u16) {
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes()); // header size
    out.extend_from_slice(&[0xFF, 0xFF]);
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&[0xFF, 0xFF]);
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&LANG.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
}

fn pad4(out: &mut Vec<u8>) {
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

/// One image as a DIB for an icon: BITMAPINFOHEADER (double height),
/// pixels bottom-up as BGRA, then the AND mask (1 bit per pixel).
pub fn dib(size: usize, rgba: &[u8]) -> Vec<u8> {
    assert_eq!(rgba.len(), size * size * 4, "RGBA does not match the size");
    let mut d = Vec::new();
    d.extend_from_slice(&40u32.to_le_bytes());
    d.extend_from_slice(&(size as i32).to_le_bytes());
    d.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    d.extend_from_slice(&1u16.to_le_bytes()); // planes
    d.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    d.extend_from_slice(&0u32.to_le_bytes()); // no compression
    d.extend_from_slice(&((size * size * 4) as u32).to_le_bytes());
    d.extend_from_slice(&[0; 16]);
    for y in (0..size).rev() {
        for x in 0..size {
            let p = &rgba[(y * size + x) * 4..][..4];
            d.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
        }
    }
    // AND mask: 1 = transparent; rows padded to 4 bytes
    let row = size.div_ceil(32) * 4;
    for y in (0..size).rev() {
        let mut bits = vec![0u8; row];
        for x in 0..size {
            if rgba[(y * size + x) * 4 + 3] == 0 {
                bits[x / 8] |= 0x80 >> (x % 8);
            }
        }
        d.extend_from_slice(&bits);
    }
    d
}

/// Whole `.res` file with one icon in several sizes.
/// `images`: (edge length, RGBA), sizes at most 256.
pub fn icon_res(images: &[(usize, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    // An empty first entry marks a 32-bit resource file
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes());
    out.extend_from_slice(&[0xFF, 0xFF, 0, 0, 0xFF, 0xFF, 0, 0]);
    out.extend_from_slice(&[0; 16]);

    let mut group = Vec::new();
    group.extend_from_slice(&0u16.to_le_bytes());
    group.extend_from_slice(&1u16.to_le_bytes()); // type: icon
    group.extend_from_slice(&(images.len() as u16).to_le_bytes());
    for (i, (size, rgba)) in images.iter().enumerate() {
        assert!((1..=256).contains(size), "icon size {size}");
        let id = (i + 1) as u16;
        let data = dib(*size, rgba);
        header(&mut out, data.len() as u32, RT_ICON, id, FLAGS_ICON);
        out.extend_from_slice(&data);
        pad4(&mut out);
        let side = if *size == 256 { 0 } else { *size as u8 };
        group.extend_from_slice(&[side, side, 0, 0]);
        group.extend_from_slice(&1u16.to_le_bytes());
        group.extend_from_slice(&32u16.to_le_bytes());
        group.extend_from_slice(&(data.len() as u32).to_le_bytes());
        group.extend_from_slice(&id.to_le_bytes());
    }
    header(&mut out, group.len() as u32, RT_GROUP_ICON, 1, FLAGS_GROUP);
    out.extend_from_slice(&group);
    pad4(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u32_at(b: &[u8], i: usize) -> u32 {
        u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
    }

    fn u16_at(b: &[u8], i: usize) -> u16 {
        u16::from_le_bytes(b[i..i + 2].try_into().unwrap())
    }

    /// Reads all entries back: (type, id, data length, data start).
    fn entries(res: &[u8]) -> Vec<(u16, u16, u32, usize)> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < res.len() {
            let len = u32_at(res, i);
            let head = u32_at(res, i + 4) as usize;
            assert_eq!(head, 32);
            out.push((u16_at(res, i + 10), u16_at(res, i + 14), len, i + head));
            i += head + len as usize;
            i = i.div_ceil(4) * 4;
        }
        out
    }

    #[test]
    fn res_has_null_header_icons_and_group() {
        let img = |s: usize| (s, vec![200u8; s * s * 4]);
        let res = icon_res(&[img(16), img(32), img(256)]);
        let e = entries(&res);
        assert_eq!(e.len(), 5, "empty, three images, one group");
        assert_eq!((e[0].0, e[0].2), (0, 0), "empty first entry");
        assert_eq!(e[1].0, RT_ICON);
        assert_eq!(e[3].1, 3, "ids count up");
        let (kind, id, len, at) = e[4];
        assert_eq!((kind, id), (RT_GROUP_ICON, 1));
        assert_eq!(len, 6 + 3 * 14);
        assert_eq!(u16_at(&res, at + 4), 3, "three images in the group");
        // 256 is stored as 0
        assert_eq!(res[at + 6 + 2 * 14], 0);
        assert_eq!(res[at + 6], 16);
        // size in the group entry matches the image
        let bytes = u32_at(&res, at + 6 + 8);
        assert_eq!(bytes, e[1].2);
        assert_eq!(res.len() % 4, 0);
    }

    #[test]
    fn dib_is_bottom_up_bgra_with_mask() {
        // 2x2: top left red and opaque, the rest transparent
        let mut rgba = vec![0u8; 16];
        rgba[0..4].copy_from_slice(&[255, 0, 0, 255]);
        let d = dib(2, &rgba);
        assert_eq!(u32_at(&d, 0), 40);
        assert_eq!(u32_at(&d, 8) as i32, 4, "double height");
        // First stored row is the bottom one: transparent
        assert_eq!(&d[40..44], &[0, 0, 0, 0]);
        // Second stored row, first pixel: red as BGRA
        assert_eq!(&d[48..52], &[0, 0, 255, 255]);
        // Mask: bottom both transparent, top only the right one
        let mask = &d[40 + 16..];
        assert_eq!(mask[0], 0b1100_0000);
        assert_eq!(mask[4], 0b0100_0000);
        assert_eq!(d.len(), 40 + 16 + 8);
    }
}
