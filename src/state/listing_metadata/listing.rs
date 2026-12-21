//! Ordinary ls only. Watch and canonical/action readers retain their own paths.
use super::*;
use zerus_client_core::source;

mod compact;
mod recheck;
mod saved;
mod verify;

pub(crate) use recheck::SavedChecks;

const COMPAT_ENTRIES: usize = 256;
const COMPAT_BYTES: u64 = 16 << 20;
const BODY_BYTES: usize = 64 << 20;
const PAGE_BYTES: usize = 512 << 10;
const OVERLAY_DEADLINE: &str = source!("Selected listing overlay deadline exceeded");
const OVERLAY_SOURCE_CHANGED: &str = "Selected listing source changed";

// One original request clock surrounds each public observation. The operating
// system call may overrun cooperatively; no following observation may start.
pub(super) fn observe_until<T>(
    until: Instant,
    observe: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    anyhow::ensure!(Instant::now() < until, OVERLAY_DEADLINE);
    let value = observe()?;
    anyhow::ensure!(Instant::now() < until, OVERLAY_DEADLINE);
    Ok(value)
}

fn public_observation(record: &Value) -> bool {
    if record["agent"] == "claude" {
        return !claude_approval::listing_needs_record(record);
    }
    if record["agent"] != "codex" {
        return false;
    }
    let Ok(screen) = kimi_tui_choice::capture(record) else {
        return false;
    };
    if screen
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r'))
    {
        return false;
    }
    input::composer::codex_public_frame(record, &screen)
}

#[derive(Default)]
pub(crate) struct Query<'a> {
    pub paged: bool,
    pub mobile: bool,
    pub cursor: Option<String>,
    pub page_size: usize,
    pub counts: bool,
    pub watch: Option<&'a WatchWalk>,
}

impl Query<'_> {
    fn page_bytes(&self) -> usize {
        if self.watch.is_some() { 2 << 20 } else { PAGE_BYTES }
    }
}

pub(crate) fn retry(
    query: Option<&Query<'_>>,
    mut attempt: impl FnMut(Instant) -> anyhow::Result<Value>,
) -> anyhow::Result<Value> {
    let until = Instant::now() + Duration::from_secs(10);
    let profile = std::env::var_os("ZERUS_LISTING_REFUSALS").is_some();
    let mut observed_attempt = |until| {
        let result = attempt(until);
        if let (true, Err(error)) = (profile, &result) {
            let directory_stamp_changed = matches!(
                error.downcast_ref::<PublicationPending>(),
                Some(PublicationPending::ListingDirectoryStamp(_))
            );
            eprintln!("ZERUS_LISTING_REFUSAL directory_stamp_changed={directory_stamp_changed}: {error}");
        }
        result
    };
    let Some(query) = query.filter(|query| query.watch.is_none()) else {
        return observed_attempt(until);
    };
    // A continuation can wait to acquire the writer lock. Only a new listing
    // can observe a different cut after a publication race.
    let starts_cut = query.cursor.is_none();
    // A cold Certified store can defer the first Shared check. Start its
    // short window on first observation and keep the original outer deadline.
    let mut shared_until = None;
    let mut last_pending = None;
    loop {
        match observed_attempt(until) {
            Err(error)
                if error.is::<CanonicalWriterBusy>()
                    || starts_cut && (publication_pending(&error) || error.is::<OverlaySourceChanged>()) =>
            {
                let retry_before = match error.downcast_ref::<PublicationPending>() {
                    Some(PublicationPending::SharedFence(_)) if query.paged => return Err(error),
                    Some(PublicationPending::SharedFence(_)) => *shared_until
                        .get_or_insert_with(|| until.min(Instant::now() + Duration::from_secs(2))),
                    _ => until,
                };
                if !wait_for_publication(retry_before) {
                    return Err(error);
                }
                last_pending = Some(error);
            }
            // A retry can spend its remaining time before reading the cut.
            Err(error) if error.is::<ListingDeadline>() => return Err(last_pending.unwrap_or(error)),
            result => return result,
        }
    }
}

/// Restarting the entire listing here would wait for the writer whose rename
/// this reader is observing. Retry only a busy SQLite read, with the original
/// transaction, cut and request deadline. A mismatch ends this observation.
pub(super) fn confirm_rename(
    root: &Path,
    until: Instant,
    mut verify: impl FnMut(&str) -> anyhow::Result<bool>,
) -> anyhow::Result<bool> {
    let Some(original) = repair::rename_writer_active(root)? else {
        return Ok(false);
    };
    let retry_until = until.min(Instant::now() + Duration::from_millis(100));
    while Instant::now() < until {
        match verify(&original.epoch) {
            Ok(true) => {
                return Ok(repair::rename_writer_active(root)?.as_ref() == Some(&original)
                    && Instant::now() < until);
            }
            Err(error) if sqlite_busy(&error) && wait_for_publication(retry_until) => {}
            _ => return Ok(false),
        }
        if repair::rename_writer_active(root)?.as_ref() != Some(&original) {
            break;
        }
    }
    Ok(false)
}

struct Canonical {
    root: Directory,
    dirs: String,
    witnesses: Vec<(Key, String)>,
    rows: Vec<(String, Value)>,
}

