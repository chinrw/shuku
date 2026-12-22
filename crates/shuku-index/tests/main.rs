mod suite {
    pub mod parser;
    pub mod prop;
    pub mod properties;
    pub mod random;
    pub mod search;
}

use shuku_index::{ArchiveRecord, DenseArchive, Index, Query, TagCount, Term};
use std::collections::HashMap;

pub fn record(id: i64, title: &str, date_added: i64, tags: &[&str]) -> ArchiveRecord {
    ArchiveRecord {
        id,
        title: title.to_string(),
        date_added,
        tags: tags.iter().map(|t| t.to_string()).collect(),
        ..Default::default()
    }
}

pub fn tagged(id: i64, tags: &[&str]) -> ArchiveRecord {
    record(id, &format!("title {id}"), id, tags)
}

pub fn volume(id: i64, title: &str, tags: &[&str], series: i64, volume: u32) -> ArchiveRecord {
    ArchiveRecord {
        series: Some((series, volume)),
        ..record(id, title, id, tags)
    }
}

pub fn sample_library() -> Index {
    Index::build(vec![
        record(
            1,
            "魔法少女 Vol.10",
            300,
            &["language:japanese", "female:glasses", "artist:alpha"],
        ),
        record(
            2,
            "魔法少女 Vol.2",
            100,
            &["language:japanese", "artist:alpha"],
        ),
        record(
            3,
            "Summer Diary",
            200,
            &["language:chinese", "female:glasses", "artist:beta"],
        ),
        record(
            4,
            "妹妹的秘密",
            400,
            &["language:chinese", "female:ponytail", "artist:alpha2"],
        ),
        record(5, "Rainy Day", 500, &["language:english"]),
    ])
    .unwrap()
}

pub fn query(include: Vec<Term>) -> Query {
    Query {
        include,
        ..Query::default()
    }
}

pub fn counts(pairs: &[(&str, u64)]) -> Vec<TagCount> {
    pairs
        .iter()
        .map(|&(tag, count)| TagCount {
            tag: tag.to_string(),
            count,
        })
        .collect()
}

/// 由 `ArchiveRecord` 构造含未引用标签的词表视图并走 `Index::build_from_dense`。
pub fn build_dense_from_records(records: &[ArchiveRecord]) -> Index {
    let mut vocab: Vec<String> = vec!["unused:ghost".into()];
    let mut pos: HashMap<&str, u32> = HashMap::new();
    let tag_ids: Vec<Vec<u32>> = records
        .iter()
        .map(|r| {
            r.tags
                .iter()
                .map(|t| {
                    *pos.entry(t.as_str()).or_insert_with(|| {
                        let id = vocab.len() as u32;
                        vocab.push(t.clone());
                        id
                    })
                })
                .collect()
        })
        .collect();
    let views: Vec<DenseArchive<'_>> = records
        .iter()
        .zip(&tag_ids)
        .map(|(r, t)| DenseArchive {
            id: r.id,
            title: &r.title,
            date_added: r.date_added,
            tags: t,
            page_count: r.page_count,
            is_new: r.is_new,
            has_source: r.has_source,
            series: r.series,
            edition_group: r.edition_group,
        })
        .collect();
    Index::build_from_dense(&vocab, &views).unwrap()
}
