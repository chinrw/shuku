//! Parallel edition groups (distinct from sequential series): link `>= 2` parallel editions
//! of the same work with one representative primary archive and per-member labels.

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, params};

use crate::{
    Archive, EditionGroup, Error, NearVersionMemberRev, Reader, Result, SQL_IN_CHUNK, Writer, exec,
    query_chunks, query_one, query_opt, query_vec,
    reader::{ReadTx, read_archive},
    source::{now_ms, validate_sanitized_text},
};

/// Maximum number of archives in a single edition group.
pub const MAX_EDITION_GROUP_MEMBERS: usize = 100;
/// Maximum character length for a per-member edition label.
pub const EDITION_LABEL_LIMIT: usize = 100;

/// Full member record hydrated from SQLite inside a read or write transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditionMemberRecord {
    pub archive: Archive,
    pub label: String,
    pub sort_order: i64,
    pub categories: Vec<i64>,
}

/// Full edition group detail hydrated from SQLite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditionGroupRecord {
    pub group_id: i64,
    pub primary_id: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub members: Vec<EditionMemberRecord>,
}

/// Atomic result of [`Writer::create_or_merge_edition_group`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateEditionGroupOutcome {
    Saved(EditionGroupRecord),
    Conflict {
        live_members: Vec<NearVersionMemberRev>,
    },
}

/// Atomic result of [`Writer::update_edition_group`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateEditionGroupOutcome {
    pub dissolved: bool,
    pub group: Option<EditionGroupRecord>,
}

/// Load all edition groups having at least two non-missing (`missing = 0`) members,
/// ordered by `group.id ASC` and each member list ordered by `(sort_order ASC, archive_id ASC)`.
pub(crate) fn read_visible_edition_groups(conn: &Connection) -> Result<Vec<EditionGroup>> {
    let mut stmt = conn.prepare_cached(
        "SELECT g.id, g.primary_archive_id, m.archive_id
         FROM edition_groups g
         CROSS JOIN edition_group_member m ON m.group_id = g.id
         CROSS JOIN archive a ON a.id = m.archive_id
         WHERE a.missing = 0
         ORDER BY g.id ASC, m.sort_order ASC, m.archive_id ASC",
    )?;
    let mut rows = stmt.query([])?;
    let mut groups: Vec<EditionGroup> = Vec::new();
    let mut current: Option<(i64, i64, Vec<i64>)> = None;

    let flush = |out: &mut Vec<EditionGroup>, entry: (i64, i64, Vec<i64>)| {
        let (id, stored_primary, members) = entry;
        if members.len() >= 2 {
            let primary_id = if members.contains(&stored_primary) {
                stored_primary
            } else {
                members[0]
            };
            out.push(EditionGroup {
                id,
                primary_id,
                members,
            });
        }
    };

    while let Some(row) = rows.next()? {
        let gid: i64 = row.get(0)?;
        let primary: i64 = row.get(1)?;
        let archive_id: i64 = row.get(2)?;
        match &mut current {
            Some((cur_gid, _, members)) if *cur_gid == gid => {
                members.push(archive_id);
            }
            Some(_) => {
                if let Some(prev) = current.replace((gid, primary, vec![archive_id])) {
                    flush(&mut groups, prev);
                }
            }
            None => {
                current = Some((gid, primary, vec![archive_id]));
            }
        }
    }
    if let Some(last) = current {
        flush(&mut groups, last);
    }
    Ok(groups)
}

/// Load `archive_id -> group_id` across all stored edition group memberships.
pub(crate) fn load_edition_group_member_map(conn: &Connection) -> Result<HashMap<i64, i64>> {
    let rows = query_vec(
        conn,
        "SELECT archive_id, group_id FROM edition_group_member",
        [],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
    )?;
    Ok(rows.into_iter().collect())
}

