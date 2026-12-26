use crate::error::{Error, Result};

pub(super) fn dimensions(mime: &str, b: &[u8]) -> Result<()> {
    let matches = match mime {
        "image/png" => b.starts_with(b"\x89PNG\r\n\x1a\n") && b.get(12..16) == Some(b"IHDR"),
        "image/jpeg" => b.starts_with(&[255, 216, 255]),
        "image/webp" => b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP"),
        "image/heic" | "image/heif" => {
            b.get(4..8) == Some(b"ftyp")
                && matches!(
                    b.get(8..12),
                    Some(b"heic" | b"heix" | b"hevc" | b"hevx" | b"mif1" | b"msf1")
                )
        }
        "" => return Err(Error::rule("无法识别图片类型")),
        _ => return Err(Error::rule("仅支持 JPEG、PNG、WebP、HEIC 或 HEIF 图片")),
    };
    if !matches {
        return Err(Error::rule("图片内容与声明的文件类型不一致"));
    }
    let size = imagesize::blob_size(b).map_err(|_| Error::rule("无法解析识别图片"))?;
    if size.width == 0 || size.height == 0 {
        return Err(Error::rule("无法读取图片尺寸"));
    }
    if size.width > 12000 || size.height > 12000 || size.width * size.height > 40_000_000 {
        return Err(Error::rule("识别图片尺寸超过允许范围"));
    }
    // imagesize only reads dimensions. Reject incomplete containers before
    // writing an object or queuing a paid inference request.
    let complete = match mime {
        "image/png" => png(&b[8..]),
        "image/jpeg" => jpeg(b),
        "image/webp" => webp(b),
        _ => heif(b),
    };
    if !complete {
        return Err(Error::rule("无法解析识别图片"));
    }
    Ok(())
}

fn png(mut data: &[u8]) -> bool {
    const CHECKSUM: crc::Crc<u32> = crc::Crc::<u32>::new(&crc::CRC_32_ISO_HDLC);
    let mut first = true;
    let mut pixels = false;
    while data.len() >= 12 {
        let len = u32::from_be_bytes(data[..4].try_into().unwrap()) as usize;
        if len > data.len() - 12 {
            return false;
        }
        if CHECKSUM.checksum(&data[4..8 + len]).to_be_bytes() != data[8 + len..12 + len] {
            return false;
        }
        match &data[4..8] {
            b"IHDR" if first && len == 13 => first = false,
            b"IHDR" => return false,
            b"IDAT" => pixels |= len > 0,
            b"IEND" => return !first && pixels && len == 0 && data.len() == 12,
            _ => {}
        }
        data = &data[12 + len..]
    }
    false
}

fn jpeg(b: &[u8]) -> bool {
    let mut data = &b[2..];
    while data.len() >= 4 && data[0] == 0xff {
        if data[1] == 0xff {
            data = &data[1..];
            continue;
        }
        let len = u16::from_be_bytes([data[2], data[3]]) as usize;
        if len < 2 || len > data.len() - 2 {
            return false;
        }
        if data[1] == 0xda {
            let scan = &data[len + 2..];
            return len >= 8 && scan.len() > 2 && scan[1..].windows(2).any(|m| m == [0xff, 0xd9]);
        }
        data = &data[len + 2..];
    }
    false
}

fn webp(b: &[u8]) -> bool {
    if u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize != b.len() - 8 {
        return false;
    }
    let mut data = &b[12..];
    let mut pixels = false;
    while data.len() >= 8 {
        let len = u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize;
        if len > data.len() - 8 {
            return false;
        }
        let end = 8 + len + len % 2;
        if end > data.len() {
            return false;
        }
        pixels |= match &data[..4] {
            b"VP8 " => len > 10,
            b"VP8L" => len > 5,
            b"ANMF" => len > 24,
            _ => false,
        };
        data = &data[end..];
    }
    data.is_empty() && pixels
}

