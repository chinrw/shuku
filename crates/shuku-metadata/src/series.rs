//! 按卷出版的漫画按系列查：一部作品的每一卷在 Bangumi 和 AniList 上是同一个条目，
//! 搜索词要去掉卷号。

use regex::Regex;
use shuku_store::Tag;
use std::sync::OnceLock;

/// 搜索用的系列名，依次用：`series:` 标签、扫描认出的 `detected`、去掉括号内容和卷号的标题。
pub fn series_query(title: &str, tags: &[Tag], detected: Option<&str>) -> Option<String> {
    if let Some(series) = tags
        .iter()
        .filter(|tag| tag.namespace.eq_ignore_ascii_case("series"))
        .map(|tag| tag.value.trim())
        .chain(detected.map(str::trim))
        .find(|s| !s.is_empty())
    {
        return Some(series.to_owned());
    }
    static VOLUME: OnceLock<Regex> = OnceLock::new();
    // Vol.3、v03、第3卷、第三巻、#3、末尾单独的数字。
    let volume = VOLUME.get_or_init(|| {
        Regex::new(r"(?i)(\bvol(ume)?\.?\s*\d+(\.\d+)?\b|\bv\d+\b|第\s*[0-9０-９一二三四五六七八九十百]+\s*[卷巻册冊集话話部]|#\s*\d+|\s\d{1,3}$)").expect("固定的正则")
    });
    let stripped = clean_separators(&strip_brackets(title));
    let query = clean_separators(&volume.replace_all(&stripped, " "));
    (!query.is_empty()).then_some(query)
}

/// 按同类型括号匹配并移除所有括号块（含嵌套，如 `[Circle (Artist)]`），书名号只去符号保留内容。
/// 用分类型栈索引保证不配对括号时仍为严格 $O(N)$ 线性时间。
pub(crate) fn strip_brackets(text: &str) -> String {
    let mut stack: Vec<(usize, usize)> = Vec::new();
    let mut by_kind: [Vec<usize>; 4] = Default::default();
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for (idx, ch) in text.char_indices() {
        let kind = match ch {
            '[' => Some((0, true)),
            ']' => Some((0, false)),
            '(' | '（' => Some((1, true)),
            ')' | '）' => Some((1, false)),
            '【' => Some((2, true)),
            '】' => Some((2, false)),
            '〔' => Some((3, true)),
            '〕' => Some((3, false)),
            _ => None,
        };
        if let Some((cls, true)) = kind {
            by_kind[cls].push(stack.len());
            stack.push((cls, idx));
        } else if let Some((cls, false)) = kind
            && let Some(&pos) = by_kind[cls].last()
        {
            let start = stack[pos].1;
            for (c, _) in stack.drain(pos..) {
                by_kind[c].pop();
            }
            while spans.last().is_some_and(|&(s, _)| s >= start) {
                spans.pop();
            }
            spans.push((start, idx + ch.len_utf8()));
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    for (start, end) in spans {
        out.push_str(&text[cursor..start]);
        out.push(' ');
        cursor = end;
    }
    out.push_str(&text[cursor..]);
    out.replace(['《', '》'], " ")
}

fn clean_separators(text: &str) -> String {
    let sep = |c: char| {
        c.is_whitespace() || matches!(c, '-' | '_' | '~' | '～' | '・' | '·' | ':' | '：')
    };
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_matches(sep)
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::tag;

    #[test]
    fn volume_markers_brackets_and_series_tags() {
        for (title, expected) in [
            ("葬送的芙莉莲 第01卷", Some("葬送的芙莉莲")),
            (
                "[山田鐘人] 葬送のフリーレン 第三巻",
                Some("葬送のフリーレン"),
            ),
            ("Frieren Vol.3", Some("Frieren")),
            ("Frieren v03 (Digital)", Some("Frieren")),
            ("Frieren 01 (Digital)", Some("Frieren")),
            ("[Circle (Artist)] Frieren Vol.1", Some("Frieren")),
            ("[A [B (C)]] Frieren - 02 (Digital)", Some("Frieren")),
            ("Dungeon Meshi - 12", Some("Dungeon Meshi")),
            ("Bakuman #4", Some("Bakuman")),
            ("20th Century Boys", Some("20th Century Boys")),
            ("[汉化组]", None),
            ("《葬送的芙莉莲》第01卷", Some("葬送的芙莉莲")),
        ] {
            assert_eq!(
                series_query(title, &[], None).as_deref(),
                expected,
                "{title}"
            );
        }
        let tags = [tag("series", "  "), tag("Series", " ダンジョン飯 ")];
        assert_eq!(
            series_query("Delicious in Dungeon 01", &tags, Some("迷宫饭")).as_deref(),
            Some("ダンジョン飯")
        );
        assert_eq!(
            series_query("Delicious in Dungeon 01", &[], Some(" 迷宫饭 ")).as_deref(),
            Some("迷宫饭")
        );
        // 大量不配对括号时仍保持 O(N) 线性时间，且同层可配对括号不受影响。
        let unmatched = format!("{}{}", "[".repeat(50_000), ")".repeat(50_000));
        assert_eq!(
            series_query(&unmatched, &[], None).as_deref(),
            Some(unmatched.as_str())
        );
        let mixed = format!("{}(x){}", "[".repeat(50_000), ")".repeat(50_000));
        assert_eq!(
            series_query(&mixed, &[], None).as_deref(),
            Some(format!("{} {}", "[".repeat(50_000), ")".repeat(50_000)).as_str())
        );
    }
}