impl Canonical {
    fn capture(path: &Path) -> anyhow::Result<Self> {
        let root = checked(Directory::open(&crate::platform::canonical(path)?))?;
        let dirs = repair::directories_at(&root)?;
        let until = Instant::now() + Duration::from_millis(250);
        let mut entries = 0;
        let mut bytes = 0u64;
        let mut witnesses = Vec::new();
        // Enumerate and prove the COMPLETE small roster before reading a body.
        for namespace in storage::BINDING_DIRS {
            let paths = match std::fs::read_dir(root.path.join(namespace)) {
                Ok(paths) => paths,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            for entry in paths {
                entries += 1;
                anyhow::ensure!(
                    entries <= COMPAT_ENTRIES && Instant::now() < until,
                    "Session listing exceeds the bounded default-off inventory; enable listing-index on this computer"
                );
                let path = entry?.path();
                let Some(key) = Key::at(&root.path, &path) else {
                    continue;
                };
                let metadata = std::fs::symlink_metadata(&path)?;
                anyhow::ensure!(
                    metadata.is_file() && !metadata.file_type().is_symlink(),
                    "Session listing source is unavailable"
                );
                bytes = bytes.saturating_add(metadata.len());
                anyhow::ensure!(
                    bytes <= COMPAT_BYTES,
                    "Session listing exceeds the bounded default-off byte budget; enable listing-index on this computer"
                );
                let file = crate::platform::no_follow(std::fs::OpenOptions::new().read(true))
                    .open(&path)?;
                witnesses.push((key, store::version(&file)?));
            }
        }
        anyhow::ensure!(
            repair::directories_at(&root)? == dirs,
            "Session listing inventory changed during preflight"
        );
        match std::fs::read_dir(root.path.join("renames")) {
            Ok(mut entries) => anyhow::ensure!(
                entries.next().transpose()?.is_none(),
                "Session listing is waiting for canonical rename recovery"
            ),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
        let mut rows = Vec::new();
        let mut read = 0;
        let mut files = 0;
        for (key, stamp) in &witnesses {
            let record = match selected_record(
                &root.path,
                &key.0,
                &json!({"native_stamp":stamp}),
                &mut read,
                &mut files,
                COMPAT_ENTRIES,
                until,
            ) {
                Ok(record) => record,
                Err(error) if damage::invalid_json(&error) => {
                    damage::legacy_route_absent(&root, key)?;
                    let mut seed: Value = serde_json::from_str(&damage::encode(key)?)?;
                    seed["native_stamp"] = json!(stamp);
                    rows.push((key.0.clone(), seed));
                    continue;
                }
                Err(error) => return Err(error),
            };
            // Unsupported private/public shapes refuse before native overlays.
            let _projection = Seed::encode(key, &record)?;
            if !key.0.contains('/') || key.0.starts_with("bindings/") {
                anyhow::ensure!(
                    record["rename_shadow"] == true
                        || !root
                            .path
                            .join("name_routes")
                            .join(format!(
                                "{}.json",
                                storage::label_key(string(&record, "name"))
                            ))
                            .try_exists()?,
                    "Legacy alias needs canonical reconciliation before listing"
                );
            }
            if record["rename_shadow"] != true {
                rows.push((key.0.clone(), json!({"record":record,"native_stamp":stamp})));
            }
        }
        let result = Self {
            root,
            dirs,
            witnesses,
            rows,
        };
        result.verify()?;
        Ok(result)
    }
    fn verify(&self) -> anyhow::Result<()> {
        let until = Instant::now() + Duration::from_millis(250);
        for (key, stamp) in &self.witnesses {
            anyhow::ensure!(
                Instant::now() < until,
                "Session listing verification timed out"
            );
            let observed = match crate::platform::no_follow(std::fs::OpenOptions::new().read(true))
                .open(self.root.path.join(&key.0))
            {
                Ok(file) => Some(store::version(&file)?),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error.into()),
            };
            if observed.as_ref() != Some(stamp) {
                return Err(PublicationPending::Canonical(
                    "Session listing changed before publication",
                ).into());
            }
        }
        if repair::directories_at(&self.root)? != self.dirs {
            return Err(PublicationPending::Canonical(
                "Session listing membership changed before publication",
            ).into());
        }
        checked(self.root.verify())
    }
}

#[derive(Debug)]
struct OverlayLimit(&'static str);

impl std::fmt::Display for OverlayLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for OverlayLimit {}

#[derive(Debug)]
struct OverlaySourceChanged;

impl std::fmt::Display for OverlaySourceChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(OVERLAY_SOURCE_CHANGED)
    }
}

impl std::error::Error for OverlaySourceChanged {}

#[derive(Debug)]
struct CanonicalWriterBusy;

impl std::fmt::Display for CanonicalWriterBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Session listing is waiting for the canonical writer")
    }
}

impl std::error::Error for CanonicalWriterBusy {}

#[derive(Debug)]
struct ListingDeadline;

impl std::fmt::Display for ListingDeadline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Session listing deadline exceeded; use bounded pages")
    }
}

impl std::error::Error for ListingDeadline {}

fn watch_page_boundary(
    query: &Query<'_>,
    preceding: Option<&str>,
    error: anyhow::Error,
) -> anyhow::Result<pages::Cursor> {
    if let Some((cut, source)) = query.watch.zip(preceding).filter(|_| error.is::<OverlayLimit>()) {
        return Ok(cut.resume_after(source));
    }
    Err(error)
}

pub(super) fn selected_record(
    root: &Path,
    source: &str,
    seed: &Value,
    bytes: &mut usize,
    files: &mut usize,
    max_files: usize,
    until: Instant,
) -> anyhow::Result<Value> {
    selected_record_at(root, source, seed, (bytes, files), max_files, until, false)
        .map(|(record, _)| record)
}

fn selected_record_at(
    root: &Path,
    source: &str,
    seed: &Value,
    used: (&mut usize, &mut usize),
    max_files: usize,
    until: Instant,
    allow_newer: bool,
) -> anyhow::Result<(Value, String)> {
    let (bytes, files) = used;
    if *files >= max_files {
        return Err(OverlayLimit(source!("Selected listing overlays exceeded their file limit")).into());
    }
    anyhow::ensure!(Instant::now() < until, OVERLAY_DEADLINE);
    let key = Key(source.into());
    key.validate()?;
    let parent = checked(Directory::open(root))?;
    let mut directory = parent;
    for part in Path::new(source).parent().unwrap().components() {
        directory = checked(
            directory.child(
                part.as_os_str()
                    .to_str()
                    .ok_or_else(|| anyhow::anyhow!("Invalid display source"))?,
            ),
        )?;
    }
    let path = directory.path.join(Path::new(source).file_name().unwrap());
    #[cfg(test)]
    super::watch::pause("overlay", None)?;
    // Archive can retire a binding after its row was selected. Invalidate the
    // observation just as for a changed stamp. Never publish a partial page.
    let mut file = match crate::platform::no_follow(std::fs::OpenOptions::new().read(true)).open(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(OverlaySourceChanged.into()),
        opened => opened?,
    };
    anyhow::ensure!(
        file.metadata()?.is_file(),
        "Selected listing source is not regular"
    );
    let stamp = store::version(&file)?;
    let expected = seed["native_stamp"].as_str();
    if expected != Some(stamp.as_str()) {
        anyhow::ensure!(expected.is_some_and(store::valid_version), OVERLAY_SOURCE_CHANGED);
        if !allow_newer {
            return Err(OverlaySourceChanged.into());
        }
    }
    let length = file.metadata()?.len() as usize;
    if length > COMPAT_BYTES as usize - *bytes {
        return Err(OverlayLimit("Selected listing overlay exceeds its byte budget").into());
    }
    use std::io::Read;
    let mut raw = Vec::new();
    for _ in 0..length.div_ceil(64 << 10) {
        anyhow::ensure!(Instant::now() < until, "Selected listing overlay timed out");
        let mut chunk = [0; 64 << 10];
        let remaining = (length - raw.len()).min(chunk.len());
        let n = file.read(&mut chunk[..remaining])?;
        raw.extend_from_slice(&chunk[..n]);
        if n == 0 {
            break;
        }
    }
    *bytes += raw.len();
    *files += 1;
    anyhow::ensure!(
        raw.len() == length && store::version(&file)? == stamp,
        "Selected listing overlay changed"
    );
    checked(directory.verify())?;
    let current = crate::platform::no_follow(std::fs::OpenOptions::new().read(true)).open(path)?;
    anyhow::ensure!(
        store::version(&current)? == stamp,
        "Selected listing source route changed"
    );
    let record: Value = serde_json::from_slice(&raw)?;
    if allow_newer && IDENTITY_FIELDS.iter()
        .any(|field| record[*field] != seed["record"][*field])
    {
        return Err(OverlaySourceChanged.into());
    }
    anyhow::ensure!(key.matches(&record), "Selected listing identity changed");
    let record = if source.starts_with("dsh/") || source.starts_with("opencode/") {
        record
    } else {
        let _route =
            storage::listing_scope::Route::verified(root.join(source), string(&record, "name"));
        checked(storage::verify_at(
            &root.join(source),
            string(&record, "name"),
            &raw,
        ))?
    };
    anyhow::ensure!(
        Instant::now() < until,
        "Selected native listing observation exceeded its deadline"
    );
    Ok((record, stamp))
}

