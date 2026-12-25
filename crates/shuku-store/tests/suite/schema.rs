use super::prop::{metadata, pages};
use rusqlite::{Connection, params};
use shuku_store::{Error, Store, open_connection};

const CURRENT_VERSION: i64 = 24;
const MIGRATIONS: [&str; 23] = [
    include_str!("../../src/migrations/001_initial.sql"),
    include_str!("../../src/migrations/002_lrr_ids.sql"),
    concat!(
        include_str!("../../src/migrations/003_page_list.sql"),
        "DROP TABLE page;"
    ),
    include_str!("../../src/migrations/004_lrr_pending.sql"),
    include_str!("../../src/migrations/005_category_ids.sql"),
    include_str!("../../src/migrations/006_broken_pages.sql"),
    include_str!("../../src/migrations/007_settings.sql"),
    include_str!("../../src/migrations/008_metadata_queue.sql"),
    include_str!("../../src/migrations/009_series.sql"),
    include_str!("../../src/migrations/010_metadata_sources.sql"),
    include_str!("../../src/migrations/011_device_tokens.sql"),
    include_str!("../../src/migrations/012_progress_finished.sql"),
    include_str!("../../src/migrations/013_missing.sql"),
    include_str!("../../src/migrations/014_archive_copies.sql"),
    include_str!("../../src/migrations/015_page_fingerprint.sql"),
    include_str!("../../src/migrations/016_rescan_required.sql"),
    include_str!("../../src/migrations/017_perf_indexes.sql"),
    concat!(
        include_str!("../../src/migrations/018_library.sql"),
        "ALTER TABLE metadata_queue ADD COLUMN manual INTEGER NOT NULL DEFAULT 0;"
    ),
    include_str!("../../src/migrations/019_source_lookup.sql"),
    include_str!("../../src/migrations/020_archive_sources.sql"),
    include_str!("../../src/migrations/021_near_version_reviews.sql"),
    include_str!("../../src/migrations/022_edition_groups.sql"),
    include_str!("../../src/migrations/023_page_animated.sql"),
];

fn apply_up_to(conn: &Connection, version: usize) {
    let tx = conn.unchecked_transaction().unwrap();
    for sql in &MIGRATIONS[..version] {
        tx.execute_batch(sql).unwrap();
    }
    tx.pragma_update(None, "user_version", version as i64)
        .unwrap();
    tx.commit().unwrap();
}

fn scalar<T: rusqlite::types::FromSql>(conn: &Connection, sql: &str) -> T {
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn pragma_i64(conn: &Connection, name: &str) -> i64 {
    conn.pragma_query_value(None, name, |r| r.get(0)).unwrap()
}

#[test]
fn rejects_newer_versions_and_rolls_back_failed_migrations() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shuku.sqlite");
    for version in [CURRENT_VERSION + 1, CURRENT_VERSION + 2] {
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "user_version", version).unwrap();
        let err = open_connection(&path);
        assert!(matches!(err, Err(Error::UnsupportedVersion { found, .. }) if found == version));
        assert_eq!(pragma_i64(&conn, "user_version"), version);
    }

    let bad = dir.path().join("bad.sqlite");
    let conn = Connection::open(&bad).unwrap();
    let sql = "CREATE TABLE tag (sentinel TEXT); INSERT INTO tag VALUES ('保留');";
    conn.execute_batch(sql).unwrap();
    assert!(open_connection(&bad).is_err());
    assert_eq!(pragma_i64(&conn, "user_version"), 0);
    let q = "SELECT count(*) FROM sqlite_schema WHERE name='archive'";
    assert_eq!(scalar::<i64>(&conn, q), 0);
    assert_eq!(scalar::<String>(&conn, "SELECT sentinel FROM tag"), "保留");
}

#[test]
fn opens_configured_database_and_preserves_data_when_reopened() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shuku.sqlite");
    let conn = open_connection(&path).unwrap();
    assert_eq!(pragma_i64(&conn, "user_version"), CURRENT_VERSION);
    assert_eq!(pragma_i64(&conn, "synchronous"), 1);
    assert_eq!(pragma_i64(&conn, "foreign_keys"), 1);
    assert_eq!(pragma_i64(&conn, "mmap_size"), 0x7fff_0000);
    assert_eq!(pragma_i64(&conn, "cache_size"), -65536);
    let mode: String = conn
        .pragma_query_value(None, "journal_mode", |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");

    let sql = "SELECT name FROM sqlite_schema WHERE type='table' AND name!='sqlite_sequence' ORDER BY name";
    let mut stmt = conn.prepare(sql).unwrap();
    let tables: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    let expected = [
        "archive",
        "archive_copy",
        "archive_redirect",
        "archive_source",
        "archive_source_evidence",
        "archive_source_index",
        "archive_tag",
        "category",
        "category_archive",
        "device_token",
        "edition_group_member",
        "edition_groups",
        "lrr_pending",
        "metadata_candidate",
        "metadata_queue",
        "metadata_queue_seq",
        "near_version_reviews",
        "page_list",
        "progress",
        "series",
        "setting",
        "tag",
        "tankoubon",
        "tankoubon_archive",
        "tankoubon_tag",
    ];
    assert_eq!(tables, expected);
    let wr_sql = "SELECT wr FROM pragma_table_list WHERE name='archive_tag'";
    assert_eq!(scalar::<i64>(&conn, wr_sql), 1);
    let idx_sql = "SELECT count(*) FROM pragma_index_list('archive_tag') AS idx
                   WHERE (SELECT group_concat(name,',') FROM pragma_index_info(idx.name))='archive_id,tag_id'";
    assert_eq!(scalar::<i64>(&conn, idx_sql), 1);

    conn.execute_batch(
        "INSERT INTO category (name, search, pinned) VALUES ('收藏', '', 1);
         INSERT INTO tankoubon (name, summary) VALUES ('系列', '简介');
         INSERT INTO tag (namespace, value, full) VALUES ('Artist', 'Alpha', 'artist:alpha');
         INSERT INTO tankoubon_tag (tankoubon_id, tag_id) VALUES (1, 1);",
    )
    .unwrap();
    assert!(
        conn.execute("INSERT INTO archive_tag VALUES (1, 999)", [])
            .is_err()
    );
    drop(stmt);
    drop(conn);

    let reopened = open_connection(&path).unwrap();
    assert_eq!(
        scalar::<String>(&reopened, "SELECT name FROM category"),
        "收藏"
    );
    let dup = "INSERT INTO tag (namespace, value, full) VALUES ('artist', 'alpha', 'artist:alpha')";
    assert!(reopened.execute(dup, []).is_err());
}

