//! A disposable index for ordering display reads. The actor owns the only
//! writer. TEMP triggers participate in the same commit/rollback as the row,
//! including replacement and bounded GC. Never scan retained rows at startup.
use super::*;
use rusqlite::{params, Connection};
use std::collections::BTreeSet;
use zerus_client_core::desktop::service::{CatalogWindow, WindowFilter};

const SCAN: usize = 4096;
const ATTENTION: i64 = 1;
const ACTIVE: i64 = 2;
const PAUSED: i64 = 4;
const ARCHIVED: i64 = 8;

pub(in crate::desktop) fn hint(row: zerus_client_core::ViewRow) -> String {
    let attention = row.needs_attention || row.child_attention;
    let working = matches!(row.status.as_str(), "working" | "background");
    let active = attention || working || matches!(row.status.as_str(), "scheduled" | "waiting");
    let flags = (i64::from(attention) * ATTENTION)
        | (i64::from(active) * ACTIVE)
        | (i64::from(row.status == "paused") * PAUSED)
        | (i64::from(row.state == "archived") * ARCHIVED);
    let priority = if attention {
        0
    } else if working {
        1
    } else if active {
        2
    } else if row.favorite == Some(true) {
        3
    } else {
        4
    };
    let stamp = -row.updated_at.unwrap_or(row.created as f64);
    // Bound the optional index independently of legal large Watch bodies.
    let bounded = |s: String| if s.len() <= 4096 { s } else { String::new() };
    let account = if row.account_binding_reported {
        let (kind, id) = if row.account_id.is_empty() {
            ("home", &row.account_home)
        } else {
            ("id", &row.account_id)
        };
        [row.account_provider.as_str(), kind, id]
            .into_iter()
            .map(|s| format!("{}:{s}", s.encode_utf16().count()))
            .collect::<String>()
    } else {
        String::new()
    };
    let terms = [
        row.name.as_str(),
        &row.title,
        row.branch.as_deref().unwrap_or(""),
        &row.summary,
    ]
    .map(|s| s[..s.floor_char_boundary(1024)].to_lowercase())
    .join("\n");
    json!([
        priority,
        stamp,
        flags,
        terms,
        bounded(row.name),
        bounded(account),
        bounded(row.cwd_canonical),
        bounded(row.git_root)
    ])
    .to_string()
}

pub(in crate::desktop) fn install(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TEMP TABLE desktop_window_rows(
           id INTEGER PRIMARY KEY, generation INTEGER, key TEXT, priority INTEGER, stamp REAL,
           flags INTEGER, terms TEXT, name TEXT, account TEXT, cwd TEXT, checkout TEXT);
         CREATE INDEX temp.desktop_window_rank ON desktop_window_rows(generation,priority,stamp,id);
         CREATE INDEX temp.desktop_window_name ON desktop_window_rows(generation,name,id);
         CREATE TEMP TRIGGER window_delete AFTER DELETE ON main.desktop_catalog_rows BEGIN
           DELETE FROM desktop_window_rows WHERE id=old.id;
         END;",
    )?;
    for (name, event) in [("insert", "INSERT"), ("update", "UPDATE OF json")] {
        db.execute_batch(&format!(
            "CREATE TEMP TRIGGER window_{name} AFTER {event} ON main.desktop_catalog_rows BEGIN
               INSERT INTO desktop_window_rows
               WITH hint(v) AS MATERIALIZED (SELECT desktop_window_hint(new.json))
               SELECT new.id,new.generation,new.key,v->>0,v->>1,v->>2,v->>3,v->>4,v->>5,v->>6,v->>7
               FROM hint WHERE v IS NOT NULL
               ON CONFLICT(id) DO UPDATE SET key=excluded.key, priority=excluded.priority,
                 stamp=excluded.stamp,flags=excluded.flags,terms=excluded.terms,name=excluded.name,
                 account=excluded.account,cwd=excluded.cwd,checkout=excluded.checkout;
             END;"
        ))?;
    }
    Ok(())
}