#[derive(Default)]
pub(super) struct SourceWitnesses {
    rows: Vec<SourceWitness>,
    bytes: usize,
}

const IDENTITY_FIELDS: [&str; 4] = ["name", "session_id", "conversation_id", "run_id"];

fn record_identity(record: &Value) -> Value {
    Value::Object(
        IDENTITY_FIELDS
            .into_iter()
            .map(|field| (field.to_owned(), record[field].clone()))
            .collect(),
    )
}

struct SourceWitness {
    source: String,
    stamp: String,
    identity: Option<Value>,
    damaged: bool,
    bytes: usize,
}

impl SourceWitnesses {
    // A published prompt-only change can repair a public seed that was
    // already projected. Never replace canonical or damaged witnesses.
    pub(super) fn advance(&mut self, changed: &std::collections::BTreeMap<&str, &str>) -> bool {
        let mut matched = 0;
        for witness in &mut self.rows {
            let Some(stamp) = changed.get(witness.source.as_str()) else {
                continue;
            };
            if witness.identity.is_some() || witness.damaged {
                return false;
            }
            self.bytes -= witness.stamp.len();
            witness.bytes -= witness.stamp.len();
            witness.stamp = (*stamp).to_owned();
            witness.bytes += stamp.len();
            self.bytes += stamp.len();
            matched += 1;
        }
        matched == changed.len() && self.bytes <= BODY_BYTES
    }

    fn push(
        &mut self,
        source: &str,
        stamp: &str,
        record: Option<&Value>,
        limit: usize,
    ) -> anyhow::Result<usize> {
        let identity = record.map(record_identity);
        let bytes = source.len() + stamp.len()
            + identity.as_ref().map_or(0, |identity| identity.to_string().len());
        self.bytes += bytes;
        anyhow::ensure!(self.bytes <= limit, source!("Public listing witnesses exceeded their bound"));
        let index = self.rows.len();
        self.rows.push(SourceWitness {
            source: source.to_owned(),
            stamp: stamp.to_owned(),
            identity,
            damaged: false,
            bytes,
        });
        Ok(index)
    }

    fn canonical(
        &mut self,
        index: usize,
        stamp: String,
        record: &Value,
        limit: usize,
    ) -> anyhow::Result<()> {
        let witness = &mut self.rows[index];
        let identity = record_identity(record);
        let bytes = witness.source.len() + stamp.len() + identity.to_string().len();
        self.bytes = self.bytes - witness.bytes + bytes;
        anyhow::ensure!(self.bytes <= limit, source!("Public listing witnesses exceeded their bound"));
        witness.stamp = stamp;
        witness.identity = Some(identity);
        witness.bytes = bytes;
        Ok(())
    }

    fn discard(&mut self) {
        self.bytes -= self.rows.pop().unwrap().bytes;
    }

    pub(super) fn extend(&mut self, other: Self) -> anyhow::Result<()> {
        self.bytes += other.bytes;
        anyhow::ensure!(self.bytes <= BODY_BYTES, source!("Public listing witnesses exceeded their bound"));
        self.rows.extend(other.rows);
        Ok(())
    }

    pub(super) fn verify(
        &self,
        root: &Path,
        checks: pages::SourceChecks<'_>,
        until: Instant,
        allow_newer: bool,
    ) -> anyhow::Result<()> {
        self.verify_from(0, root, checks, until, allow_newer).map(|_| ())
    }

    pub(super) fn verify_from(
        &self,
        start: usize,
        root: &Path,
        mut checks: pages::SourceChecks<'_>,
        until: Instant,
        allow_newer: bool,
    ) -> anyhow::Result<usize> {
        let rows = self.rows.get(start..).ok_or_else(|| anyhow::anyhow!("Invalid source witness range"))?;
        let reader = checks.reader;
        let namespace = rows.iter().any(|witness| witness.damaged)
            .then(|| reader.namespace_witness()).transpose()?;
        let (mut bytes, mut files) = (0, 0);
        for SourceWitness { source, stamp, identity, damaged, .. } in rows {
            anyhow::ensure!(Instant::now() < until, source!("Public listing verification deadline exceeded"));
            if let Some(identity) = identity {
                if !checks.matches(source, stamp)? {
                    // The row already used a complete canonical record. A
                    // later write can advance its fields, but not its identity.
                    let seed = json!({"native_stamp": stamp, "record": identity});
                    selected_record_at(
                        root, source, &seed, (&mut bytes, &mut files),
                        storage::listing_scope::ENTRY_LIMIT, until, allow_newer,
                    )?;
                }
            } else {
                checks.verify(source, stamp)?;
            }
            if *damaged {
                reader.verify_legacy_route(source)?;
            }
        }
        checks.finish()?;
        if let Some(namespace) = namespace {
            if namespace != reader.namespace_witness()? {
                return Err(PublicationPending::ListingDirectoryStamp(
                    "Session listing changed before publication; no complete body returned",
                ).into());
            }
        }
        Ok(self.rows.len())
    }
}

// Read a locator from the already observed pane, with the existing native
// observation clock. It is no membership proof and starts no server/agent.
fn native_locator(
    terminal: &str,
    pane: &(String, String, String),
    names: &BTreeMap<String, String>,
    until: Instant,
) -> anyhow::Result<(String, String)> {
    anyhow::ensure!(
        Instant::now() < until,
        "Native display lookup deadline exceeded"
    );
    let mut command = std::process::Command::new("tmux");
    command.args(["display-message","-p","-t",&pane.0,"#{pane_id}\t#{session_id}\t#{@hgs_run}\t#{HGS_SESSION_ID}\t#{HGS_RESUME_SESSION_ID}\t#{HGS_SESSION}"]);
    let (status, stdout, _) =
        crate::platform::run_bounded(&mut command, [8192, 4096], until, &|| false).map_err(
            |_| anyhow::anyhow!("Native display locator is unavailable or exceeded its bound"),
        )?;
    anyhow::ensure!(status.success(), "Native display locator is unavailable");
    let text = std::str::from_utf8(&stdout)?;
    let fields = text.trim_end_matches('\n').split('\t').collect::<Vec<_>>();
    anyhow::ensure!(
        fields.len() == 6
            && fields[0] == pane.0
            && fields[2] == pane.2
            && names.get(fields[1]).is_some_and(|name| name == terminal),
        "Native display identity changed"
    );
    let sid = if fields[3].is_empty() {
        fields[4]
    } else {
        fields[3]
    };
    anyhow::ensure!(
        sid.is_empty() || session_id::canonical(sid),
        "Native display session ID is invalid"
    );
    anyhow::ensure!(
        fields[5].len() <= 2048,
        "Native display label exceeds its bound"
    );
    Ok((
        sid.to_owned(),
        if fields[5].is_empty() {
            terminal.to_owned()
        } else {
            fields[5].to_owned()
        },
    ))
}

