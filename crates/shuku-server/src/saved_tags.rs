//! 收藏的标签：钉在书库筛选行上、点一下就按它筛选的标签。所有设备共用，按收藏的先后
//! 存在设置表里。认证打开前和分类一样只在局域网里用，写请求要求同源。

use crate::{App, Error, Result, ValidJson};
use axum::{Json, Router, extract::State, routing::get};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;

const KEY: &str = "saved_tags";
/// 筛选行放不下太多，也免得设置表里的这一项无限增长。
const LIMIT: usize = 100;
/// 单个标签的长度上限（字符数）。
const TAG_LIMIT: usize = 200;

impl App {
    pub(crate) fn saved_tags_router(&self) -> Router<App> {
        Router::new()
            .route("/api/saved-tags", get(list).put(add).delete(remove))
            .layer(axum::middleware::from_fn(crate::admin::same_origin))
    }
}

#[derive(Deserialize)]
struct TagBody {
    tag: String,
}

async fn list(State(app): State<App>) -> Result<Json<Value>> {
    app.blocking(|app| {
        let tags: Vec<String> = app.reader()?.setting(KEY)?.unwrap_or_default();
        Ok(Json(json!({ "tags": tags })))
    })
    .await
}

async fn add(State(app): State<App>, ValidJson(body): ValidJson<TagBody>) -> Result<Json<Value>> {
    change(app, body, true).await
}

async fn remove(
    State(app): State<App>,
    ValidJson(body): ValidJson<TagBody>,
) -> Result<Json<Value>> {
    change(app, body, false).await
}

/// 在同一个写事务里读出、改、写回整个列表，两台设备同时改不会丢掉一边。
async fn change(app: App, body: TagBody, saved: bool) -> Result<Json<Value>> {
    let tag = valid_tag(&body.tag)?;
    app.blocking(move |app| {
        let tags = app.write(|writer| {
            let stored: Vec<String> = writer.setting(KEY)?.unwrap_or_default();
            let (tags, changed) = apply_change(stored, tag, saved)?;
            if changed {
                writer.set_setting(KEY, &tags)?;
            }
            Ok(tags)
        })?;
        Ok(Json(json!({ "tags": tags })))
    })
    .await
}

/// 按规范化键匹配增删与去重，写回时保留原收藏顺序，兼容旧格式收藏标签（如 `"artist : foo"`）。
fn apply_change(stored: Vec<String>, tag: String, saved: bool) -> Result<(Vec<String>, bool)> {
    let mut normalized = Vec::with_capacity(stored.len() + usize::from(saved));
    let mut seen = HashSet::with_capacity(stored.len() + 1);
    for raw in &stored {
        let key = normalize_tag(raw);
        if !key.is_empty() && seen.insert(key.clone()) {
            normalized.push(key);
        }
    }
    let present = seen.contains(&tag);
    if saved && !present {
        if normalized.len() >= LIMIT {
            return Err(Error::bad_request(format!("最多收藏 {LIMIT} 个标签")));
        }
        normalized.push(tag);
    } else if !saved && present {
        normalized.retain(|other| *other != tag);
    }
    let changed = normalized != stored;
    Ok((normalized, changed))
}

fn split_tag(raw: &str) -> (&str, &str) {
    let trimmed = raw.trim();
    match trimmed.split_once(':') {
        Some((ns, val)) => (ns.trim(), val.trim()),
        None => ("", trimmed),
    }
}

/// 和 `edit::parse_tag` / `Tag::full_name` 一致地规范化标签：去冒号两侧空白后整串转小写。
pub(crate) fn normalize_tag(raw: &str) -> String {
    let (ns, val) = split_tag(raw);
    if ns.is_empty() {
        val.to_lowercase()
    } else {
        format!("{ns}:{val}").to_lowercase()
    }
}

/// 搜索按小写匹配标签，收藏也存规范化的小写完整标签名，同一个标签只收藏一次。
fn valid_tag(raw: &str) -> Result<String> {
    let (ns, val) = split_tag(raw);
    if val.is_empty() {
        return Err(Error::bad_request("标签不能为空"));
    }
    let tag = if ns.is_empty() {
        val.to_lowercase()
    } else {
        format!("{ns}:{val}").to_lowercase()
    };
    if tag.chars().count() > TAG_LIMIT {
        return Err(Error::bad_request(format!("标签最多 {TAG_LIMIT} 个字")));
    }
    Ok(tag)
}

#[cfg(test)]
mod tests {
    use super::{LIMIT, apply_change, valid_tag};

    #[test]
    fn valid_tag_allows_trailing_colon_in_value_and_rejects_empty_value() {
        assert_eq!(valid_tag("title:Re:").unwrap(), "title:re:");
        assert_eq!(valid_tag(":Re:").unwrap(), "re:");
        assert_eq!(valid_tag(" artist : Foo ").unwrap(), "artist:foo");
        for bad in ["", "   ", ":", "artist:", "artist:   "] {
            assert!(valid_tag(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn legacy_saved_tags_dedup_and_delete_by_normalized_key() {
        let stored = vec![
            "genre:Action".into(),
            " artist : Foo ".into(),
            "artist:foo".into(),
            "series:One".into(),
        ];
        let (after_remove, changed) =
            apply_change(stored.clone(), valid_tag("artist:foo").unwrap(), false).unwrap();
        assert!(changed);
        assert_eq!(after_remove, vec!["genre:action", "series:one"]);

        let (after_add, changed) =
            apply_change(stored, valid_tag("artist:foo").unwrap(), true).unwrap();
        assert!(changed);
        assert_eq!(after_add, vec!["genre:action", "artist:foo", "series:one"]);

        let full: Vec<String> = (0..LIMIT).map(|i| format!("t:{i}")).collect();
        assert!(apply_change(full, "t:extra".into(), true).is_err());
    }
}
