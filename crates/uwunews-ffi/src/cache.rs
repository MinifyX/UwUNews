//! The local SQLite: a copy of what the UwUMail server holds, so lists open at once and stay
//! readable offline. Nothing here is the original; a sign-out or a broken file just means
//! loading it again.

use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use std::collections::HashMap;
use std::path::Path;

pub type Result<T> = rusqlite::Result<T>;

/// Bump to start from an empty cache when the tables change.
const VERSION: i64 = 1;

const SCHEMA: &str = r#"
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE sources (
    id TEXT PRIMARY KEY, kind TEXT NOT NULL, url TEXT, title TEXT NOT NULL, site_url TEXT,
    icon_url TEXT, notify INTEGER NOT NULL, position INTEGER NOT NULL, folder TEXT,
    last_fetch_at INTEGER, last_error TEXT
);
CREATE TABLE collections (
    id TEXT PRIMARY KEY, name TEXT NOT NULL, symbol TEXT NOT NULL, color TEXT NOT NULL,
    -- JSON: null for all sources, else a list of ids.
    source_ids TEXT NOT NULL, any_words TEXT NOT NULL, all_words TEXT NOT NULL,
    exclude_words TEXT NOT NULL, search_content INTEGER NOT NULL, notify INTEGER NOT NULL,
    position INTEGER NOT NULL
);
CREATE TABLE collection_items (
    collection_id TEXT NOT NULL, item_id TEXT NOT NULL, PRIMARY KEY (collection_id, item_id)
) WITHOUT ROWID;
CREATE TABLE items (
    id TEXT PRIMARY KEY, source_id TEXT NOT NULL, email_id TEXT, title TEXT NOT NULL,
    summary TEXT NOT NULL, link TEXT, author TEXT, image_url TEXT, published_at INTEGER,
    sort_at INTEGER NOT NULL, read INTEGER NOT NULL, starred INTEGER NOT NULL,
    -- Loaded when the article is opened.
    content_html TEXT
);
CREATE INDEX items_order ON items (sort_at DESC, id);
CREATE INDEX items_source ON items (source_id, read);
"#;

#[derive(Debug, Clone, PartialEq)]
pub struct SourceRow {
    pub id: String,
    pub kind: String,
    pub url: Option<String>,
    pub title: String,
    pub site_url: Option<String>,
    pub icon_url: Option<String>,
    pub notify: bool,
    pub position: i64,
    pub folder: Option<String>,
    pub last_fetch_at: Option<i64>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CollectionRow {
    pub id: String,
    pub name: String,
    pub symbol: String,
    pub color: String,
    pub source_ids: Option<Vec<String>>,
    pub any: Vec<String>,
    pub all: Vec<String>,
    pub exclude: Vec<String>,
    pub search_content: bool,
    pub notify: bool,
    pub position: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ItemRow {
    pub id: String,
    pub source_id: String,
    pub email_id: Option<String>,
    pub title: String,
    pub summary: String,
    pub link: Option<String>,
    pub author: Option<String>,
    pub image_url: Option<String>,
    pub published_at: Option<i64>,
    pub sort_at: i64,
    pub read: bool,
    pub starred: bool,
}

/// Which items a list shows.
#[derive(Debug, Clone, Default)]
pub struct ItemFilter {
    pub source_id: Option<String>,
    pub collection_id: Option<String>,
    pub starred: bool,
    pub since: Option<i64>,
    pub unread_only: bool,
    pub search: Option<String>,
    /// Only after this item in the order: its `sort_at` and id.
    pub before: Option<(i64, String)>,
    pub limit: u32,
}

pub struct Cache {
    db: Connection,
}

fn json_list(list: &[String]) -> String {
    serde_json::to_string(list).unwrap_or_else(|_| "[]".into())
}

fn list_of(text: String) -> Vec<String> {
    serde_json::from_str(&text).unwrap_or_default()
}

impl Cache {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version != VERSION {
            // A cache: an old or unknown layout is dropped, not migrated.
            db.execute_batch(
                "DROP TABLE IF EXISTS meta; DROP TABLE IF EXISTS sources; DROP TABLE IF EXISTS collections;
                 DROP TABLE IF EXISTS collection_items; DROP TABLE IF EXISTS items;",
            )?;
            db.execute_batch(SCHEMA)?;
            db.pragma_update(None, "user_version", VERSION)?;
        }
        Ok(Self { db })
    }

    pub fn clear(&self) -> Result<()> {
        self.db.execute_batch(
            "DELETE FROM meta; DELETE FROM sources; DELETE FROM collections;
             DELETE FROM collection_items; DELETE FROM items;",
        )
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        self.db
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()
    }

    pub fn set_meta(&self, key: &str, value: Option<&str>) -> Result<()> {
        match value {
            Some(value) => self.db.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )?,
            None => self.db.execute("DELETE FROM meta WHERE key = ?1", [key])?,
        };
        Ok(())
    }

    // ── Sources and collections: few, so always replaced whole ─────────────

