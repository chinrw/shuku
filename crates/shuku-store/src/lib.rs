//! Shuku 的 SQLite 存储层。

mod copies;
mod editions;
mod metadata;
mod models;
mod near_versions;
mod page_fingerprint;
mod pool;
mod reader;
pub mod source;
pub mod source_review;
mod store;

pub use editions::{
    CreateEditionGroupOutcome, EDITION_LABEL_LIMIT, EditionGroupRecord, EditionMemberRecord,
    MAX_EDITION_GROUP_MEMBERS, UpdateEditionGroupOutcome,
};
pub use models::{
    Archive, ArchiveDetail, ArchiveFileEntry, ArchiveMetadata, ArchivePreviewRecord,
    ArchiveTankoubonRef, BatchTagChangeSample, BatchTagRewriteReport, BrokenArchive, Category,
    CompressionMethod, DeviceToken, DuplicateFile, DuplicateGroup, DuplicatesCursor,
    DuplicatesPage, EditionGroup, FileSummary, Library, LibraryArchive, LibraryStats, LibraryTag,
    LrrArchive, LrrCategory, LrrPending, LrrTankoubon, MetadataCandidate, MissingArchive, Page,
    PreviewTargetState, Progress, ScanEntry, Series, Tag,
};
pub use near_versions::{
    NearVersionBucket, NearVersionClassification, NearVersionMemberRev, NearVersionPage,
    NearVersionReview, NearVersionReviewDecision, NearVersionReviewStatus,
    SaveNearVersionReviewOutcome, canonical_near_version_members_json, extract_languages,
    has_translated_tag, is_valid_near_version_signal,
};
pub use pool::{PooledReader, ReaderPool};
pub use reader::Reader;
pub use source::{
    ArchiveSourceRecord, CompactSourceRecord, LookupArchive, LrrArchiveSourceState,
    LrrExistingSource, LrrSourceImportPlan, NormalizedUrl, PLACEHOLDER_NO_EH, ParsedSourceInput,
    PathMatchKind, SOURCE_CONFLICT_REASONS, SourceEvidence, SourceEvidenceItem, SourceEvidenceKind,
    SourceKind, SourceLookupResult, SourceOrigin, SourceRole, SourceSite, SourceStatus,
    detect_source_conflicts, detect_source_record_conflicts, extract_archive_sources,
    is_placeholder_source, normalize_source_url, parse_conflict_reason, parse_positive_gid,
    parse_source_input, placeholder_source, preview_lrr_source_import, sanitize_source_url,
    validate_sanitized_text,
};
pub use source_review::{
    ArchiveAuditSeries, ArchiveSourceAuditData, ArchiveSourceAuditState, ArchiveSourceSnapshot,
    ArchiveSourceState, RedirectedArchiveId, RelatedArchiveSummary, SourceBatchResult,
    SourceMigrationPreview, SourceMigrationSample, SourceReviewAction, SourceReviewCounts,
    SourceReviewDiff, SourceReviewFilter, SourceReviewPage, SourceReviewResult,
};
pub use store::{Store, Writer};

