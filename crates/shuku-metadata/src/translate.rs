//! 用 EhTagTranslation 项目的 `db.text.json` 把 E-Hentai 的英文标签译成中文，
//! 代替 LRR 的 ETagCN 插件。命名空间按 `frontMatters.name` 译，值按同一命名空间下的条目译。

use crate::Result;
use serde::Deserialize;
use shuku_store::Tag;
use std::collections::HashMap;

/// 载入后的翻译表，键都是小写。
#[derive(Debug, Default)]
pub struct Translations {
    namespaces: HashMap<String, Namespace>,
}

#[derive(Debug)]
struct Namespace {
    name: String,
    values: HashMap<String, String>,
}

#[derive(Deserialize)]
struct Database {
    data: Vec<NamespaceEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NamespaceEntry {
    namespace: String,
    front_matters: NameEntry,
    #[serde(default)]
    data: HashMap<String, NameEntry>,
}

#[derive(Deserialize)]
struct NameEntry {
    name: String,
}

impl Translations {
    pub fn from_json(bytes: &[u8]) -> Result<Self> {
        let database: Database = serde_json::from_slice(bytes)?;
        let namespaces = database
            .data
            .into_iter()
            .filter_map(|entry| {
                let key = entry.namespace.trim().to_lowercase();
                let values = entry
                    .data
                    .into_iter()
                    .filter_map(|(k, v)| {
                        let (k, v) = (k.trim().to_lowercase(), v.name.trim());
                        (!k.is_empty() && !v.is_empty()).then(|| (k, v.to_owned()))
                    })
                    .collect();
                (!key.is_empty()).then(|| {
                    (
                        key,
                        Namespace {
                            name: entry.front_matters.name.trim().to_owned(),
                            values,
                        },
                    )
                })
            })
            .collect();
        Ok(Self { namespaces })
    }

    /// 能译的值的总数，控制台用来确认数据库载入了。
    pub fn len(&self) -> usize {
        self.namespaces.values().map(|ns| ns.values.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 没有命名空间的标签不译：E-Hentai 的标签都带命名空间。
    pub fn translate(&self, tag: &Tag) -> Tag {
        let Some(ns) = self.namespaces.get(&tag.namespace.trim().to_lowercase()) else {
            return tag.clone();
        };
        let value = ns
            .values
            .get(&tag.value.trim().to_lowercase())
            .cloned()
            .unwrap_or_else(|| tag.value.clone());
        let namespace = if ns.name.is_empty() {
            tag.namespace.clone()
        } else {
            ns.name.clone()
        };
        Tag { namespace, value }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::tag;

    const DATABASE: &str = r#"{"head":{},"version":6,"data":[
        {"namespace":"rows","frontMatters":{"name":"行名","key":"rows"},"data":{"female":{"name":"女性","intro":""}}},
        {"namespace":" female ","frontMatters":{"name":"女性","key":"female"},"data":{" big breasts ":{"name":"巨乳","intro":"","links":""}}},
        {"namespace":"reclass","frontMatters":{"name":"重新分类"},"data":{"doujinshi":{"name":"同人志"}}}
    ]}"#;

    #[test]
    fn known_namespaces_and_values_are_translated() {
        let tr = Translations::from_json(DATABASE.as_bytes()).unwrap();
        assert_eq!(tr.len(), 3);
        for ((ns, val), (ens, eval)) in [
            (("female", "Big Breasts"), ("女性", "巨乳")),
            (("reclass", "doujinshi"), ("重新分类", "同人志")),
            (("female", "unknown"), ("女性", "unknown")),
            (("uploader", "someone"), ("uploader", "someone")),
            (("", "plain"), ("", "plain")),
        ] {
            assert_eq!(tr.translate(&tag(ns, val)), tag(ens, eval));
        }
        assert!(Translations::from_json(b"{}").is_err());
        assert!(Translations::from_json(b"not json").is_err());
    }
}
