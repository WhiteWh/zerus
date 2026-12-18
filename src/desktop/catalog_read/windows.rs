//! A disposable index for ordering display reads. The actor owns the only
//! writer. TEMP triggers participate in the same commit/rollback as the row,
//! including replacement and bounded GC. Never scan retained rows at startup.
use super::*;
use rusqlite::{params, Connection};
use std::collections::BTreeSet;
use zerus_client_core::desktop::service::{CatalogWindow, WindowFilter};

mod fragments;
pub(in crate::desktop) use fragments::Fragments;

const SCAN: usize = 4096;
const ATTENTION: i64 = 1;
const ACTIVE: i64 = 2;
const PAUSED: i64 = 4;
const ARCHIVED: i64 = 8;

/// Keep the separator in the scope. "name", "/name" and "a/name"
/// must remain distinct for project lookups.
fn name_parts(name: &str) -> (&str, &str) {
    name.split_at(name.rfind('/').map_or(0, |i| i + 1))
}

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
    let name = bounded(row.name);
    let (scope, tag) = name_parts(&name);
    json!([
        priority,
        stamp,
        flags,
        terms,
        tag,
        scope,
        bounded(account),
        bounded(row.cwd_canonical),
        bounded(row.git_root)
    ])
    .to_string()
}

pub(in crate::desktop) fn install(db: &Connection) -> Result<Fragments> {
    db.execute_batch(
        "CREATE TEMP TABLE desktop_window_rows(
           id INTEGER PRIMARY KEY, generation INTEGER, key TEXT, priority INTEGER, stamp REAL,
           flags INTEGER, terms TEXT, tag TEXT, scope TEXT, account TEXT, cwd TEXT, checkout TEXT);
         CREATE INDEX temp.desktop_window_rank ON desktop_window_rows(generation,priority,stamp,id);
         CREATE INDEX temp.desktop_window_name ON desktop_window_rows(generation,tag,scope,id);
         CREATE TEMP TRIGGER window_delete AFTER DELETE ON main.desktop_catalog_rows BEGIN
           DELETE FROM desktop_window_rows WHERE id=old.id;
         END;",
    )?;
    for (name, event) in [("insert", "INSERT"), ("update", "UPDATE OF json")] {
        db.execute_batch(&format!(
            "CREATE TEMP TRIGGER window_{name} AFTER {event} ON main.desktop_catalog_rows BEGIN
               INSERT INTO desktop_window_rows
               WITH hint(v) AS MATERIALIZED (SELECT desktop_window_hint(new.json))
               SELECT new.id,new.generation,new.key,v->>0,v->>1,v->>2,
                      desktop_record_terms(new.id,v->>3),v->>4,v->>5,v->>6,v->>7,v->>8
               FROM hint WHERE v IS NOT NULL
               ON CONFLICT(id) DO UPDATE SET key=excluded.key, priority=excluded.priority,
                 stamp=excluded.stamp,flags=excluded.flags,terms=excluded.terms,
                 tag=excluded.tag,scope=excluded.scope,
                 account=excluded.account,cwd=excluded.cwd,checkout=excluded.checkout;
             END;"
        ))?;
    }
    Fragments::install(db)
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
    store: &Store,
    computer: &str,
    cursor: Option<&catalog::Cursor>,
    promoted: &BTreeSet<i64>,
    window: &CatalogWindow,
    previous: Option<Seek>,
) -> Result<Selection> {
    let db = &store.db;
    let mut keys = Vec::new();
    let previous = previous.filter(|s| s.window == *window);
    let exact = window.query.trim();
    let probe = previous.is_none() && window.names.is_empty() && !exact.is_empty();
    let mut seek = previous.unwrap_or_else(|| Seek {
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
    let matches = |r: &rusqlite::Row<'_>| -> rusqlite::Result<bool> {
        if !r.get::<_, bool>(4)? {
            return Ok(false);
        }
        let id = r.get(2)?;
        Ok(id > after
            && id <= through
            && !promoted.contains(&id)
            && (mask == 0 || r.get::<_, i64>(3)? & mask != 0)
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
            })
    };
    if !window.names.is_empty() || probe {
        // Both point probes use the same B-tree. Never scan a whole
        // repeated tag to find an eligible row. The ranked read below
        // still covers every other match, including other scopes.
        let tag_only = probe && !exact.contains('/');
        let mut stmt = db.prepare_cached(if tag_only {
            "SELECT priority,stamp,id,flags,instr(terms,?3)>0,account,cwd,checkout,key
              FROM desktop_window_rows WHERE generation=?1 AND tag=?2
              ORDER BY scope,id LIMIT 1"
        } else {
            "SELECT priority,stamp,id,flags,instr(terms,?3)>0,account,cwd,checkout,key
              FROM desktop_window_rows WHERE generation=?1 AND tag=?2 AND scope=?4
              ORDER BY id LIMIT 1"
        })?;
        let names = window
            .names
            .iter()
            .map(String::as_str)
            .chain(probe.then_some(exact));
        for name in names {
            let (scope, tag) = name_parts(name);
            let mut rows = if tag_only {
                stmt.query(params![generation, tag, query])?
            } else {
                stmt.query(params![generation, tag, query, scope])?
            };
            if let Some(row) = rows.next()? {
                if matches(row)? {
                    keys.push(row.get(8)?);
                    if keys.len() >= limit {
                        break;
                    }
                }
            }
        }
        if !probe || !keys.is_empty() {
            return Ok(Selection {
                keys,
                next: probe.then_some(seek),
            });
        }
    }
    // Only filter inside SQL when the candidate ranges already bound
    // the work. Otherwise limit the ranked input even on zero hits.
    let ranges = store
        .fragments
        .ranges(db, generation, after, through, &query)?;
    let mut stmt = db.prepare_cached(if ranges.is_some() {
        fragments::SQL
    } else {
        "SELECT priority,stamp,id,flags,instr(terms,?5)>0,account,cwd,checkout,key
        FROM desktop_window_rows WHERE generation=?1 AND (priority,stamp,id)>(?2,?3,?4)
        ORDER BY priority,stamp,id LIMIT ?6"
    })?;
    let (priority, stamp, id) = seek.position;
    let scan = SCAN - usize::from(probe);
    let mut rows = match ranges {
        Some(groups) => stmt.query(params![
            generation,
            priority,
            stamp,
            id,
            query,
            scan,
            groups,
            fragments::ROWS - 1
        ])?,
        None => stmt.query(params![generation, priority, stamp, id, query, scan])?,
    };
    for i in 1..=scan {
        let Some(row) = rows.next()? else {
            return Ok(Selection { keys, next: None });
        };
        if matches(row)? {
            keys.push(row.get(8)?);
        }
        // Sparse queries need the continuation tuple only at the boundary.
        if keys.len() >= limit || i == scan {
            seek.position = (row.get(0)?, row.get(1)?, row.get(2)?);
            break;
        }
    }
    Ok(Selection {
        keys,
        next: Some(seek),
    })
}