use std::{
    path::Path,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use rusqlite::{Connection, TransactionBehavior};

/// 映射进内存的上限。bundled 的 SQLite 编译时把它限制在 0x7fff0000 字节，设得更大也只按这个值生效；
/// 30 万本的库约 550 MiB，远在上限之内。
const MMAP_SIZE: i64 = 0x7fff_0000;
/// 每个连接的页缓存，负数的单位是 KiB。
const CACHE_SIZE_KIB: i64 = 64 * 1024;
/// 另一个连接正在写时，等这么久再报 SQLITE_BUSY。服务端运行时迁移工具和测试会从别的连接写入。
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// 每项迁移先执行 SQL，再执行可选的 Rust 步骤。SQL 做不到的数据转换放在 Rust 步骤里。
type Migration = (&'static str, Option<fn(&Connection) -> Result<()>>);

const MIGRATIONS: &[Migration] = &[
    (include_str!("migrations/001_initial.sql"), None),
    (include_str!("migrations/002_lrr_ids.sql"), None),
    (
        include_str!("migrations/003_page_list.sql"),
        Some(store::pack_page_lists),
    ),
    (include_str!("migrations/004_lrr_pending.sql"), None),
    (include_str!("migrations/005_category_ids.sql"), None),
    (include_str!("migrations/006_broken_pages.sql"), None),
    (include_str!("migrations/007_settings.sql"), None),
    (include_str!("migrations/008_metadata_queue.sql"), None),
    (include_str!("migrations/009_series.sql"), None),
    (include_str!("migrations/010_metadata_sources.sql"), None),
    (include_str!("migrations/011_device_tokens.sql"), None),
    (include_str!("migrations/012_progress_finished.sql"), None),
    (include_str!("migrations/013_missing.sql"), None),
    (include_str!("migrations/014_archive_copies.sql"), None),
    (include_str!("migrations/015_page_fingerprint.sql"), None),
    (include_str!("migrations/016_rescan_required.sql"), None),
    (include_str!("migrations/017_perf_indexes.sql"), None),
    (
        include_str!("migrations/018_library.sql"),
        Some(upgrade_metadata_queue),
    ),
    (
        include_str!("migrations/019_source_lookup.sql"),
        Some(source::rebuild_source_index_legacy),
    ),
    (
        include_str!("migrations/020_archive_sources.sql"),
        Some(source::backfill_archive_sources),
    ),
    (
        include_str!("migrations/021_near_version_reviews.sql"),
        None,
    ),
    (include_str!("migrations/022_edition_groups.sql"), None),
    (include_str!("migrations/023_page_animated.sql"), None),
    (
        include_str!("migrations/024_edition_groups_autoincrement_and_source_indexes.sql"),
        None,
    ),
];

fn upgrade_metadata_queue(connection: &Connection) -> Result<()> {
    // 早期 v17 只加了索引，尚没有入队版本号。新版 v17 的版本和序列都要原样保留。
    if !connection.column_exists(None, "metadata_queue", "version")? {
        connection.execute_batch(
            "ALTER TABLE metadata_queue ADD COLUMN version INTEGER NOT NULL DEFAULT 0;
             CREATE TABLE metadata_queue_seq (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 next INTEGER NOT NULL
             );
             INSERT INTO metadata_queue_seq (id, next) VALUES (1, 1);",
        )?;
    }
    connection.execute(
        "ALTER TABLE metadata_queue ADD COLUMN manual INTEGER NOT NULL DEFAULT 0",
        [],
    )?;
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error("数据库版本 {found} 比当前程序支持的 {supported} 新")]
    UnsupportedVersion { found: i64, supported: i64 },
    #[error("数据库版本 {found} 与当前程序的 {supported} 不一致，需要先由读写连接完成迁移")]
    VersionMismatch { found: i64, supported: i64 },
    #[error("归档 {0} 不存在")]
    ArchiveNotFound(i64),
    #[error("分类 {0} 不存在")]
    CategoryNotFound(i64),
    #[error("分类 {0} 是动态分类，成员由它的搜索语句决定")]
    DynamicCategory(i64),
    #[error("分类 {0} 不能在静态分类和动态分类之间转换")]
    CategoryKindChange(i64),
    #[error("标签 {0} 不存在")]
    TagNotFound(String),
    #[error("edition group {0} not found")]
    EditionGroupNotFound(i64),
    #[error("{0}")]
    InvalidEditionGroup(String),
    #[error("{0}")]
    InvalidSourceReview(String),
    #[error("{0}")]
    SourceConflict(String),
    #[error("分页快照已变化，请不带 cursor 从头重新分页")]
    StaleCursor,
    #[error("SQLite 已经回滚了整个事务")]
    TransactionAborted,
    #[error("页面清单编码错误：{0}")]
    PageList(#[from] postcard::Error),
    #[error("设置 {key} 的值无法解析：{source}")]
    Setting {
        key: String,
        #[source]
        source: serde_json::Error,
    },
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// 判断是否为 SQLite 写锁竞争导致的 `SQLITE_BUSY`。
    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            Self::Sqlite(rusqlite::Error::SqliteFailure(err, _))
                if err.code == rusqlite::ErrorCode::DatabaseBusy
        )
    }
}

/// 进程里打开和关闭数据库连接一个一个来。bundled 的 SQLite 3.51 在 unix VFS 里有一处锁顺序
/// 颠倒：关闭 WAL 连接时 `unixLock` 先拿文件的 `pLockMutex` 再拿全局的 `unixBigLock`
/// （经 `unixIsSharingShmNode`），而打开同一个文件时 `findReusableFd` 先拿全局锁再拿
/// `pLockMutex`。两个线程同时关闭和打开同一个库就互相等死，测试里重开数据库时偶尔卡住。
/// 打开和关闭都很少，串行化没有代价。
static LIFECYCLE: Mutex<()> = Mutex::new(());