fn load_edition_group_record(
    conn: &Connection,
    group_id: i64,
) -> Result<Option<EditionGroupRecord>> {
    let Some((primary_id, created_at, updated_at)) = query_opt(
        conn,
        "SELECT primary_archive_id, created_at, updated_at FROM edition_groups WHERE id = ?1",
        [group_id],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        },
    )?
    else {
        return Ok(None);
    };
    let rows = query_vec(
        conn,
        "SELECT archive_id, label, sort_order
         FROM edition_group_member
         WHERE group_id = ?1
         ORDER BY sort_order ASC, archive_id ASC",
        [group_id],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        },
    )?;
    let mut members = Vec::with_capacity(rows.len());
    for (archive_id, label, sort_order) in rows {
        let Some(archive) = read_archive(conn, archive_id)? else {
            continue;
        };
        let categories = query_vec(
            conn,
            "SELECT category_id FROM category_archive WHERE archive_id = ?1 ORDER BY category_id",
            [archive_id],
            |r| r.get(0),
        )?;
        members.push(EditionMemberRecord {
            archive,
            label,
            sort_order,
            categories,
        });
    }
    Ok(Some(EditionGroupRecord {
        group_id,
        primary_id,
        created_at,
        updated_at,
        members,
    }))
}

fn sanitize_labels(labels: &HashMap<i64, String>) -> Result<HashMap<i64, String>> {
    let mut out = HashMap::with_capacity(labels.len());
    for (&archive_id, raw) in labels {
        let clean = validate_sanitized_text(raw, EDITION_LABEL_LIMIT)
            .map_err(Error::InvalidEditionGroup)?;
        out.insert(archive_id, clean);
    }
    Ok(out)
}

fn dedup_preserve_order(ids: &[i64]) -> Vec<i64> {
    let mut seen = HashSet::with_capacity(ids.len());
    let mut out = Vec::with_capacity(ids.len());
    for &id in ids {
        if seen.insert(id) {
            out.push(id);
        }
    }
    out
}

/// Remove `archive_id` from `group_id`, promoting the first remaining member if it was primary,
/// or dissolving the group if fewer than 2 members remain. Returns the removed member's label.
fn detach_archive_from_group(
    conn: &Connection,
    archive_id: i64,
    group_id: i64,
    now: i64,
) -> Result<String> {
    let label = query_opt(
        conn,
        "SELECT label FROM edition_group_member WHERE archive_id = ?1 AND group_id = ?2",
        params![archive_id, group_id],
        |r| r.get::<_, String>(0),
    )?
    .unwrap_or_default();
    exec(
        conn,
        "DELETE FROM edition_group_member WHERE archive_id = ?1 AND group_id = ?2",
        params![archive_id, group_id],
    )?;
    let remaining: Vec<i64> = query_vec(
        conn,
        "SELECT archive_id FROM edition_group_member
         WHERE group_id = ?1
         ORDER BY sort_order ASC, archive_id ASC",
        [group_id],
        |r| r.get(0),
    )?;
    if remaining.len() < 2 {
        exec(conn, "DELETE FROM edition_groups WHERE id = ?1", [group_id])?;
    } else {
        let current_primary: Option<i64> = query_opt(
            conn,
            "SELECT primary_archive_id FROM edition_groups WHERE id = ?1",
            [group_id],
            |r| r.get(0),
        )?;
        let next_primary = match current_primary {
            Some(pid) if pid != archive_id && remaining.contains(&pid) => pid,
            _ => remaining[0],
        };
        exec(
            conn,
            "UPDATE edition_groups SET primary_archive_id = ?1, updated_at = ?2 WHERE id = ?3",
            params![next_primary, now, group_id],
        )?;
    }
    Ok(label)
}