pub(crate) const WATCH_SAVED_SOURCE: &str = "_watch_saved_source";

// Only inputs used by saved rows can cross a worker boundary. Live route
// outcomes and native readiness remain private to the listing thread.
struct SavedInputs<'a> {
    replies: &'a ListingReplies,
    marks: &'a Value,
    preferences: Option<&'a notifications::Store>,
    keep_warm: Option<&'a keep_warm::Store>,
    question_routing: Option<&'a question_routing::Store>,
}

impl<'a> From<&Shared<'a>> for SavedInputs<'a> {
    fn from(shared: &Shared<'a>) -> Self {
        Self {
            replies: shared.replies,
            marks: shared.marks,
            preferences: shared.preferences,
            keep_warm: shared.keep_warm,
            question_routing: shared.question_routing,
        }
    }
}

fn saved_row(record: &Value, shared: &SavedInputs<'_>, counts: bool) -> Value {
    let name = string(record, "name");
    let mut parts = name.splitn(3, '/').skip(1);
    let mut row = if counts {
        journal::normalized_activity(record, false)
    } else {
        journal::listing_summary(record, false, None, shared.replies)
    };
    // Keep the large summary map in place. As before, its fields take
    // precedence over the saved session defaults.
    let fields = row.as_object_mut().expect("listing summary is an object");
    let project = parts.next();
    let tag = parts.next();
    fields.entry("name").or_insert_with(|| json!(name));
    fields.entry("cmd").or_insert_with(|| record["agent"].clone());
    fields.entry("project").or_insert_with(|| json!(project));
    fields.entry("tag").or_insert_with(|| json!(tag));
    fields.entry("attached").or_insert_with(|| json!(0));
    fields.entry("clients").or_insert_with(|| json!([]));
    fields.entry("created").or_insert_with(|| record["created"].clone());
    fields.entry("state").or_insert_with(|| {
        json!(if record["paused"] == true { "paused" } else { "stopped" })
    });
    fields.entry("resumable").or_insert(Value::Bool(true));
    if !counts {
        read_marks::enrich_listing(
            &mut row,
            shared.marks,
            journal::journal_name(record),
            Ok(Some(Vec::new())),
        );
        notifications::enrich(
            &mut row,
            shared.preferences,
            journal::journal_name(record),
        );
        keep_warm::enrich(&mut row, shared.keep_warm, record);
        question_routing::enrich(&mut row, shared.question_routing);
    }
    row
}

pub(super) fn project_saved_points<'a>(records: impl IntoIterator<Item = &'a Value>) -> anyhow::Result<Vec<Value>> {
    let until = Instant::now() + Duration::from_millis(250);
    project_saved_rows(records, until, |rows, marks| {
        finish_rows(rows, marks, &BTreeMap::new())
    })
}

pub(super) fn project_saved_rows<'a>(
    records: impl IntoIterator<Item = &'a Value>,
    until: Instant,
    finish: impl FnOnce(&mut [Value], &Value),
) -> anyhow::Result<Vec<Value>> {
    let observation = storage::listing_scope::Scope::enter(until);
    let marks = read_marks::load();
    let preferences = notifications::load();
    let warm = keep_warm::load();
    let routing = question_routing::load();
    let shared = SavedInputs {
        replies: &ListingReplies::default(),
        marks: &marks,
        preferences: preferences.as_ref(),
        keep_warm: warm.as_ref(),
        question_routing: routing.as_ref(),
    };
    let mut rows: Vec<_> = records.into_iter().map(|record| saved_row(record, &shared, false)).collect();
    finish(&mut rows, &marks);
    observation.verify().map_err(anyhow::Error::msg)?;
    Ok(rows)
}

fn push_row(rows: &mut Vec<Value>, counts: &mut crate::status::Counts, query: &Query<'_>, row: Value) {
    if query.counts {
        counts.add(&row);
    } else {
        rows.push(row);
    }
}

fn extend_rows(
    rows: &mut Vec<Value>,
    counts: &mut crate::status::Counts,
    query: &Query<'_>,
    additions: impl IntoIterator<Item = Value>,
) {
    for row in additions {
        push_row(rows, counts, query, row);
    }
}

