//! imagesize 读不出尺寸时的 JPEG 后备解析：跳过段间杂字节查找 SOF 宽高。

use std::io::BufRead;

fn u8_next(r: &mut impl BufRead) -> Option<u8> {
    let b = *r.fill_buf().ok()?.first()?;
    r.consume(1);
    Some(b)
}

fn u16_be(r: &mut impl BufRead) -> Option<u16> {
    Some(u16::from_be_bytes([u8_next(r)?, u8_next(r)?]))
}

pub(crate) fn size(mut r: impl BufRead) -> Option<(u32, u32)> {
    if u16_be(&mut r)? != 0xFFD8 {
        return None;
    }
    loop {
        loop {
            let buf = r.fill_buf().ok()?;
            let len = buf.len();
            if len == 0 {
                return None;
            }
            let hit = buf.iter().position(|&b| b == 0xFF);
            r.consume(hit.map_or(len, |p| p + 1));
            if hit.is_some() {
                break;
            }
        }
        let mut m = u8_next(&mut r)?;
        while m == 0xFF {
            m = u8_next(&mut r)?;
        }
        match m {
            0x00 | 0x01 | 0xD0..=0xD7 => continue,
            0xD9 | 0xDA => return None,
            _ => {}
        }
        let mut rem = usize::from(u16_be(&mut r)?.checked_sub(2)?);
        if matches!(m, 0xC0..=0xCF) && !matches!(m, 0xC4 | 0xC8 | 0xCC) {
            if rem < 5 {
                return None;
            }
            u8_next(&mut r)?;
            let (h, w) = (u16_be(&mut r)?, u16_be(&mut r)?);
            return (w > 0 && h > 0).then_some((u32::from(w), u32::from(h)));
        }
        while rem > 0 {
            let n = rem.min(r.fill_buf().ok()?.len());
            if n == 0 {
                return None;
            }
            r.consume(n);
            rem -= n;
        }
    }
}