pub(crate) fn lifecycle() -> MutexGuard<'static, ()> {
    LIFECYCLE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 打开并迁移数据库。Store 还没有读取分类和 Tankoubon 的接口，测试用它直接查表。
/// `:memory:` 可用于测试；SQLite 内存库的日志模式仍为 `memory`。
pub fn open_connection(path: impl AsRef<Path>) -> Result<Connection> {
    let _lifecycle = lifecycle();
    let mut connection = Connection::open(path)?;
    connection.pragma_update(None, "journal_mode", "WAL")?;
    connection.pragma_update(None, "synchronous", "NORMAL")?;
    connection.pragma_update(None, "foreign_keys", "ON")?;
    configure(&connection)?;
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i64 = transaction.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let supported = MIGRATIONS.len() as i64;
    if version > supported {
        return Err(Error::UnsupportedVersion {
            found: version,
            supported,
        });
    }
    for (index, (sql, step)) in MIGRATIONS.iter().enumerate().skip(version as usize) {
        transaction.execute_batch(sql)?;
        if let Some(step) = step {
            step(&transaction)?;
        }
        transaction.pragma_update(None, "user_version", (index + 1) as i64)?;
    }
    transaction.commit()?;
    Ok(connection)
}

/// 读写连接和只读连接共用的性能设置。在 30 万本的合成库上，mmap 让 8 线程并发取列表
/// 从每秒约 1900 次升到 2 万次，冷启动读出全部记录从 3.4 s 降到 1.4 s。
fn configure(connection: &Connection) -> Result<()> {
    connection.pragma_update(None, "mmap_size", MMAP_SIZE)?;
    connection.pragma_update(None, "cache_size", -CACHE_SIZE_KIB)?;
    connection.busy_timeout(BUSY_TIMEOUT)?;
    connection.set_prepared_statement_cache_capacity(64);
    Ok(())
}

#[inline]
pub(crate) fn exec(conn: &Connection, sql: &str, p: impl rusqlite::Params) -> Result<usize> {
    Ok(conn.prepare_cached(sql)?.execute(p)?)
}

#[inline]
pub(crate) fn query_one<T>(
    conn: &Connection,
    sql: &str,
    p: impl rusqlite::Params,
    f: impl FnOnce(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> Result<T> {
    Ok(conn.prepare_cached(sql)?.query_row(p, f)?)
}

#[inline]
pub(crate) fn query_opt<T>(
    conn: &Connection,
    sql: &str,
    p: impl rusqlite::Params,
    f: impl FnOnce(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> Result<Option<T>> {
    use rusqlite::OptionalExtension;
    Ok(conn.prepare_cached(sql)?.query_row(p, f).optional()?)
}

pub(crate) const SQL_IN_CHUNK: usize = 400;

/// Build a comma-separated placeholder list (`"?,?,..."`) of length `n`.
pub(crate) fn sql_placeholders(n: usize) -> String {
    debug_assert!(n > 0);
    let mut s = String::with_capacity(n * 2 - 1);
    for i in 0..n {
        if i > 0 {
            s.push(',');
        }
        s.push('?');
    }
    s
}

/// Execute a variable-length `IN (...)` query in bounded `chunk_size` batches using `prepare`
/// instead of `prepare_cached` so varying slice lengths never evict fixed hot statements from
/// the 64-slot statement cache.
pub(crate) fn query_chunks<T: rusqlite::ToSql>(
    conn: &Connection,
    items: &[T],
    chunk_size: usize,
    build_sql: impl Fn(&str) -> String,
    mut on_row: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<()>,
) -> Result<()> {
    for chunk in items.chunks(chunk_size.max(1)) {
        let placeholders = sql_placeholders(chunk.len());
        let sql = build_sql(&placeholders);
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
        while let Some(r) = rows.next()? {
            on_row(r)?;
        }
    }
    Ok(())
}

#[inline]
pub(crate) fn query_vec<T>(
    conn: &Connection,
    sql: &str,
    p: impl rusqlite::Params,
    f: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    Ok(conn
        .prepare_cached(sql)?
        .query_map(p, f)?
        .collect::<rusqlite::Result<_>>()?)
}
