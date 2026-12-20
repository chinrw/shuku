//! Shuku 的内置元数据功能：取代 LRR 插件的文件名解析、ComicInfo.xml、E-Hentai/ExHentai 查找
//! 和 EhTagTranslation 中文翻译，以及给按卷出版的普通漫画用的 Bangumi 和 AniList。
//! 这里只解析和联网，不碰数据库；结果由服务端写入。

pub mod anilist;
pub mod bangumi;
pub mod comic18;
pub mod comicinfo;
pub mod ehentai;
mod ehentai_match;
pub mod filename;
pub mod http;
pub mod series;
pub mod translate;

#[cfg(test)]
mod props;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use shuku_store::Tag;

/// 一次元数据查找的结果。和 LRR 的插件一样，标签只会加到已有标签上，不删旧标签。
/// 服务端把待确认的结果按这个结构存成 JSON，改字段要照顾已经存着的候选。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Metadata {
    /// `None` 表示不改标题。
    pub title: Option<String>,
    /// 归档还没有简介时才写入。
    pub summary: Option<String>,
    pub tags: Vec<Tag>,
    /// 归档还没有来源地址时才写入。
    pub source_url: Option<String>,
    /// 这一本属于哪个系列、是第几本，扫描用它把各卷归成一个系列。不算要写入的元数据，
    /// [`Metadata::is_empty`] 不看它，也不存进待确认的候选。
    #[serde(skip)]
    pub volume: Option<Volume>,
}

/// ComicInfo 的 `Series` 和 `Number`（没有时用 `Volume`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    pub series: String,
    pub number: u32,
}

