//! A 24-bit BMP file from 0x00RRGGBB pixels (rows top to bottom), for the
//! window's `--snapshot` switch. Pure.

pub fn bmp24(width: u32, height: u32, px: &[u32]) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    let row = (w * 3 + 3) & !3;
    let data = row * h;
    let mut b = Vec::with_capacity(54 + data);
    b.extend_from_slice(b"BM");
    b.extend_from_slice(&((54 + data) as u32).to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&54u32.to_le_bytes());
    // BITMAPINFOHEADER: positive height = rows bottom to top, BI_RGB, ~72 dpi.
    b.extend_from_slice(&40u32.to_le_bytes());
    b.extend_from_slice(&(width as i32).to_le_bytes());
    b.extend_from_slice(&(height as i32).to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&24u16.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&(data as u32).to_le_bytes());
    b.extend_from_slice(&2835i32.to_le_bytes());
    b.extend_from_slice(&2835i32.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    for y in (0..h).rev() {
        let start = b.len();
        for x in 0..w {
            let p = px.get(y * w + x).copied().unwrap_or(0);
            b.extend_from_slice(&[p as u8, (p >> 8) as u8, (p >> 16) as u8]);
        }
        b.resize(start + row, 0);
    }
    b
}

#[cfg(test)]
mod tests {
    use super::bmp24;

    #[test]
    fn two_by_two_bottom_up_bgr_padded() {
        let b = bmp24(2, 2, &[0xFF0000, 0x00FF00, 0x0000FF, 0xFFFFFF]);
        assert_eq!(b.len(), 54 + 2 * 8);
        assert_eq!(&b[0..2], b"BM");
        assert_eq!(u32::from_le_bytes(b[2..6].try_into().unwrap()), 70);
        assert_eq!(u32::from_le_bytes(b[10..14].try_into().unwrap()), 54);
        assert_eq!(u16::from_le_bytes(b[28..30].try_into().unwrap()), 24);
        // Bottom row first: blue, white, 2 pad bytes; then red, green.
        assert_eq!(&b[54..62], &[0xFF, 0, 0, 0xFF, 0xFF, 0xFF, 0, 0]);
        assert_eq!(&b[62..70], &[0, 0, 0xFF, 0, 0xFF, 0, 0, 0]);
    }
}
