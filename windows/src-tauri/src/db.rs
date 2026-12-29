use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

pub const SCHEMA_VERSION: i64 = 2;

pub fn now_ts() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Clone, Debug)]
pub struct NewItem {
    pub kind: String,
    pub body: String,
    pub data: Option<Vec<u8>>,
    pub uti: Option<String>,
    pub paths: Option<String>,
    pub thumb: Option<String>,
    pub hash: String,
    pub src_bundle: Option<String>,
    pub src_name: Option<String>,
    pub size_bytes: i64,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct Item {
    pub id: i64,
    pub kind: String,
    pub body: String,
    pub data: Option<Vec<u8>>,
    pub uti: Option<String>,
    pub paths: Option<String>,
    pub thumb: Option<String>,
    pub hash: String,
    pub src_bundle: Option<String>,
    pub src_name: Option<String>,
    pub created_at: i64,
    pub size_bytes: i64,
}

#[derive(Clone, Debug)]
pub struct DisplayRow {
    pub id: i64,
    pub kind: String,
    pub body: String,
    pub src_name: Option<String>,
    pub created_at: i64,
    pub paths: Option<String>,
    pub thumb: Option<String>,
}

pub struct Db {
    conn: Mutex<Connection>,
}

const CREATE_V2: &str = r#"
CREATE TABLE IF NOT EXISTS items (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  kind       TEXT    NOT NULL DEFAULT 'text',
  body       TEXT    NOT NULL DEFAULT '',
  data       BLOB,
  uti        TEXT,
  paths      TEXT,
  thumb      TEXT,
  hash       TEXT    NOT NULL DEFAULT '',
  src_bundle TEXT,
  src_name   TEXT,
  created_at INTEGER NOT NULL,
  size_bytes INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_items_hash ON items(hash);
CREATE INDEX IF NOT EXISTS idx_items_created ON items(created_at DESC);
"#;

fn escape_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

fn open_raw(path: &Path) -> Result<Connection, String> {
    let conn = Connection::open(path).map_err(|e| format!("打开数据库失败: {e}"))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA secure_delete = ON;",
    )
    .map_err(|e| format!("设置 PRAGMA 失败: {e}"))?;
    Ok(conn)
}

fn quick_check_ok(conn: &Connection) -> bool {
    match conn.query_row("PRAGMA quick_check;", [], |r| r.get::<_, String>(0)) {
        Ok(v) => v == "ok",
        Err(_) => false,
    }
}

fn user_version(conn: &Connection) -> i64 {
    conn.query_row("PRAGMA user_version;", [], |r| r.get::<_, i64>(0))
        .unwrap_or(0)
}

fn rename_broken(path: &Path) {
    let ts = now_ts();
    let dir = path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let base = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "clipboard.db".into());
    let broken = dir.join(format!("{base}.broken-{ts}"));
    let _ = std::fs::rename(path, &broken);
    let _ = std::fs::rename(
        dir.join(format!("{base}-wal")),
        dir.join(format!("{base}.broken-{ts}-wal")),
    );
    let _ = std::fs::rename(
        dir.join(format!("{base}-shm")),
        dir.join(format!("{base}.broken-{ts}-shm")),
    );
}

fn init_schema(conn: &Connection) -> Result<(), String> {
    let version = user_version(conn);
    if version == 0 {
        conn.execute_batch(CREATE_V2)
            .map_err(|e| format!("建表失败: {e}"))?;
        conn.execute_batch("PRAGMA user_version = 2;")
            .map_err(|e| format!("写 schema 版本失败: {e}"))?;
    } else if version == 1 {
        conn.execute_batch(
            "ALTER TABLE items ADD COLUMN kind TEXT NOT NULL DEFAULT 'text';
             ALTER TABLE items ADD COLUMN data BLOB;
             ALTER TABLE items ADD COLUMN uti TEXT;
             ALTER TABLE items ADD COLUMN paths TEXT;
             ALTER TABLE items ADD COLUMN thumb TEXT;
             ALTER TABLE items ADD COLUMN hash TEXT NOT NULL DEFAULT '';
             CREATE INDEX IF NOT EXISTS idx_items_hash ON items(hash);
             CREATE INDEX IF NOT EXISTS idx_items_created ON items(created_at DESC);",
        )
        .map_err(|e| format!("迁移 schema 失败: {e}"))?;
        conn.execute_batch("PRAGMA user_version = 2;")
            .map_err(|e| format!("写 schema 版本失败: {e}"))?;
    } else if version != SCHEMA_VERSION {
        return Err(format!("未知的 schema 版本: {version}"));
    }
    Ok(())
}

