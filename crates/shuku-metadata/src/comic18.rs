//! Read-only parsing and validation of embedded `18comic_metadata.json` files inside ZIP archives.
//!
//! Embedded JSON is treated strictly as untrusted self-declared metadata for previewing diffs and
//! conflicts—never as a trusted download receipt or auto-backfill trigger.

use serde::Serialize;
use serde_json::Value;
use shuku_store::{Tag, normalize_source_url, parse_positive_gid};
use std::collections::HashSet;

pub const FILE_NAME: &str = "18comic_metadata.json";
pub const MAX_SIZE: u64 = 1024 * 1024;
const MAX_TAGS: usize = 500;
const MAX_TAG_VALUE: usize = 200;
const MAX_TAG_FULL_LEN: usize = 500;
const MAX_SUMMARY: usize = 20_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Comic18Parsed {
    pub album_id: Option<u64>,
    pub title: Option<String>,
    pub summary: Option<String>,
    pub source_url: Option<String>,
    pub embedded_url: Option<String>,
    pub tags: Vec<Tag>,
    pub invalid_tags: Vec<String>,
    pub conflicts: Vec<String>,
    pub missing_fields: Vec<&'static str>,
}

pub fn parse_json(bytes: &[u8]) -> std::result::Result<Comic18Parsed, String> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| "18comic_metadata.json 不是合法的 UTF-8".to_owned())?;
    let val: Value = serde_json::from_str(text)
        .map_err(|e| format!("18comic_metadata.json JSON 格式无效：{e}"))?;
    let Some(obj) = val.as_object() else {
        return Err("18comic_metadata.json 顶层必须是 JSON 对象".into());
    };

    let mut conflicts = Vec::new();
    let mut missing_fields = Vec::new();

    // Parse album_id across known field aliases and detect internal disagreements.
    let mut found_ids: Vec<(&str, u64)> = Vec::new();
    let mut has_source_conflict = false;
    for key in ["album_id", "id", "jm_id"] {
        if let Some(v) = obj.get(key)
            && !v.is_null()
        {
            match parse_json_id(v) {
                Some(n) => found_ids.push((key, n)),
                None => {
                    conflicts.push(format!("invalid_album_id:{key}"));
                    has_source_conflict = true;
                }
            }
        }
    }
    let album_id = match found_ids.first() {
        Some(&(_, first)) => {
            if found_ids.iter().any(|&(_, n)| n != first) {
                conflicts.push("conflicting_embedded_album_id".into());
                has_source_conflict = true;
                None
            } else {
                Some(first)
            }
        }
        None => {
            missing_fields.push("missing_album_id");
            None
        }
    };

    let title = first_clean_str(obj, &["title", "name"]);
    if title.is_none() {
        missing_fields.push("missing_title");
    }
    let summary = first_clean_summary(obj, &["description", "summary"]);

    // Validate optional embedded URL and cross-check host & album ID against album_id.
    let raw_url = first_clean_str(obj, &["source_url", "url"]);
    let mut embedded_url = None;
    if let Some(raw) = raw_url {
        match normalize_source_url(&raw) {
            Some(norm) => {
                if !is_18comic_host(&norm.canonical) {
                    conflicts.push("non_18comic_embedded_url".into());
                    has_source_conflict = true;
                } else if let Some(url_aid) = extract_18comic_url_id(&norm.canonical)
                    && let Some(aid) = album_id
                    && url_aid != aid
                {
                    conflicts.push(format!(
                        "embedded_url_album_id_mismatch:album_id={aid},url_id={url_aid}"
                    ));
                    has_source_conflict = true;
                }
                embedded_url = Some(norm.canonical);
            }
            None => {
                conflicts.push("invalid_embedded_url".into());
                has_source_conflict = true;
            }
        }
    }

    let source_url = if has_source_conflict {
        None
    } else {
        album_id
            .map(|aid| format!("https://18comic.vip/album/{aid}"))
            .or_else(|| embedded_url.clone())
    };

    let mut tags = Vec::new();
    let mut invalid_tags = Vec::new();
    let mut seen = HashSet::new();

    let mut push_checked = |ns: &str, raw_val: &str| -> bool {
        let v = raw_val.trim();
        if v.is_empty() {
            return false;
        }
        let full_len = if ns.is_empty() {
            v.chars().count()
        } else {
            ns.chars().count() + 1 + v.chars().count()
        };
        if v.contains(',')
            || v.chars().any(char::is_control)
            || v.chars().count() > MAX_TAG_VALUE
            || ns.contains([':', ','])
            || ns.chars().any(char::is_control)
            || full_len > MAX_TAG_FULL_LEN
        {
            invalid_tags.push(if ns.is_empty() {
                v.to_owned()
            } else {
                format!("{ns}:{v}")
            });
            return false;
        }
        if tags.len() >= MAX_TAGS {
            return false;
        }
        let tag = Tag {
            namespace: ns.to_owned(),
            value: v.to_owned(),
        };
        if seen.insert(tag.full_name()) {
            tags.push(tag);
        }
        true
    };

    let mut has_author = false;
    for key in ["authors", "author", "artists", "artist"] {
        for item in collect_strings(obj.get(key)) {
            if push_checked("artist", &item) {
                has_author = true;
            }
        }
    }
    if !has_author {
        missing_fields.push("missing_authors");
    }
    for key in ["works", "parody", "parodies"] {
        for item in collect_strings(obj.get(key)) {
            push_checked("parody", &item);
        }
    }
    for key in ["actors", "characters", "character"] {
        for item in collect_strings(obj.get(key)) {
            push_checked("character", &item);
        }
    }
    let mut has_tags = false;
    for key in ["tags", "keywords"] {
        for item in collect_strings(obj.get(key)) {
            let trimmed = item.trim();
            let accepted = if let Some((ns, val)) = trimmed.split_once(':') {
                let (ns, val) = (ns.trim(), val.trim());
                if !ns.is_empty() && !val.is_empty() {
                    push_checked(ns, val)
                } else {
                    push_checked("", trimmed)
                }
            } else {
                push_checked("", trimmed)
            };
            if accepted {
                has_tags = true;
            }
        }
    }
    if !has_tags {
        missing_fields.push("missing_tags");
    }
    if !invalid_tags.is_empty() {
        conflicts.push("invalid_tags_dropped".into());
    }

    Ok(Comic18Parsed {
        album_id,
        title,
        summary,
        source_url,
        embedded_url,
        tags,
        invalid_tags,
        conflicts,
        missing_fields,
    })
}