fn heif(mut data: &[u8]) -> bool {
    let mut pixels = false;
    while data.len() >= 8 {
        let (len, header) = match u32::from_be_bytes(data[..4].try_into().unwrap()) {
            0 => (data.len(), 8),
            1 if data.len() >= 16 => {
                let Ok(size) = usize::try_from(u64::from_be_bytes(data[8..16].try_into().unwrap()))
                else {
                    return false;
                };
                (size, 16)
            }
            n => (n as usize, 8),
        };
        if len < header || len > data.len() {
            return false;
        }
        pixels |= &data[4..8] == b"mdat" && len > header;
        data = &data[len..];
    }
    data.is_empty() && pixels
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};

    #[test]
    fn phone_image_containers_require_their_pixel_data() {
        // Synthetic white frames, 16 x 16 JPEG and WebP, 64 x 64 HEVC in HEIF.
        let jpeg = concat!(
            "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAMCAgICAgMCAgIDAwMDBAYEBAQEBAgGBgUGCQgKCgkICQkK",
            "DA8MCgsOCwkJDRENDg8QEBEQCgwSExIQEw8QEBD/wAALCAAQABABAREA/8QAFQABAQAAAAAAAAAAAAAA",
            "AAAAAAn/xAAUEAEAAAAAAAAAAAAAAAAAAAAA/9oACAEBAAA/AKpgP//Z",
        );
        let webp = "UklGRiQAAABXRUJQVlA4IBgAAAAwAQCdASoQABAAAgA0JaQAA3AA/vuUAAA=";
        let heic = concat!(
            "AAAAGGZ0eXBoZWljAAAAAG1pZjFoZWljAAABO21ldGEAAAAAAAAAIWhkbHIAAAAAAAAAAHBpY3QAAAAA",
            "AAAAAAAAAAAAAAAADnBpdG0AAAAAAAEAAAAeaWxvYwAAAABEAAABAAEAAAABAAABWwAAABIAAAAjaWlu",
            "ZgAAAAAAAQAAABVpbmZlAgAAAAABAABodmMxAAAAAL9pcHJwAAAAoWlwY28AAAB1aHZjQwEBYAAAAJAA",
            "AAAAAB7wAPz9+PgAAA8DoAABABhAAQwB//8BYAAAAwCQAAADAAADAB6VmAmhAAEAKEIBAQFgAAADAJAA",
            "AAMAAAMAHqAggQWWVmkkyvAWgIAAAAMAgAAADISiAAEAB0QBwXK0IkAAAAAUaXNwZQAAAAAAAABAAAAA",
            "QAAAABBwaXhpAAAAAAMICAgAAAAWaXBtYQAAAAAAAAABAAEDgQIDAAAAGm1kYXQAAAAOKAGvHYD3AVuq",
            "8Xp+zPA=",
        );
        for (mime, encoded) in [
            ("image/jpeg", jpeg),
            ("image/webp", webp),
            ("image/heic", heic),
            ("image/heif", heic),
        ] {
            let bytes = STANDARD.decode(encoded).unwrap();
            dimensions(mime, &bytes).unwrap();
            for n in 0..bytes.len() {
                assert!(dimensions(mime, &bytes[..n]).is_err(), "{mime} {n}");
            }
        }
    }

    #[test]
    fn a_valid_size_is_not_an_image() {
        let bytes=STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=").unwrap();
        dimensions("image/png", &bytes).unwrap();
        let mut corrupt = bytes.clone();
        corrupt[45] ^= 1;
        assert!(dimensions("image/png", &corrupt).is_err());
        for n in 0..bytes.len() {
            assert!(dimensions("image/png", &bytes[..n]).is_err(), "{n}");
        }
        assert!(!jpeg(b"\xff\xd8\xff\xda\x00\x08\x01\x01\x00\x00\x3f\x00"));
        assert!(!webp(b"RIFF\x0c\0\0\0WEBPVP8L\xff\xff\xff\xff"));
        assert!(!heif(b"\0\0\0\x10ftypheic\0\0\0\0"));
    }
}
