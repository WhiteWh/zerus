//! A star belongs to a durable session on its host. The request also pins the
//! observed run and conversation. Removing a star retains the revision so a
//! delayed update or an old desktop's first import cannot put it back.
use super::*;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Read;

const LIMIT: usize = 65_536;
const MAX_BYTES: u64 = 8 * 1024 * 1024;
const USAGE: &str = "usage: hgs favorite <session> --json (JSON stdin: session_id, run_id, conversation_id, favorite, expected_revision)";

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Star {
    favorite: bool,
    revision: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Store {
    version: u8,
    sessions: BTreeMap<String, Star>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    session_id: String,
    run_id: String,
    conversation_id: String,
    favorite: bool,
    expected_revision: i64,
}

pub(super) fn load() -> Result<Store> {
    let path = root().join("favorites.json");
    let file = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(Store {
                version: 1,
                sessions: BTreeMap::new(),
            })
        }
        Err(e) => return Err(e.to_string()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("favorites exceed limits".into());
    }
    let store: Store = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if store.version != 1
        || store.sessions.len() > LIMIT
        || store
            .sessions
            .iter()
            .any(|(id, star)| !session_id::canonical(id) || star.revision <= 0)
    {
        return Err("invalid favorite store".into());
    }
    Ok(store)
}

pub(super) fn enrich(session: &mut Value, store: Option<&Store>) {
    let Some(store) = store else { return };
    let id = string(session, "session_id");
    if !session_id::canonical(id) {
        return;
    }
    let star = store.sessions.get(id).cloned().unwrap_or_default();
    session["favorite"] = json!(star.favorite);
    session["favorite_revision"] = json!(star.revision);
}

fn update(store: &mut Store, record: &Value, request: &Request) -> Value {
    if record["session_id"] != request.session_id
        || record["run_id"] != request.run_id
        || record["conversation_id"] != request.conversation_id
    {
        return json!({"ok":false,"error":"stale_identity"});
    }
    let mut star = store
        .sessions
        .get(&request.session_id)
        .cloned()
        .unwrap_or_default();
    if request.expected_revision != star.revision {
        return json!({"ok":false,"error":"conflict"});
    }
    let applied = star.favorite != request.favorite;
    if applied {
        if star.revision == 0 && store.sessions.len() >= LIMIT {
            return json!({"ok":false,"error":"capacity"});
        }
        let Some(next) = star.revision.checked_add(1) else {
            return json!({"ok":false,"error":"revision_exhausted"});
        };
        star.revision = next;
        star.favorite = request.favorite;
        store
            .sessions
            .insert(request.session_id.clone(), star.clone());
    }
    json!({"ok":true,"applied":applied,"session_id":request.session_id,"run_id":request.run_id,
           "conversation_id":request.conversation_id,"favorite":star.favorite,"revision":star.revision})
}

pub(super) fn dispatch(args: &[String]) -> Result<i32> {
    let [name, flag] = args else {
        return Err(USAGE.into());
    };
    let valid =
        |v: &str, n: usize| !v.is_empty() && v.len() <= n && !v.chars().any(char::is_control);
    if flag != "--json" || !valid(name, 2048) || name.starts_with(['-', '@']) {
        return Err(USAGE.into());
    }
    let mut bytes = Vec::new();
    io::stdin()
        .take(8193)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 8192 {
        return Err(USAGE.into());
    }
    let request: Request = serde_json::from_slice(crate::state::without_bom(&bytes)).map_err(|_| USAGE)?;
    if !session_id::canonical(&request.session_id)
        || request.expected_revision < 0
        || !valid(&request.run_id, 128)
        || !valid(&request.conversation_id, 256)
    {
        return Err(USAGE.into());
    }
    if !expect_label(name, &request.run_id, &request.conversation_id)? {
        println!("{}", json!({"ok":false,"error":"stale_identity"}));
        return Ok(1);
    }
    let _guard = lock(Some(&root().join("favorites.lock")))?;
    notifications::with_binding(name, |record| {
        let mut store = load()?;
        let reply = update(&mut store, &record, &request);
        if reply["applied"] == true {
            let data = serde_json::to_string(&store).map_err(|e| e.to_string())?;
            if data.len() as u64 >= MAX_BYTES {
                return Err("favorites exceed limits".into());
            }
            atomic(&root().join("favorites.json"), &data)?;
        }
        println!("{reply}");
        Ok(i32::from(reply["ok"] != true))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn favorite_follows_rename_rejects_rebinding_and_retains_unstar_revision() {
        let id = "01234567-89ab-cdef-0123-456789abcdef";
        let mut store = Store {
            version: 1,
            sessions: BTreeMap::new(),
        };
        let mut record =
            json!({"name":"codex/p/x","session_id":id,"run_id":"r","conversation_id":"c"});
        let mut req = Request {
            session_id: id.into(),
            run_id: "r".into(),
            conversation_id: "c".into(),
            favorite: true,
            expected_revision: 0,
        };
        enrich(&mut record, Some(&store));
        assert_eq!(record["favorite_revision"], 0);
        for key in ["session_id", "run_id", "conversation_id"] {
            let mut other = record.clone();
            other[key] = json!("changed");
            assert_eq!(update(&mut store, &other, &req)["error"], "stale_identity");
        }
        assert_eq!(update(&mut store, &record, &req)["revision"], 1);
        record["name"] = json!("codex/p/y");
        enrich(&mut record, Some(&store));
        assert_eq!(record["favorite"], true);
        req.expected_revision = 1;
        assert_eq!(update(&mut store, &record, &req)["applied"], false);
        req.favorite = false;
        assert_eq!(update(&mut store, &record, &req)["revision"], 2);
        req.expected_revision = 0;
        req.favorite = true;
        assert_eq!(update(&mut store, &record, &req)["error"], "conflict");
        enrich(&mut record, Some(&store));
        assert_eq!(record["favorite"], false);
        assert_eq!(record["favorite_revision"], 2);
        let mut legacy = json!({"name":"codex/p/y"});
        enrich(&mut legacy, Some(&store));
        assert!(legacy.get("favorite").is_none());
    }
}
