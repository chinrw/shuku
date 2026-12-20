//! 读归档里的 ComicInfo.xml，字段对应照 LRR 的 ComicInfo 插件（1.2）。

use crate::{Error, Metadata, Result, Volume, parse_tag_list};
use shuku_store::Tag;

/// 归档里要找的文件名，不分大小写，可以在子目录里。
pub const FILE_NAME: &str = "ComicInfo.xml";

const NAMESPACED: &[(&str, &str)] = &[
    ("Writer", "group"),
    ("Penciller", "artist"),
    ("Series", "series"),
    ("Characters", "character"),
    ("Publisher", "publisher"),
    ("LanguageISO", "language"),
];

const TITLE_LIMIT: usize = 1000;
const SUMMARY_LIMIT: usize = 20_000;
const SOURCE_LIMIT: usize = 2000;
const TAG_LIMIT: usize = 500;
const TAG_COUNT_LIMIT: usize = 1000;
const WEB_URL_LIMIT: usize = 64;

pub fn parse(bytes: &[u8]) -> Result<Metadata> {
    inspect(bytes).map(|(metadata, _)| metadata)
}

/// 解析 `ComicInfo.xml` 并返回全部合法 `<Web>` 链接（保持出现顺序，上限 64 条），供只读来源审计使用。
pub fn inspect(bytes: &[u8]) -> Result<(Metadata, Vec<String>)> {
    let text = std::str::from_utf8(bytes).map_err(|_| Error::XmlEncoding)?;
    // 不接受 DTD：实体展开能让几 KiB 的文件膨胀成几 GiB。ComicInfo.xml 本来就不带 DOCTYPE。
    let document = roxmltree::Document::parse(text.strip_prefix('\u{feff}').unwrap_or(text))?;
    let field = |name: &str| -> Option<String> {
        let node = document
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == name)?;
        let text = node.children().filter_map(|c| c.text()).collect::<String>();
        let trimmed = text.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    };
    let mut tags = Vec::new();
    for &(element, ns) in NAMESPACED {
        if let Some(val) = field(element) {
            tags.extend(
                val.split(',')
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(|v| Tag {
                        namespace: ns.into(),
                        value: v.into(),
                    }),
            );
        }
    }
    for element in ["Genre", "Tags"] {
        if let Some(val) = field(element) {
            tags.extend(parse_tag_list(&val));
        }
    }
    // 过滤含控制字符或超长的异常标签，避免单个坏可选字段拖垮整本元数据写入。
    tags.retain(valid_tag);
    tags.truncate(TAG_COUNT_LIMIT);
    // ComicInfo v2.0 允许空格或逗号分隔多个链接，取第一个合法非空 URL，同时保留全部供审计。
    let web_urls: Vec<String> = field("Web")
        .map(|web| {
            web.split(|c: char| c == ',' || c.is_whitespace())
                .filter(|u| {
                    !u.is_empty()
                        && u.chars().count() <= SOURCE_LIMIT
                        && !u.chars().any(char::is_control)
                })
                .take(WEB_URL_LIMIT)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let source_url = web_urls.first().cloned();
    let number = |name: &str| {
        let v = field(name)?;
        v.parse::<u32>().ok().or_else(|| {
            v.parse::<f64>()
                .ok()
                .filter(|n| n.is_finite() && (0.0..=f64::from(u32::MAX)).contains(n))
                .map(|n| n as u32)
        })
    };
    let volume = field("Series").and_then(|series| {
        Some(Volume {
            series,
            number: number("Number").or_else(|| number("Volume"))?,
        })
    });
    let metadata = Metadata {
        title: field("Title")
            .map(|s| truncate_trimmed(&s, TITLE_LIMIT))
            .filter(|s| !s.is_empty()),
        summary: field("Summary")
            .map(|s| truncate_trimmed(&s, SUMMARY_LIMIT))
            .filter(|s| !s.is_empty()),
        tags,
        source_url,
        volume,
    };
    Ok((metadata, web_urls))
}

fn valid_tag(t: &Tag) -> bool {
    let len = t.value.chars().count()
        + if t.namespace.is_empty() {
            0
        } else {
            t.namespace.chars().count() + 1
        };
    len <= TAG_LIMIT
        && !t.namespace.contains([':', ','])
        && !t.value.contains(',')
        && !t.namespace.chars().any(char::is_control)
        && !t.value.chars().any(char::is_control)
}

fn truncate_trimmed(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        text.to_owned()
    } else {
        text.chars()
            .take(limit)
            .collect::<String>()
            .trim()
            .to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::join_tags;

    #[test]
    fn fields_web_volume_and_errors() {
        let xml = "\u{feff}<?xml version=\"1.0\" encoding=\"utf-8\"?><ComicInfo xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\
            <Title>The Title</Title><Series>Some Series</Series><Writer>Circle A, Circle B</Writer>\
            <Penciller>Artist</Penciller><Characters>Alice</Characters><Publisher>Pub</Publisher>\
            <Genre>Romance, female:glasses</Genre><Tags>full color</Tags><Web>https://example.org/g/1/abc/</Web>\
            <LanguageISO>zh</LanguageISO><Summary>A summary.</Summary></ComicInfo>";
        let m = parse(xml.as_bytes()).unwrap();
        assert_eq!(m.title.as_deref(), Some("The Title"));
        assert_eq!(m.summary.as_deref(), Some("A summary."));
        assert_eq!(
            m.source_url.as_deref(),
            Some("https://example.org/g/1/abc/")
        );
        assert_eq!(
            join_tags(&m.tags),
            "group:Circle A|group:Circle B|artist:Artist|series:Some Series|character:Alice|publisher:Pub|language:zh|:Romance|female:glasses|:full color"
        );
        for (web, exp) in [
            ("https://a.org/1 https://b.org/2", Some("https://a.org/1")),
            (
                " , \t\n https://a.org/1 , https://b.org/2 ",
                Some("https://a.org/1"),
            ),
            ("  ,   ", None),
        ] {
            let s = format!("<ComicInfo><Title>T</Title><Web>{web}</Web></ComicInfo>");
            assert_eq!(parse(s.as_bytes()).unwrap().source_url.as_deref(), exp);
        }
        let vol = |s: &str| parse(s.as_bytes()).unwrap().volume;
        assert_eq!(
            vol("<ComicInfo><Series>作品</Series><Number>3</Number><Volume>1</Volume></ComicInfo>"),
            Some(Volume {
                series: "作品".into(),
                number: 3
            })
        );
        for (s, exp) in [
            (
                "<ComicInfo><Series>作品</Series><Volume>2</Volume></ComicInfo>",
                Some(2),
            ),
            (
                "<ComicInfo><Series>作品</Series><Number>10.5</Number></ComicInfo>",
                Some(10),
            ),
            ("<ComicInfo><Number>3</Number></ComicInfo>", None),
            (
                "<ComicInfo><Series>作品</Series><Number>番外</Number></ComicInfo>",
                None,
            ),
        ] {
            assert_eq!(vol(s).map(|v| v.number), exp, "{s}");
        }
        for n in ["inf", "NaN", "1e999", "4294967296", "-1"] {
            let s = format!(
                "<ComicInfo><Series>作品</Series><Number>{n}</Number><Volume>2</Volume></ComicInfo>"
            );
            assert_eq!(vol(&s).map(|v| v.number), Some(2), "{n}");
        }
        assert_eq!(
            parse(b"<ComicInfo><Title> </Title><Genre></Genre></ComicInfo>").unwrap(),
            Metadata::default()
        );
        assert!(parse(b"<ComicInfo><Title>").is_err() && parse(&[0xff, 0xfe, 0x00]).is_err());
        assert!(parse(b"<!DOCTYPE a [<!ENTITY x \"y\">]><ComicInfo/>").is_err());

        // `inspect` returns all valid `<Web>` URLs in order (capped at 64) while `source_url` stays first.
        let multi = "<ComicInfo><Web> https://e-hentai.org/g/1/aaaa/, https://18comic.vip/album/2  https://example.org/3 </Web></ComicInfo>";
        let (meta, webs) = inspect(multi.as_bytes()).unwrap();
        assert_eq!(
            webs,
            [
                "https://e-hentai.org/g/1/aaaa/",
                "https://18comic.vip/album/2",
                "https://example.org/3",
            ]
        );
        assert_eq!(
            meta.source_url.as_deref(),
            Some("https://e-hentai.org/g/1/aaaa/")
        );
        let many: String = (0..70)
            .map(|i| format!("https://example.org/{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        let (_, capped) =
            inspect(format!("<ComicInfo><Web>{many}</Web></ComicInfo>").as_bytes()).unwrap();
        assert_eq!(capped.len(), 64);
    }
}
