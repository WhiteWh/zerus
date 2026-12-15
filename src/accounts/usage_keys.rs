//! The private store of usage keys and the source table that names each once.
use super::*;
use std::io::{IsTerminal, Read};

/// One usage key source: what it is called, the one host its key is sent to,
/// how its replies are read, and which native agent providers spend its plan.
pub(crate) struct Source {
    pub(super) id: &'static str,
    pub(super) name: &'static str,
    pub(super) vendor: &'static str,
    pub(super) host: &'static str,
    pub(super) parser: fn(&[u8]) -> Option<Value>,
    pub(super) refusal: fn(&[u8]) -> Option<String>,
    pub(super) providers: &'static [&'static str],
}

// Each source once, in the order a listing shows them. The request itself
// stays in `zai_usage::{http_from, url, get}`; the two function columns are
// the readers a row's replies go through, and what a second row supplies.
static SOURCES: [Source; 1] = [Source {
    id: zai_usage::SOURCE,
    name: "Z.ai GLM Coding Plan",
    vendor: "Z.ai",
    host: "https://api.z.ai",
    parser: zai_usage::parse,
    refusal: zai_usage::refusal,
    providers: &["zai-coding-plan"],
}];

// The source the table names `id`, or None for any other id.
pub(super) fn source(id: &str) -> Option<&'static Source> {
    SOURCES.iter().find(|source| source.id == id)
}

// The error an id outside the table answers, naming the sources there are.
fn unknown_source() -> Error {
    Error::new(
        1,
        format!(
            "Choose a usage key source: {}.",
            SOURCES
                .iter()
                .map(|source| source.id)
                .collect::<Vec<_>>()
                .join(", ")
        ),
    )
}

// A saved usage key. The label is the name the person gave it; it stands in
// for the key wherever the interface names one.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SavedKey {
    pub api_key: String,
    #[serde(default)]
    pub label: String,
}

// The file of source `id`: under the configuration directory and in no
// profile home, so account export and copy never include a key.
fn path(config: &Config, id: &str) -> PathBuf {
    config
        .dir
        .join("keys")
        .join("usage")
        .join(format!("{id}.json"))
}

const CAPACITY: usize = 16;
const STORE_LIMIT: usize = 8192;
const CHANGED: &str = "The key changed since it was read. Read the list again.";
const DAMAGED: &str =
    "The usage key file is damaged. Check it before clearing it with account usage-key rm zai.";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: String,
    api_key: String,
    #[serde(default)]
    label: String,
}
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Store {
    keys: Vec<Entry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    opencode: Option<String>,
}