pub(in crate::state) fn merge(
    mut value: Value,
    ids: &BTreeMap<String, String>,
    archives: bool,
    query: &Query<'_>,
    until: Instant,
    replies: &ListingReplies,
) -> anyhow::Result<Value> {
    let run = || -> anyhow::Result<Value> {
        let root = root();
        let observation = storage::listing_scope::Scope::enter(until);
        let automatic = control::automatic(&root);
        let indexed = query.watch.is_some() || automatic;
        anyhow::ensure!(
            indexed || !query.paged,
            "Paged session listing needs an enabled qualified index on this computer"
        );
        let rename_free = query.watch.is_none() && indexed && !repair::rename_pending(&root)?;
        let allow_newer = query.watch.is_some() || query.cursor.is_none();
        if query.watch.is_some() {
            watch::check_disable_marker(&root)?;
            #[cfg(test)]
            if query.cursor.is_some() {
                watch::pause("canonical-writer", None)?;
            }
        }
        let mut cursor = query
            .cursor
            .as_deref()
            .map(pages::Cursor::decode)
            .transpose()?;
        let lock_until = Instant::now() + Duration::from_millis(250);
        let lock_until = if query.watch.is_some() { lock_until } else { lock_until.min(until) };
        let Some(_capture) = checked(storage::lock_until(&root.join(".lock"), lock_until))? else {
            if let Some(walk) = query.watch {
                walk.check_after_writer_timeout(&root)?;
            }
            return Err(CanonicalWriterBusy.into());
        };
        let mut canonical = if indexed {
            None
        } else {
            Some(Canonical::capture(&root)?)
        };
        // Hold the one canonical-writer guard through the live-sessions read.
        // A rename that triggered this listing holds the same .lock until the
        // listing finishes, so a second acquisition would time out.
        if indexed && query.watch.is_none() {
            worker::request(&root);
        }
        let owned_reader = match query.watch {
            Some(_) => None,
            None if indexed && !query.paged => Some(pages::Reader::open_unpaged(&root)?),
            None if indexed => Some(pages::Reader::open_index(&root, store::Index::Certified)?),
            None => None,
        };
        let cut = owned_reader.as_ref().map(|reader| reader.admit(cursor.as_ref())).transpose()?;
        let reader = query.watch.map(|walk| &walk.reader).or(owned_reader.as_ref());
        let ((snapshot, mut names), mut live) = {
            let observation = checked(live_sessions())?;
            let rows = value["sessions"]
                .as_array_mut()
                .ok_or_else(|| anyhow::anyhow!("Invalid session listing"))?;
            (observation, std::mem::take(rows))
        };
        drop(_capture);
        let current = |listed: &str| ids.get(listed).and_then(|id| names.get(id)).cloned();
        let held: std::collections::BTreeSet<_> = live
            .iter()
            .filter_map(|row| current(string(row, "name")))
            .collect();
        live.retain_mut(|row| {
            let listed = string(row, "name").to_owned();
            match current(&listed) {
                Some(name) => {
                    if name != listed {
                        let rec = json!({"name":name});
                        label_row(row, &rec);
                    }
                    true
                }
                None => snapshot.contains_key(&listed) && !held.contains(&listed),
            }
        });
        for row in &mut live {
            row.as_object_mut()
                .unwrap()
                .extend(telemetry::unavailable().as_object().unwrap().clone());
        }
        let marks = if query.counts { json!({}) } else { read_marks::load() };
        let preferences = if query.counts { None } else { notifications::load() };
        let warm = if query.counts { None } else { keep_warm::load() };
        let routing = if query.counts { None } else { question_routing::load() };
        let outcomes = if query.counts { None } else { question_route_outcomes::Reader::load() };
        let shared = Shared {
            mobile: query.mobile,
            replies,
            marks: &marks,
            preferences: preferences.as_ref(),
            keep_warm: warm.as_ref(),
            question_routing: routing.as_ref(),
            route_outcomes: outcomes.as_ref(),
            budget: if query.counts { until } else { read_marks::question_budget() },
            #[cfg(target_os = "linux")]
            readiness_until: if query.counts { until } else { native_launch::catalog_deadline() },
        };
        let mut archive_page = if archives {
            // Reuse this observation for the archive's advisory Restore hint.
            // Looking up an absent live record would invalidate the listing.
            let name_taken = |name: &str| {
                snapshot.contains_key(name)
                    || match &reader {
                        Some(reader) => reader.has_label(name).unwrap_or(true),
                        None => canonical
                            .as_ref()
                            .unwrap()
                            .rows
                            .iter()
                            .any(|(_, seed)| seed["record"]["name"] == name),
                    }
            };
            Some(checked(archive_catalog::preview(
                &marks,
                Some(&name_taken),
                replies,
            ))?)
        } else {
            None
        };
        let archived = archive_page
            .as_ref()
            .and_then(|page| page["sessions"].as_array())
            .cloned()
            .unwrap_or_default();
        let mut rows = Vec::new();
        let mut counts = crate::status::Counts::default();
        let mut process_work = processes::WorkSample::default();
        let mut total_bytes = 0;
        let mut canonical_bytes = 0;
        let mut canonical_files = 0;
        // Full/mobile snapshots retain original canonical semantics for the
        // bounded live inventory. Explicit page/deferred proof stays at 16.
        let overlay_files = if query.paged {
            16
        } else {
            storage::listing_scope::ENTRY_LIMIT
        };
        let mut witnesses = SourceWitnesses::default();
        let witness_limit = if query.paged { query.page_bytes() } else { BODY_BYTES };
        let mut issues = Vec::new();
        let mut issues_truncated = false;
        let native_until = until.min(Instant::now() + Duration::from_secs(1));
        loop {
            anyhow::ensure!(Instant::now() < until, ListingDeadline);
            let (batch, mut next) = if let Some(reader) = reader {
                let limit = if query.paged { query.page_size } else { 128 };
                let page = if let Some(walk) = query.watch {
                    walk.page(cursor.as_ref(), limit)?
                } else {
                    reader.cut_page(cut.as_ref().unwrap(), cursor.as_ref(), limit)?
                };
                (page.rows, page.next)
            } else {
                (std::mem::take(&mut canonical.as_mut().unwrap().rows), None)
            };
            let mut deepseek = Vec::new();
            let mut opencode = Vec::new();
            let start_count = rows.len();
            let mut last_source = None;
            let mut screens = if indexed && !query.paged && !query.counts && query.watch.is_none() {
                compact::capture(&batch, &live, &snapshot, &archived, until)
            } else {
                Default::default()
            };
            let saved = SavedInputs::from(&shared);
            let mut pending = Vec::new();
            let mut checks = reader.map(|r| r.source_checks(query.watch.is_some()));
            for (source, seed) in &batch {
                let preceding = last_source.replace(source.as_str());
                anyhow::ensure!(Instant::now() < until, OVERLAY_DEADLINE);
                if let Some(issue) = seed.get("damaged") {
                    if let Some(reader) = reader {
                        let stamp = seed["native_stamp"].as_str().ok_or_else(|| anyhow::anyhow!("Missing damaged source version"))?;
                        reader.verify_source(source, stamp)?;
                        let index = witnesses.push(source, stamp, None, witness_limit)?;
                        witnesses.rows[index].damaged = true;
                    }
                    if issues.len() < damage::LIMIT {
                        issues.push(issue.clone());
                    } else {
                        issues_truncated = true;
                    }
                    continue;
                }
                let mut record = std::borrow::Cow::Borrowed(&seed["record"]);
                let witness = if let Some(checks) = &mut checks {
                    let stamp = seed["native_stamp"].as_str().ok_or_else(|| {
                        anyhow::anyhow!(source!("Missing public native version"))
                    })?;
                    if seed["record"]["_listing"]["subagents_deferred"] != true
                        && checks.matches(source, stamp)?
                    {
                        Some(witnesses.push(source, stamp, None, witness_limit)?)
                    } else {
                        match selected_record_at(&root, source, seed, (&mut canonical_bytes, &mut canonical_files), overlay_files, until, allow_newer)
                        {
                            Ok((current, stamp)) => {
                                record = std::borrow::Cow::Owned(current);
                                Some(witnesses.push(source, &stamp, Some(&seed["record"]), witness_limit)?)
                            }
                            Err(error) => {
                                next = Some(watch_page_boundary(query, preceding, error)?);
                                break;
                            }
                        }
                    }
                } else {
                    None
                };
                if source.starts_with("dsh/") {
                    deepseek.push(record.into_owned());
                    continue;
                }
                if source.starts_with("opencode/") {
                    opencode.push(record.into_owned());
                    continue;
                }
                if record["backend"] == "agy" {
                    push_row(&mut rows, &mut counts, query, retired_agy::row(&record, None));
                    continue;
                }
                if archive::equivalent(&record, &archived) {
                    continue;
                }
                if let Some(index) = live
                    .iter()
                    .position(|row| string(row, "name") == terminal_name(&record))
                {
                    if matches(&record, panes_of(&snapshot, &record)) {
                        // One bounded screen observation covers the negative
                        // display precheck and the public row. A positive panel
                        // still takes the original full canonical/identity path.
                        let projected = kimi_tui_choice::observing(|| -> anyhow::Result<()> {
                            // Wait only for this row. Later panes must not
                            // spend its native-readiness window.
                            if let Some(screen) = screens.take(source, until).filter(|_| {
                                string(&record, "pane") == string(&seed["record"], "pane")
                            }) {
                                kimi_tui_choice::remember_plain(string(&record, "pane"), screen);
                            }
                            let from_seed = witness.is_some_and(|index| witnesses.rows[index].identity.is_none());
                            let public = from_seed
                                && seed["record"]["_listing"]["live_public"] == true
                                && observe_until(until, || Ok(public_observation(&record)))?
                                && reader.unwrap().source_matches(source, &witnesses.rows[witness.unwrap()].stamp)?;
                            if from_seed && !public {
                                let (current, stamp) = selected_record_at(
                                    &root,
                                    source,
                                    seed,
                                    (&mut canonical_bytes, &mut canonical_files),
                                    overlay_files,
                                    until,
                                    allow_newer,
                                )?;
                                record = std::borrow::Cow::Owned(current);
                                witnesses.canonical(witness.unwrap(), stamp, &seed["record"], witness_limit)?;
                                if !matches(&record, panes_of(&snapshot, &record)) {
                                    return Err(OverlaySourceChanged.into());
                                }
                            }
                            let _route = storage::listing_scope::Route::verified(
                                root.join(source),
                                string(&record, "name"),
                            );
                            let mut row = live.remove(index);
                            label_row(&mut row, &record);
                            workspace::relabel(
                                &mut names,
                                terminal_name(&record),
                                string(&record, "name"),
                            );
                            if public {
                                let _public = storage::listing_scope::Public::enter(&record);
                                observe_until(until, || {
                                    checked(live_display_row(
                                        &mut row,
                                        record.into_owned(),
                                        &shared,
                                        &mut process_work,
                                        None,
                                    ))
                                })?;
                            } else if query.counts {
                                checked(count_live_row(&mut row, record.into_owned()))?;
                            } else {
                                checked(live_row(&mut row, record.into_owned(), &shared, &mut process_work))?;
                            }
                            push_row(&mut rows, &mut counts, query, row);
                            Ok(())
                        });
                        if let Err(error) = projected {
                            next = Some(watch_page_boundary(query, preceding, error)?);
                            witnesses.discard();
                            break;
                        }
                        continue;
                    }
                }
                if string(&record, "conversation_id").is_empty()
                    || terminal_live(&snapshot, &record).unwrap_or(false)
                {
                    continue;
                }
                if witness.is_some_and(|index| witnesses.rows[index].identity.is_none())
                    && seed["record"]["_listing"]["requires_canonical"] == true
                {
                    match selected_record_at(
                        &root,
                        source,
                        seed,
                        (&mut canonical_bytes, &mut canonical_files),
                        overlay_files,
                        until,
                        allow_newer,
                    ) {
                        Ok((current, stamp)) => {
                            record = std::borrow::Cow::Owned(current);
                            witnesses.canonical(witness.unwrap(), stamp, &seed["record"], witness_limit)?;
                        }
                        Err(error) => {
                            next = Some(watch_page_boundary(query, preceding, error)?);
                            witnesses.discard();
                            break;
                        }
                    }
                }
                let _route = if witness.is_some_and(|index| witnesses.rows[index].identity.is_some())
                {
                    Some(storage::listing_scope::Route::verified(
                        root.join(source),
                        string(&record, "name"),
                    ))
                } else {
                    None
                };

                let indexed_saved = query.watch.is_some()
                    && witness.is_some_and(|index| witnesses.rows[index].identity.is_none())
                    && seed["record"]["_listing"]["requires_canonical"] == false;
                if indexed_saved && !query.counts && matches!(record, std::borrow::Cow::Borrowed(_)) {
                    pending.push((rows.len(), source.as_str(), &seed["record"]));
                    rows.push(Value::Null);
                    continue;
                }
                let mut row = saved_row(&record, &saved, query.counts);
                if indexed_saved {
                    row[WATCH_SAVED_SOURCE] = json!(source);
                } else if let (Some(walk), Some(index)) = (query.watch, witness) {
                    let witness = &witnesses.rows[index];
                    if witness.identity.is_some() && seed["record"]["_listing"]["requires_canonical"] == true
                        && seed["native_stamp"].as_str() == Some(&witness.stamp)
                    {
                        walk.saved_checks.borrow_mut().remember(source, &witness.stamp, &record);
                    }
                }
                push_row(&mut rows, &mut counts, query, row);
            }
            if let Some(checks) = checks {
                checks.finish()?;
            }
            saved::fill(&mut rows, &pending, &saved, until)?;
            drop(screens);
            // Resolve deferred terminal membership before a slow provider can
            // consume the shared native observation clock.
            if query.paged && query.cursor.is_none() && query.watch.is_none() {
                let mut untracked = Vec::new();
                let reader = reader.as_ref().unwrap();
                let mut probes = 0;
                for row in std::mem::take(&mut live) {
                    let terminal = string(&row, "name");
                    let panes = snapshot.get(terminal);
                    let mut bound = false;
                    if let Some(panes) = panes.filter(|panes| {
                        panes.len() == 1 && panes[0].1 == "0" && !panes[0].2.is_empty()
                    }) {
                        probes += 1;
                        anyhow::ensure!(
                            probes <= 128,
                            "Native display lookup count exceeds its bound"
                        );
                        let (sid, label) =
                            native_locator(terminal, &panes[0], &names, native_until)?;
                        let candidates = if sid.is_empty() {
                            reader.cut_terminal_candidates(&label)?
                        } else {
                            reader
                                .cut_parent(&json!({"session_id":sid}))?
                                .into_iter()
                                .collect()
                        };
                        for (source, seed) in candidates {
                            let record = &seed["record"];
                            if source.starts_with("dsh/")
                                || source.starts_with("opencode/")
                                || terminal_name(record) != terminal
                                || !matches(record, Some(panes))
                            {
                                continue;
                            }
                            let (record, stamp) = selected_record_at(
                                &root,
                                &source,
                                &seed,
                                (&mut canonical_bytes, &mut canonical_files),
                                16,
                                until,
                                allow_newer,
                            )?;
                            // Suppression uses the same exact owner predicate as the
                            // normal page projection, on fresh canonical bytes.
                            if terminal_name(&record) == terminal && matches(&record, Some(panes)) {
                                witnesses.push(&source, &stamp, Some(&seed["record"]), witness_limit)?;
                                bound = true;
                                break;
                            }
                        }
                    }
                    if !bound {
                        untracked.push(row);
                    }
                }
                live = untracked;
            }
            extend_rows(&mut rows, &mut counts, query, checked(dsh::listing_records(&deepseek, native_until))?);
            extend_rows(&mut rows, &mut counts, query, checked(opencode::listing_records(&opencode, native_until))?);
            // Watch returns one bounded page per call and checks the exact
            // assembled response below. Only ordinary listings accumulate.
            if query.watch.is_none() {
                for row in &rows[start_count..] {
                    total_bytes += serde_json::to_vec(row)?.len();
                }
                anyhow::ensure!(
                    total_bytes <= if query.paged { query.page_bytes() } else { BODY_BYTES },
                    "Session listing response exceeds its bound; choose a smaller --page-size"
                );
            }
            cursor = next;
            if query.paged || cursor.is_none() {
                break;
            }
        }
        if !query.paged || query.cursor.is_none() {
            if query.watch.is_some() {
                // The assembled roster resolves which of these terminal rows
                // have a verified owner on a later page.
                for row in &mut live {
                    row[watch_source::UNCLAIMED_TERMINAL] = Value::Bool(true);
                }
            }
            extend_rows(&mut rows, &mut counts, query, live);
        }
        if let Some(page) = archive_page.as_mut() {
            let archived = std::mem::take(
                page["sessions"]
                    .as_array_mut()
                    .ok_or_else(|| anyhow::anyhow!("Invalid archive preview"))?,
            );
            extend_rows(&mut rows, &mut counts, query, archived);
            page.as_object_mut().unwrap().remove("sessions");
        }
        if !query.counts {
            finish_rows(&mut rows, &marks, &names);
        }
        // For Watch, every published parent is already in the complete walk.
        // Public pages still need their own off-page lookup.
        if query.paged && query.watch.is_none() {
            for row in &mut rows {
                let Some(link) = row
                    .get("parent")
                    .filter(|parent| parent.is_object())
                    .cloned()
                else {
                    continue;
                };
                let reader = reader.unwrap();
                let parent = reader.cut_parent(&link)?;
                let mut pair = Vec::new();
                if let Some((source, seed)) = parent {
                    let stamp = seed["native_stamp"].as_str().ok_or_else(|| anyhow::anyhow!("Missing parent source version"))?;
                    let parent = if seed["record"]["_listing"]["requires_canonical"] == true
                        || !reader.source_matches(&source, stamp)?
                    {
                        let (parent, stamp) = selected_record_at(
                            &root,
                            &source,
                            &seed,
                            (&mut canonical_bytes, &mut canonical_files),
                            16,
                            until,
                            allow_newer,
                        )?;
                        witnesses.push(&source, &stamp, Some(&seed["record"]), witness_limit)?;
                        parent
                    } else {
                        witnesses.push(&source, stamp, None, witness_limit)?;
                        seed["record"].clone()
                    };
                    let observed = match string(&parent, "backend") {
                        "dsh" => checked(dsh::listing_records(&[parent], native_until))?.remove(0),
                        "opencode" => {
                            checked(opencode::listing_records(&[parent], native_until))?.remove(0)
                        }
                        _ => {
                            let live = matches(&parent, panes_of(&snapshot, &parent));
                            let mut observed = journal::normalized_activity(&parent, live);
                            observed["session_id"] = parent["session_id"].clone();
                            observed["conversation_id"] = parent["conversation_id"].clone();
                            observed["state"] = json!(if live { "running" } else { "stopped" });
                            observed
                        }
                    };
                    pair.push(observed);
                } else if let Some(archived) = archived.iter().find(|candidate| {
                    !string(&link, "session_id").is_empty()
                        && candidate["session_id"] == link["session_id"]
                        || string(&link, "session_id").is_empty()
                            && string(candidate, "session_id").is_empty()
                            && candidate["conversation_id"] == link["conversation_id"]
                }) {
                    pair.push(archived.clone());
                }
                pair.push(row.clone());
                parent_link::decorate(&mut pair);
                row["parent"] = pair.pop().unwrap()["parent"].clone();
            }
        }
        if query.counts {
            let mut summary = counts.render();
            if let Some(total) = archive_page.as_ref().and_then(|page| page["total"].as_u64()) {
                summary["archived"] = json!(total);
                summary["archived_total_capped"] = json!(archive_page.as_ref().unwrap()["total_capped"] == true);
            }
            value["sessions"] = summary;
        } else {
            value["sessions"] = Value::Array(rows);
        }
        if !issues.is_empty() {
            value["session_issues"] = json!(issues);
            if issues_truncated {
                value["session_issues_truncated"] = json!(true);
            }
        }
        if let Some(page) = archive_page {
            value["archive_page"] = page;
        }
        if query.paged {
            value["listing_page"] = json!({"abi":control::MARKER,"complete":cursor.is_none(),"coverage":"ready","generation":reader.as_ref().unwrap().generation()?,"next_cursor":cursor.as_ref().map(pages::Cursor::encode).transpose()?});
        }
        let (body_bytes, rows_bytes) = if let Some(walk) = query.watch {
            watch_page_bytes(&mut value, &mut walk.wires.borrow_mut())?
        } else {
            (serde_json::to_vec(&value)?.len(), 0)
        };
        anyhow::ensure!(
            body_bytes <= if query.paged { query.page_bytes() } else { BODY_BYTES },
            "Complete session listing exceeds its response bound"
        );
        observation.verify().map_err(anyhow::Error::msg)?;
        if let Some(walk) = query.watch {
            walk.retain_page(witnesses, rows_bytes)?;
        } else if let Some((reader, cut)) = owned_reader.as_ref().zip(cut.as_ref()) {
            #[cfg(test)]
            watch::pause("indexed-final", Some(cut.high_water))?;
            witnesses.verify(&root, reader.source_checks(false), until, allow_newer)?;
            if rename_free && repair::rename_pending(&root)? {
                let page = reader.cut_page(cut, cursor.as_ref(), 1)?;
                if confirm_rename(&root, until, |epoch| {
                    reader.unchanged_during_rename(&page, epoch)
                })? {
                    worker::request(&root);
                } else {
                    return Err(PublicationPending::Listing(
                        "Session listing changed before publication; no complete body returned",
                    ).into());
                }
            } else if !allow_newer {
                if !reader.page_limit(cursor.as_ref(), 1)?.fresh {
                    return Err(PublicationPending::Listing(
                        "Session listing changed before publication; no complete body returned",
                    ).into());
                }
            } else {
                reader.verify_end(cut)?;
            }
        } else {
            #[cfg(test)]
            watch::pause("canonical-publication", None)?;
            canonical.as_ref().unwrap().verify()?;
        }
        for issue in &issues {
            eprintln!("hgs: cannot read session binding {}: invalid JSON", string(issue, "file"));
        }
        Ok(value)
    };
    run().map_err(|error| {
        // A certified row was superseded before its canonical overlay was
        // opened. Watch discards the staged walk and retries from a fresh cut.
        if query.watch.is_some() && error.is::<OverlaySourceChanged>() {
            PublicationPending::Listing(OVERLAY_SOURCE_CHANGED).into()
        } else {
            error
        }
    })
}

