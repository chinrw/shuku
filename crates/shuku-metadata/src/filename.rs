//! 从文件名取标题和标签，行为照 LRR 的 Filename Parsing 插件（RegexParse 1.2）：
//! 默认按同人志的命名习惯 `(活动) [作者] 标题 (原作) [语言]` 拆开。

use crate::{Metadata, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use shuku_store::Tag;

/// LRR 的默认正则改写成 Rust 的语法：Rust 的字符类里 `[` 开始一个嵌套类，要转义。
pub const DEFAULT_REGEX: &str = r"(\((?<event>[^(\[]+)\))?\s*(\[(?<artist>[^\]]+)\])?\s*(?<title>[^(\[]+)\s*(\((?<series>[^(\[)]+)\))?\s*(\[(?<language>[^\]]+)\])?(?<tail>.*)?";

const EXTRA_NAMESPACE: &str = "parsed";
const COMMON_EXTRANEOUS_VALUES: &[&str] = &[
    "uncensored",
    "decensored",
    "ongoing",
    "pixiv",
    "twitter",
    "fanbox",
    "cosplay",
    "digital",
];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FilenameOptions {
    /// 文件名以 `{a, b}` 结尾时，把花括号里的内容当作不带命名空间的标签。
    pub trailing_tags: bool,
    /// 标准格式之外的括号内容也留下，放在 `parsed:` 命名空间。
    pub keep_all_captures: bool,
    /// 用命名分组决定标签的命名空间，见 [`DEFAULT_REGEX`]。为空时用默认正则。
    pub regex: String,
}

/// 编译好的解析器，扫描整个书库时只编译一次正则。
pub struct FilenameParser {
    regex: Regex,
    options: FilenameOptions,
}

impl FilenameParser {
    pub fn new(options: &FilenameOptions) -> Result<Self> {
        let pattern = if options.regex.trim().is_empty() {
            DEFAULT_REGEX
        } else {
            &options.regex
        };
        Ok(Self {
            regex: Regex::new(pattern)?,
            options: options.clone(),
        })
    }

    /// `stem` 是去掉扩展名的文件名。正则匹配不上时返回 `None`，什么都不改。
    pub fn parse(&self, stem: &str) -> Option<Metadata> {
        let mut filename = stem.replace('_', " ");
        // 末尾的花括号先从整个文件名上拿掉：没有语言和原作时默认正则的标题会把它吞进去。
        let mut trailing = None;
        if self.options.trailing_tags
            && let Some((head, tags)) = trailing_braces(filename.trim_end())
        {
            trailing = Some(tags.to_owned());
            filename = head.to_owned();
        }
        let captures = self.regex.captures(&filename);
        if captures.is_none() && (trailing.is_none() || !filename.trim().is_empty()) {
            return None;
        }
        let (mut tags, mut title) = (Vec::new(), None);
        if let Some(captures) = &captures {
            for name in self.regex.capture_names().flatten() {
                let Some(value) = captures
                    .name(name)
                    .map(|m| m.as_str().trim())
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let ns = name.trim_end_matches(|c: char| c.is_ascii_digit());
                match ns {
                    "" => {}
                    "title" if title.is_none() => title = Some(value.to_owned()),
                    "title" => {}
                    "tail" if self.options.keep_all_captures => {
                        for extra in bracketed(value) {
                            tags.extend(classified(&extra, EXTRA_NAMESPACE));
                        }
                    }
                    "tail" => {}
                    "tag" => tags.extend(value.split(',').map(|v| tag("", v))),
                    "artist" => tags.extend(artist_tags(value)),
                    "event" => tags.extend(value.split(',').map(|v| tag("event", v))),
                    _ => tags.extend(classified(value, ns)),
                }
            }
        }
        if let Some(trailing) = &trailing {
            tags.extend(classified(trailing, ""));
        }
        tags.retain(|t| {
            !t.value.is_empty()
                && (self.options.keep_all_captures || t.namespace != EXTRA_NAMESPACE)
        });
        tags.sort_by(|a, b| (&a.namespace, &a.value).cmp(&(&b.namespace, &b.value)));
        tags.dedup();
        if captures.is_none() && title.is_none() && tags.is_empty() {
            return None;
        }
        Some(Metadata {
            title,
            tags,
            ..Metadata::default()
        })
    }
}

fn tag(ns: &str, val: &str) -> Tag {
    Tag {
        namespace: ns.into(),
        value: val.trim().into(),
    }
}

/// `社团 (作者)` 拆成 `group:社团` 和 `artist:作者`。
fn artist_tags(value: &str) -> Vec<Tag> {
    let mut tags = Vec::new();
    let mut artist = value;
    if let Some(open) = value.rfind(" (")
        && let Some(inner) = value[open + 2..].strip_suffix(')')
    {
        tags.extend(value[..open].split(',').map(|v| tag("group", v)));
        artist = inner;
    }
    tags.extend(classified(artist, "artist"));
    tags
}

/// 逗号分开的几个值放进同一个命名空间。纯数字和常见的无关词改放 `parsed:`。
fn classified(value: &str, ns: &str) -> Vec<Tag> {
    value
        .split(',')
        .map(str::trim)
        .map(|item| {
            let extra =
                !ns.is_empty() && COMMON_EXTRANEOUS_VALUES.contains(&item.to_lowercase().as_str());
            let numeric = !item.is_empty() && item.parse::<f64>().is_ok_and(f64::is_finite);
            tag(
                if extra || numeric {
                    EXTRA_NAMESPACE
                } else {
                    ns
                },
                item,
            )
        })
        .collect()
}

fn trailing_braces(tail: &str) -> Option<(&str, &str)> {
    let inner = tail.strip_suffix('}')?;
    let open = inner.rfind('{')?;
    let tags = &inner[open + 1..];
    (!tags.contains('}') && !tags.is_empty()).then(|| (&tail[..open], tags))
}

fn bracketed(tail: &str) -> Vec<String> {
    static PATTERN: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = PATTERN
        .get_or_init(|| Regex::new(r"\(([^)]+)\)|\{([^}]+)\}|\[([^\]]+)\]").expect("固定的正则"));
    re.captures_iter(tail)
        .filter_map(|c| {
            c.iter()
                .skip(1)
                .flatten()
                .next()
                .map(|m| m.as_str().trim().to_owned())
        })
        .filter(|v| !v.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::join_tags;

    fn opts(trailing_tags: bool, keep_all_captures: bool, regex: &str) -> FilenameOptions {
        FilenameOptions {
            trailing_tags,
            keep_all_captures,
            regex: regex.into(),
        }
    }

    #[test]
    fn default_and_custom_regex_cases() {
        let (d, t, a) = (
            opts(false, false, ""),
            opts(true, false, ""),
            opts(true, true, ""),
        );
        let c1 = opts(
            false,
            false,
            r"(?<artist>[^-]+) - (?<artist2>[^-]+) - (?<title>[^-]+) - (?<tag>.+)",
        );
        let c2 = opts(false, true, r"(?<title2>[^\[]+)(?<tail2>.*)");
        let cases = [
            (
                "(C99) [Circle (Some Artist)] Great Title (Original Series) [Chinese] [Digital]",
                &d,
                Some("Great Title"),
                "artist:Some Artist|event:C99|group:Circle|language:Chinese|series:Original Series",
            ),
            ("just_a_title", &d, Some("just a title"), ""),
            (
                "[Artist] Title [Chinese] (Uncensored) [2023] {full color, 3}",
                &d,
                Some("Title"),
                "artist:Artist|language:Chinese",
            ),
            (
                "[Artist] Title [Chinese] (Uncensored) [2023] {full color, 3}",
                &a,
                Some("Title"),
                ":full color|artist:Artist|language:Chinese|parsed:2023|parsed:3|parsed:Uncensored",
            ),
            (
                "[Artist] Book {full color, ongoing}",
                &t,
                Some("Book"),
                ":full color|:ongoing|artist:Artist",
            ),
            ("{full color}", &t, None, ":full color"),
            ("(2023) [pixiv] Title", &d, Some("Title"), "event:2023"),
            (
                "(C99, C100) [A, B (Art)] Title",
                &d,
                Some("Title"),
                "artist:Art|event:C100|event:C99|group:A|group:B",
            ),
            (
                "Artist One - Artist Two - Title - tag a, tag b",
                &c1,
                Some("Title"),
                ":tag a|:tag b|artist:Artist One|artist:Artist Two",
            ),
            ("Alt Title [extra]", &c2, Some("Alt Title"), "parsed:extra"),
        ];
        for (stem, opt, title, expected) in cases {
            let m = FilenameParser::new(opt)
                .unwrap()
                .parse(stem)
                .expect("应当匹配");
            assert_eq!(
                (m.title.as_deref(), join_tags(&m.tags).as_str()),
                (title, expected),
                "{stem}"
            );
        }
        let p = FilenameParser::new(&opts(false, false, r"^\[(?<artist>[^\]]+)\] (?<title>.+)$"))
            .unwrap();
        assert_eq!(p.parse("no brackets here"), None);
        assert!(FilenameParser::new(&opts(false, false, "(unclosed")).is_err());
    }
}
