use base64::Engine;
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};

const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;
const BI_JPEG: u32 = 4;
const BI_PNG: u32 = 5;
const BI_ALPHABITFIELDS: u32 = 6;

fn u16le(b: &[u8], o: usize) -> Option<u16> {
    b.get(o..o + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
}
fn u32le(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}
fn i32le(b: &[u8], o: usize) -> Option<i32> {
    u32le(b, o).map(|v| v as i32)
}

fn mask_apply(v: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let bits = mask.count_ones();
    let val = (v & mask) >> shift;
    if bits >= 8 {
        (val >> (bits - 8)) as u8
    } else {
        ((val * 255) / ((1u32 << bits) - 1)) as u8
    }
}

/// 直接解析 CF_DIB / CF_DIBV5 原始字节为 RGBA。
/// 不依赖 arboard：其在 BI_BITFIELDS / CF_DIBV5 下存在解码缺陷，这里按头部掩码逐像素还原。
pub fn decode_dib(raw: &[u8]) -> Option<RgbaImage> {
    let hdr_size = u32le(raw, 0)? as usize;
    if hdr_size < 40 || raw.len() < hdr_size {
        return None;
    }
    let width = i32le(raw, 4)?;
    let height_raw = i32le(raw, 8)?;
    let planes = u16le(raw, 12)?;
    let bitcount = u16le(raw, 14)? as usize;
    let compression = u32le(raw, 16)?;
    if planes != 1 || width <= 0 || height_raw == 0 || height_raw == i32::MIN {
        return None;
    }
    let top_down = height_raw < 0;
    let width = width as usize;
    let height = height_raw.unsigned_abs() as usize;

    if compression == BI_JPEG || compression == BI_PNG {
        let payload = raw.get(hdr_size..)?;
        let fmt = if compression == BI_JPEG {
            ImageFormat::Jpeg
        } else {
            ImageFormat::Png
        };
        return image::load_from_memory_with_format(payload, fmt)
            .ok()
            .map(|d| d.to_rgba8());
    }
    if compression != BI_RGB && compression != BI_BITFIELDS && compression != BI_ALPHABITFIELDS {
        return None;
    }

    let mut red = 0u32;
    let mut green = 0u32;
    let mut blue = 0u32;
    let mut alpha = 0u32;
    let mut off = hdr_size;

    if hdr_size >= 52 {
        red = u32le(raw, 40)?;
        green = u32le(raw, 44)?;
        blue = u32le(raw, 48)?;
        if hdr_size >= 56 {
            alpha = u32le(raw, 52)?;
        }
    }
    if compression == BI_BITFIELDS || compression == BI_ALPHABITFIELDS {
        if hdr_size < 52 {
            red = u32le(raw, off)?;
            green = u32le(raw, off + 4)?;
            blue = u32le(raw, off + 8)?;
            off += 12;
            if compression == BI_ALPHABITFIELDS {
                alpha = u32le(raw, off)?;
                off += 4;
            }
        } else if compression == BI_ALPHABITFIELDS && hdr_size < 56 {
            alpha = u32le(raw, off)?;
            off += 4;
        }
    }
    if compression == BI_RGB && bitcount == 16 {
        red = 0x7C00;
        green = 0x03E0;
        blue = 0x001F;
    }

    let palette_entries = if bitcount <= 8 {
        let clr_used = u32le(raw, 32)? as usize;
        if clr_used > 0 {
            clr_used
        } else {
            1usize << bitcount
        }
    } else {
        0
    };
    let palette_off = off;
    let pix_off = off.checked_add(palette_entries.checked_mul(4)?)?;
    if raw.len() < pix_off {
        return None;
    }
    let palette = &raw[palette_off..pix_off];

    let stride = ((width * bitcount + 31) / 32) * 4;
    let data_len = stride.checked_mul(height)?;
    if raw.len() < pix_off.checked_add(data_len)? {
        return None;
    }
    let data = &raw[pix_off..pix_off + data_len];

    let mut out = vec![0u8; width * height * 4];
    let mut alpha_seen_nonzero = false;
    let has_alpha_mask = (compression == BI_BITFIELDS || compression == BI_ALPHABITFIELDS) && alpha != 0;

    for row in 0..height {
        let y = if top_down { row } else { height - 1 - row };
        let line = &data[row * stride..row * stride + stride];
        for x in 0..width {
            let (r, g, b, a) = match bitcount {
                32 => {
                    let v = u32le(line, x * 4)?;
                    if has_alpha_mask {
                        (
                            mask_apply(v, red),
                            mask_apply(v, green),
                            mask_apply(v, blue),
                            mask_apply(v, alpha),
                        )
                    } else if compression == BI_BITFIELDS && (red | green | blue) != 0 {
                        (
                            mask_apply(v, red),
                            mask_apply(v, green),
                            mask_apply(v, blue),
                            255,
                        )
                    } else {
                        (line[x * 4 + 2], line[x * 4 + 1], line[x * 4], 255)
                    }
                }
                24 => (line[x * 3 + 2], line[x * 3 + 1], line[x * 3], 255),
                16 => {
                    let v = u16le(line, x * 2)? as u32;
                    (
                        mask_apply(v, red),
                        mask_apply(v, green),
                        mask_apply(v, blue),
                        if has_alpha_mask {
                            mask_apply(v, alpha)
                        } else {
                            255
                        },
                    )
                }
                8 => pal(palette, line[x] as usize)?,
                4 => {
                    let byte = line[x / 2];
                    let idx = if x % 2 == 0 { byte >> 4 } else { byte & 0x0F };
                    pal(palette, idx as usize)?
                }
                1 => {
                    let byte = line[x / 8];
                    let idx = (byte >> (7 - (x % 8))) & 1;
                    pal(palette, idx as usize)?
                }
                _ => return None,
            };
            if a != 0 {
                alpha_seen_nonzero = true;
            }
            let o = (y * width + x) * 4;
            out[o] = r;
            out[o + 1] = g;
            out[o + 2] = b;
            out[o + 3] = a;
        }
    }
    if has_alpha_mask && !alpha_seen_nonzero {
        // 某些应用写 DIBV5 时 alpha 全为 0，按不透明处理
        for px in out.chunks_exact_mut(4) {
            px[3] = 255;
        }
    }
    RgbaImage::from_raw(width as u32, height as u32, out)
}

fn pal(palette: &[u8], idx: usize) -> Option<(u8, u8, u8, u8)> {
    let o = idx.checked_mul(4)?;
    if o + 3 > palette.len() {
        return None;
    }
    Some((palette[o + 2], palette[o + 1], palette[o], 255))
}

pub fn decode_to_rgba(raw: &[u8], uti: &str) -> Option<RgbaImage> {
    match uti {
        "PNG" => image::load_from_memory_with_format(raw, ImageFormat::Png)
            .ok()
            .map(|d| d.to_rgba8()),
        "JPEG" => image::load_from_memory_with_format(raw, ImageFormat::Jpeg)
            .ok()
            .map(|d| d.to_rgba8()),
        "DIB" | "DIBV5" => decode_dib(raw),
        _ => image::load_from_memory(raw).ok().map(|d| d.to_rgba8()),
    }
}

/// 生成约 96px 长边的 PNG 缩略图，返回 data URL（与 Mac 版 npm thumb 字符串格式一致）
pub fn make_thumb_data_url(rgba: &RgbaImage, max_px: u32) -> Option<String> {
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let max_px = max_px.max(1) as f64;
    let scale = (max_px / w.max(h) as f64).min(1.0);
    let tw = ((w as f64 * scale).round() as u32).max(1);
    let th = ((h as f64 * scale).round() as u32).max(1);
    let resized = if tw == w && th == h {
        rgba.clone()
    } else {
        image::imageops::resize(rgba, tw, th, image::imageops::FilterType::Triangle)
    };
    let mut buf: Vec<u8> = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut buf);
    DynamicImage::ImageRgba8(resized)
        .write_to(&mut cursor, ImageFormat::Png)
        .ok()?;
    Some(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&buf)
    ))
}