// Account for the exact internal array including its private source
// markers. Preserve each saved row's public JSON for the packer instead
// of encoding it again when assembling a large cold catalog.
fn watch_page_bytes(value: &mut Value, wires: &mut watch::PageWires) -> anyhow::Result<(usize, usize)> {
    let rows = std::mem::replace(&mut value["sessions"], Value::Array(Vec::new()));
    let envelope = serde_json::to_vec(&value);
    value["sessions"] = rows;
    let rows = value["sessions"].as_array_mut().ok_or_else(|| anyhow::anyhow!("Invalid watch page"))?;
    wires.clear();
    let mut bytes = 2 + rows.len().saturating_sub(1); // brackets and commas
    for row in rows {
        if row[WATCH_SAVED_SOURCE].is_string() {
            let source = row.as_object_mut().unwrap().remove(WATCH_SAVED_SOURCE).unwrap();
            let wire = serde_json::value::to_raw_value(&*row)?;
            // Quoted field name, colon, quoted/escaped source, and a
            // separator when the public object has at least one field.
            bytes += wire.get().len() + WATCH_SAVED_SOURCE.len() + 3 + serde_json::to_vec(&source)?.len()
                + usize::from(wire.get() != "{}");
            row[WATCH_SAVED_SOURCE] = source;
            wires.push(Some(wire));
        } else {
            bytes += serde_json::to_vec(&row)?.len();
            wires.push(None);
        }
    }
    Ok((envelope?.len() - b"[]".len() + bytes, bytes))
}