/// Clean up edition group membership and primary references before deleting an archive row so
/// `ON DELETE RESTRICT` never fails and groups with `< 2` remaining members auto-dissolve.
pub(crate) fn cleanup_edition_group_on_archive_delete(
    conn: &Connection,
    archive_id: i64,
) -> Result<()> {
    let now = now_ms();
    if let Some(group_id) = query_opt(
        conn,
        "SELECT group_id FROM edition_group_member WHERE archive_id = ?1",
        [archive_id],
        |r| r.get::<_, i64>(0),
    )? {
        detach_archive_from_group(conn, archive_id, group_id, now)?;
    }
    // Defensive pass in case any row references `archive_id` as primary without a membership row.
    let stray_groups: Vec<i64> = query_vec(
        conn,
        "SELECT id FROM edition_groups WHERE primary_archive_id = ?1",
        [archive_id],
        |r| r.get(0),
    )?;
    for gid in stray_groups {
        let remaining: Vec<i64> = query_vec(
            conn,
            "SELECT archive_id FROM edition_group_member
             WHERE group_id = ?1 AND archive_id != ?2
             ORDER BY sort_order ASC, archive_id ASC",
            params![gid, archive_id],
            |r| r.get(0),
        )?;
        if remaining.len() < 2 {
            exec(conn, "DELETE FROM edition_groups WHERE id = ?1", [gid])?;
        } else {
            exec(
                conn,
                "UPDATE edition_groups SET primary_archive_id = ?1, updated_at = ?2 WHERE id = ?3",
                params![remaining[0], now, gid],
            )?;
        }
    }
    Ok(())
}