#[test]
fn migrations_pack_pages_keep_categories_and_upgrade_queue() {
    let dir = tempfile::tempdir().unwrap();

    let p2 = dir.path().join("v2.sqlite");
    let conn = Connection::open(&p2).unwrap();
    apply_up_to(&conn, 2);
    let mut ids = Vec::new();
    for (p, count) in [("with-pages.cbz", 2), ("empty.cbz", 0)] {
        let a = metadata(p);
        let sql = "INSERT INTO archive (path,title,summary,file_size,mtime,quick_hash,page_count,date_added,is_new)
                   VALUES (?1,?2,'',?3,?4,?5,?6,?7,1)";
        let args = params![
            a.path,
            a.title,
            a.file_size,
            a.mtime,
            a.quick_hash,
            count,
            a.date_added
        ];
        conn.execute(sql, args).unwrap();
        ids.push(conn.last_insert_rowid());
    }
    for (no, p) in pages().iter().enumerate().rev() {
        let sql = "INSERT INTO page VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)";
        let args = params![
            ids[0],
            no as i64,
            p.entry_name,
            p.data_offset,
            p.compressed_size,
            p.size,
            p.method,
            p.width,
            p.height
        ];
        conn.execute(sql, args).unwrap();
    }
    drop(conn);
    let store = Store::open(&p2).unwrap();
    assert_eq!(store.pages(ids[0]).unwrap(), pages());
    assert!(store.pages(ids[1]).unwrap().is_empty());
    let conn = open_connection(&p2).unwrap();
    assert_eq!(scalar::<i64>(&conn, "SELECT count(*) FROM page_list"), 2);
    let q = "SELECT count(*) FROM sqlite_schema WHERE name='page'";
    assert_eq!(scalar::<i64>(&conn, q), 0);

    let p4 = dir.path().join("v4.sqlite");
    let conn = Connection::open(&p4).unwrap();
    apply_up_to(&conn, 4);
    conn.execute_batch(
        "INSERT INTO archive (path,title,summary,page_count,file_size,mtime,quick_hash,content_hash,is_new,date_added,source_url)
             VALUES ('a.cbz','A','',1,1,0,'h',NULL,0,0,NULL);
         INSERT INTO category (id,name,search,pinned,lrr_id)
             VALUES (1,'收藏','',1,'SET_1'),(2,'动态','artist:a',0,NULL);
         INSERT INTO category_archive VALUES (1,1);",
    ).unwrap();
    drop(conn);
    let mut store = Store::open(&p4).unwrap();
    let cats = store.categories().unwrap();
    let got: Vec<_> = cats
        .iter()
        .map(|c| (c.id, c.name.as_str(), c.archives.clone()))
        .collect();
    assert_eq!(got, [(1, "收藏", vec![1]), (2, "动态", vec![])]);
    store.write(|w| w.delete_category(2)).unwrap();
    assert_eq!(
        store
            .write(|w| w.create_category("新的", "", false))
            .unwrap(),
        3
    );
    drop(store);
    let conn = open_connection(&p4).unwrap();
    conn.execute("DELETE FROM archive WHERE id = 1", [])
        .unwrap();
    assert_eq!(
        scalar::<i64>(&conn, "SELECT count(*) FROM category_archive"),
        0
    );

    let p11 = dir.path().join("v11.sqlite");
    let conn = Connection::open(&p11).unwrap();
    apply_up_to(&conn, 11);
    conn.execute_batch(
        "INSERT INTO archive (id,path,title,summary,page_count,file_size,mtime,quick_hash,content_hash,is_new,date_added,source_url)
             VALUES (1,'a.cbz','A','',3,1,0,'h',NULL,0,0,NULL),(2,'b.cbz','B','',3,1,0,'h',NULL,0,0,NULL);
         INSERT INTO progress (archive_id,page,client_time,updated_at) VALUES (1,2,1,1),(2,1,1,1);",
    ).unwrap();
    drop(conn);
    let mut store = Store::open(&p11).unwrap();
    let fin = |s: &Store, id| s.archive(id).unwrap().unwrap().progress.unwrap().finished;
    assert_eq!((fin(&store, 1), fin(&store, 2)), (true, false));
    assert!(store.write_progress(1, 0, 2).unwrap() && fin(&store, 1));
    assert!(store.write_progress(2, 2, 2).unwrap() && fin(&store, 2));
    assert!(!store.write_progress(2, 0, 1).unwrap() && fin(&store, 2));

    let p16 = dir.path().join("v16.sqlite");
    let conn = Connection::open(&p16).unwrap();
    apply_up_to(&conn, 16);
    // 在 v16 旧库里插入 0 页归档的非法进度与超页数进度，以及待迁移队列项，验证迁移 017 行为。
    conn.execute(
        "INSERT INTO archive (id,path,title,summary,page_count,file_size,mtime,quick_hash,content_hash,date_added,is_new)
         VALUES (1,'empty.cbz','空','',0,10,1,'q1',NULL,1,0),(2,'short.cbz','短','',3,10,1,'q2','same_hash',1,0)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO progress (archive_id,page,client_time,updated_at,finished)
         VALUES (1,0,10,10,1),(2,9,20,20,0)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO metadata_queue (archive_id, provider) VALUES (2, 'ehentai')",
        [],
    )
    .unwrap();
    drop(conn);
    let upgraded = open_connection(&p16).unwrap();
    assert_eq!(pragma_i64(&upgraded, "user_version"), CURRENT_VERSION);
    let repaired: Vec<(i64, u32, i64)> = upgraded
        .prepare("SELECT archive_id, page, finished FROM progress ORDER BY archive_id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(repaired, [(2, 2, 1)]);
    drop(upgraded);

    // 验证 v16 升级后 A(id=2) 队列项版本为 0，清空并入队 B 后把 B 合并到 A，
    // 新转移到 A 的队列项分配递增版本号（>0），旧在途 worker 传 version=0 不得误出队。
    let mut upgraded_store = Store::open(&p16).unwrap();
    assert_eq!(
        upgraded_store
            .next_queued_metadata_entry("ehentai")
            .unwrap(),
        Some((2, 0))
    );
    let copy_b = upgraded_store
        .write(|w| {
            w.clear_metadata_queue(Some("ehentai"))?;
            w.queue_metadata(2, "bangumi")?;
            let mut b_meta = metadata("copy_b.cbz");
            b_meta.content_hash = Some("same_hash".into());
            let b = w.save_archive(None, &b_meta, &pages())?;
            w.queue_metadata(b, "ehentai")?;
            w.queue_metadata(b, "bangumi")?;
            Ok::<_, shuku_store::Error>(b)
        })
        .unwrap();
    let (_, bangumi_before) = upgraded_store
        .next_queued_metadata_entry("bangumi")
        .unwrap()
        .unwrap();
    assert!(
        upgraded_store
            .write(|w| w.merge_copy(2, copy_b, "same_hash", Some(1), Some(2), false))
            .unwrap()
    );
    let (aid, merged_v) = upgraded_store
        .next_queued_metadata_entry("ehentai")
        .unwrap()
        .unwrap();
    assert_eq!(aid, 2);
    assert!(merged_v > 0, "合并后不得复用默认版本 0");
    assert!(
        !upgraded_store
            .write(|w| w.dequeue_metadata_version(2, "ehentai", 0))
            .unwrap(),
        "旧版本 0 不得消费合并后的新队列项"
    );
    assert_eq!(
        upgraded_store
            .next_queued_metadata_entry("ehentai")
            .unwrap(),
        Some((2, merged_v))
    );
    assert_eq!(
        upgraded_store
            .next_queued_metadata_entry("bangumi")
            .unwrap(),
        Some((2, bangumi_before)),
        "目标已有队列项应保留原版本号"
    );
    assert!(
        upgraded_store
            .write(|w| w.dequeue_metadata_version(2, "ehentai", merged_v))
            .unwrap()
    );
    drop(upgraded_store);
    let upgraded = open_connection(&p16).unwrap();
    let cases = [
        (
            "SELECT id FROM archive WHERE content_hash IS NULL AND id>0 ORDER BY id LIMIT 10",
            "archive_missing_content_hash",
        ),
        (
            "SELECT id,path,title FROM archive WHERE broken_pages>0 ORDER BY path LIMIT 10",
            "archive_broken",
        ),
        (
            "SELECT min(a.id),b.id FROM archive b JOIN archive a ON a.content_hash=b.content_hash AND a.id<b.id WHERE b.auto_copy=1 AND b.lrr_id IS NULL AND b.content_hash IS NOT NULL GROUP BY b.id ORDER BY b.id",
            "archive_auto_copy",
        ),
        (
            "SELECT id FROM archive WHERE missing=0 AND page_fingerprint IS NULL AND content_hash IS NOT NULL AND id>0 ORDER BY id LIMIT 10",
            "archive_by_pages",
        ),
        (
            "SELECT category_id FROM category_archive WHERE archive_id=1 ORDER BY category_id",
            "category_archive_archive",
        ),
        (
            "SELECT 1 FROM tankoubon_tag WHERE tag_id=1",
            "tankoubon_tag_by_tag",
        ),
        (
            "SELECT key, archive_id, origin FROM archive_source_index WHERE kind='eh_gid' AND key IN ('123','456')",
            "archive_source_index",
        ),
        (
            "SELECT archive_id, kind, key, origin FROM archive_source_index WHERE archive_id IN (1, 2)",
            "archive_source_index_by_archive",
        ),
        (
            "SELECT id, site, kind, canonical_key FROM archive_source WHERE archive_id IN (1, 2)",
            "archive_source_by_archive",
        ),
        (
            "SELECT DISTINCT archive_id FROM archive_source WHERE status = 'unverified' AND is_primary = 0 AND archive_id > 0",
            "archive_source_needs_review",
        ),
        (
            "SELECT DISTINCT archive_id FROM archive_source WHERE status != 'unverified' AND status = 'confirmed' AND archive_id > 0",
            "archive_source_reviewed_by_status",
        ),
        (
            "SELECT DISTINCT s.archive_id FROM archive_source s WHERE s.status != 'unverified' AND s.status = 'confirmed' AND s.archive_id > 0 AND EXISTS (SELECT 1 FROM archive_source o WHERE o.archive_id = s.archive_id AND o.id != s.id AND o.status != 'rejected' AND (o.status = 'unverified' OR (s.role = 'current_version' AND o.role = 'current_version' AND o.site = s.site))) ORDER BY s.archive_id",
            "archive_source_reviewed_by_status",
        ),
        (
            "SELECT id FROM archive WHERE lower(trim(source_url)) = 'nogalleryinehentai' AND id > 0",
            "archive_placeholder_source",
        ),
        (
            "SELECT id, kind FROM archive_source_evidence WHERE source_id IN (1, 2)",
            "archive_source_evidence_by_source",
        ),
        (
            "SELECT archive_id, label, sort_order FROM edition_group_member WHERE group_id = 1 ORDER BY sort_order, archive_id",
            "idx_edition_group_member_group",
        ),
        (
            "SELECT id FROM edition_groups WHERE primary_archive_id = 1",
            "idx_edition_groups_primary",
        ),
    ];
    for (sql, index) in cases {
        let mut stmt = upgraded
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap();
        let plans: Vec<String> = stmt
            .query_map([], |r| r.get(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(
            plans.iter().any(|p| p.contains(index)),
            "未命中索引 {index}：{plans:?}"
        );
    }
}

#[test]
fn both_v17_schemas_upgrade_without_losing_queue_versions_or_used_tags() {
    for early in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v17.sqlite");
        let conn = Connection::open(&path).unwrap();
        apply_up_to(&conn, 17);
        if early {
            // 还原 b588713 的 v17：分类反查索引重复，队列没有 version 和序列表。
            conn.execute_batch(
                "CREATE INDEX category_archive_by_archive ON category_archive(archive_id, category_id);
                 ALTER TABLE metadata_queue DROP COLUMN version;
                 DROP TABLE metadata_queue_seq;",
            ).unwrap();
        }
        conn.execute_batch(
            "WITH books(id,n) AS (VALUES (1,0),(2,3),(3,4),(4,5))
             INSERT INTO archive(id,path,title,summary,page_count,file_size,mtime,quick_hash,date_added,is_new)
             SELECT id,id||'.zip','书','',n,10,1,'q',1,0 FROM books;
             INSERT INTO progress(archive_id,page,client_time,updated_at,finished)
             VALUES (1,0,10,10,1),(2,9,20,20,0),(3,-1,30,30,0),(4,4,40,40,0);
             INSERT INTO archive_redirect(old_id,archive_id) VALUES (10,2);
             INSERT INTO metadata_queue(archive_id,provider) VALUES (2,'anilist');
             INSERT INTO tag(id,namespace,value,full) VALUES (1,'','a','a'),(2,'','b','b'),(3,'','c','c');
             INSERT INTO archive_tag(tag_id,archive_id) VALUES (1,2);
             INSERT INTO tankoubon(id,name,summary) VALUES (1,'合集','');
             INSERT INTO tankoubon_tag(tankoubon_id,tag_id) VALUES (1,2);",
        ).unwrap();
        if !early {
            conn.execute_batch(
                "UPDATE metadata_queue SET version=37;
                 UPDATE metadata_queue_seq SET next=49;",
            )
            .unwrap();
        }
        drop(conn);

        let mut db = Store::open(&path).unwrap();
        let version = if early { 0 } else { 37 };
        assert_eq!(
            db.next_queued_metadata_entry("anilist").unwrap(),
            Some((2, version))
        );
        let progress = db.progress().unwrap();
        assert_eq!(progress.len(), 3);
        for (id, page, finished) in [(2, 2, true), (3, 0, false), (4, 4, false)] {
            assert_eq!(
                (progress[&id].page, progress[&id].finished),
                (page, finished)
            );
        }
        let conn = open_connection(&path).unwrap();
        assert_eq!(pragma_i64(&conn, "user_version"), CURRENT_VERSION);
        assert_eq!(
            scalar::<i64>(
                &conn,
                "SELECT count(*) FROM sqlite_schema WHERE name='category_archive_by_archive'"
            ),
            0
        );
        assert_eq!(scalar::<i64>(&conn, "SELECT manual FROM metadata_queue"), 0);
        assert_eq!(
            scalar::<String>(
                &conn,
                "SELECT group_concat(full) FROM (SELECT full FROM tag ORDER BY full)"
            ),
            "a,b"
        );
        assert!(scalar::<bool>(
            &conn,
            "SELECT old_image_revision = 0 AND target_image_revision IS NULL FROM archive_redirect"
        ));
        assert_eq!(
            scalar::<i64>(&conn, "SELECT max(image_revision) FROM archive"),
            0
        );
        db.write(|w| w.queue_metadata(2, "bangumi")).unwrap();
        assert_eq!(
            db.next_queued_metadata_entry("bangumi").unwrap(),
            Some((2, if early { 2 } else { 50 }))
        );
    }
}

#[test]
fn device_tokens_are_found_by_hash_touched_and_revoked() {
    let mut store = Store::open(":memory:").unwrap();
    let (first, second) = store
        .write(|w| {
            let a = w.create_device_token("手机", "aa", 1)?;
            let b = w.create_device_token("agent", "bb", 2)?;
            Ok::<_, Error>((a, b))
        })
        .unwrap();
    assert!(
        store
            .write(|w| w.create_device_token("重复", "aa", 3))
            .is_err()
    );
    store.write(|w| w.touch_device_token(first, 10)).unwrap();
    let found = store.device_token_by_hash("aa").unwrap().unwrap();
    assert_eq!(
        (found.id, found.name.as_str(), found.last_used_at),
        (first, "手机", Some(10))
    );
    assert!(store.write(|w| w.delete_device_token(first)).unwrap());
    assert!(!store.write(|w| w.delete_device_token(first)).unwrap());
    assert_eq!(store.device_token_by_hash("aa").unwrap(), None);
    let ids: Vec<i64> = store
        .device_tokens()
        .unwrap()
        .iter()
        .map(|t| t.id)
        .collect();
    assert_eq!(ids, [second]);
}

#[test]
fn migration_019_to_020_backfills_sources_safely_and_idempotently() {
    use shuku_store::{ArchiveSourceState, SourceRole, SourceStatus};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v19.sqlite");
    let conn = Connection::open(&path).unwrap();
    apply_up_to(&conn, 19);
    conn.execute_batch(
        "INSERT INTO archive (id, path, title, summary, page_count, file_size, mtime, quick_hash, date_added, source_url, is_new)
         VALUES
             (1, 'real.cbz', 'Real', '', 10, 100, 1, 'q1', 1, 'exhentai.org/g/123/testa/', 0),
             (2, 'marker.cbz', 'Marker', '', 10, 100, 1, 'q2', 1, 'nogalleryinehentai', 0),
             (3, 'empty.cbz', 'Empty', '', 10, 100, 1, 'q3', 1, NULL, 0);
         INSERT INTO tag (id, namespace, value, full)
         VALUES
             (1, 'source', 'e-hentai.org/g/1234/testb/', 'source:e-hentai.org/g/1234/testb/'),
             (2, 'source', 'example.org/gallery/99', 'source:example.org/gallery/99'),
             (3, 'gid', '998', 'gid:998');
         INSERT INTO archive_tag (archive_id, tag_id) VALUES (1, 1), (2, 2), (3, 3);",
    )
    .unwrap();
    drop(conn);

    // Opening runs migration 020 backfill.
    let store = Store::open(&path).unwrap();
    let conn = open_connection(&path).unwrap();
    assert_eq!(pragma_i64(&conn, "user_version"), CURRENT_VERSION);
    // Zero auto-confirmations during backfill!
    assert_eq!(
        scalar::<i64>(
            &conn,
            "SELECT count(*) FROM archive_source WHERE status != 'unverified'"
        ),
        0
    );

    // Book 1: primary 123 (current_version/unverified) + secondary 1234 (unverified_lead/unverified).
    let ArchiveSourceState::Found(s1) = store.archive_source_snapshot(1).unwrap() else {
        panic!("book 1 missing");
    };
    assert_eq!(s1.sources.len(), 2);
    assert!(s1.primary_source_id.is_some());
    assert!(s1.source_conflict);
    assert!(s1.sources.iter().any(|r| {
        r.external_id.as_deref() == Some("123")
            && r.is_primary
            && r.role == SourceRole::CurrentVersion
            && r.status == SourceStatus::Unverified
    }));
    assert!(s1.sources.iter().any(|r| {
        r.external_id.as_deref() == Some("1234")
            && !r.is_primary
            && r.role == SourceRole::UnverifiedLead
            && r.status == SourceStatus::Unverified
    }));

    // Book 2: `nogalleryinehentai` placeholder is NOT turned into an archive_source row;
    // `example.org/gallery/99` is preserved as an unverified lead.
    let ArchiveSourceState::Found(s2) = store.archive_source_snapshot(2).unwrap() else {
        panic!("book 2 missing");
    };
    assert_eq!(s2.source_placeholder.as_deref(), Some("nogalleryinehentai"));
    assert!(s2.primary_source_id.is_none());
    assert_eq!(s2.sources.len(), 1);
    assert_eq!(s2.sources[0].key, "https://example.org/gallery/99");
    assert!(!s2.sources[0].is_primary);

    // Book 3: empty source_url with bare `gid:998` tag stays non-primary unverified lead.
    let ArchiveSourceState::Found(s3) = store.archive_source_snapshot(3).unwrap() else {
        panic!("book 3 missing");
    };
    assert!(s3.primary_source_id.is_none());
    assert_eq!(s3.sources.len(), 1);
    assert_eq!(s3.sources[0].external_id.as_deref(), Some("998"));
    assert!(!s3.sources[0].is_primary);

    // Lookup index was rebuilt cleanly from backfilled records.
    let lu = store
        .lookup_sources(
            &["123".into(), "1234".into(), "998".into()],
            &["https://example.org/gallery/99".into()],
            &[],
        )
        .unwrap();
    assert_eq!(lu.by_gid["123"][0].0, 1);
    assert_eq!(lu.by_gid["1234"][0].0, 1);
    assert_eq!(lu.by_gid["998"][0].0, 3);
    assert_eq!(lu.by_url["https://example.org/gallery/99"][0].0, 2);

    // Reopening is strictly idempotent (zero duplicate rows).
    let src_count_before = scalar::<i64>(&conn, "SELECT count(*) FROM archive_source");
    let ev_count_before = scalar::<i64>(&conn, "SELECT count(*) FROM archive_source_evidence");
    drop(store);
    drop(conn);
    let _reopened = Store::open(&path).unwrap();
    let conn2 = open_connection(&path).unwrap();
    assert_eq!(
        scalar::<i64>(&conn2, "SELECT count(*) FROM archive_source"),
        src_count_before
    );
    assert_eq!(
        scalar::<i64>(&conn2, "SELECT count(*) FROM archive_source_evidence"),
        ev_count_before
    );
}

#[test]
fn migration_020_to_021_creates_near_version_reviews_and_store_crud() {
    use shuku_store::{
        NearVersionMemberRev, NearVersionReviewDecision, SaveNearVersionReviewOutcome,
    };

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v20.sqlite");
    let conn = Connection::open(&path).unwrap();
    apply_up_to(&conn, 20);
    drop(conn);

    let mut store = Store::open(&path).unwrap();
    let conn = open_connection(&path).unwrap();
    assert_eq!(pragma_i64(&conn, "user_version"), CURRENT_VERSION);

    // SQLite CHECK constraint rejects unknown decision values.
    assert!(
        conn.execute(
            "INSERT INTO near_version_reviews
                (signal, group_key, decision, members_json, note, created_at, updated_at)
             VALUES ('content_hash', 'h1', 'invalid_decision', '[]', '', 1, 1)",
            [],
        )
        .is_err()
    );
    drop(conn);

    // Seed two archives sharing content_hash and verify atomic save/conflict/upsert/delete.
    let (id1, id2) = store
        .write(|w| {
            let mut m1 = metadata("a.cbz");
            m1.content_hash = Some("samehash".into());
            let mut m2 = metadata("b.cbz");
            m2.content_hash = Some("samehash".into());
            let id1 = w.save_archive(None, &m1, &pages())?;
            let id2 = w.save_archive(None, &m2, &pages())?;
            Ok::<_, Error>((id1, id2))
        })
        .unwrap();

    // Missing bucket returns BucketNotFound.
    let missing = store
        .write(|w| {
            w.save_near_version_review(
                "content_hash",
                "does_not_exist",
                NearVersionReviewDecision::Ignored,
                &[],
                "",
                24,
            )
        })
        .unwrap();
    assert_eq!(missing, SaveNearVersionReviewOutcome::BucketNotFound);

    // Stale expected_members returns Conflict with live members.
    let conflict = store
        .write(|w| {
            w.save_near_version_review(
                "content_hash",
                "samehash",
                NearVersionReviewDecision::KeepBoth,
                &[NearVersionMemberRev {
                    id: id1,
                    image_revision: 0,
                }],
                "incomplete",
                24,
            )
        })
        .unwrap();
    assert_eq!(
        conflict,
        SaveNearVersionReviewOutcome::Conflict {
            live_members: vec![
                NearVersionMemberRev {
                    id: id1,
                    image_revision: 0
                },
                NearVersionMemberRev {
                    id: id2,
                    image_revision: 0
                },
            ]
        }
    );
    assert!(
        store
            .near_version_review("content_hash", "samehash")
            .unwrap()
            .is_none()
    );

    // Exact match (even unsorted input) saves canonical sorted JSON.
    let saved = store
        .write(|w| {
            w.save_near_version_review(
                "content_hash",
                "samehash",
                NearVersionReviewDecision::KeepBoth,
                &[
                    NearVersionMemberRev {
                        id: id2,
                        image_revision: 0,
                    },
                    NearVersionMemberRev {
                        id: id1,
                        image_revision: 0,
                    },
                ],
                "verified copies",
                24,
            )
        })
        .unwrap();
    let SaveNearVersionReviewOutcome::Saved(first_review) = saved else {
        panic!("expected Saved, got {saved:?}");
    };
    assert_eq!(
        first_review.members_json,
        format!(r#"[{{"id":{id1},"image_revision":0}},{{"id":{id2},"image_revision":0}}]"#)
    );
    assert_eq!(store.near_version_reviews().unwrap().len(), 1);

    // Upsert preserves created_at while updating decision and note.
    let updated = store
        .write(|w| {
            w.save_near_version_review(
                "content_hash",
                "samehash",
                NearVersionReviewDecision::DistinctEdition,
                &[
                    NearVersionMemberRev {
                        id: id1,
                        image_revision: 0,
                    },
                    NearVersionMemberRev {
                        id: id2,
                        image_revision: 0,
                    },
                ],
                "updated note",
                24,
            )
        })
        .unwrap();
    let SaveNearVersionReviewOutcome::Saved(second_review) = updated else {
        panic!("expected Saved, got {updated:?}");
    };
    assert_eq!(second_review.created_at, first_review.created_at);
    assert!(second_review.updated_at >= first_review.updated_at);
    assert_eq!(
        second_review.decision,
        NearVersionReviewDecision::DistinctEdition
    );
    assert_eq!(second_review.note, "updated note");

    // Delete returns true once, then false idempotently.
    assert!(
        store
            .write(|w| w.delete_near_version_review("content_hash", "samehash"))
            .unwrap()
    );
    assert!(
        !store
            .write(|w| w.delete_near_version_review("content_hash", "samehash"))
            .unwrap()
    );
    assert!(store.near_version_reviews().unwrap().is_empty());
}

#[test]
fn migration_021_to_022_edition_groups_crud_merge_and_lifecycle() {
    use shuku_store::{CreateEditionGroupOutcome, NearVersionMemberRev};
    use std::collections::HashMap;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v21.sqlite");
    let conn = Connection::open(&path).unwrap();
    apply_up_to(&conn, 21);
    drop(conn);

    let mut store = Store::open(&path).unwrap();
    let conn = open_connection(&path).unwrap();
    assert_eq!(pragma_i64(&conn, "user_version"), CURRENT_VERSION);
    drop(conn);

    let ids: Vec<i64> = store
        .write(|w| {
            let mut out = Vec::new();
            for name in ["a.cbz", "b.cbz", "c.cbz", "d.cbz", "e.cbz", "f.cbz"] {
                out.push(w.save_archive(None, &metadata(name), &pages())?);
            }
            Ok::<_, Error>(out)
        })
        .unwrap();
    let (a, b, c, d, e_id, f_id) = (ids[0], ids[1], ids[2], ids[3], ids[4], ids[5]);

    // < 2 distinct archives fails with InvalidEditionGroup; missing archive fails with ArchiveNotFound.
    assert!(matches!(
        store.write(|w| w.create_or_merge_edition_group(&[a], None, &HashMap::new(), None)),
        Err(Error::InvalidEditionGroup(_))
    ));
    assert!(matches!(
        store.write(|w| w.create_or_merge_edition_group(&[a, a], None, &HashMap::new(), None)),
        Err(Error::InvalidEditionGroup(_))
    ));
    assert!(matches!(
        store.write(|w| w.create_or_merge_edition_group(
            &[a, 999_999],
            None,
            &HashMap::new(),
            None
        )),
        Err(Error::ArchiveNotFound(999_999))
    ));

    // Stale expected_revisions returns Conflict with live_members without creating any rows.
    let conflict = store
        .write(|w| {
            w.create_or_merge_edition_group(
                &[a, b],
                Some(b),
                &HashMap::new(),
                Some(&[
                    NearVersionMemberRev {
                        id: a,
                        image_revision: 0,
                    },
                    NearVersionMemberRev {
                        id: b,
                        image_revision: 5,
                    },
                ]),
            )
        })
        .unwrap();
    assert_eq!(
        conflict,
        CreateEditionGroupOutcome::Conflict {
            live_members: vec![
                NearVersionMemberRev {
                    id: a,
                    image_revision: 0,
                },
                NearVersionMemberRev {
                    id: b,
                    image_revision: 0,
                },
            ]
        }
    );
    assert!(store.visible_edition_groups().unwrap().is_empty());

    // Create group 1 = {a, b} with primary = b and labels.
    let labels1 = HashMap::from([(a, "日文原版".into()), (b, "中文 · 完整版".into())]);
    let CreateEditionGroupOutcome::Saved(g1) = store
        .write(|w| {
            w.create_or_merge_edition_group(
                &[a, b],
                Some(b),
                &labels1,
                Some(&[
                    NearVersionMemberRev {
                        id: b,
                        image_revision: 0,
                    },
                    NearVersionMemberRev {
                        id: a,
                        image_revision: 0,
                    },
                ]),
            )
        })
        .unwrap()
    else {
        panic!("expected Saved");
    };
    assert_eq!(g1.primary_id, b);
    assert_eq!(
        g1.members
            .iter()
            .map(|m| (m.archive.id, m.label.as_str()))
            .collect::<Vec<_>>(),
        vec![(a, "日文原版"), (b, "中文 · 完整版")]
    );

    // Raw SQL DELETE on primary archive violates ON DELETE RESTRICT, proving FK protection exists.
    let raw = open_connection(&path).unwrap();
    assert!(
        raw.execute("DELETE FROM archive WHERE id = ?1", [b])
            .is_err()
    );
    drop(raw);

    // Create group 2 = {c, d}, then merge {b, c} into one group absorbing all 4 without losing labels.
    let CreateEditionGroupOutcome::Saved(g2) = store
        .write(|w| {
            w.create_or_merge_edition_group(
                &[c, d],
                Some(c),
                &HashMap::from([(c, "英文版".into()), (d, "合集版".into())]),
                None,
            )
        })
        .unwrap()
    else {
        panic!("expected Saved");
    };
    let CreateEditionGroupOutcome::Saved(merged) = store
        .write(|w| w.create_or_merge_edition_group(&[b, c], None, &HashMap::new(), None))
        .unwrap()
    else {
        panic!("expected Saved");
    };
    assert_eq!(merged.group_id, g1.group_id);
    assert_eq!(merged.primary_id, b);
    assert!(store.edition_group(g2.group_id).unwrap().is_none());
    assert_eq!(
        merged
            .members
            .iter()
            .map(|m| (m.archive.id, m.label.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (a, "日文原版"),
            (b, "中文 · 完整版"),
            (c, "英文版"),
            (d, "合集版")
        ]
    );

    // Missing primary falls back to first visible member in `visible_edition_groups`.
    store.write(|w| w.set_missing(b, true)).unwrap();
    let vis = store.visible_edition_groups().unwrap();
    assert_eq!(vis.len(), 1);
    assert_eq!(vis[0].primary_id, a);
    assert_eq!(vis[0].members, vec![a, c, d]);
    store.write(|w| w.set_missing(b, false)).unwrap();

    // Deleting primary archive `b` via Writer::delete_archive promotes `a` and succeeds cleanly.
    store.write(|w| w.delete_archive(b)).unwrap();
    let after_del_primary = store.edition_group(g1.group_id).unwrap().unwrap();
    assert_eq!(after_del_primary.primary_id, a);
    assert_eq!(
        after_del_primary
            .members
            .iter()
            .map(|m| m.archive.id)
            .collect::<Vec<_>>(),
        vec![a, c, d]
    );

    // Update: remove `c`, leaving `{a, d}`; then remove `d` -> auto-dissolves group!
    let upd1 = store
        .write(|w| w.update_edition_group(g1.group_id, Some(d), &[], &[c], &HashMap::new()))
        .unwrap();
    assert!(!upd1.dissolved);
    assert_eq!(upd1.group.as_ref().unwrap().primary_id, d);
    let upd2 = store
        .write(|w| w.update_edition_group(g1.group_id, None, &[], &[d], &HashMap::new()))
        .unwrap();
    assert!(upd2.dissolved);
    assert!(upd2.group.is_none());
    assert!(store.edition_group(g1.group_id).unwrap().is_none());

    // Exact copy merge lifecycle tests:
    // Give `a`, `c`, `d`, `e_id`, `f_id` matching content_hash pairs for merge_copy.
    store
        .write(|w| {
            for (id, hash) in [
                (a, "h_ac"),
                (c, "h_ac"),
                (d, "h_de"),
                (e_id, "h_de"),
                (f_id, "h_f"),
            ] {
                let mut arch = w.archive(id)?.unwrap();
                arch.metadata.content_hash = Some(hash.into());
                w.save_archive(Some(id), &arch.metadata, &pages())?;
            }
            Ok::<_, Error>(())
        })
        .unwrap();

    // Case 1: `other` (`c`) is primary of `{c, f_id}`, `keep` (`a`) is ungrouped -> rebinds onto `a`!
    let CreateEditionGroupOutcome::Saved(gc) = store
        .write(|w| {
            w.create_or_merge_edition_group(
                &[c, f_id],
                Some(c),
                &HashMap::from([(c, "精修".into())]),
                None,
            )
        })
        .unwrap()
    else {
        panic!("expected Saved");
    };
    assert!(
        store
            .write(|w| w.merge_copy(a, c, "h_ac", Some(1), Some(2), false))
            .unwrap()
    );
    let rebound = store.edition_group(gc.group_id).unwrap().unwrap();
    assert_eq!(rebound.primary_id, a);
    assert_eq!(
        rebound
            .members
            .iter()
            .map(|m| (m.archive.id, m.label.as_str()))
            .collect::<Vec<_>>(),
        vec![(a, "精修"), (f_id, "")]
    );

    // Case 2: `keep` (`d`) and `other` (`e_id`) are the only 2 members of a group -> auto-dissolves on merge!
    let CreateEditionGroupOutcome::Saved(gde) = store
        .write(|w| w.create_or_merge_edition_group(&[d, e_id], Some(e_id), &HashMap::new(), None))
        .unwrap()
    else {
        panic!("expected Saved");
    };
    assert!(
        store
            .write(|w| w.merge_copy(d, e_id, "h_de", Some(1), Some(2), false))
            .unwrap()
    );
    assert!(store.edition_group(gde.group_id).unwrap().is_none());

    // Case 3: `keep` and `other` in TWO DIFFERENT edition groups -> merges other's peers into keep's group!
    let (m1, m2, p1, p2) = store
        .write(|w| {
            let mut mm1 = metadata("m1.cbz");
            mm1.content_hash = Some("h_m12".into());
            let mut mm2 = metadata("m2.cbz");
            mm2.content_hash = Some("h_m12".into());
            let m1 = w.save_archive(None, &mm1, &pages())?;
            let m2 = w.save_archive(None, &mm2, &pages())?;
            let p1 = w.save_archive(None, &metadata("p1.cbz"), &pages())?;
            let p2 = w.save_archive(None, &metadata("p2.cbz"), &pages())?;
            Ok::<_, Error>((m1, m2, p1, p2))
        })
        .unwrap();
    let CreateEditionGroupOutcome::Saved(gm1) = store
        .write(|w| {
            w.create_or_merge_edition_group(
                &[m1, p1],
                Some(m1),
                &HashMap::from([(p1, "版1".into())]),
                None,
            )
        })
        .unwrap()
    else {
        panic!("expected Saved");
    };
    let CreateEditionGroupOutcome::Saved(gm2) = store
        .write(|w| {
            w.create_or_merge_edition_group(
                &[m2, p2],
                Some(m2),
                &HashMap::from([(p2, "版2".into())]),
                None,
            )
        })
        .unwrap()
    else {
        panic!("expected Saved");
    };
    assert!(
        store
            .write(|w| w.merge_copy(m1, m2, "h_m12", Some(1), Some(2), false))
            .unwrap()
    );
    assert!(store.edition_group(gm2.group_id).unwrap().is_none());
    let merged_cross = store.edition_group(gm1.group_id).unwrap().unwrap();
    assert_eq!(merged_cross.primary_id, m1);
    assert_eq!(
        merged_cross
            .members
            .iter()
            .map(|m| (m.archive.id, m.label.as_str()))
            .collect::<Vec<_>>(),
        vec![(m1, ""), (p1, "版1"), (p2, "版2")]
    );

    // Case 4: Deleting last remaining peer (`f_id`) of 2-member group `{a, f_id}` auto-dissolves it.
    store.write(|w| w.delete_archive(f_id)).unwrap();
    assert!(store.edition_group(gc.group_id).unwrap().is_none());
    assert!(store.archive(a).unwrap().is_some());
}

#[test]
fn migration_022_to_023_persists_page_animated_bitmap_and_preserves_legacy_pages() {
    use serde::Serialize;
    use shuku_store::{CompressionMethod, Page};

    #[derive(Serialize)]
    struct LegacyPageV22 {
        entry_name: String,
        data_offset: u64,
        compressed_size: u64,
        size: u64,
        method: CompressionMethod,
        width: u32,
        height: u32,
    }

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v22.sqlite");
    let conn = Connection::open(&path).unwrap();
    apply_up_to(&conn, 22);
    let legacy_pages = vec![
        LegacyPageV22 {
            entry_name: "01.jpg".into(),
            data_offset: 30,
            compressed_size: 100,
            size: 100,
            method: CompressionMethod::Stored,
            width: 800,
            height: 1200,
        },
        LegacyPageV22 {
            entry_name: "02.webp".into(),
            data_offset: 160,
            compressed_size: 200,
            size: 200,
            method: CompressionMethod::Stored,
            width: 600,
            height: 800,
        },
    ];
    let blob = postcard::to_stdvec(&legacy_pages).unwrap();
    conn.execute(
        "INSERT INTO archive (id, path, title, summary, page_count, file_size, mtime, quick_hash, content_hash, date_added, is_new)
         VALUES (1, 'legacy.cbz', 'Legacy', '', 2, 1000, 1, 'q1', 'c1', 1, 0)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO page_list (archive_id, pages) VALUES (1, ?1)",
        [blob],
    )
    .unwrap();
    drop(conn);

    // Upgrade v22 -> v23 in O(1) without rewriting legacy blobs; existing pages default to animated=false.
    let mut store = Store::open(&path).unwrap();
    let conn = open_connection(&path).unwrap();
    assert_eq!(pragma_i64(&conn, "user_version"), CURRENT_VERSION);
    assert!(
        scalar::<Option<Vec<u8>>>(&conn, "SELECT animated FROM page_list WHERE archive_id = 1")
            .is_none()
    );

    let loaded = store.pages(1).unwrap();
    assert_eq!(loaded.len(), 2);
    assert!(!loaded[0].animated && !loaded[1].animated);

    // Re-saving unchanged static archive preserves image_revision == 0 (NULL IS NULL).
    let mut m = store.archive(1).unwrap().unwrap().metadata;
    m.path = "moved-legacy.cbz".into();
    store.save_archive(Some(1), &m, &loaded).unwrap();
    assert_eq!(store.archive(1).unwrap().unwrap().image_revision, 0);

    // Marking page 1 animated on unchanged content persists the animated bitmap WITHOUT bumping image_revision.
    let mut updated = loaded.clone();
    updated[1].animated = true;
    store.save_archive(Some(1), &m, &updated).unwrap();
    assert_eq!(store.archive(1).unwrap().unwrap().image_revision, 0);
    let reloaded = store.pages(1).unwrap();
    assert!(!reloaded[0].animated && reloaded[1].animated);

    // Re-saving identical animated pages keeps image_revision == 0, while a real content change still bumps it.
    store.save_archive(Some(1), &m, &updated).unwrap();
    assert_eq!(store.archive(1).unwrap().unwrap().image_revision, 0);
    let mut changed = m.clone();
    changed.content_hash = Some("c2".into());
    store.save_archive(Some(1), &changed, &updated).unwrap();
    assert_eq!(store.archive(1).unwrap().unwrap().image_revision, 1);

    // Multi-byte animated bitmap round-trip across >8 pages (indices 0, 7, 8, 11).
    let multi: Vec<Page> = (0..12)
        .map(|i| Page {
            entry_name: format!("{i:02}.webp"),
            data_offset: (i as u64 + 1) * 64,
            compressed_size: 50,
            size: 50,
            method: CompressionMethod::Stored,
            width: 400,
            height: 600,
            animated: matches!(i, 0 | 7 | 8 | 11),
        })
        .collect();
    let id2 = store
        .save_archive(None, &metadata("multi-anim.cbz"), &multi)
        .unwrap();
    assert_eq!(store.pages(id2).unwrap(), multi);
    assert_eq!(
        scalar::<Option<Vec<u8>>>(
            &conn,
            &format!("SELECT animated FROM page_list WHERE archive_id = {id2}")
        ),
        Some(vec![0b1000_0001, 0b0000_1001])
    );

    // Static-only archive stores NULL in page_list.animated (zero storage overhead).
    let id3 = store
        .save_archive(None, &metadata("static-only.cbz"), &pages())
        .unwrap();
    assert!(
        scalar::<Option<Vec<u8>>>(
            &conn,
            &format!("SELECT animated FROM page_list WHERE archive_id = {id3}")
        )
        .is_none()
    );

    // Self-healing `mark_page_animated`: transitions NULL -> canonical bitmap without bumping image_revision,
    // merges across byte boundaries, is idempotent, and silently ignores stale hashes/revisions/indices.
    let mut m4 = metadata("heal.cbz");
    m4.quick_hash = "qh4".into();
    m4.content_hash = Some("ch4".into());
    let static_10: Vec<Page> = (0..10)
        .map(|i| Page {
            entry_name: format!("{i:02}.gif"),
            data_offset: (i as u64 + 1) * 64,
            compressed_size: 50,
            size: 50,
            method: CompressionMethod::Stored,
            width: 300,
            height: 400,
            animated: false,
        })
        .collect();
    let id4 = store.save_archive(None, &m4, &static_10).unwrap();
    assert!(
        scalar::<Option<Vec<u8>>>(
            &conn,
            &format!("SELECT animated FROM page_list WHERE archive_id = {id4}")
        )
        .is_none()
    );

    // Stale preconditions silently no-op.
    assert!(
        !store
            .mark_page_animated(id4, 1, "qh4", 0, Some("wrong-hash"))
            .unwrap()
    );
    assert!(
        !store
            .mark_page_animated(id4, 1, "wrong-qh", 0, Some("ch4"))
            .unwrap()
    );
    assert!(
        !store
            .mark_page_animated(id4, 1, "qh4", 1, Some("ch4"))
            .unwrap()
    );
    assert!(
        !store
            .mark_page_animated(id4, 10, "qh4", 0, Some("ch4"))
            .unwrap()
    );
    assert!(
        !store
            .mark_page_animated(999_999, 0, "qh4", 0, Some("ch4"))
            .unwrap()
    );
    assert!(
        scalar::<Option<Vec<u8>>>(
            &conn,
            &format!("SELECT animated FROM page_list WHERE archive_id = {id4}")
        )
        .is_none()
    );

    // Valid heal sets page 1 and page 9 without bumping image_revision.
    assert!(
        store
            .mark_page_animated(id4, 1, "qh4", 0, Some("ch4"))
            .unwrap()
    );
    let changes_after_first = store.total_changes();
    assert!(
        !store
            .mark_page_animated(id4, 1, "qh4", 0, Some("ch4"))
            .unwrap()
    );
    assert_eq!(store.total_changes(), changes_after_first);
    assert!(
        store
            .mark_page_animated(id4, 9, "qh4", 0, Some("ch4"))
            .unwrap()
    );
    assert_eq!(store.archive(id4).unwrap().unwrap().image_revision, 0);
    assert_eq!(
        scalar::<Option<Vec<u8>>>(
            &conn,
            &format!("SELECT animated FROM page_list WHERE archive_id = {id4}")
        ),
        Some(vec![0b0000_0010, 0b0000_0010])
    );
    let healed_pages = store.pages(id4).unwrap();
    for (idx, pg) in healed_pages.iter().enumerate() {
        assert_eq!(pg.animated, idx == 1 || idx == 9);
    }

    // Unhashed legacy archive (`content_hash = None`) also heals cleanly while revision matches.
    let mut m5 = metadata("unhashed-heal.cbz");
    m5.quick_hash = "qh5".into();
    m5.content_hash = None;
    let id5 = store.save_archive(None, &m5, &static_10[..2]).unwrap();
    assert!(store.mark_page_animated(id5, 0, "qh5", 0, None).unwrap());
    assert_eq!(store.archive(id5).unwrap().unwrap().image_revision, 0);
    assert!(store.pages(id5).unwrap()[0].animated);
}

#[test]
fn migration_023_to_024_prevents_edition_group_id_reuse_and_protects_unrelated_groups() {
    use shuku_store::CreateEditionGroupOutcome;
    use std::collections::HashMap;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v23.sqlite");
    let conn = Connection::open(&path).unwrap();
    apply_up_to(&conn, 23);
    conn.execute_batch(
        "INSERT INTO archive (id, path, title, summary, page_count, file_size, mtime, quick_hash, date_added, is_new) VALUES
            (1, 'a.cbz', 'A', '', 1, 10, 1, 'q1', 1, 0),
            (2, 'b.cbz', 'B', '', 1, 10, 1, 'q2', 1, 0),
            (3, 'c.cbz', 'C', '', 1, 10, 1, 'q3', 1, 0),
            (4, 'd.cbz', 'D', '', 1, 10, 1, 'q4', 1, 0);
         INSERT INTO edition_groups (id, primary_archive_id, created_at, updated_at) VALUES
            (10, 1, 1, 1),
            (11, 3, 1, 1);
         INSERT INTO edition_group_member (archive_id, group_id, label, sort_order) VALUES
            (1, 10, 'JP', 0),
            (2, 10, 'CN', 1),
            (3, 11, 'Raw', 0),
            (4, 11, 'Scan', 1);",
    )
    .unwrap();
    drop(conn);

    // Upgrade v23 -> v24 preserves existing edition groups, members, and labels.
    let mut store = Store::open(&path).unwrap();
    let conn = open_connection(&path).unwrap();
    assert_eq!(pragma_i64(&conn, "user_version"), CURRENT_VERSION);
    let g10 = store.edition_group(10).unwrap().unwrap();
    let g11 = store.edition_group(11).unwrap().unwrap();
    assert_eq!(g10.members.len(), 2);
    assert_eq!(g11.members.len(), 2);

    // SI-P0-2: Attempting to dissolve Group 10 while adding archive 3 from unrelated Group 11
    // MUST be rejected BEFORE detaching archive 3 — both Group 10 and Group 11 survive intact!
    let err = store.write(|w| w.update_edition_group(10, None, &[3], &[1, 2], &HashMap::new()));
    assert!(matches!(err, Err(Error::InvalidEditionGroup(_))), "{err:?}");
    let g10_after = store.edition_group(10).unwrap().unwrap();
    let g11_after = store.edition_group(11).unwrap().unwrap();
    assert_eq!(
        g10_after
            .members
            .iter()
            .map(|m| m.archive.id)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert_eq!(
        g11_after
            .members
            .iter()
            .map(|m| m.archive.id)
            .collect::<Vec<_>>(),
        vec![3, 4]
    );

    // Pure dissolve without add/primary/labels succeeds cleanly.
    let dissolved = store
        .write(|w| w.update_edition_group(10, None, &[], &[1], &HashMap::new()))
        .unwrap();
    assert!(dissolved.dissolved);
    assert!(store.edition_group(10).unwrap().is_none());

    // SI-P1-11: Dissolving the highest-ID group (11) MUST NOT allow its ID to be reused.
    assert!(store.write(|w| w.dissolve_edition_group(11)).unwrap());
    assert!(store.edition_group(11).unwrap().is_none());

    let CreateEditionGroupOutcome::Saved(fresh) = store
        .write(|w| w.create_or_merge_edition_group(&[1, 2], Some(1), &HashMap::new(), None))
        .unwrap()
    else {
        panic!("expected Saved");
    };
    assert!(
        fresh.group_id > 11,
        "expected AUTOINCREMENT id > 11, got {}",
        fresh.group_id
    );
}

#[test]
fn hot_path_queries_avoid_inverted_outer_scans_without_analyze() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("explain.sqlite");
    let conn = open_connection(&path).unwrap();

    let explain = |sql: &str| -> Vec<String> {
        let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        stmt.query_map([], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };

    // 1. read_visible_edition_groups: outer table must be edition_groups, zero archive scan or temp B-tree.
    let ed_plan = explain(
        "SELECT g.id, g.primary_archive_id, m.archive_id
         FROM edition_groups g
         CROSS JOIN edition_group_member m ON m.group_id = g.id
         CROSS JOIN archive a ON a.id = m.archive_id
         WHERE a.missing = 0
         ORDER BY g.id ASC, m.sort_order ASC, m.archive_id ASC",
    );
    assert!(ed_plan[0].contains("SCAN g"), "{ed_plan:?}");
    assert!(
        !ed_plan
            .iter()
            .any(|p| p.contains("SCAN a") || p.contains("TEMP B-TREE")),
        "{ed_plan:?}"
    );

    // 2. read_series_names: outer table must be series, zero archive scan or temp B-tree.
    let series_plan = explain(
        "SELECT series.id, series.name
         FROM series
         CROSS JOIN archive ON archive.series_id = series.id AND archive.missing = 0
         GROUP BY series.id HAVING count(*) >= 2",
    );
    assert!(series_plan[0].contains("SCAN series"), "{series_plan:?}");
    assert!(
        !series_plan
            .iter()
            .any(|p| p.contains("SCAN archive") || p.contains("TEMP B-TREE")),
        "{series_plan:?}"
    );

    // 3. load_edition_candidate_keys (all 3 queries): outer table must be edition_group_member.
    for sql in [
        "SELECT DISTINCT a.content_hash
         FROM edition_group_member m
         CROSS JOIN archive a ON a.id = m.archive_id
         WHERE a.content_hash IS NOT NULL",
        "SELECT DISTINCT a.page_fingerprint
         FROM edition_group_member m
         CROSS JOIN archive a ON a.id = m.archive_id
         WHERE a.missing = 0 AND a.page_fingerprint IS NOT NULL",
        "SELECT DISTINCT s.kind, s.key
         FROM edition_group_member m
         CROSS JOIN archive_source_index s ON s.archive_id = m.archive_id",
    ] {
        let plan = explain(sql);
        assert!(
            plan[0].contains("SCAN m USING COVERING INDEX idx_edition_group_member_group"),
            "{sql} => {plan:?}"
        );
        assert!(
            !plan
                .iter()
                .any(|p| p.contains("SCAN a") || p.contains("SCAN s")),
            "{sql} => {plan:?}"
        );
    }

    // 4. duplicates_page copy branch: outer table must be archive_copy, never scanning archive.
    let dup_copy_plan = explain(
        "SELECT a.content_hash FROM archive_copy c
         CROSS JOIN archive a ON a.id = c.archive_id
         WHERE a.content_hash IS NOT NULL",
    );
    assert!(
        dup_copy_plan[0].contains("SCAN c USING COVERING INDEX archive_copy_by_book"),
        "{dup_copy_plan:?}"
    );
    assert!(
        !dup_copy_plan.iter().any(|p| p.contains("SCAN a")),
        "{dup_copy_plan:?}"
    );

    // 5. Covering archive_source indexes for compute_review_counts and site-filtered queues.
    let cnt1 =
        explain("SELECT count(DISTINCT archive_id) FROM archive_source WHERE status != 'rejected'");
    assert!(
        cnt1.iter()
            .any(|p| p.contains("COVERING INDEX archive_source_by_archive")),
        "{cnt1:?}"
    );
    let cnt2 = explain(
        "SELECT count(*) FROM (
             SELECT archive_id FROM archive_source
             WHERE status != 'rejected'
             GROUP BY archive_id HAVING count(*) > 1
         )",
    );
    assert!(
        cnt2.iter()
            .any(|p| p.contains("COVERING INDEX archive_source_by_archive")),
        "{cnt2:?}"
    );
    let site_q = explain(
        "SELECT DISTINCT s.archive_id FROM archive_source s
         WHERE s.site = 'bangumi' AND s.status = 'confirmed' AND s.archive_id > 0
           AND EXISTS (
               SELECT 1 FROM archive_source o
               WHERE o.archive_id = s.archive_id AND o.status = 'unverified'
           )
         ORDER BY s.archive_id LIMIT 64",
    );
    assert!(
        site_q
            .iter()
            .any(|p| p.contains("COVERING INDEX archive_source_by_site_status_archive")),
        "{site_q:?}"
    );
    assert!(
        !site_q.iter().any(|p| p.contains("TEMP B-TREE")),
        "{site_q:?}"
    );
}
