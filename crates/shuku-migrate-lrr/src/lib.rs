//! 把 LANraragi 存在 Redis 里的元数据导入 Shuku 的 SQLite。
//!
//! 导入按文件路径把 LRR 记录对应到归档。已经扫描入库的归档直接写入，并移出自动在线元数据队列；
//! 还没扫描到的暂存起来，扫描新增那个路径时再套用，所以导入和扫描谁先谁后都可以。
//!
//! 可以反复运行，在单次写入事务内原子更新分类、Tankoubon 与暂存表，每次以 LRR 为准覆盖。
//! 注：因仅依赖 `shuku-store` 既有 `find_by_path` / `import_lrr_*` 接口，LRR 删除分类/合集或
//! 归档在 Shuku 内改路径后重跑不会自动删除废弃分组或按 `lrr_id` 跨路径重匹配。

mod redis_source;

use std::collections::{BTreeMap, HashMap};

pub use redis_source::RedisSource;
use shuku_store::{
    LrrArchive, LrrCategory, LrrPending, LrrTankoubon, Reader, SourceStatus, Store, Tag,
    is_placeholder_source, normalize_source_url,
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Redis(#[from] redis::RedisError),
    #[error(transparent)]
    Store(#[from] shuku_store::Error),
    #[error("LRR 记录 {key} 的字段 {field} 无效：{value}")]
    InvalidField {
        key: String,
        field: &'static str,
        value: String,
    },
}

pub type Result<T> = std::result::Result<T, Error>;

/// 导入用到的 Redis 读操作。
pub trait Source {
    /// 用 SCAN 列出匹配 glob 模式的键。
    fn scan(&mut self, pattern: &str) -> Result<Vec<Vec<u8>>>;
    fn hash(&mut self, key: &[u8]) -> Result<HashMap<String, Vec<u8>>>;
    /// 有序集合的全部成员及分值。
    fn sorted_set(&mut self, key: &[u8]) -> Result<Vec<(Vec<u8>, f64)>>;
}

#[derive(Debug, Default)]
pub struct Report {
    /// 直接写进已入库归档的记录数。
    pub archives: usize,
    /// 还没扫描到、暂存起来等扫描时套用的记录数。
    pub pending: usize,
    /// 路径不在 `lrr_content_dir` 下的 LRR 记录的 `file` 字段。
    pub unmatched: Vec<String>,
    /// 写入或暂存的记录里没有 date_added 标签的数量，这些归档用文件的修改时间作为加入时间。
    pub undated: usize,
    pub categories: usize,
    pub tankoubons: usize,
    /// 分类和 Tankoubon 里指向不存在的 LRR 记录的成员数。
    pub missing_members: usize,
}

/// Read-only preview of an LRR import: counts, source conflicts, and skip reasons.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MigrationPreview {
    pub matched_archives: usize,
    pub pending_archives: usize,
    pub unmatched_paths: usize,
    pub categories: usize,
    pub tankoubons: usize,
    pub missing_members: usize,
    pub primary_sources_to_set: usize,
    pub secondary_leads_to_add: usize,
    pub source_conflicts: usize,
    pub skipped_reasons: BTreeMap<String, usize>,
}

struct Record {
    path: String,
    archive: LrrArchive,
    progress: Option<(u32, i64)>,
}

struct Coalesced {
    path: String,
    archive: LrrArchive,
    cats: Vec<String>,
    tanks: Vec<(String, u32)>,
    progress: Option<(u32, i64)>,
    max_page: Option<u32>,
}

struct Group<T> {
    value: T,
    /// 按顺序排列的 LRR 归档 ID。
    members: Vec<String>,
}

struct Prepared {
    merged: Vec<Coalesced>,
    by_lrr: HashMap<String, usize>,
    categories: Vec<Group<LrrCategory>>,
    tankoubons: Vec<Group<LrrTankoubon>>,
    report: Report,
}

fn prepare_coalesced(source: &mut impl Source, lrr_content_dir: &str) -> Result<Prepared> {
    if lrr_content_dir.trim().is_empty() {
        return Err(invalid(
            "--lrr-content-dir",
            "lrr_content_dir",
            lrr_content_dir.into(),
        ));
    }
    let prefix = lrr_content_dir.trim_end_matches('/');
    let mut report = Report::default();
    let mut records = read_archives(source, prefix, &mut report)?;
    records.sort_by(|a, b| a.archive.lrr_id.cmp(&b.archive.lrr_id));
    let categories = read_categories(source)?;
    let tankoubons = read_tankoubons(source)?;

    report.categories = categories.len();
    report.tankoubons = tankoubons.len();

    // Coalesce duplicate-path records without letting import order silently drop real sources.
    let mut merged: Vec<Coalesced> = Vec::new();
    let mut by_path: HashMap<String, usize> = HashMap::new();
    let mut by_lrr: HashMap<String, usize> = HashMap::with_capacity(records.len());
    for record in records {
        let lrr_id = record.archive.lrr_id.clone();
        if let Some(&i) = by_path.get(&record.path) {
            by_lrr.insert(lrr_id, i);
            let item = &mut merged[i];
            let prev_source = item.archive.source_url.clone();
            let prev_source_tags: Vec<Tag> = item
                .archive
                .tags
                .iter()
                .filter(|t| shuku_store::source::is_source_tag_namespace(&t.namespace))
                .cloned()
                .collect();
            let next = record.archive;
            let mut combined = next;
            // Preserve earlier real source_url if incoming is absent/placeholder or differs;
            // retain distinct alternate sources as `source:` tags so zero provenance is lost.
            match (&prev_source, &combined.source_url) {
                (Some(prev), None) => combined.source_url = Some(prev.clone()),
                (Some(prev), Some(curr))
                    if !is_placeholder_source(prev) && is_placeholder_source(curr) =>
                {
                    combined.source_url = Some(prev.clone());
                }
                (Some(prev), Some(curr))
                    if !is_placeholder_source(prev)
                        && !is_placeholder_source(curr)
                        && normalize_source_url(prev).map(|n| n.canonical)
                            != normalize_source_url(curr).map(|n| n.canonical) =>
                {
                    let extra = Tag {
                        namespace: "source".into(),
                        value: curr.clone(),
                    };
                    if !combined
                        .tags
                        .iter()
                        .any(|t| t.full_name() == extra.full_name())
                    {
                        combined.tags.push(extra);
                    }
                    combined.source_url = Some(prev.clone());
                }
                _ => {}
            }
            for tag in prev_source_tags {
                if !combined
                    .tags
                    .iter()
                    .any(|t| t.full_name() == tag.full_name())
                {
                    combined.tags.push(tag);
                }
            }
            item.archive = combined;
            if let Some((page, ts)) = record.progress {
                if item.progress.is_none_or(|(p, t)| (ts, page) > (t, p)) {
                    item.progress = Some((page, ts));
                }
                item.max_page = Some(item.max_page.map_or(page, |m| m.max(page)));
            }
        } else {
            let i = merged.len();
            by_path.insert(record.path.clone(), i);
            by_lrr.insert(lrr_id, i);
            let max_page = record.progress.map(|(p, _)| p);
            merged.push(Coalesced {
                path: record.path,
                archive: record.archive,
                cats: Vec::new(),
                tanks: Vec::new(),
                progress: record.progress,
                max_page,
            });
        }
    }

    for category in &categories {
        for member in &category.members {
            let Some(&i) = by_lrr.get(member.as_str()) else {
                report.missing_members += 1;
                continue;
            };
            let cats = &mut merged[i].cats;
            if cats.last() != Some(&category.value.lrr_id) {
                cats.push(category.value.lrr_id.clone());
            }
        }
    }
    for tankoubon in &tankoubons {
        for (position, member) in (1_u32..).zip(&tankoubon.members) {
            let Some(&i) = by_lrr.get(member.as_str()) else {
                report.missing_members += 1;
                continue;
            };
            let tanks = &mut merged[i].tanks;
            if tanks
                .last()
                .is_none_or(|(id, _)| id != &tankoubon.value.lrr_id)
            {
                tanks.push((tankoubon.value.lrr_id.clone(), position));
            }
        }
    }

    Ok(Prepared {
        merged,
        by_lrr,
        categories,
        tankoubons,
        report,
    })
}

/// Read-only preview of migrating LRR records into an existing Shuku library.
/// Never writes to SQLite or modifies any archive, progress, or reviewed decision.
pub fn preview(
    source: &mut impl Source,
    reader: &Reader,
    lrr_content_dir: &str,
) -> Result<MigrationPreview> {
    let Prepared {
        merged,
        categories,
        tankoubons,
        report,
        ..
    } = prepare_coalesced(source, lrr_content_dir)?;
    let mut out = MigrationPreview {
        unmatched_paths: report.unmatched.len(),
        categories: categories.len(),
        tankoubons: tankoubons.len(),
        missing_members: report.missing_members,
        ..MigrationPreview::default()
    };
    let bump = |map: &mut BTreeMap<String, usize>, reason: &str| {
        *map.entry(reason.to_owned()).or_insert(0) += 1;
    };

    for item in &merged {
        let Some(id) = reader.find_by_path(&item.path)? else {
            out.pending_archives += 1;
            continue;
        };
        out.matched_archives += 1;
        let existing = reader.archive(id)?;
        let existing_sources = reader.archive_sources(id)?;
        let existing_url = existing
            .as_ref()
            .and_then(|a| a.metadata.source_url.as_deref());
        let existing_has_real_url =
            existing_url.is_some_and(|u| !u.trim().is_empty() && !is_placeholder_source(u));
        let has_reviewed = existing_sources
            .iter()
            .any(|s| s.status != SourceStatus::Unverified);

        if let Some(raw_lrr) = item.archive.source_url.as_deref() {
            if is_placeholder_source(raw_lrr) {
                bump(&mut out.skipped_reasons, "placeholder_nogalleryinehentai");
            } else if let Some(norm) = normalize_source_url(raw_lrr) {
                if let Some(found) = existing_sources
                    .iter()
                    .find(|s| s.url.as_deref() == Some(norm.canonical.as_str()))
                {
                    if found.status != SourceStatus::Unverified {
                        bump(&mut out.skipped_reasons, "preserved_reviewed_decision");
                    } else {
                        bump(&mut out.skipped_reasons, "already_tracked");
                    }
                } else if existing_has_real_url || has_reviewed {
                    out.secondary_leads_to_add += 1;
                    out.source_conflicts += 1;
                    bump(&mut out.skipped_reasons, "preserved_existing_primary");
                } else {
                    out.primary_sources_to_set += 1;
                }
            } else {
                bump(&mut out.skipped_reasons, "invalid_source_url");
            }
        }
        for tag in &item.archive.tags {
            if tag.namespace.eq_ignore_ascii_case("source") {
                if is_placeholder_source(&tag.value) {
                    bump(&mut out.skipped_reasons, "placeholder_nogalleryinehentai");
                } else if let Some(norm) = normalize_source_url(&tag.value) {
                    if let Some(found) = existing_sources
                        .iter()
                        .find(|s| s.url.as_deref() == Some(norm.canonical.as_str()))
                    {
                        if found.status != SourceStatus::Unverified {
                            bump(&mut out.skipped_reasons, "preserved_reviewed_decision");
                        } else {
                            bump(&mut out.skipped_reasons, "already_tracked");
                        }
                    } else {
                        out.secondary_leads_to_add += 1;
                    }
                } else {
                    bump(&mut out.skipped_reasons, "invalid_source_tag");
                }
            } else if tag.namespace.eq_ignore_ascii_case("gid")
                || tag.namespace.eq_ignore_ascii_case("eh_gid")
            {
                if let Some(gid) = shuku_store::parse_positive_gid(&tag.value) {
                    let g = gid.to_string();
                    if existing_sources
                        .iter()
                        .any(|s| s.external_id.as_deref() == Some(g.as_str()))
                    {
                        bump(&mut out.skipped_reasons, "already_tracked");
                    } else {
                        out.secondary_leads_to_add += 1;
                    }
                } else {
                    bump(&mut out.skipped_reasons, "invalid_source_tag");
                }
            }
        }
    }
    Ok(out)
}

/// `lrr_content_dir` 是 LRR 看到的内容目录。LRR 跑在 Docker 里时它和本机路径不同。
pub fn migrate(
    source: &mut impl Source,
    store: &mut Store,
    lrr_content_dir: &str,
) -> Result<Report> {
    let Prepared {
        merged,
        by_lrr,
        categories,
        tankoubons,
        mut report,
    } = prepare_coalesced(source, lrr_content_dir)?;

    // 匹配路径、更新分组与重建暂存必须在同一事务内，避免在线扫描抢先认领。
    let (archives, pending, undated) = store.write(|writer| -> Result<(usize, usize, usize)> {
        let ids = merged
            .iter()
            .map(|item| writer.find_by_path(&item.path))
            .collect::<shuku_store::Result<Vec<_>>>()?;
        let id_of = |member: &String| by_lrr.get(member.as_str()).and_then(|&i| ids[i]);
        for mut c in categories {
            c.value.archives = c.members.iter().filter_map(id_of).collect();
            writer.import_lrr_category(&c.value)?;
        }
        for mut t in tankoubons {
            t.value.archives = (1_u32..)
                .zip(&t.members)
                .filter_map(|(pos, m)| id_of(m).map(|id| (id, pos)))
                .collect();
            writer.import_lrr_tankoubon(&t.value)?;
        }
        writer.clear_lrr_pending()?;

        let (mut archives, mut pending, mut undated) = (0, 0, 0);
        for (item, id) in merged.into_iter().zip(ids) {
            let archive = &item.archive;
            undated += usize::from(archive.date_added.is_none());
            if let Some(id) = id {
                writer.import_lrr_archive_from(id, archive, Some(&item.path))?;
                if item.progress.is_some() {
                    writer.write_lrr_progress(id, item.progress, item.max_page)?;
                }
                archives += 1;
            } else {
                writer.stage_lrr_pending(
                    &item.path,
                    &LrrPending {
                        archive: archive.clone(),
                        progress: item.progress,
                        categories: item.cats,
                        tankoubons: item.tanks,
                        max_page: item.max_page,
                    },
                )?;
                pending += 1;
            }
        }
        Ok((archives, pending, undated))
    })?;
    report.archives = archives;
    report.pending = pending;
    report.undated = undated;
    Ok(report)
}

fn normalize_path(prefix: &str, file: &str) -> Option<String> {
    let rest = if prefix.is_empty() {
        file.strip_prefix('/')?
    } else {
        file.strip_prefix(prefix)?.strip_prefix('/')?
    };
    let mut parts = Vec::new();
    for seg in rest.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(seg),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn read_archives(
    source: &mut impl Source,
    prefix: &str,
    report: &mut Report,
) -> Result<Vec<Record>> {
    let mut records = Vec::new();
    for key in source.scan(&"?".repeat(40))? {
        let Ok(lrr_id) = String::from_utf8(key) else {
            continue;
        };
        if !lrr_id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            continue;
        }
        let fields = source.hash(lrr_id.as_bytes())?;
        // 扫描到读取之间键被删或非 hash 键（已跳过 WRONGTYPE）直接略过，不污染 unmatched。
        if fields.is_empty() {
            continue;
        }
        let file = text(&fields, "file");
        let Some(path) = normalize_path(prefix, &file) else {
            report.unmatched.push(file);
            continue;
        };
        records.push(Record {
            path,
            progress: progress(&lrr_id, &fields)?,
            archive: archive(&lrr_id, &fields)?,
        });
    }
    Ok(records)
}

fn read_categories(source: &mut impl Source) -> Result<Vec<Group<LrrCategory>>> {
    let mut categories = Vec::new();
    for key in source.scan("SET_*")? {
        let lrr_id = String::from_utf8_lossy(&key).into_owned();
        let fields = source.hash(&key)?;
        if fields.is_empty() {
            continue;
        }
        let search = text(&fields, "search");
        // 动态分类没有成员；静态分类缺少或为空 archives 视作空列表，避免删键/空字段中止迁移。
        let members: Vec<String> = if search.is_empty() {
            let raw = text(&fields, "archives");
            if raw.trim().is_empty() {
                Vec::new()
            } else {
                serde_json::from_str(&raw).map_err(|_| invalid(&lrr_id, "archives", raw))?
            }
        } else {
            Vec::new()
        };
        categories.push(Group {
            value: LrrCategory {
                name: text(&fields, "name"),
                search,
                pinned: text(&fields, "pinned") == "1",
                archives: Vec::new(),
                lrr_id,
            },
            members,
        });
    }
    Ok(categories)
}

fn read_tankoubons(source: &mut impl Source) -> Result<Vec<Group<LrrTankoubon>>> {
    let mut tankoubons = Vec::new();
    for key in source.scan("TANK_*")? {
        let items = source.sorted_set(&key)?;
        if items.is_empty() {
            continue;
        }
        let lrr_id = String::from_utf8_lossy(&key).into_owned();
        let mut tankoubon = LrrTankoubon {
            lrr_id,
            name: String::new(),
            summary: String::new(),
            tags: Vec::new(),
            archives: Vec::new(),
        };
        // 分值 0、-1、-2 是名字、摘要和标签，-3 是整套的阅读进度（Shuku 不保存）；
        // 分值从 1 开始的成员是归档 ID，分值就是顺序。
        let mut members = Vec::new();
        for (member, score) in items {
            let member = decode(&member);
            if score >= 1.0 {
                members.push((score, member));
            } else if let Some(name) = member.strip_prefix("name_") {
                tankoubon.name = name.into();
            } else if let Some(summary) = member.strip_prefix("summary_") {
                tankoubon.summary = summary.into();
            } else if let Some(tags) = member.strip_prefix("tags_") {
                tankoubon.tags = split_tags(tags)
                    .filter_map(parse_tag)
                    .filter(within_tag_limit)
                    .collect();
            }
        }
        members.sort_by(|a, b| a.0.total_cmp(&b.0));
        tankoubons.push(Group {
            value: tankoubon,
            members: members.into_iter().map(|(_, member)| member).collect(),
        });
    }
    Ok(tankoubons)
}

fn archive(lrr_id: &str, fields: &HashMap<String, Vec<u8>>) -> Result<LrrArchive> {
    let mut archive = LrrArchive {
        lrr_id: lrr_id.into(),
        title: text(fields, "title"),
        summary: text(fields, "summary"),
        date_added: None,
        source_url: None,
        is_new: text(fields, "isnew") == "true",
        tags: Vec::new(),
    };
    // LRR 把加入时间和来源存成标签。Shuku 把它们放进归档表的列，
    // 空值与空白被 parse_tag 过滤；重复出现的 source 标签保留为普通标签，不丢数据。
    for tag in split_tags(&text(fields, "tags")).filter_map(parse_tag) {
        if tag.namespace.eq_ignore_ascii_case("date_added") && archive.date_added.is_none() {
            let seconds = tag
                .value
                .parse()
                .map_err(|_| invalid(lrr_id, "tags", tag.value))?;
            archive.date_added = Some(seconds);
        } else if tag.namespace.eq_ignore_ascii_case("source") && archive.source_url.is_none() {
            let valid_url =
                !tag.value.chars().any(char::is_whitespace) && tag.value.chars().count() <= 2000;
            if valid_url {
                archive.source_url = Some(tag.value);
            }
        } else if within_tag_limit(&tag) {
            archive.tags.push(tag);
        }
    }
    Ok(archive)
}

/// LRR 的进度从 1 开始计，0 或空表示没读过；阅读时间是 Unix 秒。
fn progress(lrr_id: &str, fields: &HashMap<String, Vec<u8>>) -> Result<Option<(u32, i64)>> {
    let page = number(lrr_id, fields, "progress")?;
    if page == 0 {
        return Ok(None);
    }
    let page = page
        .checked_sub(1)
        .and_then(|zero_based| u32::try_from(zero_based).ok())
        .ok_or_else(|| invalid(lrr_id, "progress", page.to_string()))?;
    let seconds = number(lrr_id, fields, "lastreadtime")?;
    let millis = seconds
        .checked_mul(1000)
        .ok_or_else(|| invalid(lrr_id, "lastreadtime", seconds.to_string()))?;
    Ok(Some((page, millis)))
}

/// 缺失或为空的数值字段按 0 处理，与 LRR 自己读取时一致。
fn number(lrr_id: &str, fields: &HashMap<String, Vec<u8>>, field: &'static str) -> Result<i64> {
    let raw = text(fields, field);
    if raw.is_empty() {
        return Ok(0);
    }
    raw.parse().map_err(|_| invalid(lrr_id, field, raw))
}

fn split_tags(tags: &str) -> impl Iterator<Item = &str> {
    tags.split(',').map(str::trim).filter(|tag| !tag.is_empty())
}

fn parse_tag(tag: &str) -> Option<Tag> {
    let (ns, val) = tag.split_once(':').unwrap_or(("", tag));
    let (ns, val) = (ns.trim(), val.trim());
    let valid =
        !val.is_empty() && !ns.chars().any(char::is_control) && !val.chars().any(char::is_control);
    valid.then(|| Tag {
        namespace: ns.into(),
        value: val.into(),
    })
}

fn within_tag_limit(tag: &Tag) -> bool {
    tag.namespace.chars().count()
        + tag.value.chars().count()
        + usize::from(!tag.namespace.is_empty())
        <= 500
}

fn text(fields: &HashMap<String, Vec<u8>>, field: &str) -> String {
    fields
        .get(field)
        .map(|value| decode(value))
        .unwrap_or_default()
}

fn invalid(key: &str, field: &'static str, value: String) -> Error {
    Error::InvalidField {
        key: key.into(),
        field,
        value,
    }
}

/// 照搬 LRR 的 redis_decode：先按 UTF-8 解码，结果的每个字符都在 Latin-1 范围内时
/// 再当作字节解码一次，用来还原被重复编码过的数据。任何一步失败都保留上一步的结果。
fn decode(bytes: &[u8]) -> String {
    let once = match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        // Perl 解码失败时保留原始字节，每个字节就是一个字符。
        Err(_) => return bytes.iter().copied().map(char::from).collect(),
    };
    let narrow: Option<Vec<u8>> = once.chars().map(|ch| u8::try_from(ch).ok()).collect();
    narrow
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or(once)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn next(s: &mut u64) -> u64 {
        *s = s.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (*s ^ (*s >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    #[test]
    fn unit_properties_decode_progress_tags_paths() {
        let dbl = |s: &str| s.bytes().map(char::from).collect::<String>().into_bytes();
        assert_eq!(
            (decode(b"plain"), decode("漫画".as_bytes())),
            ("plain".into(), "漫画".into())
        );
        assert_eq!(
            (
                decode(&dbl("漫画")),
                decode("é".as_bytes()),
                decode(b"\xff")
            ),
            ("漫画".into(), "é".into(), "\u{ff}".into())
        );

        let mut s = 0x5eed_1234_u64;
        let alpha = ["a", "漫画", "é", "🦊", "\u{ff}", " ", "/", ":"];
        let edges = [
            i64::MIN,
            -1,
            0,
            1,
            1 << 32,
            (1 << 32) + 1,
            i64::MAX / 1000,
            i64::MAX / 1000 + 1,
            i64::MAX,
        ];
        let pieces = [
            "date_added: 1700000000",
            "source:",
            "source:  ",
            "source:https://a.org/1 https://b.org/2",
            "source: https://x.org/1 ",
            "artist:",
            "artist:Foo\nBar",
            "artist : Foo ",
            " 独立 ",
            " ",
        ];
        for _ in 0..200 {
            let raw: Vec<u8> = (0..16).map(|_| next(&mut s) as u8).collect();
            let utf8: String = (0..8)
                .map(|_| alpha[(next(&mut s) as usize) % alpha.len()])
                .collect();
            let _ = decode(&raw);
            assert_eq!(decode(&dbl(&utf8)), utf8);

            let p = if next(&mut s) & 1 == 0 {
                edges[(next(&mut s) as usize) % edges.len()]
            } else {
                next(&mut s) as i64
            };
            let t = if next(&mut s) & 1 == 0 {
                edges[(next(&mut s) as usize) % edges.len()]
            } else {
                next(&mut s) as i64
            };
            let f = HashMap::from([
                ("progress".into(), p.to_string().into_bytes()),
                ("lastreadtime".into(), t.to_string().into_bytes()),
            ]);
            match progress("k", &f) {
                Ok(v) if p == 0 => assert_eq!(v, None),
                Ok(v) => assert_eq!(v, Some(((p - 1) as u32, t * 1000))),
                Err(_) => assert!(!(0..=(1 << 32)).contains(&p) || t.checked_mul(1000).is_none()),
            }

            let raw_tags: String = (0..4)
                .map(|_| pieces[(next(&mut s) as usize) % pieces.len()])
                .collect::<Vec<_>>()
                .join(",");
            let parsed = archive(
                "k",
                &HashMap::from([("tags".into(), raw_tags.into_bytes())]),
            )
            .unwrap();
            assert!(
                parsed
                    .source_url
                    .as_deref()
                    .is_none_or(|u| !u.is_empty() && !u.chars().any(char::is_whitespace))
            );
            assert!(parsed.tags.iter().all(|g| !g.value.is_empty()
                && !g.namespace.chars().any(char::is_control)
                && !g.value.chars().any(char::is_control)
                && g.namespace == g.namespace.trim()
                && g.value == g.value.trim()));
        }
        assert_eq!(
            normalize_path("/c", "/c//sub/./a.zip").as_deref(),
            Some("sub/a.zip")
        );
        assert_eq!(
            normalize_path("/c", "/c/sub/../a.zip").as_deref(),
            Some("a.zip")
        );
        for bad in [
            "/c/../../etc/passwd",
            "/c/sub/../../x",
            "/c/",
            "/c/.",
            "/c2/a.zip",
        ] {
            assert_eq!(normalize_path("/c", bad), None, "{bad}");
        }
    }
}