/// Rebind or merge edition group memberships when exact copy `other` is merged into `keep`,
/// prior to `delete_archive(other)`.
pub(crate) fn reconcile_edition_groups_on_copy_merge(
    conn: &Connection,
    keep: i64,
    other: i64,
) -> Result<()> {
    let other_mem: Option<(i64, String)> = query_opt(
        conn,
        "SELECT group_id, label FROM edition_group_member WHERE archive_id = ?1",
        [other],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let Some((other_gid, other_label)) = other_mem else {
        return Ok(());
    };
    let keep_mem: Option<(i64, String)> = query_opt(
        conn,
        "SELECT group_id, label FROM edition_group_member WHERE archive_id = ?1",
        [keep],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let now = now_ms();
    match keep_mem {
        None => {
            // Rebind `other`'s membership and optional primary role directly onto `keep`.
            exec(
                conn,
                "UPDATE edition_group_member SET archive_id = ?1 WHERE archive_id = ?2",
                params![keep, other],
            )?;
            exec(
                conn,
                "UPDATE edition_groups
                 SET primary_archive_id = CASE WHEN primary_archive_id = ?2 THEN ?1 ELSE primary_archive_id END,
                     updated_at = ?3
                 WHERE id = ?4",
                params![keep, other, now, other_gid],
            )?;
        }
        Some((keep_gid, keep_label)) if keep_gid == other_gid => {
            // Both copies were in the same edition group: keep inherits non-empty label if blank
            // and takes over primary if `other` was primary; `delete_archive(other)` then removes
            // `other` and auto-dissolves if only `keep` remains.
            if keep_label.is_empty() && !other_label.is_empty() {
                exec(
                    conn,
                    "UPDATE edition_group_member SET label = ?1 WHERE archive_id = ?2",
                    params![other_label, keep],
                )?;
            }
            exec(
                conn,
                "UPDATE edition_groups
                 SET primary_archive_id = CASE WHEN primary_archive_id = ?2 THEN ?1 ELSE primary_archive_id END,
                     updated_at = ?3
                 WHERE id = ?4",
                params![keep, other, now, keep_gid],
            )?;
        }
        Some((keep_gid, _)) => {
            // Both copies belonged to different edition groups: merge `other_gid`'s remaining
            // members into `keep_gid` so no parallel edition links are lost.
            exec(
                conn,
                "DELETE FROM edition_group_member WHERE archive_id = ?1",
                [other],
            )?;
            let base_order: i64 = query_one(
                conn,
                "SELECT coalesce(max(sort_order), -1) + 1 FROM edition_group_member WHERE group_id = ?1",
                [keep_gid],
                |r| r.get(0),
            )?;
            let to_move: Vec<i64> = query_vec(
                conn,
                "SELECT archive_id FROM edition_group_member
                 WHERE group_id = ?1
                 ORDER BY sort_order ASC, archive_id ASC",
                [other_gid],
                |r| r.get(0),
            )?;
            for (next_order, aid) in (base_order..).zip(to_move) {
                exec(
                    conn,
                    "UPDATE edition_group_member SET group_id = ?1, sort_order = ?2 WHERE archive_id = ?3",
                    params![keep_gid, next_order, aid],
                )?;
            }
            exec(
                conn,
                "DELETE FROM edition_groups WHERE id = ?1",
                [other_gid],
            )?;
            exec(
                conn,
                "UPDATE edition_groups SET updated_at = ?1 WHERE id = ?2",
                params![now, keep_gid],
            )?;
        }
    }
    Ok(())
}

pub(crate) fn read_archive_edition_group(
    conn: &Connection,
    archive_id: i64,
) -> Result<Option<EditionGroupRecord>> {
    let Some(group_id) = query_opt(
        conn,
        "SELECT group_id FROM edition_group_member WHERE archive_id = ?1",
        [archive_id],
        |r| r.get::<_, i64>(0),
    )?
    else {
        return Ok(None);
    };
    load_edition_group_record(conn, group_id)
}

impl Reader {
    /// Load all visible (`missing = 0`) edition groups with at least 2 visible members.
    pub fn visible_edition_groups(&self) -> Result<Vec<EditionGroup>> {
        ReadTx::run(&self.connection, read_visible_edition_groups)
    }

    /// Fetch full edition group detail by `group_id` inside one WAL snapshot.
    pub fn edition_group(&self, group_id: i64) -> Result<Option<EditionGroupRecord>> {
        ReadTx::run(&self.connection, |tx| {
            load_edition_group_record(tx, group_id)
        })
    }

    /// Fetch full edition group detail for the group containing `archive_id`, if any.
    pub fn archive_edition_group(&self, archive_id: i64) -> Result<Option<EditionGroupRecord>> {
        ReadTx::run(&self.connection, |tx| {
            read_archive_edition_group(tx, archive_id)
        })
    }
}

impl Writer<'_> {
    /// Create a new edition group or cleanly merge into existing edition group(s) touched by
    /// `archive_ids` without dropping any existing members.
    pub fn create_or_merge_edition_group(
        &mut self,
        archive_ids: &[i64],
        primary_id: Option<i64>,
        labels: &HashMap<i64, String>,
        expected_revisions: Option<&[NearVersionMemberRev]>,
    ) -> Result<CreateEditionGroupOutcome> {
        let ids = dedup_preserve_order(archive_ids);
        if ids.len() < 2 {
            return Err(Error::InvalidEditionGroup(
                "at least 2 distinct archive IDs are required".into(),
            ));
        }
        if ids.len() > MAX_EDITION_GROUP_MEMBERS {
            return Err(Error::InvalidEditionGroup(format!(
                "edition group cannot exceed {MAX_EDITION_GROUP_MEMBERS} members"
            )));
        }
        let sanitized_labels = sanitize_labels(labels)?;
        if let Some(expected) = expected_revisions {
            let mut seen = HashSet::with_capacity(expected.len());
            for m in expected {
                if !seen.insert(m.id) {
                    return Err(Error::InvalidEditionGroup(
                        "expected_revisions must not contain duplicate archive IDs".into(),
                    ));
                }
            }
        }

        // Verify every requested archive exists and collect live revisions for fail-closed check.
        let mut live_members = Vec::with_capacity(ids.len());
        for &aid in &ids {
            let rev: i64 = query_opt(
                self.connection,
                "SELECT image_revision FROM archive WHERE id = ?1",
                [aid],
                |r| r.get(0),
            )?
            .ok_or(Error::ArchiveNotFound(aid))?;
            live_members.push(NearVersionMemberRev {
                id: aid,
                image_revision: rev,
            });
        }
        live_members.sort_unstable();

        if let Some(expected) = expected_revisions {
            let mut expected_sorted = expected.to_vec();
            expected_sorted.sort_unstable();
            if expected_sorted != live_members {
                return Ok(CreateEditionGroupOutcome::Conflict { live_members });
            }
        }

        // Discover any existing edition groups touched by `ids`.
        let mut existing_groups: Vec<i64> = Vec::new();
        query_chunks(
            self.connection,
            &ids,
            SQL_IN_CHUNK,
            |placeholders| {
                format!(
                    "SELECT DISTINCT group_id FROM edition_group_member
                     WHERE archive_id IN ({placeholders})"
                )
            },
            |r| {
                existing_groups.push(r.get(0)?);
                Ok(())
            },
        )?;
        existing_groups.sort_unstable();
        existing_groups.dedup();

        // Compute the full merged member set before mutating so validation errors abort cleanly.
        let mut final_set: HashSet<i64> = ids.iter().copied().collect();
        for &gid in &existing_groups {
            let members: Vec<i64> = query_vec(
                self.connection,
                "SELECT archive_id FROM edition_group_member WHERE group_id = ?1",
                [gid],
                |r| r.get(0),
            )?;
            final_set.extend(members);
        }
        if final_set.len() > MAX_EDITION_GROUP_MEMBERS {
            return Err(Error::InvalidEditionGroup(format!(
                "merged edition group cannot exceed {MAX_EDITION_GROUP_MEMBERS} members"
            )));
        }
        if let Some(pid) = primary_id
            && !final_set.contains(&pid)
        {
            return Err(Error::InvalidEditionGroup(
                "primary_id must be a member of the edition group".into(),
            ));
        }
        for &label_aid in sanitized_labels.keys() {
            if !final_set.contains(&label_aid) {
                return Err(Error::InvalidEditionGroup(format!(
                    "label archive {label_aid} is not a member of the edition group"
                )));
            }
        }

        let now = now_ms();
        let target_group_id = if existing_groups.is_empty() {
            let chosen_primary = primary_id.unwrap_or(ids[0]);
            let gid: i64 = query_one(
                self.connection,
                "INSERT INTO edition_groups (primary_archive_id, created_at, updated_at)
                 VALUES (?1, ?2, ?2)
                 RETURNING id",
                params![chosen_primary, now],
                |r| r.get(0),
            )?;
            for (idx, &aid) in ids.iter().enumerate() {
                let label = sanitized_labels.get(&aid).map_or("", String::as_str);
                exec(
                    self.connection,
                    "INSERT INTO edition_group_member (archive_id, group_id, label, sort_order)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![aid, gid, label, idx as i64],
                )?;
            }
            gid
        } else {
            let target_gid = existing_groups[0];
            let existing_primary: i64 = query_one(
                self.connection,
                "SELECT primary_archive_id FROM edition_groups WHERE id = ?1",
                [target_gid],
                |r| r.get(0),
            )?;
            let chosen_primary = primary_id.unwrap_or(existing_primary);
            let mut next_order: i64 = query_one(
                self.connection,
                "SELECT coalesce(max(sort_order), -1) + 1 FROM edition_group_member WHERE group_id = ?1",
                [target_gid],
                |r| r.get(0),
            )?;

            // Absorb any other touched groups into `target_gid` while preserving their member labels.
            for &other_gid in &existing_groups[1..] {
                let to_move: Vec<i64> = query_vec(
                    self.connection,
                    "SELECT archive_id FROM edition_group_member
                     WHERE group_id = ?1
                     ORDER BY sort_order ASC, archive_id ASC",
                    [other_gid],
                    |r| r.get(0),
                )?;
                for aid in to_move {
                    exec(
                        self.connection,
                        "UPDATE edition_group_member SET group_id = ?1, sort_order = ?2 WHERE archive_id = ?3",
                        params![target_gid, next_order, aid],
                    )?;
                    next_order += 1;
                }
                exec(
                    self.connection,
                    "DELETE FROM edition_groups WHERE id = ?1",
                    [other_gid],
                )?;
            }

            // Insert any newly requested archives that were not already in any touched group.
            for &aid in &ids {
                let inserted = exec(
                    self.connection,
                    "INSERT INTO edition_group_member (archive_id, group_id, label, sort_order)
                     VALUES (?1, ?2, '', ?3)
                     ON CONFLICT(archive_id) DO NOTHING",
                    params![aid, target_gid, next_order],
                )?;
                if inserted > 0 {
                    next_order += 1;
                }
            }

            // Apply explicit label updates.
            for (&aid, label) in &sanitized_labels {
                exec(
                    self.connection,
                    "UPDATE edition_group_member SET label = ?1 WHERE archive_id = ?2 AND group_id = ?3",
                    params![label, aid, target_gid],
                )?;
            }

            exec(
                self.connection,
                "UPDATE edition_groups SET primary_archive_id = ?1, updated_at = ?2 WHERE id = ?3",
                params![chosen_primary, now, target_gid],
            )?;
            target_gid
        };

        let record = load_edition_group_record(self.connection, target_group_id)?
            .ok_or(Error::EditionGroupNotFound(target_group_id))?;
        Ok(CreateEditionGroupOutcome::Saved(record))
    }

    /// Update an edition group's primary archive, membership, and/or labels.
    /// Automatically dissolves the group when removals drop it below 2 remaining members.
    pub fn update_edition_group(
        &mut self,
        group_id: i64,
        primary_id: Option<i64>,
        add_archive_ids: &[i64],
        remove_archive_ids: &[i64],
        labels: &HashMap<i64, String>,
    ) -> Result<UpdateEditionGroupOutcome> {
        let current_primary: i64 = query_opt(
            self.connection,
            "SELECT primary_archive_id FROM edition_groups WHERE id = ?1",
            [group_id],
            |r| r.get(0),
        )?
        .ok_or(Error::EditionGroupNotFound(group_id))?;

        let add_ids = dedup_preserve_order(add_archive_ids);
        let remove_ids = dedup_preserve_order(remove_archive_ids);
        if primary_id.is_none() && add_ids.is_empty() && remove_ids.is_empty() && labels.is_empty()
        {
            return Err(Error::InvalidEditionGroup(
                "at least one update field is required".into(),
            ));
        }
        let remove_set: HashSet<i64> = remove_ids.iter().copied().collect();
        for &aid in &add_ids {
            if remove_set.contains(&aid) {
                return Err(Error::InvalidEditionGroup(format!(
                    "archive {aid} cannot be in both add_archive_ids and remove_archive_ids"
                )));
            }
        }
        let sanitized_labels = sanitize_labels(labels)?;

        // Verify all archives to add exist.
        for &aid in &add_ids {
            let exists: bool = query_one(
                self.connection,
                "SELECT EXISTS(SELECT 1 FROM archive WHERE id = ?1)",
                [aid],
                |r| r.get(0),
            )?;
            if !exists {
                return Err(Error::ArchiveNotFound(aid));
            }
        }

        let current_members: HashSet<i64> = query_vec(
            self.connection,
            "SELECT archive_id FROM edition_group_member WHERE group_id = ?1",
            [group_id],
            |r| r.get(0),
        )?
        .into_iter()
        .collect();
        for &aid in &remove_ids {
            if !current_members.contains(&aid) {
                return Err(Error::InvalidEditionGroup(format!(
                    "archive {aid} is not a member of edition group {group_id}"
                )));
            }
        }

        let mut projected = current_members.clone();
        for &aid in &remove_ids {
            projected.remove(&aid);
        }
        for &aid in &add_ids {
            projected.insert(aid);
        }
        if projected.len() > MAX_EDITION_GROUP_MEMBERS {
            return Err(Error::InvalidEditionGroup(format!(
                "edition group cannot exceed {MAX_EDITION_GROUP_MEMBERS} members"
            )));
        }
        if projected.len() < 2 {
            if !add_ids.is_empty() || primary_id.is_some() || !sanitized_labels.is_empty() {
                return Err(Error::InvalidEditionGroup(
                    "cannot dissolve an edition group while adding members or updating primary/labels".into(),
                ));
            }
            exec(
                self.connection,
                "DELETE FROM edition_groups WHERE id = ?1",
                [group_id],
            )?;
            return Ok(UpdateEditionGroupOutcome {
                dissolved: true,
                group: None,
            });
        }
        if let Some(pid) = primary_id
            && !projected.contains(&pid)
        {
            return Err(Error::InvalidEditionGroup(
                "primary_id must be a member of the edition group".into(),
            ));
        }
        for &label_aid in sanitized_labels.keys() {
            if !projected.contains(&label_aid) {
                return Err(Error::InvalidEditionGroup(format!(
                    "label archive {label_aid} is not a member of the edition group"
                )));
            }
        }

        let now = now_ms();
        // Remove detached members from `group_id`.
        for &aid in &remove_ids {
            exec(
                self.connection,
                "DELETE FROM edition_group_member WHERE group_id = ?1 AND archive_id = ?2",
                params![group_id, aid],
            )?;
        }

        // Add new members (detaching cleanly from another group if they already belonged to one).
        let mut next_order: i64 = query_one(
            self.connection,
            "SELECT coalesce(max(sort_order), -1) + 1 FROM edition_group_member WHERE group_id = ?1",
            [group_id],
            |r| r.get(0),
        )?;
        for &aid in &add_ids {
            if current_members.contains(&aid) {
                continue;
            }
            let carried_label = if let Some(other_gid) = query_opt(
                self.connection,
                "SELECT group_id FROM edition_group_member WHERE archive_id = ?1",
                [aid],
                |r| r.get::<_, i64>(0),
            )? {
                detach_archive_from_group(self.connection, aid, other_gid, now)?
            } else {
                String::new()
            };
            exec(
                self.connection,
                "INSERT INTO edition_group_member (archive_id, group_id, label, sort_order)
                 VALUES (?1, ?2, ?3, ?4)",
                params![aid, group_id, carried_label, next_order],
            )?;
            next_order += 1;
        }

        let remaining: Vec<i64> = query_vec(
            self.connection,
            "SELECT archive_id FROM edition_group_member
             WHERE group_id = ?1
             ORDER BY sort_order ASC, archive_id ASC",
            [group_id],
            |r| r.get(0),
        )?;
        if remaining.len() < 2 {
            exec(
                self.connection,
                "DELETE FROM edition_groups WHERE id = ?1",
                [group_id],
            )?;
            return Ok(UpdateEditionGroupOutcome {
                dissolved: true,
                group: None,
            });
        }

        let chosen_primary = match primary_id {
            Some(pid) => pid,
            None if remaining.contains(&current_primary) => current_primary,
            None => remaining[0],
        };
        exec(
            self.connection,
            "UPDATE edition_groups SET primary_archive_id = ?1, updated_at = ?2 WHERE id = ?3",
            params![chosen_primary, now, group_id],
        )?;
        for (&aid, label) in &sanitized_labels {
            exec(
                self.connection,
                "UPDATE edition_group_member SET label = ?1 WHERE archive_id = ?2 AND group_id = ?3",
                params![label, aid, group_id],
            )?;
        }

        let record = load_edition_group_record(self.connection, group_id)?
            .ok_or(Error::EditionGroupNotFound(group_id))?;
        Ok(UpdateEditionGroupOutcome {
            dissolved: false,
            group: Some(record),
        })
    }

    /// Dissolve an edition group and its memberships while leaving all archives intact.
    /// Returns `true` if a group existed and was deleted.
    pub fn dissolve_edition_group(&mut self, group_id: i64) -> Result<bool> {
        let removed = exec(
            self.connection,
            "DELETE FROM edition_groups WHERE id = ?1",
            [group_id],
        )?;
        Ok(removed > 0)
    }
}
