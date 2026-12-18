//! An optional display prefix of the first contiguous Watch snapshot.
//! This cursor can advance into newly staged rows, never into another
//! generation. Ordinary reads, change journals and action lookups still
//! use the atomically published generation.
use super::*;
use std::collections::BTreeSet;

const ROWS: usize = 2048;
const BYTES: usize = 6 << 20;
const READS: usize = 32;

#[derive(Clone)]
pub(super) struct Prefix {
    pub(super) cursor: catalog::Cursor,
    promoted: BTreeSet<i64>,
    seek: Option<Box<windows::Seek>>,
    rows: usize,
    bytes: usize,
    reads: usize,
}

pub(super) fn read(
    store: &Store,
    request: &Request,
    mark: &changes::Watermark,
    prior: Option<&Prefix>,
) -> Result<Option<(Value, Option<Prefix>)>> {
    let source = &mark.scope.source;
    let range = if mark.online && !mark.complete && mark.scope.projection.is_none() {
        catalog::loading_range(&store.db, &request.computer, prior.map(|p| &p.cursor))?
    } else {
        None
    };
    let mut items = Vec::new();
    let mut window_more = None;
    let mut next = None;
    if let Some(cursor) = range {
        let mut prefix = prior.cloned().unwrap_or_else(|| Prefix {
            cursor: cursor.clone(),
            promoted: BTreeSet::new(),
            seek: None,
            rows: 0,
            bytes: 0,
            reads: 0,
        });
        prefix.reads += 1;
        let selection = if let Some(window) = &request.window {
            let selected = windows::select(
                &store.db,
                &request.computer,
                Some(&cursor),
                &prefix.promoted,
                window,
                prefix.seek.take().map(|seek| *seek),
            )?;
            prefix.seek = selected.next.map(Box::new);
            Some(selected.keys)
        } else {
            None
        };
        let page = catalog::loading_page(
            &store.db,
            &cursor,
            selection.as_deref().unwrap_or(&request.preferred),
            &mut prefix.promoted,
            selection.is_some(),
        )?;
        if let Some(keys) = selection {
            let truncated = keys.len() > page.rows.len();
            if truncated {
                prefix.seek = None;
            }
            window_more = Some(truncated || prefix.seek.is_some());
        }
        // Only a sequential read can consume the insertion fence. A demand
        // read keeps its original position, including on an empty match.
        prefix.cursor = page.next.unwrap_or(catalog::Cursor {
            after: cursor.through,
            ..cursor
        });
        let mut more = prefix.reads < READS;
        for row in page.rows {
            let charge = row.json.len() + row.key.len() + 64;
            if prefix.bytes + charge > BYTES || prefix.rows == ROWS {
                more = false;
                break;
            }
            let value: Value = serde_json::from_str(&row.json)?;
            items.push(json!({"key":row.key, "row":value}));
            prefix.bytes += charge;
            prefix.rows += 1;
        }
        if more && prefix.rows < ROWS && prefix.bytes < BYTES {
            next = Some(prefix);
        }
    } else if prior.is_none() {
        return Ok(None);
    }
    // A publish, gap or restart ends this prefix. The regular catalog
    // notification starts an independent walk with its own revision fence.
    let mut response = json!({
        "request_id":request.request_id,"accepted":true,"durable":false,"abi":ABI,
        "changes_abi":CHANGES_ABI,"epoch":source.service_epoch,"computer":request.computer,
        "incarnation":source.incarnation,"generation":source.generation,
        "projection":null,"revision":null,"start_revision":null,"online":mark.online,
        "last_known":true,"display_only":true,"authority":false,"stale":false,
        "complete":false,"loading":true,"items":items,
    });
    if let Some(prefix) = &next {
        response["window_limit"] = json!(catalog::VIEWPORT_KEYS);
        // A previous search could only see the old high water mark.
        // Let the client try it again without polling on a stalled writer.
        if window_more.is_none() && prior.is_some_and(|p| p.cursor.through < prefix.cursor.through)
        {
            response["loading_advanced"] = json!(true);
        }
    }
    if let Some(more) = window_more {
        response["window_more"] = json!(more && next.is_some());
    }
    Ok(Some((response, next)))
}
