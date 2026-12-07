use rusqlite::{params, Connection};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_ENTRIES: i64 = 20_000;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct HistoryEntry {
    pub url: String,
    pub title: String,
    pub visits: i64,
    pub last_visit: i64,
    pub bookmarked: bool,
}

/// Browsing history and bookmarks, kept in a local SQLite file.
#[derive(Clone)]
pub struct HistoryStore {
    conn: Arc<Mutex<Connection>>,
    /// Visits are written on a worker thread so that the UI thread never waits for the disk.
    visits: mpsc::Sender<(String, String)>,
}

impl HistoryStore {
    pub fn open(path: Option<PathBuf>) -> Result<Self, rusqlite::Error> {
        let conn = match path {
            Some(p) => {
                let c = Connection::open(p)?;
                c.pragma_update(None, "journal_mode", "WAL")?;
                c.pragma_update(None, "synchronous", "NORMAL")?;
                c
            }
            None => Connection::open_in_memory()?,
        };
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS pages (
                url TEXT PRIMARY KEY,
                title TEXT NOT NULL DEFAULT '',
                visits INTEGER NOT NULL DEFAULT 0,
                last_visit INTEGER NOT NULL DEFAULT 0,
                bookmarked INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_pages_last ON pages (last_visit);",
        )?;
        let conn = Arc::new(Mutex::new(conn));
        let (visits, rx) = mpsc::channel::<(String, String)>();
        let worker = conn.clone();
        std::thread::spawn(move || {
            for (url, title) in rx {
                if let Ok(c) = worker.lock() {
                    let _ = record(&c, &url, &title);
                }
            }
        });
        Ok(Self { conn, visits })
    }

    /// Records a visit; an empty title keeps the known one.
    pub fn visit(&self, url: &str, title: &str) {
        if url.starts_with("http://") || url.starts_with("https://") {
            let _ = self.visits.send((url.to_string(), title.to_string()));
        }
    }

    pub fn set_bookmark(&self, url: &str, title: &str, on: bool) -> Result<(), rusqlite::Error> {
        let c = self.conn.lock().expect("history lock");
        c.execute(
            "INSERT INTO pages (url, title, bookmarked) VALUES (?1, ?2, ?3)
             ON CONFLICT(url) DO UPDATE SET bookmarked = excluded.bookmarked",
            params![url, title, on],
        )?;
        // A page that was only ever a bookmark disappears with it.
        c.execute("DELETE FROM pages WHERE bookmarked = 0 AND visits = 0", [])?;
        Ok(())
    }

    /// Matches for `query` in titles and addresses. With no query, the most recent pages.
    pub fn search(
        &self,
        query: &str,
        bookmarks_only: bool,
        limit: usize,
    ) -> Result<Vec<HistoryEntry>, rusqlite::Error> {
        let pattern = format!(
            "%{}%",
            query.trim().replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
        );
        let order = if query.trim().is_empty() {
            "last_visit DESC"
        } else {
            "bookmarked DESC, visits DESC, last_visit DESC"
        };
        let c = self.conn.lock().expect("history lock");
        let mut stmt = c.prepare(&format!(
            "SELECT url, title, visits, last_visit, bookmarked FROM pages
             WHERE (url LIKE ?1 ESCAPE '\\' OR title LIKE ?1 ESCAPE '\\')
               AND (bookmarked = 1 OR ?2 = 0)
             ORDER BY {order} LIMIT ?3"
        ))?;
        let rows = stmt.query_map(params![pattern, bookmarks_only, limit as i64], |r| {
            Ok(HistoryEntry {
                url: r.get(0)?,
                title: r.get(1)?,
                visits: r.get(2)?,
                last_visit: r.get(3)?,
                bookmarked: r.get(4)?,
            })
        })?;
        rows.collect()
    }

    /// Forgets one page, or everything. Bookmarks stay.
    pub fn forget(&self, url: Option<&str>) -> Result<(), rusqlite::Error> {
        let c = self.conn.lock().expect("history lock");
        c.execute(
            "UPDATE pages SET visits = 0, last_visit = 0 WHERE bookmarked = 1 AND (?1 IS NULL OR url = ?1)",
            params![url],
        )?;
        c.execute(
            "DELETE FROM pages WHERE bookmarked = 0 AND (?1 IS NULL OR url = ?1)",
            params![url],
        )?;
        Ok(())
    }
}

fn record(c: &Connection, url: &str, title: &str) -> Result<(), rusqlite::Error> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    if title.is_empty() {
        c.execute(
            "INSERT INTO pages (url, visits, last_visit) VALUES (?1, 1, ?2)
             ON CONFLICT(url) DO UPDATE SET visits = visits + 1, last_visit = excluded.last_visit",
            params![url, now],
        )?;
        c.execute(
            "DELETE FROM pages WHERE bookmarked = 0 AND url IN
               (SELECT url FROM pages ORDER BY last_visit DESC LIMIT -1 OFFSET ?1)",
            params![MAX_ENTRIES],
        )?;
    } else {
        c.execute("UPDATE pages SET title = ?2 WHERE url = ?1", params![url, title])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_searches_bookmarks_and_forgets() {
        let h = HistoryStore::open(None).unwrap();
        {
            let c = h.conn.lock().unwrap();
            record(&c, "https://a.test/100%", "").unwrap();
            record(&c, "https://a.test/100%", "Alpha").unwrap();
            record(&c, "https://b.test/", "").unwrap();
        }
        assert_eq!(h.search("alph", false, 9).unwrap()[0].visits, 1);
        assert_eq!(h.search("%", false, 9).unwrap().len(), 1, "wildcards are literal");
        h.set_bookmark("https://b.test/", "", true).unwrap();
        h.forget(None).unwrap();
        assert_eq!(h.search("", false, 9).unwrap().len(), 1);
        h.set_bookmark("https://b.test/", "", false).unwrap();
        assert!(h.search("", false, 9).unwrap().is_empty());
    }
}
