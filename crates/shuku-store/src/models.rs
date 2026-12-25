use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use shuku_index::ArchiveRecord;

use rusqlite::types::{Assign, FromSql, FromSqlError, FromSqlResult, ToSql, ValueRef};

/// 扫描只需文件身份，不加载标签、进度和页面清单。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanEntry {
    pub rescan_required: bool,
    pub series_id: Option<i64>,
    pub copy_stamp: Option<i64>,
    pub content_hash: Option<String>,
    pub id: i64,
    pub path: String,
    pub file_size: u64,
    pub mtime: i64,
    pub quick_hash: String,
    pub missing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveMetadata {
    /// 相对内容目录的路径。
    pub path: String,
    pub title: String,
    pub summary: String,
    pub file_size: u64,
    /// Unix 秒。
    pub mtime: i64,
    pub quick_hash: String,
    pub content_hash: Option<String>,
    /// Unix 秒，与 shuku-index 的时间单位相同。
    pub date_added: i64,
    pub source_url: Option<String>,
    pub is_new: bool,
    pub lrr_id: Option<String>,
}

/// LRR 导入时覆盖的元数据。文件信息和页面清单由扫描维护，导入不改动它们。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LrrArchive {
    pub lrr_id: String,
    pub title: String,
    pub summary: String,
    /// 为 `None` 时用文件的修改时间。扫描时间对从 LRR 迁移来的整个书库都是同一天，
    /// 按最新加入排序时这些书会全挤在最前面。
    pub date_added: Option<i64>,
    pub source_url: Option<String>,
    pub is_new: bool,
    pub tags: Vec<Tag>,
}