#[cfg(test)]
mod retry_tests {
    use super::*;

    #[test]
    fn watch_byte_budgets_include_escaping_separators_and_empty_arrays() {
        for rows in [json!([]), json!([{WATCH_SAVED_SOURCE: "only"}, {"name": "a", WATCH_SAVED_SOURCE: "x\\y\n🚀"}, {"id": 2}]), json!([{"name":"a\\b"}, {"text":"\"\n🚀"}])] {
            let original = json!({"sessions":rows, "listing_page":{"complete":true}, "other":[1]});
            let mut page = original.clone();
            let mut wires = Vec::new();
            let (body, array) = watch_page_bytes(&mut page, &mut wires).unwrap();
            assert_eq!(wires.len(), rows.as_array().unwrap().len());
            for (row, wire) in rows.as_array().unwrap().iter().zip(wires) {
                let mut public = row.clone();
                let saved = public.as_object_mut().unwrap().remove(WATCH_SAVED_SOURCE).is_some();
                assert_eq!(wire.map(|w| w.get().to_owned()), saved.then(|| public.to_string()));
            }
            assert_eq!(page, original);
            assert_eq!(body, original.to_string().len());
            assert_eq!(array, rows.to_string().len());
        }
    }

    #[test]
    fn public_listings_retry_transient_cuts_with_one_deadline() {
        for paged in [false, true] {
            let query = Query { paged, ..Query::default() };
            let mut deadline = None;
            let mut errors = [
                PublicationPending::Listing("Session listing changed before publication").into(),
                OverlaySourceChanged.into(),
                CanonicalWriterBusy.into(),
            ].into_iter();
            let value = retry(Some(&query), |until| {
                if deadline.is_none() {
                    // This first race lands after the former publication window.
                    std::thread::sleep(Duration::from_millis(2_100));
                }
                assert_eq!(*deadline.get_or_insert(until), until);
                match errors.next() {
                    Some(error) => Err(error),
                    None => Ok(json!({"ok": true})),
                }
            }).unwrap();
            assert_eq!(value["ok"], true);
        }
    }