impl Db {
    pub fn open(path: &Path) -> Result<Db, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建数据目录失败: {e}"))?;
        }
        let mut attempt = 0;
        loop {
            attempt += 1;
            let conn = open_raw(path)?;
            if !quick_check_ok(&conn) {
                drop(conn);
                rename_broken(path);
                if attempt == 1 {
                    continue;
                }
                return Err("数据库损坏且重建失败".into());
            }
            init_schema(&conn)?;
            return Ok(Db {
                conn: Mutex::new(conn),
            });
        }
    }

    fn find_by_hash(conn: &Connection, hash: &str) -> Option<i64> {
        if hash.is_empty() {
            return None;
        }
        conn.query_row(
            "SELECT id FROM items WHERE hash = ? ORDER BY created_at DESC, id DESC LIMIT 1",
            params![hash],
            |r| r.get::<_, i64>(0),
        )
        .optional()
        .ok()
        .flatten()
    }

    /// 与 Mac 版 db.insert 对齐：同 hash 命中已有条目时更新原条目并返回其 id，不新增行
    pub fn insert(&self, item: &NewItem) -> Option<i64> {
        let conn = self.conn.lock().ok()?;
        let now = now_ts();
        if let Some(existing) = Self::find_by_hash(&conn, &item.hash) {
            conn.execute(
                "UPDATE items SET created_at = ?, src_bundle = ?, src_name = ?, body = ?, paths = ?, size_bytes = ? WHERE id = ?",
                params![
                    now,
                    item.src_bundle,
                    item.src_name,
                    item.body,
                    item.paths,
                    item.size_bytes,
                    existing
                ],
            )
            .ok()?;
            return Some(existing);
        }
        conn.execute(
            "INSERT INTO items (kind, body, data, uti, paths, thumb, hash, src_bundle, src_name, created_at, size_bytes)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                item.kind,
                item.body,
                item.data,
                item.uti,
                item.paths,
                item.thumb,
                item.hash,
                item.src_bundle,
                item.src_name,
                now,
                item.size_bytes
            ],
        )
        .ok()?;
        Some(conn.last_insert_rowid())
    }

    pub fn get(&self, id: i64) -> Option<Item> {
        let conn = self.conn.lock().ok()?;
        conn.query_row(
            "SELECT id, kind, body, data, uti, paths, thumb, hash, src_bundle, src_name, created_at, size_bytes
             FROM items WHERE id = ?",
            params![id],
            |r| {
                Ok(Item {
                    id: r.get(0)?,
                    kind: r.get::<_, Option<String>>(1)?.unwrap_or_else(|| "text".into()),
                    body: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    data: r.get(3)?,
                    uti: r.get(4)?,
                    paths: r.get(5)?,
                    thumb: r.get(6)?,
                    hash: r.get::<_, Option<String>>(7)?.unwrap_or_default(),
                    src_bundle: r.get(8)?,
                    src_name: r.get(9)?,
                    created_at: r.get(10)?,
                    size_bytes: r.get::<_, Option<i64>>(11)?.unwrap_or(0),
                })
            },
        )
        .optional()
        .ok()
        .flatten()
    }

    fn build_where(keywords: &[String], kind: &str) -> (Vec<String>, Vec<String>) {
        let mut where_parts: Vec<String> = Vec::new();
        let mut binds: Vec<String> = Vec::new();
        if kind == "text" || kind == "image" || kind == "file" {
            where_parts.push("kind = ?".into());
            binds.push(kind.to_string());
        }
        if kind != "image" {
            for kw in keywords {
                if kw.is_empty() {
                    continue;
                }
                where_parts.push("body LIKE ? ESCAPE '\\'".into());
                binds.push(format!("%{}%", escape_like(kw)));
            }
        }
        (where_parts, binds)
    }

    pub fn search_display(&self, keywords: &[String], limit: usize, kind: &str) -> Vec<DisplayRow> {
        let conn = match self.conn.lock() {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        };
        let (where_parts, binds) = Self::build_where(keywords, kind);
        let mut sql = String::from(
            "SELECT id, kind, substr(body, 1, 300) AS body, src_name, created_at, paths, thumb FROM items",
        );
        if !where_parts.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&where_parts.join(" AND "));
        }
        sql.push_str(&format!(" ORDER BY created_at DESC, id DESC LIMIT {}", limit));
        let mut stmt = match conn.prepare(&sql) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows = stmt.query_map(params_from_iter(binds.iter()), |r| {
            Ok(DisplayRow {
                id: r.get(0)?,
                kind: r.get::<_, Option<String>>(1)?.unwrap_or_else(|| "text".into()),
                body: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                src_name: r.get(3)?,
                created_at: r.get(4)?,
                paths: r.get(5)?,
                thumb: r.get(6)?,
            })
        });
        match rows {
            Ok(iter) => iter.flatten().collect(),
            Err(_) => Vec::new(),
        }
    }

    pub fn count(&self, keywords: &[String], kind: &str) -> i64 {
        let conn = match self.conn.lock() {
            Ok(c) => c,
            Err(_) => return 0,
        };
        let (where_parts, binds) = Self::build_where(keywords, kind);
        let mut sql = String::from("SELECT COUNT(*) AS n FROM items");
        if !where_parts.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&where_parts.join(" AND "));
        }
        conn.query_row(&sql, params_from_iter(binds.iter()), |r| r.get::<_, i64>(0))
            .unwrap_or(0)
    }

    /// 粘贴或 Ctrl+C 成功后按「重新复制一次」处理：刷新时间、来源
    pub fn recopy(&self, id: i64, src_bundle: Option<&str>, src_name: Option<&str>) -> bool {
        let conn = match self.conn.lock() {
            Ok(c) => c,
            Err(_) => return false,
        };
        conn.execute(
            "UPDATE items SET created_at = ?, src_bundle = ?, src_name = ? WHERE id = ?",
            params![now_ts(), src_bundle, src_name, id],
        )
        .map(|n| n > 0)
        .unwrap_or(false)
    }

    pub fn delete(&self, id: i64) -> bool {
        let conn = match self.conn.lock() {
            Ok(c) => c,
            Err(_) => return false,
        };
        conn.execute("DELETE FROM items WHERE id = ?", params![id])
            .map(|n| n > 0)
            .unwrap_or(false)
    }

    pub fn cleanup_binary(&self, days: u32) -> usize {
        let conn = match self.conn.lock() {
            Ok(c) => c,
            Err(_) => return 0,
        };
        let cutoff = now_ts() - (days as i64) * 86400;
        conn.execute(
            "DELETE FROM items WHERE kind IN ('image', 'file') AND created_at < ?",
            params![cutoff],
        )
        .unwrap_or(0)
    }
}

/// 展开正文：最多返回前 20000 字（按 Unicode 字符计），超出时 truncated = true
pub fn expand_body(body: &str) -> (String, bool) {
    const LIMIT: usize = 20000;
    let mut count = 0usize;
    for (idx, _) in body.char_indices() {
        if count == LIMIT {
            return (body[..idx].to_string(), true);
        }
        count += 1;
    }
    (body.to_string(), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_truncates_at_20000_chars() {
        let s: String = std::iter::repeat('字').take(20005).collect();
        let (out, truncated) = expand_body(&s);
        assert!(truncated);
        assert_eq!(out.chars().count(), 20000);
        let (out2, t2) = expand_body("hello");
        assert!(!t2);
        assert_eq!(out2, "hello");
    }
}
