//! Sort keys that put titles in natural order.

/// Fixed width for common numbers (`<= 20` significant digits, covering every `u64`).
/// Every encoded digit run begins with `'0'` so numbers always compare as `'0'`
/// against non-digit characters.
const DIGIT_WIDTH: usize = 20;

/// Appends the natural sort key of `title` into `out` without intermediate allocations.
///
/// The title is lowercased and each run of ASCII digits is stripped of leading zeros
/// and encoded so byte order matches numerical value order for arbitrary-length integers:
/// - `<= 20` significant digits: `'0'` + left-padded to 20 digits (bytes 1..21 in `'0'..='9'`).
/// - `> 20` significant digits: `'0'` + `':'` (`> '9'`) + 20-digit zero-padded length + digits.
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
        // `:` (0x3A) > `'9'` (0x39), so >= 10^20 always sorts after < 10^20.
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