    #[test]
    fn a_continuation_waits_for_the_writer_but_refuses_a_stale_cut() {
        let query = Query {
            paged: true,
            cursor: Some("fixture cursor".into()),
            ..Query::default()
        };
        let stale = "Session listing is building, stale or unavailable";
        let mut attempts = 0;
        let error = retry(Some(&query), |_| {
            attempts += 1;
            if attempts == 1 {
                Err(CanonicalWriterBusy.into())
            } else {
                Err(PublicationPending::Listing(stale).into())
            }
        }).unwrap_err();
        assert_eq!(attempts, 2);
        assert_eq!(error.to_string(), stale);
    }

    #[test]
    fn an_expired_retry_reports_the_last_publication_failure() {
        let query = Query::default();
        let pending = "Session listing is building, stale or unavailable";
        let mut errors = [PublicationPending::Listing(pending).into(), ListingDeadline.into()].into_iter();
        let error = retry(Some(&query), |_| Err(errors.next().unwrap())).unwrap_err();
        assert_eq!(error.to_string(), pending);
    }
}

#[cfg(test)]
mod damaged_route_tests {
    use super::*;
    use std::fs;

    #[test]
    fn malformed_overlay_data_is_not_a_source_version_race() {
        let root = tempfile::tempdir().unwrap();
        let canonical_root = crate::platform::canonical(root.path()).unwrap();
        let source = format!("{}.json", storage::label_key("kimi/example/damaged"));
        let path = canonical_root.join(&source);
        fs::write(&path, "{").unwrap();
        let stamp = store::version(&fs::File::open(path).unwrap()).unwrap();
        let read = |stamp| {
            selected_record(
                &canonical_root,
                &source,
                &json!({"native_stamp":stamp}),
                &mut 0,
                &mut 0,
                16,
                Instant::now() + Duration::from_secs(2),
            )
            .unwrap_err()
        };
        assert!(damage::invalid_json(&read(stamp.as_str())));
        assert!(!read("invalid stamp").is::<OverlaySourceChanged>());
    }

    #[test]
    fn a_bounded_canonical_damaged_legacy_row_requires_route_absence() {
        for namespace in ["", "bindings"] {
            let root = tempfile::tempdir().unwrap();
            let key = format!("{}.json", storage::label_key("claude/example/damaged"));
            let bad = root.path().join(namespace).join(&key);
            storage::atomic(&bad, "{\"damaged\":").unwrap();
            assert!(Canonical::capture(root.path()).is_ok());
            let route = root.path().join("name_routes").join(&key);
            storage::atomic(&route, "{\"unresolved\":").unwrap();
            assert!(Canonical::capture(root.path()).is_err(), "{namespace:?} damaged row bypassed its route");
        }
    }

    #[test]
    fn canonical_watch_display_pins_do_not_span_the_original_canonical_write() {
        let container = tempfile::tempdir().unwrap();
        let root = container.path().join("state");
        let name = format!("{}.json", storage::label_key("claude/example/damaged"));
        storage::atomic(&root.join(&name), "{\"damaged\":").unwrap();
        let mut capture = damage::Capture::new(&root, Instant::now() + Duration::from_secs(2)).unwrap();
        capture.begin_records().unwrap();
        capture.observe(Path::new(&name)).unwrap();
        capture.end_records().unwrap();
        // The existing canonical lifecycle may write after its census; display
        // observation must not retain a Windows deny-write directory handle.
        storage::atomic(&root.join("canonical.tmp"), "original canonical write").unwrap();
        let mut body = json!({"sessions":[]});
        capture.attach(&mut body).unwrap();
        assert_eq!(body["session_issues"][0]["file"], name);
        fs::rename(&root, container.path().join("original")).unwrap();
        storage::atomic(&root.join(&name), "{\"damaged\":").unwrap();
        assert!(capture.attach(&mut json!({})).is_err(), "a replacement root cannot borrow the original census");
    }
}
