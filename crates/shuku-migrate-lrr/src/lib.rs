//! 把 LANraragi 存在 Redis 里的元数据导入 Shuku 的 SQLite。
//!
//! 导入按文件路径把 LRR 记录对应到归档。已经扫描入库的归档直接写入，并移出自动在线元数据队列；
//! 还没扫描到的暂存起来，扫描新增那个路径时再套用，所以导入和扫描谁先谁后都可以。
//!
//! 可以反复运行，在单次写入事务内原子更新分类、Tankoubon 与暂存表，每次以 LRR 为准覆盖。
//! 注：因仅依赖 `shuku-store` 既有 `find_by_path` / `import_lrr_*` 接口，LRR 删除分类/合集或
//! 归档在 Shuku 内改路径后重跑不会自动删除废弃分组或按 `lrr_id` 跨路径重匹配。

mod redis_source;

use std::collections::{HashMap, HashSet};

pub use redis_source::RedisSource;
use shuku_store::{LrrArchive, LrrCategory, LrrPending, LrrTankoubon, Store, Tag};

const ONLINE_PROVIDERS: [&str; 3] = ["ehentai", "bangumi", "anilist"];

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

struct Record {
    path: String,
    archive: LrrArchive,
    progress: Option<(u32, i64)>,
}

/// 一本归档所属的分类和 Tankoubon，暂存时随元数据一起保存。
#[derive(Default)]
struct Memberships {
    cats: Vec<String>,
    tanks: Vec<(String, u32)>,
}

#[derive(Default)]
struct Coalesced<'a> {
    path: &'a str,
    archive: Option<&'a LrrArchive>,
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

/// `lrr_content_dir` 是 LRR 看到的内容目录。LRR 跑在 Docker 里时它和本机路径不同。
pub fn migrate(
    source: &mut impl Source,
    store: &mut Store,
    lrr_content_dir: &str,
) -> Result<Report> {
    if lrr_content_dir.trim().is_empty() {
        return Err(invalid(
            "--lrr-content-dir",
            "lrr_content_dir",
            lrr_content_dir.into(),
        ));
    }
    let prefix = lrr_content_dir.trim_end_matches('/');
    let mut report = Report::default();
    // 先把 LRR 的数据全部读进内存：暂存还没扫描到的归档时要带上它所属的分类和 Tankoubon。
    let mut records = read_archives(source, prefix, &mut report)?;
    records.sort_by(|a, b| a.archive.lrr_id.cmp(&b.archive.lrr_id));
    let categories = read_categories(source)?;
    let tankoubons = read_tankoubons(source)?;

    let mut memberships: HashMap<&str, Memberships> = HashMap::new();
    for category in &categories {
        for member in &category.members {
            memberships
                .entry(member)
                .or_default()
                .cats
                .push(category.value.lrr_id.clone());
        }
    }
    for tankoubon in &tankoubons {
        for (position, member) in (1_u32..).zip(&tankoubon.members) {
            memberships
                .entry(member)
                .or_default()
                .tanks
                .push((tankoubon.value.lrr_id.clone(), position));
        }
    }

    let known: HashSet<&str> = records.iter().map(|r| r.archive.lrr_id.as_str()).collect();
    for members in categories
        .iter()
        .map(|c| &c.members)
        .chain(tankoubons.iter().map(|t| &t.members))
    {
        report.missing_members += members
            .iter()
            .filter(|m| !known.contains(m.as_str()))
            .count();
    }
    report.categories = categories.len();
    report.tankoubons = tankoubons.len();

    let paths: HashMap<&str, &str> = records
        .iter()
        .map(|r| (r.archive.lrr_id.as_str(), r.path.as_str()))
        .collect();

    // 在单一写事务内先更新分类与 Tankoubon，再清空并立即重写暂存记录，
    // 消除清空与分批写入窗口期被在线扫描抢跑误入自动元数据队列或半途崩溃丢失暂存的竞态。
    let (archives, pending, undated) = store.write(|writer| -> Result<(usize, usize, usize)> {
        let mut path_ids: HashMap<&str, Option<i64>> = HashMap::new();
        for (&lrr_id, &path) in &paths {
            if !path_ids.contains_key(path) {
                path_ids.insert(path, writer.find_by_path(path)?);
            }
            let _ = lrr_id;
        }
        let id_of = |member: &str| {
            paths
                .get(member)
                .and_then(|p| path_ids.get(p).copied().flatten())
        };
        for c in &categories {
            let archives = c.members.iter().filter_map(|m| id_of(m)).collect();
            writer.import_lrr_category(&LrrCategory {
                archives,
                ..c.value.clone()
            })?;
        }
        for t in &tankoubons {
            let archives = (1_u32..)
                .zip(&t.members)
                .filter_map(|(pos, m)| id_of(m).map(|id| (id, pos)))
                .collect();
            writer.import_lrr_tankoubon(&LrrTankoubon {
                archives,
                ..t.value.clone()
            })?;
        }
        writer.clear_lrr_pending()?;

        let mut merged: Vec<Coalesced<'_>> = Vec::new();
        let mut by_path: HashMap<&str, usize> = HashMap::new();
        for record in &records {
            let idx = *by_path.entry(record.path.as_str()).or_insert_with(|| {
                let i = merged.len();
                merged.push(Coalesced {
                    path: record.path.as_str(),
                    ..Default::default()
                });
                i
            });
            let slot = &mut merged[idx];
            slot.archive = Some(&record.archive);
            if let Some(own) = memberships.get(record.archive.lrr_id.as_str()) {
                push_unique(&mut slot.cats, &own.cats);
                merge_tanks(&mut slot.tanks, &own.tanks);
            }
            if let Some((page, ts)) = record.progress {
                if slot
                    .progress
                    .is_none_or(|(ep, ets)| ts > ets || (ts == ets && page > ep))
                {
                    slot.progress = Some((page, ts));
                }
                slot.max_page = Some(slot.max_page.map_or(page, |m| m.max(page)));
            }
        }

        let (mut archives, mut pending, mut undated) = (0, 0, 0);
        for item in &merged {
            let archive = item.archive.unwrap();
            undated += usize::from(archive.date_added.is_none());
            if let Some(id) = path_ids.get(item.path).copied().flatten() {
                writer.import_lrr_archive_from(id, archive, Some(item.path))?;
                writer.write_lrr_progress(id, item.progress, item.max_page)?;
                writer.add_lrr_memberships(id, &item.cats, &item.tanks)?;
                for provider in ONLINE_PROVIDERS {
                    writer.dequeue_metadata(id, provider)?;
                }
                archives += 1;
            } else {
                writer.stage_lrr_pending(
                    item.path,
                    &LrrPending {
                        archive: archive.clone(),
                        progress: item.progress,
                        categories: item.cats.clone(),
                        tankoubons: item.tanks.clone(),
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

fn push_unique(dst: &mut Vec<String>, src: &[String]) {
    for item in src {
        if !dst.contains(item) {
            dst.push(item.clone());
        }
    }
}

fn merge_tanks(dst: &mut Vec<(String, u32)>, src: &[(String, u32)]) {
    for (id, pos) in src {
        if let Some(entry) = dst.iter_mut().find(|(existing, _)| existing == id) {
            entry.1 = entry.1.min(*pos);
        } else {
            dst.push((id.clone(), *pos));
        }
    }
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
            if !tag.value.chars().any(char::is_whitespace) && tag.value.chars().count() <= 2000 {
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