    pub fn replace_sources(&mut self, rows: &[SourceRow]) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM sources", [])?;
        for s in rows {
            tx.execute(
                "INSERT INTO sources VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    s.id,
                    s.kind,
                    s.url,
                    s.title,
                    s.site_url,
                    s.icon_url,
                    s.notify,
                    s.position,
                    s.folder,
                    s.last_fetch_at,
                    s.last_error
                ],
            )?;
        }
        // Items of a source that is gone go with it.
        tx.execute(
            "DELETE FROM items WHERE source_id NOT IN (SELECT id FROM sources)",
            [],
        )?;
        tx.commit()
    }

    pub fn sources(&self) -> Result<Vec<SourceRow>> {
        let mut stmt = self.db.prepare(
            "SELECT id, kind, url, title, site_url, icon_url, notify, position, folder, last_fetch_at,
                    last_error FROM sources ORDER BY position, title COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(SourceRow {
                id: r.get(0)?,
                kind: r.get(1)?,
                url: r.get(2)?,
                title: r.get(3)?,
                site_url: r.get(4)?,
                icon_url: r.get(5)?,
                notify: r.get(6)?,
                position: r.get(7)?,
                folder: r.get(8)?,
                last_fetch_at: r.get(9)?,
                last_error: r.get(10)?,
            })
        })?;
        rows.collect()
    }

    pub fn replace_collections(&mut self, rows: &[CollectionRow]) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM collections", [])?;
        for c in rows {
            tx.execute(
                "INSERT INTO collections VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    c.id,
                    c.name,
                    c.symbol,
                    c.color,
                    serde_json::to_string(&c.source_ids).unwrap_or_else(|_| "null".into()),
                    json_list(&c.any),
                    json_list(&c.all),
                    json_list(&c.exclude),
                    c.search_content,
                    c.notify,
                    c.position
                ],
            )?;
        }
        tx.execute(
            "DELETE FROM collection_items WHERE collection_id NOT IN (SELECT id FROM collections)",
            [],
        )?;
        tx.commit()
    }

    pub fn collections(&self) -> Result<Vec<CollectionRow>> {
        let mut stmt = self.db.prepare(
            "SELECT id, name, symbol, color, source_ids, any_words, all_words, exclude_words,
                    search_content, notify, position FROM collections ORDER BY position, name",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(CollectionRow {
                id: r.get(0)?,
                name: r.get(1)?,
                symbol: r.get(2)?,
                color: r.get(3)?,
                source_ids: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or(None),
                any: list_of(r.get(5)?),
                all: list_of(r.get(6)?),
                exclude: list_of(r.get(7)?),
                search_content: r.get(8)?,
                notify: r.get(9)?,
                position: r.get(10)?,
            })
        })?;
        rows.collect()
    }

    pub fn set_collection_items(&mut self, collection_id: &str, ids: &[String]) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute(
            "DELETE FROM collection_items WHERE collection_id = ?1",
            [collection_id],
        )?;
        for id in ids {
            tx.execute(
                "INSERT OR IGNORE INTO collection_items VALUES (?1, ?2)",
                params![collection_id, id],
            )?;
        }
        tx.commit()
    }

    // ── Items ───────────────────────────────────────────────────────────────

    /// Adds or updates items; the article text already loaded stays.
    pub fn put_items(&mut self, rows: &[ItemRow]) -> Result<()> {
        let tx = self.db.transaction()?;
        for i in rows {
            tx.execute(
                "INSERT INTO items (id, source_id, email_id, title, summary, link, author, image_url,
                                    published_at, sort_at, read, starred)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT (id) DO UPDATE SET source_id = excluded.source_id,
                    email_id = excluded.email_id, title = excluded.title, summary = excluded.summary,
                    link = excluded.link, author = excluded.author, image_url = excluded.image_url,
                    published_at = excluded.published_at, sort_at = excluded.sort_at,
                    read = excluded.read, starred = excluded.starred",
                params![
                    i.id, i.source_id, i.email_id, i.title, i.summary, i.link, i.author, i.image_url,
                    i.published_at, i.sort_at, i.read, i.starred
                ],
            )?;
        }
        tx.commit()
    }

    pub fn remove_items(&mut self, ids: &[String]) -> Result<()> {
        let tx = self.db.transaction()?;
        for id in ids {
            tx.execute("DELETE FROM items WHERE id = ?1", [id])?;
            tx.execute("DELETE FROM collection_items WHERE item_id = ?1", [id])?;
        }
        tx.commit()
    }

    /// Keeps only these items (after loading the whole list again).
    pub fn keep_items(&mut self, ids: &[String]) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute(
            "CREATE TEMP TABLE IF NOT EXISTS keep (id TEXT PRIMARY KEY)",
            [],
        )?;
        tx.execute("DELETE FROM keep", [])?;
        for id in ids {
            tx.execute("INSERT OR IGNORE INTO keep VALUES (?1)", [id])?;
        }
        tx.execute(
            "DELETE FROM items WHERE id NOT IN (SELECT id FROM keep)",
            [],
        )?;
        tx.execute(
            "DELETE FROM collection_items WHERE item_id NOT IN (SELECT id FROM keep)",
            [],
        )?;
        tx.commit()
    }

    pub fn set_read(&mut self, ids: &[String], read: bool) -> Result<()> {
        let tx = self.db.transaction()?;
        for id in ids {
            tx.execute(
                "UPDATE items SET read = ?2 WHERE id = ?1",
                params![id, read],
            )?;
        }
        tx.commit()
    }

    pub fn set_starred(&self, id: &str, starred: bool) -> Result<()> {
        self.db.execute(
            "UPDATE items SET starred = ?2 WHERE id = ?1",
            params![id, starred],
        )?;
        Ok(())
    }

    pub fn set_content(&self, id: &str, html: &str) -> Result<()> {
        self.db.execute(
            "UPDATE items SET content_html = ?2 WHERE id = ?1",
            params![id, html],
        )?;
        Ok(())
    }

    pub fn item(&self, id: &str) -> Result<Option<(ItemRow, Option<String>)>> {
        self.db
            .query_row(
                &format!("SELECT {ITEM_COLUMNS}, content_html FROM items WHERE id = ?1"),
                [id],
                |r| Ok((item_row(r)?, r.get(12)?)),
            )
            .optional()
    }

    pub fn items(&self, filter: &ItemFilter) -> Result<Vec<ItemRow>> {
        let (clause, args) = where_clause(filter);
        let sql = format!(
            "SELECT {ITEM_COLUMNS} FROM items WHERE {clause} ORDER BY sort_at DESC, id LIMIT {}",
            filter.limit.max(1)
        );
        let mut stmt = self.db.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(args), item_row)?;
        rows.collect()
    }

    pub fn item_ids(&self, filter: &ItemFilter) -> Result<Vec<String>> {
        let (clause, args) = where_clause(filter);
        let mut stmt = self
            .db
            .prepare(&format!("SELECT id FROM items WHERE {clause}"))?;
        let rows = stmt.query_map(params_from_iter(args), |r| r.get(0))?;
        rows.collect()
    }

    pub fn count(&self, filter: &ItemFilter) -> Result<u32> {
        let (clause, args) = where_clause(filter);
        self.db.query_row(
            &format!("SELECT COUNT(*) FROM items WHERE {clause}"),
            params_from_iter(args),
            |r| r.get(0),
        )
    }

    pub fn unread_by_source(&self) -> Result<HashMap<String, u32>> {
        let mut stmt = self
            .db
            .prepare("SELECT source_id, COUNT(*) FROM items WHERE read = 0 GROUP BY source_id")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect()
    }

    pub fn unread_by_collection(&self) -> Result<HashMap<String, u32>> {
        let mut stmt = self.db.prepare(
            "SELECT c.collection_id, COUNT(*) FROM collection_items c
             JOIN items i ON i.id = c.item_id WHERE i.read = 0 GROUP BY c.collection_id",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect()
    }
}

