use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension};

use crate::model::{Entry, EntrySummary, Kind, MimeContent};

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("create db parent dir {path}: {source}")]
    CreateDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("open db {path}: {source}")]
    Open {
        path: PathBuf,
        #[source]
        source: rusqlite::Error,
    },
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

type Result<T> = std::result::Result<T, DbError>;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS items (
    uuid          TEXT    PRIMARY KEY,
    kind          TEXT    NOT NULL CHECK(kind IN ('text', 'image')),
    primary_mime  TEXT    NOT NULL,
    primary_hash  BLOB    NOT NULL UNIQUE,
    preview       TEXT,
    created_at    INTEGER NOT NULL,
    last_used_at  INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS mimes (
    item_uuid  TEXT NOT NULL REFERENCES items(uuid) ON DELETE CASCADE,
    mime       TEXT NOT NULL,
    content    BLOB NOT NULL,
    PRIMARY KEY (item_uuid, mime)
);

CREATE INDEX IF NOT EXISTS idx_items_last_used ON items(last_used_at DESC);
"#;

pub struct Db {
    conn: Connection,
}

pub enum RecordResult {
    Inserted(String),
    Existed(String),
}

impl RecordResult {
    pub fn uuid(self) -> String {
        match self {
            RecordResult::Inserted(u) | RecordResult::Existed(u) => u,
        }
    }
}

impl Db {
    /// The launcher only reads history. Leave schema creation and WAL setup
    /// to the daemon so an existing writer cannot stall startup on a write.
    pub fn open_read_only(path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(
            |source| DbError::Open {
                path: path.to_path_buf(),
                source,
            },
        )?;
        Ok(Self { conn })
    }

    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| DbError::CreateDir {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let conn = Connection::open(path).map_err(|source| DbError::Open {
            path: path.to_path_buf(),
            source,
        })?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self { conn })
    }

    /// Record a freshly-synced item. Dedups via the primary mime's content
    /// hash. On insert, all `extras` are stored too. On dedup, missing extras
    /// from the new sync are added (a previous capture might have missed mimes
    /// the source app now offers).
    pub fn record(
        &self,
        kind: Kind,
        primary_mime: &str,
        primary_content: &[u8],
        preview: Option<&str>,
        extras: &[MimeContent],
    ) -> Result<RecordResult> {
        let now = unix_now();
        self.record_with_ts(kind, primary_mime, primary_content, preview, extras, now)
    }

    pub fn record_with_ts(
        &self,
        kind: Kind,
        primary_mime: &str,
        primary_content: &[u8],
        preview: Option<&str>,
        extras: &[MimeContent],
        ts: i64,
    ) -> Result<RecordResult> {
        let hash = blake3::hash(primary_content);
        let hash_bytes = hash.as_bytes();

        let tx = self.conn.unchecked_transaction()?;

        if let Some(uuid) = tx
            .query_row(
                "SELECT uuid FROM items WHERE primary_hash = ?1",
                params![hash_bytes],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        {
            tx.execute(
                "UPDATE items SET last_used_at = ?1 WHERE uuid = ?2",
                params![ts, uuid],
            )?;
            // Merge any new mimes we now see that we didn't before.
            insert_mimes(&tx, &uuid, primary_mime, primary_content, extras)?;
            tx.commit()?;
            return Ok(RecordResult::Existed(uuid));
        }

        let uuid = uuid::Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO items \
                 (uuid, kind, primary_mime, primary_hash, preview, created_at, last_used_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
            params![uuid, kind.as_str(), primary_mime, hash_bytes, preview, ts],
        )?;
        insert_mimes(&tx, &uuid, primary_mime, primary_content, extras)?;
        tx.commit()?;
        Ok(RecordResult::Inserted(uuid))
    }

    pub fn touch(&self, uuid: &str) -> Result<()> {
        let now = unix_now();
        self.conn.execute(
            "UPDATE items SET last_used_at = ?1 WHERE uuid = ?2",
            params![now, uuid],
        )?;
        Ok(())
    }

    /// Apply LIMIT to items before expanding their MIME names. SQLite can
    /// read length(BLOB) from the record header without reading its contents.
    pub fn list_summaries(&self, limit: usize) -> Result<Vec<EntrySummary>> {
        let mut stmt = self.conn.prepare(
            "WITH recent AS (
                 SELECT rowid AS id, uuid, kind, primary_mime, preview, last_used_at
                 FROM items ORDER BY last_used_at DESC, rowid LIMIT ?1
             )
             SELECT i.uuid, i.kind, i.primary_mime, i.preview, m.mime,
                    CASE WHEN i.kind = 'image' AND m.mime = i.primary_mime
                         THEN length(m.content) END
             FROM recent i LEFT JOIN mimes m ON m.item_uuid = i.uuid
             ORDER BY i.last_used_at DESC, i.id, m.mime",
        )?;
        let mut rows = stmt.query([limit])?;
        let mut entries: Vec<EntrySummary> = Vec::new();
        while let Some(row) = rows.next()? {
            let uuid: String = row.get(0)?;
            if entries.last().is_none_or(|entry| entry.uuid != uuid) {
                entries.push(EntrySummary {
                    uuid,
                    kind: Kind::parse(&row.get::<_, String>(1)?).unwrap_or(Kind::Text),
                    primary_mime: row.get(2)?,
                    preview: row.get(3)?,
                    mimes: Vec::new(),
                    image_bytes: 0,
                });
            }
            let entry = entries.last_mut().unwrap();
            if let Some(mime) = row.get(4)? {
                entry.mimes.push(mime);
            }
            if let Some(size) = row.get(5)? {
                entry.image_bytes = size;
            }
        }
        Ok(entries)
    }

    /// Read exactly one representation. Only text previews use a byte limit.
    pub fn get_mime(
        &self,
        uuid: &str,
        mime: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Option<MimeContent>> {
        // Open the blob while the SELECT still pins its snapshot. A prune
        // cannot recycle this rowid between the lookup and the read.
        let selected = self
            .conn
            .query_row(
                "SELECT m.rowid, m.mime
                 FROM items i JOIN mimes m ON m.item_uuid = i.uuid
                 WHERE i.uuid = ?1 AND m.mime = coalesce(?2, i.primary_mime)",
                params![uuid, mime],
                |row| {
                    let blob = self.conn.blob_open(
                        rusqlite::DatabaseName::Main,
                        "mimes",
                        "content",
                        row.get(0)?,
                        true,
                    )?;
                    let size = limit.unwrap_or(usize::MAX).min(blob.len());
                    let mut content = vec![0; size];
                    blob.read_at_exact(&mut content, 0)?;
                    Ok(MimeContent {
                        mime: row.get(1)?,
                        content,
                    })
                },
            )
            .optional()?;
        Ok(selected)
    }

    pub fn list(&self, limit: usize) -> Result<Vec<Entry>> {
        // Two queries instead of N+1: items page first, then a single mimes
        // query restricted to that page's UUIDs and stitched in memory.
        let mut stmt = self.conn.prepare(
            "SELECT uuid, kind, primary_mime, preview, created_at, last_used_at \
             FROM items ORDER BY last_used_at DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |r| {
            let kind_str: String = r.get(1)?;
            let kind = Kind::parse(&kind_str).unwrap_or(Kind::Text);
            Ok(Entry {
                uuid: r.get(0)?,
                kind,
                primary_mime: r.get(2)?,
                preview: r.get(3)?,
                created_at: r.get(4)?,
                last_used_at: r.get(5)?,
                mimes: Vec::new(),
            })
        })?;
        let mut out: Vec<Entry> = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        if out.is_empty() {
            return Ok(out);
        }

        let mut by_uuid: std::collections::HashMap<&str, &mut Vec<MimeContent>> = out
            .iter_mut()
            .map(|e| (e.uuid.as_str(), &mut e.mimes))
            .collect();

        let placeholders = std::iter::repeat_n("?", by_uuid.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT item_uuid, mime, content FROM mimes \
             WHERE item_uuid IN ({placeholders}) ORDER BY mime"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let uuids: Vec<&str> = by_uuid.keys().copied().collect();
        let rows = stmt.query_map(rusqlite::params_from_iter(uuids), |r| {
            Ok((
                r.get::<_, String>(0)?,
                MimeContent {
                    mime: r.get(1)?,
                    content: r.get(2)?,
                },
            ))
        })?;
        for row in rows {
            let (uuid, mc) = row?;
            if let Some(vec) = by_uuid.get_mut(uuid.as_str()) {
                vec.push(mc);
            }
        }
        Ok(out)
    }

    pub fn get(&self, uuid: &str) -> Result<Option<Entry>> {
        let entry = self
            .conn
            .query_row(
                "SELECT uuid, kind, primary_mime, preview, created_at, last_used_at \
                 FROM items WHERE uuid = ?1",
                params![uuid],
                |r| {
                    let kind_str: String = r.get(1)?;
                    let kind = Kind::parse(&kind_str).unwrap_or(Kind::Text);
                    Ok(Entry {
                        uuid: r.get(0)?,
                        kind,
                        primary_mime: r.get(2)?,
                        preview: r.get(3)?,
                        created_at: r.get(4)?,
                        last_used_at: r.get(5)?,
                        mimes: Vec::new(),
                    })
                },
            )
            .optional()?;
        let Some(mut entry) = entry else {
            return Ok(None);
        };
        entry.mimes = self.load_mimes(&entry.uuid)?;
        Ok(Some(entry))
    }

    fn load_mimes(&self, uuid: &str) -> Result<Vec<MimeContent>> {
        let mut stmt = self
            .conn
            .prepare("SELECT mime, content FROM mimes WHERE item_uuid = ?1 ORDER BY mime")?;
        let rows = stmt.query_map(params![uuid], |r| {
            Ok(MimeContent {
                mime: r.get(0)?,
                content: r.get(1)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn prune(&self, keep: usize) -> Result<usize> {
        let n = self.conn.execute(
            "DELETE FROM items WHERE uuid NOT IN (\
                 SELECT uuid FROM items ORDER BY last_used_at DESC LIMIT ?1\
             )",
            params![keep as i64],
        )?;
        Ok(n)
    }
}

fn insert_mimes(
    tx: &rusqlite::Transaction<'_>,
    uuid: &str,
    primary_mime: &str,
    primary_content: &[u8],
    extras: &[MimeContent],
) -> Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO mimes (item_uuid, mime, content) VALUES (?1, ?2, ?3)",
        params![uuid, primary_mime, primary_content],
    )?;
    for extra in extras {
        if extra.mime == primary_mime {
            continue;
        }
        tx.execute(
            "INSERT OR IGNORE INTO mimes (item_uuid, mime, content) VALUES (?1, ?2, ?3)",
            params![uuid, extra.mime, extra.content],
        )?;
    }
    Ok(())
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Db {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        Db { conn }
    }

    #[test]
    fn summaries_limit_items_before_expanding_sorted_mimes() {
        let db = fixture();
        db.record_with_ts(Kind::Text, "text/plain", b"old", Some("old"), &[], 10)
            .unwrap();
        let image = db
            .record_with_ts(
                Kind::Image,
                "image/png",
                &vec![42; 1_000_000],
                None,
                &[MimeContent {
                    mime: "image/jpeg".into(),
                    content: vec![1, 2],
                }],
                20,
            )
            .unwrap()
            .uuid();
        let text = db
            .record_with_ts(
                Kind::Text,
                "text/plain",
                b"line one\ntwo",
                Some("line one"),
                &[],
                20,
            )
            .unwrap()
            .uuid();

        assert!(db.list_summaries(0).unwrap().is_empty());
        let page = db.list_summaries(2).unwrap();
        assert_eq!(page.len(), 2);
        assert_eq!(page[0].uuid, image);
        assert_eq!(page[0].kind, Kind::Image);
        assert_eq!(page[0].image_bytes, 1_000_000);
        assert_eq!(page[0].mimes, ["image/jpeg", "image/png"]);
        assert_eq!(page[1].uuid, text);
        assert_eq!(page[1].preview.as_deref(), Some("line one"));
        assert_eq!(page[1].mimes, ["text/plain"]);
    }

    #[test]
    fn selected_mime_is_bounded_only_for_previews_and_handles_pruning() {
        let db = fixture();
        let uuid = db
            .record(
                Kind::Text,
                "text/plain",
                b"complete",
                Some("complete"),
                &[MimeContent {
                    mime: "text/html".into(),
                    content: b"<p>complete</p>".to_vec(),
                }],
            )
            .unwrap()
            .uuid();

        let preview = db
            .get_mime(&uuid, Some("text/html"), Some(3))
            .unwrap()
            .unwrap();
        assert_eq!(preview.content, b"<p>");
        let full = db.get_mime(&uuid, None, None).unwrap().unwrap();
        assert_eq!(full.mime, "text/plain");
        assert_eq!(full.content, b"complete");
        let html = db
            .get_mime(&uuid, Some("text/html"), None)
            .unwrap()
            .unwrap();
        assert_eq!(html.content, b"<p>complete</p>");
        assert!(db
            .get_mime(&uuid, Some("text/unknown"), None)
            .unwrap()
            .is_none());
        db.prune(0).unwrap();
        assert!(db.get_mime(&uuid, None, None).unwrap().is_none());
    }
}