impl Metadata {
    /// 后来的结果追加在后面，标题和来源以后来的为准。
    pub fn merge(&mut self, other: Metadata) {
        self.title = other.title.or(self.title.take());
        self.summary = other.summary.or(self.summary.take());
        self.source_url = other.source_url.or(self.source_url.take());
        self.volume = other.volume.or(self.volume.take());
        self.tags.extend(other.tags);
    }

    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.summary.is_none()
            && self.tags.is_empty()
            && self.source_url.is_none()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("正则表达式无效：{0}")]
    Regex(#[from] regex::Error),
    #[error("ComicInfo.xml 无法解析：{0}")]
    Xml(#[from] roxmltree::Error),
    #[error("ComicInfo.xml 不是 UTF-8")]
    XmlEncoding,
    #[error("翻译数据库无法解析：{0}")]
    Translation(#[from] serde_json::Error),
    #[error("联网请求失败：{0}")]
    Http(#[from] reqwest::Error),
    #[error("对方返回 HTTP {0}")]
    Status(u16),
    #[error("对方返回错误：{0}")]
    Api(String),
    #[error("ExHentai 返回了空页面，登录 cookie 可能没设置或已经过期")]
    EmptyPage,
    #[error("访问 E-Hentai 太频繁，IP 被暂时封禁")]
    Banned,
    #[error("对方提示请求太快，过一会儿再查")]
    Throttled,
    #[error("没有找到匹配的结果")]
    NotFound,
    #[error("{reason}")]
    Uncertain {
        reason: String,
        /// E-Hentai returned a soft throttle notice alongside the final candidate set.
        slow_down: bool,
        /// Top scored gallery candidates already fetched during the search so agents/humans can
        /// review and select an explicit URL without spending another upstream search round-trip.
        candidates: Vec<ehentai::ScoredCandidate>,
    },
    #[error("地址无效：{0}")]
    GalleryUrl(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// 把 `命名空间:值` 拆成标签，没有冒号的是不带命名空间的标签。两边去掉空白，
/// 值为空的返回 `None`。和 LRR 一样只在第一个冒号处拆开。
pub fn parse_tag(text: &str) -> Option<Tag> {
    let (ns, val) = text.split_once(':').unwrap_or(("", text));
    let val = val.trim();
    (!val.is_empty()).then(|| Tag {
        namespace: ns.trim().into(),
        value: val.into(),
    })
}

pub(crate) fn parse_tag_list(text: &str) -> impl Iterator<Item = Tag> + '_ {
    text.split(',').filter_map(parse_tag)
}

pub(crate) fn non_empty(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|s| !s.is_empty())
}

pub(crate) fn json_opt_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

pub(crate) fn json_str<'a>(value: &'a Value, key: &str) -> &'a str {
    json_opt_str(value, key).unwrap_or("")
}

pub(crate) fn json_u64(value: &Value, key: &str) -> Option<u64> {
    value.get(key).and_then(Value::as_u64)
}

pub(crate) fn json_bool(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

pub(crate) fn json_arr<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

pub(crate) fn push_tag(tags: &mut Vec<Tag>, namespace: &str, value: &str) {
    let value = value.trim();
    if !value.is_empty()
        && !tags
            .iter()
            .any(|t| t.namespace == namespace && t.value == value)
    {
        tags.push(Tag {
            namespace: namespace.into(),
            value: value.into(),
        });
    }
}

pub(crate) fn resolve_id<T>(
    explicit: Option<&str>,
    source: Option<&str>,
    parse: impl Fn(&str) -> Option<T>,
) -> Result<Option<T>> {
    match explicit {
        Some(url) => Ok(Some(
            parse(url).ok_or_else(|| Error::GalleryUrl(url.into()))?,
        )),
        None => Ok(source.and_then(parse)),
    }
}

/// 只接受白名单主机和 `http`/`https` 协议并校验首段路径，防止 SSRF。
pub(crate) fn parse_host_url(raw: &str, hosts: &[&str], prefix: &str) -> Option<url::Url> {
    let raw = raw.trim();
    let url = if raw.contains("://") {
        url::Url::parse(raw)
    } else {
        url::Url::parse(&format!("https://{raw}"))
    }
    .ok()?;
    let ok = matches!(url.scheme(), "http" | "https") && hosts.contains(&url.host_str()?);
    (ok && url.path_segments()?.next()? == prefix).then_some(url)
}

pub(crate) fn parse_host_id(raw: &str, hosts: &[&str], prefix: &str) -> Option<u64> {
    parse_host_url(raw, hosts, prefix)?
        .path_segments()?
        .nth(1)?
        .parse()
        .ok()
}

/// 单遍解码常见命名与数字 HTML 实体，不做二次反转义。
pub(crate) fn unescape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let decoded = rest.as_bytes()[..rest.len().min(11)]
            .iter()
            .position(|&b| b == b';')
            .and_then(|end| {
                let e = &rest[1..end];
                let ch = match e {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some(' '),
                    _ => e
                        .strip_prefix("#x")
                        .or_else(|| e.strip_prefix("#X"))
                        .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                        .or_else(|| e.strip_prefix('#').and_then(|n| n.parse().ok()))
                        .and_then(char::from_u32),
                }?;
                Some((ch, end))
            });
        if let Some((ch, end)) = decoded {
            out.push(ch);
            rest = &rest[end + 1..];
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
pub(crate) mod test_util {
    use super::*;

    pub(crate) fn tag(ns: &str, val: &str) -> Tag {
        Tag {
            namespace: ns.into(),
            value: val.into(),
        }
    }

    pub(crate) fn join_tags(tags: &[Tag]) -> String {
        tags.iter()
            .map(|t| format!("{}:{}", t.namespace, t.value))
            .collect::<Vec<_>>()
            .join("|")
    }

    #[test]
    fn a_tag_splits_at_the_first_colon_and_drops_empty_values() {
        assert_eq!(
            parse_tag(" female : big breasts "),
            Some(tag("female", "big breasts"))
        );
        assert_eq!(
            parse_tag("source:https://example.org/g/1/a").unwrap().value,
            "https://example.org/g/1/a"
        );
        assert_eq!(parse_tag("full color").unwrap().namespace, "");
        assert!(parse_tag("artist: ").is_none() && parse_tag("  ").is_none());
    }

    #[test]
    fn unescape_html_is_linear_without_semicolons_and_utf8_safe() {
        // 大量 `&` 且无分号时只看前 11 字节，保持 O(N) 线性时间。
        let many_amps = "&".repeat(200_000);
        assert_eq!(unescape_html(&many_amps), many_amps);
        assert_eq!(
            unescape_html(&format!("{many_amps}&amp;")),
            format!("{many_amps}&")
        );
        // 第 11 字节落在多字节 UTF-8 字符中间时不 panic，且超过 10 字节的分号不误匹配。
        let utf8_boundary = "&啊啊啊啊;";
        assert_eq!(unescape_html(utf8_boundary), utf8_boundary);
        assert_eq!(
            unescape_html("&#x10ffff;&#01114111;&#001114111;"),
            "\u{10ffff}\u{10ffff}&#001114111;"
        );
    }
}
