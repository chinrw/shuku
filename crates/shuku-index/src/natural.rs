//! 按自然序排列标题用的排序键。

/// 常见整数（有效位数 `<= 20`，覆盖全部 `u64`）的固定补齐宽度。
/// 每段编码后的数字串都以 `'0'` 开头，使数字与非数字字符比较时统一按 `'0'` 处理。
const DIGIT_WIDTH: usize = 20;

/// 将 `title` 的自然序排序键直接追加到 `out`，避免额外中间分配。
///
/// 标题统一转小写；每段连续 ASCII 数字先剥离前导零，再按字节序与数值序一致的方式编码：
/// - `<= 20` 位有效数字：`'0'` + 左侧补零至 20 位（第 1..21 字节落在 `'0'..='9'`）。
/// - `> 20` 位有效数字：`'0'` + `':'`（大于 `'9'`）+ 20 位补零长度 + 有效数字本身。
pub(crate) fn push_natural_key(out: &mut Vec<u8>, title: &str) {
    out.reserve(title.len() + DIGIT_WIDTH + 1);
    if title.is_ascii() {
        push_bytes_natural_key(out, title.as_bytes(), true);
    } else {
        // 与 `scan_text()` 一致使用整串 `str::to_lowercase()`，保留上下文大小写折叠（如希腊词尾 Σ -> ς）。
        let lower = title.to_lowercase();
        push_bytes_natural_key(out, lower.as_bytes(), false);
    }
}

fn push_bytes_natural_key(out: &mut Vec<u8>, bytes: &[u8], ascii_lowercase: bool) {
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            push_digits(out, &bytes[start..i]);
        } else {
            out.push(if ascii_lowercase {
                bytes[i].to_ascii_lowercase()
            } else {
                bytes[i]
            });
            i += 1;
        }
    }
}

fn push_digits(out: &mut Vec<u8>, raw: &[u8]) {
    let sig = match raw.iter().position(|&b| b != b'0') {
        Some(pos) => &raw[pos..],
        None => b"0",
    };
    out.push(b'0');
    if sig.len() <= DIGIT_WIDTH {
        out.extend(std::iter::repeat_n(b'0', DIGIT_WIDTH - sig.len()));
        out.extend_from_slice(sig);
    } else {
        // `:` (0x3A) > `'9'` (0x39)，确保 >= 10^20 的数字恒排在 < 10^20 之后。
        out.push(b':');
        let mut len_buf = [b'0'; DIGIT_WIDTH];
        let mut n = sig.len();
        for slot in len_buf.iter_mut().rev() {
            *slot = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        out.extend_from_slice(&len_buf);
        out.extend_from_slice(sig);
    }
}

#[cfg(test)]
mod tests {
    use super::push_natural_key;

    fn natural_key(title: &str) -> Vec<u8> {
        let mut out = Vec::new();
        push_natural_key(&mut out, title);
        out
    }

    #[test]
    fn numbers_compare_by_value() {
        assert!(natural_key("Vol.2") < natural_key("Vol.10"));
        assert!(natural_key("第9话") < natural_key("第120话"));
        // 超过 20 位的前导零与超大整数仍严格按数值大小比较（INV-I1）。
        assert!(natural_key("1") < natural_key("000000000000000000007"));
        assert_eq!(natural_key("000000000000000000007"), natural_key("7"));
        assert_eq!(natural_key("000000000000000000000"), natural_key("0"));
        assert!(natural_key("99999999999999999999") < natural_key("100000000000000000000"));
        assert!(natural_key("200000000000000000000") < natural_key("1000000000000000000000"));
    }

    #[test]
    fn case_is_ignored() {
        assert_eq!(natural_key("Summer"), natural_key("SUMMER"));
        assert_eq!(natural_key("ΧΑΟΣ"), natural_key("χαος"));
    }

    #[test]
    fn leading_zeros_do_not_change_the_value() {
        assert_eq!(natural_key("ch 007"), natural_key("ch 7"));
    }
}