fn valid_key_id(id: &str) -> bool {
    id == "legacy"
        || (id.len() == 12
            && id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}
fn changed() -> Error {
    Error::new(1, CHANGED)
}
fn damaged() -> Error {
    Error::new(1, DAMAGED)
}

impl Store {
    fn check(mut self) -> Result<Self> {
        let mut ids = BTreeSet::new();
        let mut keys = BTreeSet::new();
        if self.keys.len() > CAPACITY
            || self.keys.iter().any(|e| {
                !valid_key_id(&e.id)
                    || !ids.insert(e.id.as_str())
                    || !zai_usage::usable(&e.api_key)
                    || !keys.insert(zai_usage::fingerprint(&e.api_key))
                    || (!e.label.is_empty() && validate_label(&e.label).is_err())
            })
            || self
                .opencode
                .as_ref()
                .is_some_and(|id| !ids.contains(id.as_str()))
        {
            return Err(damaged());
        }
        self.choose_sole();
        Ok(self)
    }
    fn choose_sole(&mut self) {
        if let [only] = self.keys.as_slice() {
            self.opencode = Some(only.id.clone());
        }
    }
    fn find(&self, id: Option<&str>) -> Option<usize> {
        let id = id.or(self.opencode.as_deref())?;
        self.keys.iter().position(|e| e.id == id)
    }
    fn target(&self, args: &[String]) -> Result<Option<usize>> {
        let id = arg(args, "--key");
        let index = self.find(id);
        if let Some(expected) = arg(args, "--expect") {
            if id.is_none()
                || index.is_none_or(|i| {
                    zai_usage::marker(&self.keys[i].api_key)["credential"] != expected
                })
            {
                return Err(changed());
            }
        }
        Ok(index)
    }
    fn duplicate(&self, key: &str, replacing: Option<usize>) -> Result<()> {
        let fingerprint = zai_usage::fingerprint(key);
        for (i, e) in self.keys.iter().enumerate() {
            if Some(i) != replacing && zai_usage::fingerprint(&e.api_key) == fingerprint {
                let name = if e.label.is_empty() || e.label.contains(key) {
                    &e.id
                } else {
                    &e.label
                };
                return Err(Error::new(
                    1,
                    format!("This key is already saved as {name}."),
                ));
            }
        }
        Ok(())
    }
    fn insert(&mut self, args: &[String], api_key: String, label: String) -> Result<String> {
        let target = arg(args, "--key");
        let index = self.target(args)?;
        if index.is_none() && target.is_some_and(|id| id != "new") {
            return Err(changed());
        }
        self.duplicate(&api_key, index)?;
        if let Some(i) = index {
            let item = &mut self.keys[i];
            item.api_key = api_key;
            item.label = label;
            return Ok(item.id.clone());
        }
        if self.keys.len() >= CAPACITY {
            return Err(Error::new(1, "A plan can have at most 16 saved keys."));
        }
        let id = loop {
            let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_owned();
            if self.find(Some(&id)).is_none() {
                break id;
            }
        };
        self.keys.push(Entry {
            id: id.clone(),
            api_key,
            label,
        });
        if target.is_none() {
            self.opencode = Some(id.clone())
        }
        self.choose_sole();
        Ok(id)
    }
}

// Older writers unconditionally replace or unlink the singleton. Once migrated,
// even an empty new store must take precedence over a later downgrade's file.
fn collection(config: &Config, id: &str) -> PathBuf {
    path(config, id).with_extension("v2.json")
}
fn exists(file: &Path) -> Result<bool> {
    match fs::symlink_metadata(file) {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => Err(damaged()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(damaged()),
    }
}
fn load(config: &Config, id: &str) -> Result<Store> {
    source(id).ok_or_else(unknown_source)?;
    let multi = collection(config, id);
    if exists(&multi)? {
        return deepseek::read_private::<Store>(&multi, STORE_LIMIT as u64)
            .ok_or_else(damaged)?
            .check();
    }
    let old = path(config, id);
    if !exists(&old)? {
        return Ok(Store::default());
    }
    let saved: SavedKey = deepseek::read_private(&old, STORE_LIMIT as u64).ok_or_else(damaged)?;
    Store {
        keys: vec![Entry {
            id: "legacy".into(),
            api_key: saved.api_key,
            label: saved.label,
        }],
        opencode: None,
    }
    .check()
}

fn encode(store: &Store) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(store).map_err(|_| damaged())?;
    if bytes.len() > STORE_LIMIT {
        return Err(Error::new(
            1,
            "The usage keys exceed the 8 KiB storage limit.",
        ));
    }
    Ok(bytes)
}
fn persist_store(config: &Config, id: &str, store: &Store) -> Result<()> {
    let bytes = encode(store)?;
    let multi = collection(config, id);
    let dir = multi.parent().unwrap();
    let migrating = !exists(&multi)? && exists(&path(config, id))?;
    private_dir(&config.dir.join("keys"))?;
    private_dir(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    platform::make_private(tmp.as_file())?;
    tmp.write_all(&bytes)?;
    tmp.as_file().sync_all()?;
    platform::persist(tmp, &multi)
        .map_err(|_| Error::new(1, "The usage key could not be saved."))?;
    platform::sync_dir(dir)?;
    if migrating {
        remove(config, id)?;
        platform::sync_dir(dir)?;
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn get(config: &Config, id: &str) -> Option<SavedKey> {
    for_session(config, id, None).0
}

/// Resolve the footer choice and its alternatives from one private snapshot.
/// A missing override must never fall back to another key's quota.
pub(super) fn for_session(
    config: &Config,
    id: &str,
    requested: Option<&str>,
) -> (Option<SavedKey>, Vec<Value>) {
    let Ok(mut store) = load(config, id) else {
        return (None, Vec::new());
    };
    let choices = if store.keys.len() > 1 || requested.is_some() {
        store.keys.iter().map(|item| {
            let label = if item.label.is_empty() {
                format!("Z.ai ({})", &zai_usage::fingerprint(&item.api_key)[12..16])
            } else {
                item.label.clone()
            };
            json!({"id":item.id,"label":label,"opencode":store.opencode.as_ref()==Some(&item.id)})
        }).collect()
    } else {
        Vec::new()
    };
    let selected = store.find(requested).map(|i| {
        let item = store.keys.swap_remove(i);
        SavedKey {
            api_key: item.api_key,
            label: item.label,
        }
    });
    (selected, choices)
}

#[cfg(test)]
// Saves the key of a source in place of the saved one, in a private directory
// tree of its own. A source outside the table is refused.
pub(super) fn set(config: &Config, id: &str, key: &SavedKey) -> Result<()> {
    source(id).ok_or_else(unknown_source)?;
    private_dir(&config.dir.join("keys"))?;
    private_dir(&config.dir.join("keys").join("usage"))?;
    deepseek::write_private(&path(config, id), key)
}

// Saves a source's key for a test in another module, which cannot name
// `SavedKey`: through the store's own `set`.
#[cfg(test)]
pub(crate) fn set_for_test(config: &Config, id: &str, key: &str, label: &str) -> Result<()> {
    set(
        config,
        id,
        &SavedKey {
            api_key: key.to_owned(),
            label: label.to_owned(),
        },
    )
}

// Removes the key of a source and answers whether a file was there: a key
// that is already gone is not an error. A source outside the table is refused
// before any path is built from its id.
pub(super) fn remove(config: &Config, id: &str) -> Result<bool> {
    source(id).ok_or_else(unknown_source)?;
    match fs::remove_file(path(config, id)) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

// Read cached snapshots only. The count on an empty row advertises support
// for the multi-key commands even before the first key is added.
pub(super) fn rows(config: &Config) -> Vec<Value> {
    let mut rows = Vec::new();
    for source in &SOURCES {
        let store = load(config, source.id).unwrap_or_default();
        let base = json!({"id":source.id,"name":source.name,"host":source.host,
            "key_saved":!store.keys.is_empty(),"key_count":store.keys.len(),"usage":null});
        if store.keys.is_empty() {
            rows.push(base);
            continue;
        }
        let snapshot = zai_usage::cached_snapshots(&config.dir);
        for item in store.keys {
            let mut row = base.clone();
            row["key_id"] = json!(item.id);
            row["opencode"] = json!(store.opencode.as_ref() == Some(&item.id));
            row["label"] = json!(item.label);
            row["usage_binding"] = zai_usage::marker(&item.api_key);
            row["usage"] = snapshot(&item.api_key)
                .map(|s| zai_usage::public(&s, &item.api_key))
                .unwrap_or(Value::Null);
            rows.push(row);
        }
    }
    rows
}

// Whether any source of the table has a key saved on this computer.
pub(crate) fn any_saved(config: &Config) -> bool {
    SOURCES
        .iter()
        .any(|source| load(config, source.id).is_ok_and(|s| !s.keys.is_empty()))
}

// The source that sessions of `provider` spend, once its key is saved here:
// a provider of another host, or a plan without a key, binds nothing.
pub(crate) fn bound_source(config: &Config, provider: &str) -> Option<&'static str> {
    SOURCES
        .iter()
        .find(|source| source.providers.contains(&provider))
        .filter(|source| load(config, source.id).is_ok_and(|s| !s.keys.is_empty()))
        .map(|source| source.id)
}

// The most a usage key request holds: the limit of the key file it becomes.
const MAX_REQUEST: usize = 8192;

// The request of `usage-key set`: the key and its label, as the store keeps
// them. A terminal is no private pipe, and a body past the store's own limit
// is no request at all. The body has exactly the saved shape, so nothing is
// written that the store could not read back.
fn read_request(terminal: bool, bytes: &[u8]) -> Result<(String, String)> {
    if terminal || bytes.len() > MAX_REQUEST {
        return Err(Error::new(
            1,
            "Usage key input requires a private JSON pipe.",
        ));
    }
    let key: SavedKey = serde_json::from_slice(crate::state::without_bom(bytes))
        .map_err(|_| Error::new(1, "Invalid usage key request."))?;
    if !zai_usage::usable(&key.api_key) {
        return Err(Error::new(
            1,
            "Enter a non-empty API key without spaces or line breaks.",
        ));
    }
    // Checked before it is trimmed: a label of spaces is no name.
    if !key.label.is_empty() {
        validate_label(&key.label)?;
    }
    Ok((key.api_key, key.label.trim().to_owned()))
}

// What the one request of `verify` answered. `Reply` is not `Clone` and keeps
// its detail by value, so only the variant is kept: the detail is read from
// the snapshot that `get` returns.
#[derive(Clone, Copy, PartialEq)]
enum Seen {
    NotAsked,
    Usage,
    RateLimited,
    Refused,
    Unavailable,
}

fn rate_limit_sentence() -> String {
    "Z.ai is rate limiting usage requests. Wait a minute, then try again.".to_owned()
}

// The sentence for a key the service refused: its reason as the snapshot
// stored it, trimmed and without its final period. An empty reason names none.
fn refusal_sentence(snapshot: &Value) -> String {
    let detail = snapshot["detail"].as_str().unwrap_or("").trim();
    let detail = detail.strip_suffix('.').unwrap_or(detail);
    if detail.is_empty() {
        "Z.ai did not report a GLM Coding Plan for this key.".to_owned()
    } else {
        format!("Z.ai refused the key: {detail}.")
    }
}

/// Whether `key` has a plan: `Ok` with the key's snapshot only when the shared
/// cache holds fresh usage for the key or the one request to `url` returns
/// usage. The reply is read through the readers of `row`. Each `Err` is the
/// sentence the command prints.
pub(super) fn verify(
    config: &Config,
    url: &str,
    key: &str,
    row: &'static Source,
) -> std::result::Result<Value, String> {
    let seen = std::cell::Cell::new(Seen::NotAsked);
    let snapshot = zai_usage::get(&config.dir, key, &Value::Null, inspection::now, || {
        let reply = zai_usage::http_from(url, key, row.parser, row.refusal);
        seen.set(match &reply {
            zai_usage::Reply::Usage(_) => Seen::Usage,
            zai_usage::Reply::RateLimited(_) => Seen::RateLimited,
            zai_usage::Reply::Refused(_) => Seen::Refused,
            zai_usage::Reply::Unavailable => Seen::Unavailable,
        });
        reply
    })
    .map_err(|error| error.message)?;
    match seen.get() {
        Seen::Usage => Ok(snapshot),
        Seen::RateLimited => Err(rate_limit_sentence()),
        Seen::Refused => Err(refusal_sentence(&snapshot)),
        Seen::Unavailable => Err(
            "Z.ai did not answer. Check this computer's connection and try again.".to_owned(),
        ),
        // The cache answered: it holds what the last request said. A refusal
        // stores its detail as a string, empty when the service gave no reason
        // or its text carried the key; an unknown outcome leaves it null.
        Seen::NotAsked => match snapshot["status"].as_str() {
            Some("ok") => Ok(snapshot),
            Some("rate_limited") => Err(rate_limit_sentence()),
            _ if snapshot["detail"].is_string() => Err(refusal_sentence(&snapshot)),
            _ => Err(
                "Z.ai did not answer the last request for this key. Wait a few minutes, then try again."
                    .to_owned(),
            ),
        },
    }
}

// The native Claude profile and managed profiles use the same local route
// as inspection. Hidden profiles can only be named explicitly by ID.
fn profile_key(config: &Config, catalog: &Catalog, id: &str) -> Option<(String, String)> {
    let (home, label) = if id == "native-claude" {
        (
            native_home(config, "claude"),
            catalog
                .native_labels
                .get(id)
                .map(String::as_str)
                .unwrap_or(default_label("claude")),
        )
    } else {
        let profile = catalog.profiles.get(id)?;
        if profile.provider != "claude" {
            return None;
        }
        (profile_home(config, id), profile.label.as_str())
    };
    if !fs::symlink_metadata(&home).ok()?.is_dir()
        || !fs::symlink_metadata(home.join("settings.json"))
            .ok()?
            .is_file()
    {
        return None;
    }
    let key = inspection::zai_route(&home)?;
    if label.contains(&key) || id.contains(&key) {
        return None;
    }
    Some((key, label.to_owned()))
}
fn accounts(config: &Config, args: &[String], row: &Source) -> Result<Value> {
    let bytes = read(config)?;
    check_revision(&bytes, args)?;
    let catalog = decode(&bytes)?;
    let store = load(config, row.id)?;
    let mut profiles = Vec::new();
    for id in std::iter::once("native-claude")
        .chain(catalog.profiles.keys().map(String::as_str))
        .filter(|id| !catalog.hidden_profiles.contains(*id))
        .take(256)
    {
        if let Some((key, label)) = profile_key(config, &catalog, id) {
            let mut item =
                json!({"id":id,"label":label,"saved":store.duplicate(&key,None).is_err()});
            // Only the native host needs the marker. It retains it with the
            // one-use handle, outside the webview.
            if args.iter().any(|a| a == "--with-bindings") {
                item["credential"] = zai_usage::marker(&key)["credential"].clone();
            }
            profiles.push(item);
        }
    }
    Ok(Value::Array(profiles))
}

fn save(
    config: &Config,
    args: &[String],
    url: &str,
    terminal: bool,
    bytes: &[u8],
    row: &'static Source,
) -> Result<Value> {
    let _lock = locked(config)?;
    let catalog = read(config)?;
    check_revision(&catalog, args)?;
    let (key, label) = if let Some(id) = arg(args, "--from-account") {
        let (key, default) = profile_key(config, &decode(&catalog)?, id).ok_or_else(|| {
            Error::new(
                1,
                format!("{id} has no Z.ai GLM Coding Plan key in its settings."),
            )
        })?;
        if arg(args, "--expect-account")
            .is_some_and(|expected| zai_usage::marker(&key)["credential"] != expected)
        {
            return Err(changed());
        }
        let label = arg(args, "--label").unwrap_or(&default);
        if !label.is_empty() {
            validate_label(label)?;
        }
        (key, label.trim().to_owned())
    } else {
        read_request(terminal, bytes)?
    };
    if label.contains(&key) {
        return Err(Error::new(
            1,
            "Choose a name that does not contain the API key.",
        ));
    }
    let mut store = load(config, row.id)?;
    let id = store.insert(args, key, label)?;
    let index = store.find(Some(&id)).ok_or_else(changed)?;
    encode(&store)?;
    verify(config, url, &store.keys[index].api_key, row).map_err(|why| Error::new(1, why))?;
    persist_store(config, row.id, &store)?;
    let mut listing = list(config)?;
    listing["saved_key_id"] = json!(id);
    Ok(listing)
}

fn remove_key(
    config: &Config,
    args: &[String],
    dry: bool,
    source: &'static Source,
) -> Result<Value> {
    let _lock = locked(config)?;
    check_revision(&read(config)?, args)?;
    let choose = args.get(1).is_some_and(|s| s == "use");
    let mut store = match load(config, source.id) {
        Ok(store) => store,
        Err(_) if !choose && arg(args, "--key").is_none() && arg(args, "--expect").is_none() => {
            // Only an explicit unqualified removal can clear a damaged store.
            if !dry {
                persist_store(config, source.id, &Store::default())?;
            }
            return list(config);
        }
        Err(e) => return Err(e),
    };
    if let Some(i) = store.target(args)? {
        if choose {
            store.opencode = Some(store.keys[i].id.clone());
        } else {
            let removed = store.keys.remove(i);
            if store.opencode.as_ref() == Some(&removed.id) {
                store.opencode = None
            }
            store.choose_sole();
        }
        if !dry {
            persist_store(config, source.id, &store)?;
        }
    } else if choose {
        return Err(changed());
    } else if arg(args, "--key").is_none() && !store.keys.is_empty() {
        return Err(Error::new(1, "Choose a usage key to remove with --key ID."));
    }
    list(config)
}

fn options(args: &[String], flags: &[&str], values: &[&str]) -> Result<()> {
    let mut seen = BTreeSet::new();
    let mut parts = args.iter().map(String::as_str);
    while let Some(k) = parts.next() {
        if !seen.insert(k)
            || !(flags.contains(&k)
                || (values.contains(&k)
                    && parts.next().is_some_and(|v| {
                        !v.starts_with("--") && (!v.is_empty() || k == "--label")
                    })))
        {
            return Err(Error::new(1, "Invalid usage key arguments."));
        }
    }
    Ok(())
}

pub(super) fn dispatch(config: &Config, args: &[String], dry: bool) -> Result<Value> {
    // Old hgs ignores new flags on set and rm. It must see an unknown verb
    // instead if the executable changes between a fresh listing and a write.
    let guarded = args.get(1).is_some_and(|s| s == "--multi");
    let args = if guarded { &args[1..] } else { args };
    let row = source(args.get(2).map(String::as_str).unwrap_or("")).ok_or_else(unknown_source)?;
    let has = |name: &str| args[3..].iter().any(|a| a == name);
    let op = args[1].as_str();
    if op == "accounts" && has("--json") {
        options(&args[3..], &["--json", "--with-bindings"], &["--revision"])?;
        return accounts(config, args, row);
    }
    let import = has("--from-account");
    let mut values = vec!["--key", "--expect", "--revision"];
    if op == "set" && import {
        values.extend(["--from-account", "--label", "--expect-account"])
    }
    options(&args[3..], &["--dry-run", "--json"], &values)?;
    let key = arg(args, "--key");
    if key.is_some_and(|k| !valid_key_id(k) && !(op == "set" && k == "new"))
        || (has("--expect") && !key.is_some_and(valid_key_id))
        || (op == "use" && key.is_none())
        || (guarded
            && (key.is_none() || !has("--revision") || (key != Some("new") && !has("--expect"))))
    {
        return Err(changed());
    }
    match op {
        "set" if !dry && (import || has("--json")) => {
            let terminal = std::io::stdin().is_terminal();
            let mut bytes = Vec::new();
            if !terminal && !import {
                std::io::stdin().take(MAX_REQUEST as u64 + 1).read_to_end(&mut bytes)?;
            }
            save(config, args, &zai_usage::url(), terminal, &bytes, row)
        }
        "rm" | "use" => remove_key(config, args, dry, row),
        _ => Err(Error::new(
            1,
            "Use account usage-key set zai --json with a key on stdin, or account usage-key rm zai --revision R.",
        )),
    }
}

#[cfg(test)]
fn inspect(config: &Config, id: &str) -> Result<Value> {
    inspect_key(config, id, &[])
}

pub(super) fn inspect_key(config: &Config, id: &str, args: &[String]) -> Result<Value> {
    let row = source(id).ok_or_else(unknown_source)?;
    options(args, &["--refresh", "--json"], &["--key", "--usage-key"])?;
    let requested = arg(args, "--key");
    let store = load(config, id)?;
    let index = store.find(requested).ok_or_else(|| {
        if requested.is_some() {
            return changed();
        }
        if store.keys.len() > 1 {
            let ids = store
                .keys
                .iter()
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Error::new(1, format!("Choose a usage key with --key ID: {ids}."));
        }
        Error::new(1, format!("No {} key is saved on this computer.", row.name))
    })?;
    let key = &store.keys[index];
    let snapshot = zai_usage::get(
        &config.dir,
        &key.api_key,
        &Value::Null,
        inspection::now,
        || zai_usage::http_from(&zai_usage::url(), &key.api_key, row.parser, row.refusal),
    )?;
    let mut reply = json!({"id":row.id,"kind":"subscription","name":row.name,"source":row.vendor});
    if requested.is_some() {
        reply["key_id"] = json!(key.id)
    }
    if let Some(fields) = zai_usage::public(&snapshot, &key.api_key).as_object() {
        for (field, value) in fields {
            reply[field] = value.clone();
        }
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::net::TcpListener;

    const KEY: &str = "synthetic-zai-key";
    const USAGE_REPLY: &str = r#"{"code":200,"success":true,"data":{"level":"max","limits":[
 {"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":28000,"currentValue":11941,"percentage":42}]}}"#;
    /// The same JSON as `CREDIT_REPLY` in delivery 1's `zai_usage` tests.
    const CREDIT_REPLY: &str = r#"{"code":200,"msg":"Operation successful","data":{"limits":[
 {"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":28000,"currentValue":11941,"remaining":16058,"percentage":42,"nextResetTime":1796953417169},
 {"type":"CREDIT_LIMIT","unit":6,"number":1,"usage":140000,"currentValue":11941,"remaining":128058,"percentage":8,"nextResetTime":1797445989997}],"level":"max"},"success":true}"#;
    /// Another key's reply: another tier and other numbers than `USAGE_REPLY`.
    /// Read by a Unix-only test only.
    #[cfg(unix)]
    const REPLACED_REPLY: &str = r#"{"code":200,"success":true,"data":{"level":"pro","limits":[
 {"type":"CREDIT_LIMIT","unit":3,"number":5,"usage":1000,"currentValue":250,"percentage":25}]}}"#;

    fn config(root: &Path) -> Config {
        Config {
            home: root.to_string_lossy().into(),
            dir: root.join("config"),
            state: root.join("state"),
            selves: vec!["fixture".into()],
            peers: vec![],
            base_peers: vec![],
            peers_from_environment: false,
            machines: Default::default(),
            tab: false,
            tab_colors: String::new(),
        }
    }

    fn saved(label: &str) -> SavedKey {
        SavedKey {
            api_key: KEY.into(),
            label: label.into(),
        }
    }

    // Every file below `root`, by its path relative to `root`, in order.
    fn files(root: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(dir) = pending.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else {
                    found.push(path.strip_prefix(root).unwrap().to_path_buf());
                }
            }
        }
        found.sort();
        found
    }

    /// The loopback stand-in of delivery 1's `http` test: serves `replies` in
    /// order and asserts each request carries `key` without `Bearer`.
    #[cfg(unix)]
    fn stand_in(
        key: &'static str,
        replies: &'static [(&'static str, &'static str, &'static str)],
    ) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://{}/api/monitor/usage/quota/limit",
            server.local_addr().unwrap()
        );
        let worker = std::thread::spawn(move || {
            for (status, headers, body) in replies {
                let (mut stream, _) = server.accept().unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0u8; 1];
                    if stream.read_exact(&mut byte).is_err() {
                        break;
                    }
                    request.push(byte[0]);
                }
                let request = String::from_utf8(request).unwrap();
                assert!(
                    request.starts_with("GET /api/monitor/usage/quota/limit "),
                    "{request}"
                );
                assert!(
                    request.contains(&format!("Authorization: {key}\r\n")),
                    "{request}"
                );
                assert!(!request.contains("Bearer"), "{request}");
                write!(stream, "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        (url, worker)
    }

    /// A loopback stand-in that answers one request with a 200 reply holding
    /// `body`, and leaves its listener open for the caller: a second request
    /// would be accepted there, not refused.
    #[cfg(unix)]
    fn answer_once(body: String) -> (std::sync::Arc<TcpListener>, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        let server = std::sync::Arc::new(TcpListener::bind("127.0.0.1:0").unwrap());
        let listener = server.clone();
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0u8; 1];
                if stream.read_exact(&mut byte).is_err() {
                    break;
                }
                request.push(byte[0]);
            }
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        (server, worker)
    }

    // The usage endpoint's address on a loopback listener.
    #[cfg(unix)]
    fn url_of(server: &TcpListener) -> String {
        format!(
            "http://{}/api/monitor/usage/quota/limit",
            server.local_addr().unwrap()
        )
    }

    fn body(key: &str) -> Vec<u8> {
        format!(r#"{{"api_key":"{key}","label":"Work"}}"#).into_bytes()
    }

    fn set_args() -> Vec<String> {
        ["usage-key", "set", "zai", "--json"]
            .iter()
            .map(|s| s.to_string())
            .collect()
    }

    fn words(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    fn seed(config: &Config, key: &str) {
        zai_usage::get(&config.dir, key, &Value::Null, inspection::now, || {
            zai_usage::Reply::Usage(zai_usage::parse(USAGE_REPLY.as_bytes()).unwrap())
        })
        .unwrap();
    }
    #[test]
    fn multiple_keys_migrate_once_bind_explicitly_and_fence_stale_mutations() {
        let _lock = crate::accounts::ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().unwrap();
        let c = config(root.path());
        let src = source("zai").unwrap();
        set(&c, "zai", &saved("First")).unwrap();
        let new = collection(&c, "zai");
        assert_eq!(rows(&c)[0]["key_id"], "legacy");
        assert!(!new.exists());
        let add = |token: &str| {
            seed(&c, token);
            save(
                &c,
                &words(&["usage-key", "set", "zai", "--key", "new", "--json"]),
                "http://127.0.0.1:9",
                false,
                &body(token),
                src,
            )
        };
        let b = add("synthetic-second").unwrap();
        assert_eq!(b["subscriptions"][0]["opencode"], true);
        assert_eq!(b["subscriptions"][1]["opencode"], false);
        assert!(new.is_file() && !path(&c, "zai").exists());
        assert!(!b.to_string().contains("synthetic-second"));
        let id = b["saved_key_id"].as_str().unwrap();
        assert!(valid_key_id(id));
        let marker = b["subscriptions"][1]["usage_binding"]["credential"]
            .as_str()
            .unwrap();
        assert_eq!(
            inspect_key(&c, "zai", &words(&["--key", id])).unwrap()["key_id"],
            id
        );
        assert!(add("synthetic-second")
            .unwrap_err()
            .message
            .contains("Work"));
        // A downgraded writer can recreate and unlink only the old singleton.
        set(&c, "zai", &saved("Older writer")).unwrap();
        assert_eq!(get(&c, "zai").unwrap().label, "First");
        remove(&c, "zai").unwrap();
        let third = add("synthetic-third").unwrap();
        assert_eq!(third["subscriptions"][1]["key_id"], id);
        assert!(rows(&c).iter().all(|r| r["key_count"] == 3));
        let rev = revision(&[]);
        let change = |op: &str, pin: &str| {
            dispatch(
                &c,
                &words(&[
                    "usage-key",
                    "--multi",
                    op,
                    "zai",
                    "--key",
                    id,
                    "--expect",
                    pin,
                    "--revision",
                    &rev,
                ]),
                false,
            )
        };
        change("use", marker).unwrap();
        assert_eq!(get(&c, "zai").unwrap().api_key, "synthetic-second");
        seed(&c, "synthetic-fourth");
        let replace = words(&[
            "usage-key",
            "set",
            "zai",
            "--key",
            id,
            "--expect",
            marker,
            "--json",
        ]);
        let saved = save(
            &c,
            &replace,
            "http://127.0.0.1:9",
            false,
            &body("synthetic-fourth"),
            src,
        )
        .unwrap();
        assert_eq!(saved["subscriptions"][1]["key_id"], id);
        assert_eq!(saved["subscriptions"][1]["opencode"], true);
        let before = fs::read(&new).unwrap();
        for op in ["rm", "use"] {
            assert_eq!(change(op, marker).unwrap_err().message, CHANGED);
        }
        assert_eq!(
            save(
                &c,
                &replace,
                "http://127.0.0.1:9",
                false,
                &body("synthetic-fifth"),
                src
            )
            .unwrap_err()
            .message,
            CHANGED
        );
        assert_eq!(fs::read(&new).unwrap(), before);
        change(
            "rm",
            saved["subscriptions"][1]["usage_binding"]["credential"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert!(get(&c, "zai").is_none());
        // The provider still qualifies for a per-conversation quota choice.
        assert_eq!(bound_source(&c, "zai-coding-plan"), Some("zai"));
        let (chosen, choices) = for_session(&c, "zai", Some("legacy"));
        assert_eq!(chosen.unwrap().api_key, KEY);
        assert!(choices.len() == 2 && choices.iter().all(|v| v["opencode"] == false));
        assert!(for_session(&c, "zai", Some(id)).0.is_none());
        assert!(inspect(&c, "zai").unwrap_err().message.contains("legacy"));
        assert!(dispatch(&c, &words(&["usage-key", "rm", "zai"]), false).is_err());
        assert_eq!(rows(&c).len(), 2);
        let third_id = third["saved_key_id"].as_str().unwrap();
        assert_eq!(
            inspect_key(&c, "zai", &words(&["--key", third_id])).unwrap()["key_id"],
            third_id
        );
        dispatch(
            &c,
            &words(&[
                "usage-key",
                "rm",
                "zai",
                "--key",
                "legacy",
                "--revision",
                &rev,
            ]),
            false,
        )
        .unwrap();
        assert_eq!(get(&c, "zai").unwrap().api_key, "synthetic-third");
        assert_eq!(bound_source(&c, "zai-coding-plan"), Some("zai"));
    }

    #[test]
    fn profile_import_only_reads_eligible_local_profiles_and_never_lists_tokens() {
        let _lock = crate::accounts::ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().unwrap();
        let c = config(root.path());
        // Never consult an inherited Claude account in this test.
        let _env = inspection::tests::EnvVars::set(&[("CLAUDE_CONFIG_DIR", None)]);
        let mut catalog = Catalog::default();
        for (id, provider, url) in [
            ("primary", "claude", "https://api.z.ai/api/anthropic"),
            ("other", "claude", "https://example.test/"),
            ("hidden", "claude", "https://api.z.ai"),
            ("foreign", "codex", "https://api.z.ai"),
        ] {
            let home = profile_home(&c, id);
            fs::create_dir_all(&home).unwrap();
            fs::write(
                home.join("settings.json"),
                json!({"env":{"ANTHROPIC_AUTH_TOKEN":KEY,"ANTHROPIC_BASE_URL":url}}).to_string(),
            )
            .unwrap();
            catalog.profiles.insert(
                id.to_owned(),
                Profile {
                    provider: provider.into(),
                    label: format!("Plan {id}"),
                },
            );
        }
        catalog.hidden_profiles.insert("hidden".into());
        super::super::save(&c, &catalog).unwrap();
        let rev = revision(&read(&c).unwrap());
        let picker = || {
            dispatch(
                &c,
                &words(&["usage-key", "accounts", "zai", "--json", "--revision", &rev]),
                false,
            )
        };
        assert_eq!(
            picker().unwrap(),
            json!([{"id":"primary","label":"Plan primary","saved":false}])
        );
        let import = |id: &str| {
            dispatch(
                &c,
                &words(&[
                    "usage-key",
                    "--multi",
                    "set",
                    "zai",
                    "--key",
                    "new",
                    "--revision",
                    &rev,
                    "--from-account",
                    id,
                ]),
                false,
            )
        };
        for id in ["other", "foreign", "unknown", "native-claude"] {
            assert!(import(id).is_err());
        }
        seed(&c, KEY);
        let offered = dispatch(
            &c,
            &words(&["usage-key", "accounts", "zai", "--json", "--with-bindings"]),
            false,
        )
        .unwrap();
        assert_eq!(
            offered[0]["credential"],
            zai_usage::marker(KEY)["credential"]
        );
        // Profile settings are independent of accounts.json's revision.
        let stale = words(&[
            "usage-key",
            "--multi",
            "set",
            "zai",
            "--from-account",
            "primary",
            "--expect-account",
            "0123456789abcdef",
            "--key",
            "new",
            "--revision",
            &rev,
        ]);
        assert_eq!(dispatch(&c, &stale, false).unwrap_err().message, CHANGED);
        assert!(load(&c, "zai").unwrap().keys.is_empty());
        let added = import("primary").unwrap();
        assert_eq!(added["subscriptions"][0]["label"], "Plan primary");
        assert!(!added.to_string().contains(KEY));
        assert_eq!(picker().unwrap()[0]["saved"], true);
        assert!(import("primary")
            .unwrap_err()
            .message
            .contains("Plan primary"));
        assert!(!picker().unwrap().to_string().contains(KEY));
        let native = root.path().join(".claude");
        fs::create_dir_all(&native).unwrap();
        for (id, dir, token) in [
            ("native-claude", native, "fixture-native-token"),
            ("hidden", profile_home(&c, "hidden"), "fixture-hidden-token"),
        ] {
            fs::write(
                dir.join("settings.json"),
                json!({"env":{"ANTHROPIC_API_KEY":token,
                "ANTHROPIC_BASE_URL":"https://api.z.ai"}})
                .to_string(),
            )
            .unwrap();
            seed(&c, token);
            let added = import(id).unwrap();
            assert!(!added.to_string().contains(token));
        }
        let visible = picker().unwrap();
        assert_eq!(visible[0]["id"], "native-claude");
        assert_eq!(visible[0]["saved"], true);
        assert_eq!(visible.as_array().unwrap().len(), 2);
        assert!(!visible.to_string().contains("hidden"));
    }

    #[test]
    fn capacity_bad_records_and_damaged_store_never_drop_saved_keys_on_set() {
        let mut store = Store::default();
        let args = words(&["--key", "new"]);
        for n in 0..CAPACITY {
            store
                .insert(&args, format!("key-{n}"), String::new())
                .unwrap();
        }
        assert!(store
            .insert(&args, "another".into(), String::new())
            .is_err());
        assert_eq!(store.keys.len(), CAPACITY);
        store.keys[0].api_key = "x".repeat(4096);
        store.keys[1].api_key = "y".repeat(4096);
        assert!(encode(&store).is_err());
        store.keys[1].id = store.keys[0].id.clone();
        assert!(store.check().is_err());
        let root = tempfile::tempdir().unwrap();
        let c = config(root.path());
        let file = collection(&c, "zai");
        deepseek::write_private(&file, &json!({"keys":[],"opencode":"legacy"})).unwrap();
        let before = fs::read(&file).unwrap();
        assert_eq!(rows(&c)[0]["key_count"], 0);
        assert_eq!(
            save(
                &c,
                &set_args(),
                "http://127.0.0.1:9",
                false,
                &body(KEY),
                source("zai").unwrap()
            )
            .unwrap_err()
            .message,
            DAMAGED
        );
        assert_eq!(fs::read(&file).unwrap(), before);
        dispatch(
            &c,
            &words(&["usage-key", "rm", "zai", "--revision", &revision(&[])]),
            false,
        )
        .unwrap();
        assert!(load(&c, "zai").unwrap().keys.is_empty());
    }

    #[test]
    fn set_refuses_a_terminal_a_malformed_request_a_bad_key_a_bad_label_and_a_stale_revision() {
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        let dead = "http://127.0.0.1:9";
        assert_eq!(
            save(
                &config,
                &set_args(),
                dead,
                true,
                &body("k"),
                source("zai").unwrap()
            )
            .unwrap_err()
            .message,
            "Usage key input requires a private JSON pipe."
        );
        // Each refused request answers the sentence of its own refusal. The
        // code alone would not tell them apart: a request that slipped past its
        // check would go to `dead` and fail there with code 1 as well.
        let oversized = vec![b' '; 8193];
        let label_sentence = validate_label(" ").unwrap_err().message;
        for (bytes, sentence) in [
            (&b""[..], "Invalid usage key request."),
            (&b"[]"[..], "Invalid usage key request."),
            (
                &br#"{"api_key":5,"label":""}"#[..],
                "Invalid usage key request.",
            ),
            (
                &br#"{"api_key":"k","label":"x","other":1}"#[..],
                "Invalid usage key request.",
            ),
            (
                &br#"{"api_key":"bad key","label":""}"#[..],
                "Enter a non-empty API key without spaces or line breaks.",
            ),
            // A label is refused in the words of every account label.
            (
                &br#"{"api_key":"k","label":" "}"#[..],
                label_sentence.as_str(),
            ),
            (
                oversized.as_slice(),
                "Usage key input requires a private JSON pipe.",
            ),
        ] {
            let error = save(
                &config,
                &set_args(),
                dead,
                false,
                bytes,
                source("zai").unwrap(),
            )
            .unwrap_err();
            assert_eq!(
                error.message,
                sentence,
                "{}",
                String::from_utf8_lossy(bytes)
            );
        }
        assert_eq!(
            read_request(false, br#"{"api_key":"k","label":" Work "}"#).unwrap(),
            ("k".into(), "Work".into())
        );
        assert_eq!(
            read_request(false, br#"{"api_key":"k"}"#).unwrap(),
            ("k".into(), String::new())
        );
        let mut stale = set_args();
        stale.extend(["--revision".to_owned(), "stale".to_owned()]);
        let error = save(
            &config,
            &stale,
            dead,
            false,
            &body("k"),
            source("zai").unwrap(),
        )
        .unwrap_err();
        assert_eq!(
            error.message,
            "Accounts changed on this machine. Refresh before saving."
        );
        assert!(
            !config.dir.join("keys").exists(),
            "a refused request leaves no file"
        );
    }

    #[cfg(unix)]
    #[test]
    fn set_rm_and_inspect_print_no_key() {
        let _lock = crate::accounts::ENV_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let (url, worker) = stand_in(KEY, &[("200 OK", "", USAGE_REPLY)]);
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        let listed = save(
            &config,
            &set_args(),
            &url,
            false,
            &body(KEY),
            source("zai").unwrap(),
        )
        .unwrap();
        worker.join().unwrap();
        assert_eq!(listed["subscriptions"][0]["key_saved"], true);
        assert_eq!(
            listed["subscriptions"][0]["usage"]["identity"]["plan"],
            "GLM Coding Plan Max"
        );
        let reply = inspect(&config, "zai").unwrap();
        let mut full =
            json!({"id":"zai","kind":"subscription","name":"Z.ai GLM Coding Plan","source":"Z.ai"});
        full.as_object_mut().unwrap().extend(
            zai_usage::cached(&config.dir, KEY)
                .map(|s| zai_usage::public(&s, KEY))
                .unwrap()
                .as_object()
                .unwrap()
                .clone(),
        );
        assert_eq!(reply, full);
        let removed = remove_key(
            &config,
            &["usage-key".into(), "rm".into(), "zai".into()],
            false,
            source("zai").unwrap(),
        )
        .unwrap();
        assert_eq!(removed["subscriptions"][0]["key_saved"], false);
        for printed in [listed.to_string(), reply.to_string(), removed.to_string()] {
            assert!(!printed.contains(KEY), "{printed}");
        }
        assert_eq!(
            inspect(&config, "zai").unwrap_err().message,
            "No Z.ai GLM Coding Plan key is saved on this computer."
        );
        assert_eq!(rows(&config).len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_key_without_a_plan_is_refused_with_zai_s_reason_and_leaves_no_file() {
        let _lock = crate::accounts::ENV_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let (url, worker) = stand_in(
            KEY,
            &[(
                "200 OK",
                "",
                r#"{"code":500,"msg":"The user has no coding plan","success":false}"#,
            )],
        );
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        let error = save(
            &config,
            &set_args(),
            &url,
            false,
            &body(KEY),
            source("zai").unwrap(),
        )
        .unwrap_err();
        assert_eq!(
            error.message,
            "Z.ai refused the key: The user has no coding plan."
        );
        worker.join().unwrap();
        assert!(!config.dir.join("keys").exists());
        assert_eq!(rows(&config)[0]["key_saved"], false);
    }

    // Ruling D2-P26: the cache keeps a refusal for a minute, and says so.
    #[cfg(unix)]
    #[test]
    fn a_refusal_the_cache_holds_is_answered_as_that_refusal_without_a_second_request() {
        let _lock = crate::accounts::ENV_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        // The listener outlives the worker: a second request would be seen below.
        let refusal = r#"{"code":500,"msg":"The user has no coding plan","success":false}"#;
        let (server, worker) = answer_once(refusal.to_owned());
        let url = url_of(&server);
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        let row = source("zai").unwrap();
        let refused = "Z.ai refused the key: The user has no coding plan.";
        assert_eq!(
            save(&config, &set_args(), &url, false, &body(KEY), row)
                .unwrap_err()
                .message,
            refused
        );
        // The same key again within the minute, under another label: the cache
        // answers, as the refusal it holds.
        let again = format!(r#"{{"api_key":"{KEY}","label":"Again"}}"#);
        assert_eq!(
            save(&config, &set_args(), &url, false, again.as_bytes(), row)
                .unwrap_err()
                .message,
            refused
        );
        worker.join().unwrap();
        server.set_nonblocking(true).unwrap();
        assert!(
            matches!(server.accept(), Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock),
            "one request only"
        );
        assert_eq!(rows(&config)[0]["key_saved"], false);
    }

    // Ruling D2-P28: the cache tells a refusal without a reason from no answer.
    #[cfg(unix)]
    #[test]
    fn a_refusal_without_a_reason_is_answered_the_same_from_the_cache() {
        let _lock = crate::accounts::ENV_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        // A refusal whose body names no reason stores its detail as an empty string.
        let (url, worker) = stand_in(KEY, &[("200 OK", "", r#"{"code":500,"success":false}"#)]);
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        let row = source("zai").unwrap();
        let no_reason = "Z.ai did not report a GLM Coding Plan for this key.";
        assert_eq!(
            save(&config, &set_args(), &url, false, &body(KEY), row)
                .unwrap_err()
                .message,
            no_reason
        );
        // Within the minute the cache holds that refusal, and answers the same.
        assert_eq!(
            save(&config, &set_args(), &url, false, &body(KEY), row)
                .unwrap_err()
                .message,
            no_reason
        );
        worker.join().unwrap();
        assert_eq!(rows(&config)[0]["key_saved"], false);
    }

    #[cfg(unix)]
    #[test]
    fn an_unanswered_request_is_answered_as_unknown_from_the_cache() {
        let _lock = crate::accounts::ENV_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        let row = source("zai").unwrap();
        // An address nothing listens on: the outcome of the request is unknown,
        // and the cache keeps no detail for it.
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let down = format!(
            "http://{}/api/monitor/usage/quota/limit",
            closed.local_addr().unwrap()
        );
        drop(closed);
        assert_eq!(
            save(
                &config,
                &set_args(),
                &down,
                false,
                &body("unanswered-key"),
                row
            )
            .unwrap_err()
            .message,
            "Z.ai did not answer. Check this computer's connection and try again."
        );
        assert_eq!(
            save(&config, &set_args(), &down, false, &body("unanswered-key"), row)
                .unwrap_err()
                .message,
            "Z.ai did not answer the last request for this key. Wait a few minutes, then try again."
        );
        assert!(!config.dir.join("keys").exists());
    }

    // A refusal whose message carries the key is the one place where server text
    // could reach a command's output: the reason is dropped with it.
    #[cfg(unix)]
    #[test]
    fn a_refusal_that_echoes_the_key_answers_no_reason_and_holds_no_key() {
        let _lock = crate::accounts::ENV_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let echoed =
            format!(r#"{{"code":500,"msg":"The key {KEY} was rejected","success":false}}"#);
        assert!(echoed.contains(KEY), "the reply must carry the key");
        let (server, worker) = answer_once(echoed);
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        let error = save(
            &config,
            &set_args(),
            &url_of(&server),
            false,
            &body(KEY),
            source("zai").unwrap(),
        )
        .unwrap_err();
        worker.join().unwrap();
        assert_eq!(
            error.message,
            "Z.ai did not report a GLM Coding Plan for this key."
        );
        assert!(!error.message.contains(KEY));
        assert!(!config.dir.join("keys").exists());
        let cache = fs::read_to_string(config.dir.join("account-status/zai-usage.json")).unwrap();
        assert!(!cache.contains(KEY));
        assert!(!cache.contains("was rejected"));
    }

    // Review Focus 2, through `save`: the row shows the replaced key's own usage.
    #[cfg(unix)]
    #[test]
    fn a_replaced_key_shows_its_own_windows_and_fingerprint_never_the_previous_keys() {
        let _lock = crate::accounts::ENV_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        // Key A is saved, and the cache holds fresh windows for it.
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        set(
            &config,
            "zai",
            &SavedKey {
                api_key: "key-a".into(),
                label: "Old".into(),
            },
        )
        .unwrap();
        zai_usage::get(&config.dir, "key-a", &Value::Null, inspection::now, || {
            zai_usage::Reply::Usage(zai_usage::parse(USAGE_REPLY.as_bytes()).unwrap())
        })
        .unwrap();
        let fingerprint_a = zai_usage::fingerprint("key-a");
        let a = &fingerprint_a[..16];
        assert_eq!(rows(&config)[0]["usage"]["usage_binding"]["credential"], a);
        // Key B, which the cache has never read: the stand-in answers it once.
        let (url, worker) = stand_in("key-b", &[("200 OK", "", REPLACED_REPLY)]);
        let listed = save(
            &config,
            &set_args(),
            &url,
            false,
            &body("key-b"),
            source("zai").unwrap(),
        )
        .unwrap();
        worker.join().unwrap();
        let usage = &listed["subscriptions"][0]["usage"];
        assert_eq!(
            usage["usage_binding"]["credential"],
            &zai_usage::fingerprint("key-b")[..16]
        );
        assert_eq!(usage["identity"]["plan"], "GLM Coding Plan Pro");
        assert_eq!(usage["windows"].as_array().unwrap().len(), 1);
        assert_eq!(usage["windows"][0]["used_percent"].as_f64(), Some(25.0));
        assert_eq!(listed["subscriptions"][0]["label"], "Work");
        let printed = listed.to_string();
        assert!(!printed.contains(a), "the previous key's fingerprint");
        assert!(!printed.contains("key-a") && !printed.contains("key-b"));
        assert_eq!(get(&config, "zai").unwrap().api_key, "key-b");
    }

    // The command's own gating, from the arguments alone: nothing here reads
    // stdin.
    #[test]
    fn dispatch_refuses_an_unknown_source_and_a_set_without_json_or_as_a_dry_run() {
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        let usage = "Use account usage-key set zai --json with a key on stdin, or account usage-key rm zai --revision R.";
        for args in [
            words(&["usage-key"]),
            words(&["usage-key", "set", "other", "--json"]),
            words(&["usage-key", "rm", "other"]),
        ] {
            assert_eq!(
                dispatch(&config, &args, false).unwrap_err().message,
                "Choose a usage key source: zai.",
                "{args:?}"
            );
        }
        assert_eq!(
            dispatch(&config, &words(&["usage-key", "set", "zai"]), false)
                .unwrap_err()
                .message,
            usage
        );
        assert_eq!(
            dispatch(&config, &words(&["usage-key", "replace", "zai"]), false)
                .unwrap_err()
                .message,
            usage
        );
        // A dry run, as the account dispatch passes it on, is no `set`.
        assert_eq!(
            dispatch(
                &config,
                &words(&["usage-key", "set", "zai", "--json"]),
                true
            )
            .unwrap_err()
            .message,
            usage
        );
        assert!(!config.dir.join("keys").exists());
    }

    // The account dispatch reads `--dry-run` off the arguments for the command.
    #[cfg(unix)]
    #[test]
    fn a_dry_run_set_is_refused_through_the_account_dispatch() {
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        let error = crate::accounts::dispatch(
            &config,
            &words(&["usage-key", "set", "zai", "--json", "--dry-run"]),
            false,
        )
        .unwrap_err();
        assert_eq!(
            error.message,
            "Use account usage-key set zai --json with a key on stdin, or account usage-key rm zai --revision R."
        );
    }

    #[test]
    fn the_listing_carries_one_subscription_row_and_a_provider_listing_none() {
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        let full = crate::accounts::listing(&config, None).unwrap();
        assert_eq!(full["subscriptions"].as_array().unwrap().len(), 1);
        assert_eq!(full["subscriptions"][0]["id"], "zai");
        let scoped = crate::accounts::listing(&config, Some("codex")).unwrap();
        assert_eq!(scoped["subscriptions"], json!([]));
    }

    #[cfg(unix)]
    #[test]
    fn the_account_usage_text_names_the_usage_key_commands() {
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        let usage = crate::accounts::dispatch(&config, &words(&["bogus"]), false)
            .unwrap_err()
            .message;
        assert!(
            usage.contains("usage-key set zai --json | usage-key rm zai --revision R"),
            "{usage}"
        );
    }

    // Review Focus 1.
    #[cfg(unix)]
    #[test]
    fn a_key_zai_does_not_answer_for_leaves_the_saved_key_untouched() {
        let _lock = crate::accounts::ENV_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        set(&config, "zai", &saved("Old")).unwrap();
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let down = format!(
            "http://{}/api/monitor/usage/quota/limit",
            closed.local_addr().unwrap()
        );
        drop(closed);
        assert_eq!(
            save(
                &config,
                &set_args(),
                &down,
                false,
                &body("another-key"),
                source("zai").unwrap()
            )
            .unwrap_err()
            .message,
            "Z.ai did not answer. Check this computer's connection and try again."
        );
        // Another key: the first key's reservation would answer from the cache, without a request.
        let (url, worker) = stand_in(
            "third-key",
            &[(
                "429 Too Many Requests",
                "Retry-After: 100\r\n",
                r#"{"code":1302,"success":false}"#,
            )],
        );
        assert_eq!(
            save(
                &config,
                &set_args(),
                &url,
                false,
                &body("third-key"),
                source("zai").unwrap()
            )
            .unwrap_err()
            .message,
            "Z.ai is rate limiting usage requests. Wait a minute, then try again."
        );
        worker.join().unwrap();
        assert_eq!(get(&config, "zai").unwrap().label, "Old");
        assert_eq!(rows(&config)[0]["label"], "Old");
    }

    #[cfg(unix)]
    #[test]
    fn a_key_the_cache_already_read_is_saved_without_a_second_request() {
        let _lock = crate::accounts::ENV_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        server.set_nonblocking(true).unwrap();
        let url = format!(
            "http://{}/api/monitor/usage/quota/limit",
            server.local_addr().unwrap()
        );
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        // A Claude account's inspection read this key a minute ago (delivery 1).
        zai_usage::get(&config.dir, KEY, &Value::Null, inspection::now, || {
            zai_usage::Reply::Usage(zai_usage::parse(USAGE_REPLY.as_bytes()).unwrap())
        })
        .unwrap();
        assert_eq!(
            save(
                &config,
                &set_args(),
                &url,
                false,
                &body(KEY),
                source("zai").unwrap()
            )
            .unwrap()["subscriptions"][0]["key_saved"],
            true
        );
        assert_eq!(inspect(&config, "zai").unwrap()["status"], "ok");
        assert!(
            matches!(server.accept(), Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock),
            "the snapshot is shared"
        );
    }

    #[test]
    fn the_table_names_each_source_once_and_maps_one_opencode_provider() {
        assert_eq!(SOURCES.iter().map(|s| s.id).collect::<Vec<_>>(), ["zai"]);
        assert_eq!(source("zai").unwrap().name, "Z.ai GLM Coding Plan");
        assert_eq!(source("zai").unwrap().vendor, "Z.ai");
        let row = source("zai").unwrap();
        assert_eq!(row.host, "https://api.z.ai");
        // The row names the reply reader delivery 1 tests, and the host its request goes to.
        let parsed = (row.parser)(CREDIT_REPLY.as_bytes()).unwrap();
        assert_eq!(Some(parsed), zai_usage::parse(CREDIT_REPLY.as_bytes()));
        assert_eq!(
            (row.refusal)(br#"{"code":500,"msg":"no coding plan","success":false}"#).as_deref(),
            Some("no coding plan")
        );
        assert_eq!(
            zai_usage::url(),
            format!("{}/api/monitor/usage/quota/limit", row.host)
        );
        assert!(source("other").is_none());
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        assert!(!any_saved(&config));
        assert_eq!(
            bound_source(&config, "zai-coding-plan"),
            None,
            "no key, no binding"
        );
        set(&config, "zai", &saved("")).unwrap();
        assert!(any_saved(&config));
        assert_eq!(bound_source(&config, "zai-coding-plan"), Some("zai"));
        assert_eq!(bound_source(&config, "openai"), None);
        // An id outside the table is no source, whatever file stands in its
        // place: it reads as no key, and nothing is saved under it.
        fs::copy(
            config.dir.join("keys/usage/zai.json"),
            config.dir.join("keys/usage/other.json"),
        )
        .unwrap();
        assert!(get(&config, "other").is_none());
        assert_eq!(
            set(&config, "other", &saved("")).unwrap_err().message,
            "Choose a usage key source: zai."
        );
    }

    #[test]
    fn set_writes_a_private_file_and_rm_leaves_no_key_in_the_store_or_the_listing() {
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        let without = rows(&config);
        assert_eq!(without.len(), 1);
        assert_eq!(
            without[0],
            json!({"id":"zai","name":"Z.ai GLM Coding Plan","host":"https://api.z.ai","key_saved":false,"key_count":0,"usage":null})
        );
        set(&config, "zai", &saved("Work")).unwrap();
        let file = config.dir.join("keys/usage/zai.json");
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            format!(r#"{{"api_key":"{KEY}","label":"Work"}}"#)
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&file).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(config.dir.join("keys/usage"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
        let row = &rows(&config)[0];
        assert_eq!(
            (row["key_saved"].clone(), row["label"].clone()),
            (json!(true), json!("Work"))
        );
        assert!(
            row["usage"].is_null(),
            "no snapshot in the cache, and no request"
        );
        assert!(!row.to_string().contains(KEY));
        assert_eq!(get(&config, "zai").unwrap().label, "Work");
        assert!(remove(&config, "zai").unwrap());
        assert!(!remove(&config, "zai").unwrap(), "already gone");
        assert!(!file.exists());
        let row = &rows(&config)[0];
        assert_eq!(row["key_saved"], false);
        assert!(row.get("label").is_none());
        // An id outside the table is refused before any path is built, so the
        // file it would name outside the store stays. The root then holds
        // only what this test created.
        let outside = config.dir.join("keys/elsewhere.json");
        fs::write(&outside, "not a key").unwrap();
        assert_eq!(
            remove(&config, "../elsewhere").unwrap_err().message,
            "Choose a usage key source: zai."
        );
        assert_eq!(
            files(root.path()),
            [outside.strip_prefix(root.path()).unwrap().to_path_buf()]
        );
    }

    #[test]
    fn the_listing_shares_the_cached_snapshot_and_prints_no_key() {
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        set(&config, "zai", &saved("Work")).unwrap();
        zai_usage::get(
            &config.dir,
            KEY,
            &Value::Null,
            || 100,
            || zai_usage::Reply::Usage(zai_usage::parse(USAGE_REPLY.as_bytes()).unwrap()),
        )
        .unwrap();
        let row = &rows(&config)[0];
        assert_eq!(row["usage"]["status"], "ok");
        assert_eq!(row["usage"]["identity"]["plan"], "GLM Coding Plan Max");
        assert_eq!(row["usage"]["windows"].as_array().unwrap().len(), 1);
        assert_eq!(row["usage"]["checked_at"], 100);
        assert_eq!(
            row["usage"]["usage_binding"]["credential"],
            &zai_usage::fingerprint(KEY)[..16]
        );
        assert!(
            row["usage"].get("plan").is_none(),
            "the public shape carries identity, not plan"
        );
        assert!(!row.to_string().contains(KEY));
    }

    // Ruling D2-P32: a saved key's row names the key by its marker from the
    // moment it is saved, whether or not the cache holds a snapshot. So a
    // replaced key's row drops the previous windows before the new key's first
    // read, and a row without a key names no key.
    #[test]
    fn a_saved_key_s_row_carries_its_marker_with_or_without_a_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        assert!(
            rows(&config)[0].get("usage_binding").is_none(),
            "no key saved, no marker"
        );
        // Saved, and not read yet.
        set(&config, "zai", &saved("Work")).unwrap();
        let row = &rows(&config)[0];
        assert_eq!(row["usage_binding"], zai_usage::marker(KEY));
        assert!(row["usage"].is_null(), "no snapshot in the cache");
        assert!(!row.to_string().contains(KEY));
        zai_usage::get(&config.dir, KEY, &Value::Null, inspection::now, || {
            zai_usage::Reply::Usage(zai_usage::parse(USAGE_REPLY.as_bytes()).unwrap())
        })
        .unwrap();
        // Read: the same marker, on the snapshot as well.
        let row = &rows(&config)[0];
        assert_eq!(row["usage_binding"], zai_usage::marker(KEY));
        assert_eq!(row["usage"]["usage_binding"], row["usage_binding"]);
        // Replaced by a key the cache has not read: the new key's marker at
        // once, and no snapshot until that read.
        set(
            &config,
            "zai",
            &SavedKey {
                api_key: "key-b".into(),
                label: "New".into(),
            },
        )
        .unwrap();
        let row = &rows(&config)[0];
        assert_eq!(row["usage_binding"], zai_usage::marker("key-b"));
        assert!(row["usage"].is_null());
        assert!(
            !row.to_string().contains(KEY) && !row.to_string().contains("key-b"),
            "{row}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_link_a_special_file_a_public_file_or_an_oversized_file_is_no_key() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        set(&config, "zai", &saved("Work")).unwrap();
        let file = config.dir.join("keys/usage/zai.json");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(get(&config, "zai").is_none(), "a public file");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        // The same file, private again, is the key: only its mode refused it.
        assert!(get(&config, "zai").is_some(), "a private file is the key");
        let twin = config.dir.join("keys/usage/zai.copy");
        fs::hard_link(&file, &twin).unwrap();
        assert!(
            get(&config, "zai").is_none(),
            "a second link to the same inode"
        );
        fs::remove_file(&twin).unwrap();
        fs::rename(&file, &twin).unwrap();
        std::os::unix::fs::symlink(&twin, &file).unwrap();
        assert!(get(&config, "zai").is_none(), "a symbolic link");
        fs::remove_file(&file).unwrap();
        let name = std::ffi::CString::new(file.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr().cast(), 0o600) }, 0);
        assert!(
            get(&config, "zai").is_none(),
            "a special file, read without blocking"
        );
        fs::remove_file(&file).unwrap();
        // Valid JSON with a usable key, padded with spaces: under the limit it
        // is the key, so only the limit refuses the larger document.
        let document =
            |padding: usize| format!(r#"{{"api_key":"{KEY}","label":""}}{}"#, " ".repeat(padding));
        fs::write(&file, document(8000)).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(
            get(&config, "zai").is_some(),
            "the same document under 8 KiB is the key"
        );
        fs::write(&file, document(8200)).unwrap();
        assert!(get(&config, "zai").is_none(), "over 8 KiB");
        for body in [
            r#"{"api_key":"k","label":"","other":1}"#,
            "{not json",
            r#"{"api_key":"bad key","label":""}"#,
        ] {
            fs::write(&file, body).unwrap();
            assert!(get(&config, "zai").is_none(), "{body}");
        }
        assert_eq!(rows(&config)[0]["key_saved"], false);
    }
}