fn parse_json_id(v: &Value) -> Option<u64> {
    match v {
        Value::Number(n) => n.as_u64().filter(|&x| x > 0),
        Value::String(s) => parse_positive_gid(s),
        _ => None,
    }
}

fn first_clean_str(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    for &key in keys {
        if let Some(s) = obj.get(key).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() && !trimmed.chars().any(char::is_control) {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn collect_strings(val: Option<&Value>) -> Vec<String> {
    match val {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

fn first_clean_summary(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    for &key in keys {
        if let Some(s) = obj.get(key).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty()
                && !trimmed
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
            {
                let capped: String = trimmed.chars().take(MAX_SUMMARY).collect();
                return Some(capped.trim().to_owned());
            }
        }
    }
    None
}

fn is_18comic_host(canonical_url: &str) -> bool {
    let Some(rest) = canonical_url
        .strip_prefix("https://")
        .or_else(|| canonical_url.strip_prefix("http://"))
    else {
        return false;
    };
    let host = rest.split('/').next().unwrap_or("");
    matches!(
        host,
        "18comic.vip" | "18comic.org" | "jmcomic.me" | "jmcomic1.me" | "jmcomic.cc"
    ) || host.ends_with(".18comic.vip")
        || host.ends_with(".18comic.org")
}

fn extract_18comic_url_id(canonical_url: &str) -> Option<u64> {
    if !is_18comic_host(canonical_url) {
        return None;
    }
    let rest = canonical_url
        .strip_prefix("https://")
        .or_else(|| canonical_url.strip_prefix("http://"))?;
    let (_, path) = rest.split_once('/')?;
    let mut segs = path.split('/').filter(|s| !s.is_empty());
    let kind = segs.next()?;
    if matches!(kind, "album" | "photo") {
        parse_positive_gid(segs.next()?)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_and_detects_conflicts_and_invalid_tags() {
        let ok = br#"{"album_id": 456789, "title": "Sample", "authors": ["AuthorA"], "tags": ["tag1", "female:glasses", "bad,tag"], "url": "https://18comic.vip/album/456789/?secret=1"}"#;
        let parsed = parse_json(ok).unwrap();
        assert_eq!(parsed.album_id, Some(456789));
        assert_eq!(
            parsed.source_url.as_deref(),
            Some("https://18comic.vip/album/456789")
        );
        assert_eq!(
            parsed.embedded_url.as_deref(),
            Some("https://18comic.vip/album/456789")
        );
        assert_eq!(parsed.tags.len(), 3);
        assert_eq!(parsed.invalid_tags, vec!["bad,tag"]);
        assert_eq!(parsed.conflicts, vec!["invalid_tags_dropped"]);

        let mismatch = br#"{"album_id": 111, "url": "https://18comic.vip/album/222"}"#;
        let parsed2 = parse_json(mismatch).unwrap();
        assert_eq!(parsed2.source_url, None);
        assert!(
            parsed2
                .conflicts
                .iter()
                .any(|c| c.starts_with("embedded_url_album_id_mismatch"))
        );

        let dual_id = br#"{"album_id": 111, "id": 222, "url": "https://18comic.vip/album/111"}"#;
        let parsed3 = parse_json(dual_id).unwrap();
        assert_eq!(parsed3.album_id, None);
        assert_eq!(parsed3.source_url, None);
        assert!(
            parsed3
                .conflicts
                .iter()
                .any(|c| c == "conflicting_embedded_album_id")
        );

        let foreign = br#"{"url": "https://evil.example/album/1", "description": "Line 1\nLine 2", "authors": ["  "], "tags": ["bad,tag"]}"#;
        let parsed4 = parse_json(foreign).unwrap();
        assert_eq!(parsed4.source_url, None);
        assert_eq!(parsed4.summary.as_deref(), Some("Line 1\nLine 2"));
        assert!(
            parsed4
                .conflicts
                .iter()
                .any(|c| c == "non_18comic_embedded_url")
        );
        assert!(parsed4.missing_fields.contains(&"missing_authors"));
        assert!(parsed4.missing_fields.contains(&"missing_tags"));

        assert!(parse_json(b"[]").is_err());
        assert!(parse_json(b"{bad").is_err());
    }
}