/// 导入时还没扫描到的归档，扫描新增它时由 [`crate::Writer::apply_lrr_pending`] 套用。
/// 用 postcard 按字段顺序编码存进数据库；末尾可选扩展字段需在读取端兼容旧编码或加迁移。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LrrPending {
    pub archive: LrrArchive,
    /// 从 0 开始的页码和 Unix 毫秒的阅读时间。
    pub progress: Option<(u32, i64)>,
    /// 所属静态分类的 LRR ID。
    pub categories: Vec<String>,
    /// 所属 Tankoubon 的 LRR ID 和在其中的位置。
    pub tankoubons: Vec<(String, u32)>,
    /// 同路径多条 LRR 记录中见过的最高页码（从 0 开始），用于在重读回前页时保留已读完状态。
    #[serde(default)]
    pub max_page: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LrrCategory {
    pub lrr_id: String,
    pub name: String,
    /// 非空表示动态分类，此时 `archives` 为空。
    pub search: String,
    pub pinned: bool,
    pub archives: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LrrTankoubon {
    pub lrr_id: String,
    pub name: String,
    pub summary: String,
    pub tags: Vec<Tag>,
    /// 归档 ID 和它在 LRR 里的位置（从 1 开始）。还没扫描到的成员不在这里，
    /// 扫描到时按同一个位置补进来，所以位置可以不连续。
    pub archives: Vec<(i64, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Archive {
    /// 已通过完整指纹确认的其他文件，路径和修改时间都独立于主文件。
    pub copies: Vec<(String, i64, Option<i64>)>,
    pub copy_stamp: Option<i64>,
    pub id: i64,
    /// 图片缓存代次。首尾采样指纹相同并不保证页面内容相同。
    pub image_revision: i64,
    pub missing: bool,
    pub metadata: ArchiveMetadata,
    pub page_count: u32,
    pub tags: Vec<Tag>,
    pub progress: Option<Progress>,
}

/// Complete single-archive detail payload loaded atomically from one WAL snapshot (INV-S4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveDetail {
    pub archive: Archive,
    pub categories: Vec<i64>,
    pub source_snapshot: crate::ArchiveSourceSnapshot,
    pub edition_group: Option<crate::EditionGroupRecord>,
    pub series: Option<Series>,
}

/// 搜索快照的原料，见 [`crate::Reader::library`]。
#[derive(Debug, Clone, PartialEq)]
pub struct Library {
    /// 按小写完整名排序，[`LibraryArchive::tags`] 是这里的下标。
    pub tags: Vec<LibraryTag>,
    /// 按 ID 升序。
    pub archives: Vec<LibraryArchive>,
    pub progress: HashMap<i64, Progress>,
    /// 按置顶在前、再按名字排序。
    pub categories: Vec<Category>,
    /// 至少有两卷的系列，按 ID 升序。
    pub series: Vec<Series>,
    /// Visible edition groups (`>= 2` non-missing members), ordered by ID ascending.
    pub edition_groups: Vec<EditionGroup>,
}

/// Parallel edition group of the same work in the in-memory library snapshot (`>= 2` visible members).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditionGroup {
    pub id: i64,
    pub primary_id: i64,
    /// Visible (`missing = 0`) member archive IDs ordered by `(sort_order ASC, archive_id ASC)`.
    pub members: Vec<i64>,
}

/// 一部按卷出版的作品。只有一卷的系列不当作系列显示：扫描按文件名归组，
/// 单独一本名字里带 “Vol.2” 的同人志不该显示成系列。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Series {
    pub id: i64,
    pub name: String,
    /// 各卷的归档 ID，按卷号、再按 ID 排列。
    pub volumes: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Category {
    pub id: i64,
    pub name: String,
    /// 非空表示动态分类：成员是这条搜索语句的结果，`archives` 为空。
    pub search: String,
    pub pinned: bool,
    /// 静态分类的成员，按 ID 升序。
    pub archives: Vec<i64>,
}

impl Library {
    /// 为系列内各卷分配保平局的稠密序号：卷号相等时名次相同，让索引层按标题自然序破平局（INV-I5）。
    fn series_ranks(&self) -> HashMap<i64, u32> {
        let mut ranks = HashMap::new();
        for series in &self.series {
            let (mut rank, mut prev) = (0u32, None::<f64>);
            for &id in &series.volumes {
                let vol = self
                    .archives
                    .binary_search_by_key(&id, |a| a.id)
                    .ok()
                    .and_then(|i| self.archives[i].series)
                    .map(|(_, v)| v);
                if let (Some(p), Some(v)) = (prev, vol)
                    && v.total_cmp(&p).is_ne()
                {
                    rank += 1;
                }
                prev = vol;
                ranks.insert(id, rank);
            }
        }
        ranks
    }

    fn edition_memberships(&self) -> HashMap<i64, (i64, bool)> {
        let mut map = HashMap::new();
        for group in &self.edition_groups {
            for &id in &group.members {
                map.insert(id, (group.id, id == group.primary_id));
            }
        }
        map
    }

    /// 构建 [`shuku_index::Index`] 用的记录，标签用小写完整名。
    pub fn index_records(&self) -> impl Iterator<Item = ArchiveRecord> + '_ {
        let ranks = self.series_ranks();
        let editions = self.edition_memberships();
        self.archives.iter().map(move |a| ArchiveRecord {
            id: a.id,
            title: a.title.clone(),
            date_added: a.date_added,
            tags: a
                .tags
                .iter()
                .map(|&p| self.tags[p as usize].full.clone())
                .collect(),
            page_count: a.page_count,
            is_new: a.is_new,
            has_source: a.has_source(),
            series: a.series.and_then(|(s, _)| Some((s, *ranks.get(&a.id)?))),
            edition_group: editions.get(&a.id).copied(),
        })
    }

    /// 直接从词表与紧凑下标构建 [`shuku_index::Index`]，省去按本复制标签字符串。
    pub fn build_index(&self) -> std::result::Result<shuku_index::Index, shuku_index::BuildError> {
        let ranks = self.series_ranks();
        let editions = self.edition_memberships();
        let tags: Vec<&str> = self.tags.iter().map(|e| e.full.as_str()).collect();
        let dense: Vec<_> = self
            .archives
            .iter()
            .map(|a| shuku_index::DenseArchive {
                id: a.id,
                title: &a.title,
                date_added: a.date_added,
                tags: &a.tags,
                page_count: a.page_count,
                is_new: a.is_new,
                has_source: a.has_source(),
                series: a.series.and_then(|(s, _)| Some((s, *ranks.get(&a.id)?))),
                edition_group: editions.get(&a.id).copied(),
            })
            .collect();
        shuku_index::Index::build_from_dense(&tags, &dense)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryTag {
    pub tag: Tag,
    /// 小写完整名，`namespace:value` 或没有命名空间时的 `value`。
    pub full: String,
}

/// 列表页需要的元数据。快速指纹和图片代次共同决定封面 URL。
#[derive(Debug, Clone, PartialEq)]
pub struct LibraryArchive {
    pub id: i64,
    pub title: String,
    pub page_count: u32,
    pub quick_hash: String,
    pub image_revision: i64,
    pub is_new: bool,
    /// Unix 秒。
    pub date_added: i64,
    pub source_url: Option<String>,
    /// [`Library::tags`] 的下标，升序，也就是按小写完整名排序，与 [`Archive::tags`] 一致。
    pub tags: Vec<u32>,
    /// 所属系列的 ID 和卷号，只有一卷的系列不算。卷号是系列里的排序位置，可以有小数
    /// （`第10.2話`），番外等附加篇在正篇后面，见服务端的 `series` 模块。
    pub series: Option<(i64, f64)>,
}

impl LibraryArchive {
    fn has_source(&self) -> bool {
        self.source_url
            .as_deref()
            .is_some_and(|url| !url.trim().is_empty() && !crate::source::is_placeholder_source(url))
    }
}

/// 见 [`crate::Reader::stats`]。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryStats {
    pub archives: u64,
    pub pages: u64,
    pub bytes: u64,
    /// 已经算出完整指纹的归档数。
    pub hashed: u64,
    /// 从 LRR 导入过元数据的归档数。
    pub lrr_imported: u64,
    pub with_progress: u64,
    /// 暂存着、等扫描到时套用的 LRR 记录数。
    pub lrr_pending: u64,
    /// 有坏页的归档数。
    pub with_broken_pages: u64,
    pub missing: u64,
    pub categories: u64,
    pub tankoubons: u64,
}

#[derive(Debug, Serialize)]
pub struct FileSummary {
    pub path: String,
    pub file_size: u64,
    pub copy_count: u64,
}

/// Paginated archive file listing (library-relative paths only, primary + copies).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ArchiveFileEntry {
    pub id: i64,
    pub title: String,
    pub path: String,
    pub copies: Vec<String>,
    pub file_size: u64,
    pub mtime: i64,
    pub page_count: u32,
    pub quick_hash: String,
    pub content_hash: Option<String>,
    pub image_revision: i64,
    pub missing: bool,
    pub rescan_required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ArchiveTankoubonRef {
    pub id: i64,
    pub name: String,
    pub position: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ArchivePreviewRecord {
    pub archive: Archive,
    pub pages: Vec<Page>,
    pub categories: Vec<(i64, String)>,
    pub tankoubons: Vec<ArchiveTankoubonRef>,
    pub series: Option<(i64, String, Option<f64>)>,
    pub rescan_required: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PreviewTargetState {
    Found(Box<ArchivePreviewRecord>),
    Redirected(i64),
    NotFound,
}

#[derive(Debug, Serialize)]
pub struct MissingArchive {
    pub id: i64,
    pub path: String,
    pub title: String,
}

/// 有坏页的归档，见 [`crate::Reader::broken_archives`]。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokenArchive {
    pub id: i64,
    pub path: String,
    pub title: String,
    /// 坏页的条目名，按页序。
    pub pages: Vec<String>,
}

/// 见 [`crate::Reader::duplicates`]。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateFile {
    pub content_hash: String,
    pub id: i64,
    pub path: String,
    pub title: String,
    pub file_size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateGroup {
    pub content_hash: String,
    pub pending: bool,
    pub files: Vec<DuplicateFile>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicatesCursor {
    pub version: String,
    pub pending: bool,
    pub content_hash: String,
}

impl DuplicatesCursor {
    pub fn encode(&self) -> String {
        format!(
            "{}:{}:{}",
            self.version,
            u8::from(self.pending),
            self.content_hash
        )
    }

    pub fn decode(raw: &str) -> Option<Self> {
        let mut parts = raw.splitn(3, ':');
        let version = parts.next()?;
        let pending_raw = parts.next()?;
        let hash = parts.next()?;
        if version.len() != 32
            || !version.bytes().all(|b| b.is_ascii_hexdigit())
            || hash.is_empty()
            || hash.chars().any(char::is_control)
        {
            return None;
        }
        let pending = match pending_raw {
            "0" => false,
            "1" => true,
            _ => return None,
        };
        Some(Self {
            version: version.to_ascii_lowercase(),
            pending,
            content_hash: hash.to_owned(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicatesPage {
    pub total: u64,
    pub version: String,
    pub groups: Vec<DuplicateGroup>,
    pub next_cursor: Option<String>,
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tag {
    pub namespace: String,
    pub value: String,
}

impl Tag {
    /// 把去重键写入 `buf`：ASCII 路径零额外分配；非 ASCII 对完整 `"ns:val"` 一次性 `to_lowercase()`，
    /// 保持希腊词尾 `Σ`（如 `ΑΣ:A` → `ασ:a`）等上下文大小写折叠与旧库及搜索一致。
    pub(crate) fn write_full_name(&self, buf: &mut String) {
        buf.clear();
        if self.namespace.is_ascii() && self.value.is_ascii() {
            buf.reserve(self.namespace.len() + self.value.len() + 1);
            if !self.namespace.is_empty() {
                for b in self.namespace.bytes() {
                    buf.push(b.to_ascii_lowercase() as char);
                }
                buf.push(':');
            }
            for b in self.value.bytes() {
                buf.push(b.to_ascii_lowercase() as char);
            }
            return;
        }
        if !self.namespace.is_empty() {
            buf.push_str(&self.namespace);
            buf.push(':');
        }
        buf.push_str(&self.value);
        let lower = buf.to_lowercase();
        *buf = lower;
    }

    /// 标签表的去重键，包括命名空间，统一转为小写。
    pub fn full_name(&self) -> String {
        let mut buf = String::with_capacity(self.namespace.len() + self.value.len() + 1);
        self.write_full_name(&mut buf);
        buf
    }

    /// 保留大小写的显示名：`namespace:value` 或无命名空间时的 `value`。
    pub fn display_name(&self) -> String {
        if self.namespace.is_empty() {
            self.value.clone()
        } else {
            format!("{}:{}", self.namespace, self.value)
        }
    }
}

/// 批量标签改写报告里的单个变更样例。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BatchTagChangeSample {
    pub from: String,
    pub to: String,
    pub count: u64,
}

/// 批量标签改写（干跑预览或原子应用）的结果汇总。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BatchTagRewriteReport {
    pub dry_run: bool,
    pub tags_matched: u64,
    pub archives_affected: u64,
    pub tags_merged: u64,
    pub sample: Vec<BatchTagChangeSample>,
}

#[cfg(test)]
mod tests {
    use super::Tag;

    #[test]
    fn full_name_matches_whole_string_unicode_lowercase() {
        let tag = Tag {
            namespace: "ΑΣ".into(),
            value: "A".into(),
        };
        assert_eq!(tag.full_name(), "ΑΣ:A".to_lowercase());
        assert_eq!(tag.full_name(), "ασ:a");
        let bare = Tag {
            namespace: String::new(),
            value: "ΧΑΟΣ".into(),
        };
        assert_eq!(bare.full_name(), "χαος");
    }

    #[test]
    fn set_animated_bit_canonicalizes_and_is_idempotent() {
        use super::{is_animated_bit, set_animated_bit};

        let b0 = set_animated_bit(None, 0).unwrap();
        assert_eq!(b0, vec![0b0000_0001]);
        assert!(is_animated_bit(Some(&b0), 0));
        assert!(!is_animated_bit(Some(&b0), 1));
        assert_eq!(set_animated_bit(Some(b0.clone()), 0), None);

        let b7 = set_animated_bit(Some(b0), 7).unwrap();
        assert_eq!(b7, vec![0b1000_0001]);

        let b11 = set_animated_bit(Some(b7), 11).unwrap();
        assert_eq!(b11, vec![0b1000_0001, 0b0000_1000]);
        assert!(is_animated_bit(Some(&b11), 0));
        assert!(is_animated_bit(Some(&b11), 7));
        assert!(is_animated_bit(Some(&b11), 11));
        assert!(!is_animated_bit(Some(&b11), 8));
        assert_eq!(set_animated_bit(Some(b11), 11), None);

        // Non-canonical trailing zeros are trimmed when mutating an existing bitmap.
        let trimmed = set_animated_bit(Some(vec![0b0000_0001, 0, 0]), 2).unwrap();
        assert_eq!(trimmed, vec![0b0000_0101]);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub page: u32,
    /// 客户端翻页时间，单位为 Unix 毫秒。
    pub client_time: i64,
    /// 服务端接受上报的时间，单位为 Unix 毫秒。
    pub updated_at: i64,
    /// 读到过最后一页。之后重读到前面也保持为真，见迁移 012。
    pub finished: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompressionMethod {
    Stored,
    Deflate,
}

impl ToSql for CompressionMethod {
    fn to_sql(&self, target: Assign<'_>) -> rusqlite::Result<()> {
        target.assign_transient_text(match self {
            Self::Stored => "stored",
            Self::Deflate => "deflate",
        })
    }
}

impl FromSql for CompressionMethod {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        match value.as_str()? {
            "stored" => Ok(Self::Stored),
            "deflate" => Ok(Self::Deflate),
            method => Err(FromSqlError::Other(
                format!("不支持的压缩方式：{method}").into(),
            )),
        }
    }
}

/// 页面在清单中的下标就是从 0 开始的 page_no。宽和高为 0 表示读不出尺寸的坏页。
/// `page_list.pages` 保存前 7 个字段的 postcard 编码，`animated` 单独存放在 `page_list.animated` 位图列。
///
/// NOTE: `#[serde(default)]` on `animated` only applies to self-describing formats (such as JSON),
/// NOT to positional `postcard` wire encoding. Always persist `page_list.pages` through
/// [`PageListWire`] and decode through [`StoredPage`] so the 7-field binary layout stays stable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page {
    pub entry_name: String,
    pub data_offset: u64,
    pub compressed_size: u64,
    pub size: u64,
    pub method: CompressionMethod,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub animated: bool,
}

#[derive(Serialize)]
struct StoredPageRef<'a> {
    entry_name: &'a str,
    data_offset: u64,
    compressed_size: u64,
    size: u64,
    method: CompressionMethod,
    width: u32,
    height: u32,
}

impl<'a> From<&'a Page> for StoredPageRef<'a> {
    fn from(p: &'a Page) -> Self {
        Self {
            entry_name: &p.entry_name,
            data_offset: p.data_offset,
            compressed_size: p.compressed_size,
            size: p.size,
            method: p.method,
            width: p.width,
            height: p.height,
        }
    }
}

pub(crate) struct PageListWire<'a>(pub(crate) &'a [Page]);

impl Serialize for PageListWire<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(StoredPageRef::from))
    }
}

#[derive(Deserialize)]
pub(crate) struct StoredPage {
    pub(crate) entry_name: String,
    pub(crate) data_offset: u64,
    pub(crate) compressed_size: u64,
    pub(crate) size: u64,
    pub(crate) method: CompressionMethod,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

/// Canonical LSB-first animated bitmap (`None` when all pages are static, no trailing zero bytes).
pub(crate) fn encode_animated_bitmap(pages: &[Page]) -> Option<Vec<u8>> {
    let last_animated = pages.iter().rposition(|p| p.animated)?;
    let mut bits = vec![0_u8; last_animated / 8 + 1];
    for (i, page) in pages.iter().enumerate() {
        if page.animated {
            bits[i / 8] |= 1 << (i % 8);
        }
    }
    Some(bits)
}

pub(crate) fn is_animated_bit(bitmap: Option<&[u8]>, index: usize) -> bool {
    bitmap
        .and_then(|bytes| bytes.get(index / 8))
        .is_some_and(|&byte| (byte >> (index % 8)) & 1 != 0)
}

/// Set bit `index` in a canonical LSB-first animated bitmap.
/// Returns `None` if the bit is already set; otherwise returns the updated canonical bytes
/// (with no trailing zero bytes).
pub(crate) fn set_animated_bit(bitmap: Option<Vec<u8>>, index: usize) -> Option<Vec<u8>> {
    if is_animated_bit(bitmap.as_deref(), index) {
        return None;
    }
    let byte_idx = index / 8;
    let mut bits = bitmap.unwrap_or_default();
    if bits.len() <= byte_idx {
        bits.resize(byte_idx + 1, 0);
    }
    bits[byte_idx] |= 1_u8 << (index % 8);
    while bits.last() == Some(&0) {
        bits.pop();
    }
    Some(bits)
}

/// 在线来源查到、等人或 agent 确认的结果，见 `metadata_candidate` 表。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetadataCandidate {
    pub archive_id: i64,
    pub provider: String,
    /// 服务端写入的 JSON，存储层不解析。
    pub found: String,
    /// Unix 毫秒。
    pub fetched_at: i64,
}

/// 一个设备令牌，不含令牌本身。时间都是 Unix 毫秒。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceToken {
    pub id: i64,
    pub name: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
}