/// CF_DIB：BITMAPINFOHEADER(40) + 32bpp BI_RGB，自下而上 BGRA
pub fn build_dib(rgba: &RgbaImage) -> Vec<u8> {
    let (w, h) = rgba.dimensions();
    let mut out = Vec::with_capacity(40 + (w * h * 4) as usize);
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&BI_RGB.to_le_bytes());
    out.extend_from_slice(&(w * h * 4).to_le_bytes());
    out.extend_from_slice(&[0u8; 16]);
    for y in (0..h).rev() {
        for x in 0..w {
            let Rgba([r, g, b, _]) = *rgba.get_pixel(x, y);
            out.extend_from_slice(&[b, g, r, 255]);
        }
    }
    out
}

/// CF_DIBV5：BITMAPV5HEADER(124) + 32bpp BI_BITFIELDS（带 alpha 掩码），自下而上 BGRA
pub fn build_dibv5(rgba: &RgbaImage) -> Vec<u8> {
    let (w, h) = rgba.dimensions();
    let mut out = Vec::with_capacity(124 + (w * h * 4) as usize);
    out.extend_from_slice(&124u32.to_le_bytes()); // bV5Size
    out.extend_from_slice(&(w as i32).to_le_bytes()); // bV5Width
    out.extend_from_slice(&(h as i32).to_le_bytes()); // bV5Height（正数：自下而上）
    out.extend_from_slice(&1u16.to_le_bytes()); // bV5Planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bV5BitCount
    out.extend_from_slice(&BI_BITFIELDS.to_le_bytes()); // bV5Compression
    out.extend_from_slice(&(w * h * 4).to_le_bytes()); // bV5SizeImage
    out.extend_from_slice(&0i32.to_le_bytes()); // bV5XPelsPerMeter
    out.extend_from_slice(&0i32.to_le_bytes()); // bV5YPelsPerMeter
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5ClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5ClrImportant
    out.extend_from_slice(&0x00FF_0000u32.to_le_bytes()); // bV5RedMask
    out.extend_from_slice(&0x0000_FF00u32.to_le_bytes()); // bV5GreenMask
    out.extend_from_slice(&0x0000_00FFu32.to_le_bytes()); // bV5BlueMask
    out.extend_from_slice(&0xFF00_0000u32.to_le_bytes()); // bV5AlphaMask
    out.extend_from_slice(&0x7352_4742u32.to_le_bytes()); // bV5CSType = LCS_sRGB
    out.extend_from_slice(&[0u8; 36]); // bV5Endpoints
    out.extend_from_slice(&[0u8; 12]); // bV5GammaRed/Green/Blue
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5Intent
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5ProfileData
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5ProfileSize
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5Reserved
    for y in (0..h).rev() {
        for x in 0..w {
            let Rgba([r, g, b, a]) = *rgba.get_pixel(x, y);
            out.extend_from_slice(&[b, g, r, a]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dib_roundtrip_32bpp() {
        let mut img = RgbaImage::new(2, 2);
        img.put_pixel(0, 0, Rgba([255, 0, 0, 255]));
        img.put_pixel(1, 0, Rgba([0, 255, 0, 255]));
        img.put_pixel(0, 1, Rgba([0, 0, 255, 255]));
        img.put_pixel(1, 1, Rgba([10, 20, 30, 255]));
        for dib in [build_dib(&img), build_dibv5(&img)] {
            let back = decode_dib(&dib).expect("decode");
            assert_eq!(back.dimensions(), (2, 2));
            assert_eq!(back.get_pixel(0, 0).0, [255, 0, 0, 255]);
            assert_eq!(back.get_pixel(1, 0).0, [0, 255, 0, 255]);
            assert_eq!(back.get_pixel(0, 1).0, [0, 0, 255, 255]);
            assert_eq!(back.get_pixel(1, 1).0, [10, 20, 30, 255]);
        }
    }

    #[test]
    fn thumb_not_upscaled() {
        let img = RgbaImage::from_pixel(200, 100, Rgba([1, 2, 3, 255]));
        let url = make_thumb_data_url(&img, 96).unwrap();
        assert!(url.starts_with("data:image/png;base64,"));
        let raw = base64::engine::general_purpose::STANDARD
            .decode(url.trim_start_matches("data:image/png;base64,"))
            .unwrap();
        let decoded = image::load_from_memory(&raw).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (96, 48));
    }
}