const ITEM_COLUMNS: &str = "id, source_id, email_id, title, summary, link, author, image_url, \
                            published_at, sort_at, read, starred";

fn item_row(r: &rusqlite::Row<'_>) -> Result<ItemRow> {
    Ok(ItemRow {
        id: r.get(0)?,
        source_id: r.get(1)?,
        email_id: r.get(2)?,
        title: r.get(3)?,
        summary: r.get(4)?,
        link: r.get(5)?,
        author: r.get(6)?,
        image_url: r.get(7)?,
        published_at: r.get(8)?,
        sort_at: r.get(9)?,
        read: r.get(10)?,
        starred: r.get(11)?,
    })
}

fn where_clause(f: &ItemFilter) -> (String, Vec<rusqlite::types::Value>) {
    use rusqlite::types::Value;
    let mut parts = vec!["1 = 1".to_string()];
    let mut args: Vec<Value> = Vec::new();
    let arg = |value: Value, args: &mut Vec<Value>| {
        args.push(value);
        format!("?{}", args.len())
    };
    if let Some(id) = &f.source_id {
        parts.push(format!(
            "source_id = {}",
            arg(Value::Text(id.clone()), &mut args)
        ));
    }
    if let Some(id) = &f.collection_id {
        parts.push(format!(
            "id IN (SELECT item_id FROM collection_items WHERE collection_id = {})",
            arg(Value::Text(id.clone()), &mut args)
        ));
    }
    if f.starred {
        parts.push("starred = 1".into());
    }
    if f.unread_only {
        parts.push("read = 0".into());
    }
    if let Some(since) = f.since {
        parts.push(format!(
            "sort_at >= {}",
            arg(Value::Integer(since), &mut args)
        ));
    }
    if let Some(text) = f.search.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        let escaped = text
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let p = arg(Value::Text(format!("%{escaped}%")), &mut args);
        parts.push(format!(
            "(title LIKE {p} ESCAPE '\\' OR summary LIKE {p} ESCAPE '\\')"
        ));
    }
    if let Some((at, id)) = &f.before {
        let a = arg(Value::Integer(*at), &mut args);
        let b = arg(Value::Text(id.clone()), &mut args);
        parts.push(format!("(sort_at < {a} OR (sort_at = {a} AND id > {b}))"));
    }
    (parts.join(" AND "), args)
}