#[derive(Clone)]
pub(super) struct Seek {
    window: CatalogWindow,
    position: (i64, f64, i64),
}

pub(super) struct Selection {
    pub keys: Vec<String>,
    pub next: Option<Seek>,
}

pub(super) fn select(
    db: &Connection,
    computer: &str,
    cursor: Option<&catalog::Cursor>,
    promoted: &BTreeSet<i64>,
    window: &CatalogWindow,
    previous: Option<Seek>,
) -> Result<Selection> {
    let mut keys = Vec::new();
    let mut seek = previous
        .filter(|s| s.window == *window)
        .unwrap_or_else(|| Seek {
            window: window.clone(),
            position: (-1, 0., 0),
        });
    let (generation, after, through) = match cursor {
        Some(c) => (c.generation, c.after, c.through),
        None => (
            db.query_row(
                "SELECT coalesce(visible,0) FROM desktop_catalog_sources WHERE computer=?1",
                [computer],
                |r| r.get(0),
            )?,
            0,
            i64::MAX,
        ),
    };
    let mask = match window.filter {
        WindowFilter::Attention => ATTENTION,
        WindowFilter::Active => ACTIVE,
        WindowFilter::Paused => PAUSED,
        WindowFilter::Archived => ARCHIVED,
        WindowFilter::All => 0,
    };
    let query = window.query.trim().to_lowercase();
    let host = format!("{}:{computer}", computer.encode_utf16().count());
    let accounts: BTreeSet<_> = window
        .accounts
        .iter()
        .filter_map(|s| s.strip_prefix(&host))
        .collect();
    let limit = catalog::VIEWPORT_KEYS.min(catalog::WINDOW_IDS - promoted.len());
    let mut visit = |r: &rusqlite::Row<'_>| -> rusqlite::Result<bool> {
        let id = r.get(2)?;
        if id > after
            && id <= through
            && !promoted.contains(&id)
            && (mask == 0 || r.get::<_, i64>(3)? & mask != 0)
            && r.get::<_, bool>(4)?
            && (window.accounts.is_empty() || accounts.contains(r.get::<_, String>(5)?.as_str()))
            && match &window.folder {
                None => true,
                Some(f) => {
                    f.computer == computer
                        && zerus_client_core::paths::same(
                            &r.get::<_, String>(if f.checkout { 7 } else { 6 })?,
                            &f.path,
                            f.style,
                        )
                }
            }
        {
            keys.push(r.get(8)?);
        }
        Ok(keys.len() >= limit)
    };
    if !window.names.is_empty() {
        let mut stmt = db.prepare_cached(
            "SELECT priority,stamp,id,flags,instr(terms,?3)>0,account,cwd,checkout,key
              FROM desktop_window_rows WHERE generation=?1 AND name=?2 ORDER BY id LIMIT 1",
        )?;
        for name in &window.names {
            if let Some(row) = stmt.query(params![generation, name, query])?.next()? {
                if visit(row)? {
                    break;
                }
            }
        }
        return Ok(Selection { keys, next: None });
    }
    // Keep filters out of WHERE. A miss may inspect at most SCAN candidates
    // per actor turn, resuming by the last visited tuple even on zero hits.
    let mut stmt = db.prepare_cached(
        "SELECT priority,stamp,id,flags,instr(terms,?5)>0,account,cwd,checkout,key
        FROM desktop_window_rows WHERE generation=?1 AND (priority,stamp,id)>(?2,?3,?4)
        ORDER BY priority,stamp,id LIMIT ?6",
    )?;
    let (priority, stamp, id) = seek.position;
    let mut rows = stmt.query(params![generation, priority, stamp, id, query, SCAN])?;
    for _ in 0..SCAN {
        let Some(row) = rows.next()? else {
            return Ok(Selection { keys, next: None });
        };
        seek.position = (row.get(0)?, row.get(1)?, row.get(2)?);
        if visit(row)? {
            break;
        }
    }
    Ok(Selection {
        keys,
        next: Some(seek),
    })
}
