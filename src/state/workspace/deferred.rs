//! Watch observes directory identity on the listing worker. Only the
//! independent workspace workers may spend time starting Git on a miss.
use super::*;
use std::cell::RefCell;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Target {
    pub canonical: String,
    directory: (u64, u64),
}

impl Target {
    pub(crate) fn observe(cwd: &str, canonical: &Value) -> Option<Self> {
        let canonical = canonical.as_str()?;
        if cwd.len() > 16 * 1024 || canonical.len() > 16 * 1024 {
            return None;
        }
        let (id, meta) = crate::platform::FileIdentity::at(Path::new(cwd)).ok()?;
        meta.is_dir().then(|| Self {
            canonical: canonical.to_owned(),
            directory: (id.device, id.inode),
        })
    }

    fn current(&self, cwd: &str) -> bool {
        let canonical = json!(crate::platform::canonical(cwd).ok());
        Self::observe(cwd, &canonical).as_ref() == Some(self)
    }

    pub(super) fn stamp(&self) -> Value {
        json!([self.canonical, self.directory])
    }
}

#[derive(Debug, PartialEq)]
pub(crate) struct Request {
    pub target: Target,
    pub refresh: bool,
    hinted: bool,
}

impl Request {
    pub(crate) fn new(target: Target, refresh: bool) -> Self {
        Self {
            target,
            refresh,
            hinted: false,
        }
    }
}

pub(crate) type Requests = BTreeMap<String, Request>;
type Hint = Box<dyn FnMut(&str, &Target)>;

#[derive(Default)]
struct Capture {
    requests: Requests,
    hint: Option<Hint>,
}

thread_local! {
    static REQUESTS: RefCell<Option<Capture>> = const { RefCell::new(None) };
}

/// Only catalog reads opt in. In particular, inspection, search and ordinary
/// CLI listings on the same thread retain their synchronous contracts.
pub(crate) fn capture<T>(read: impl FnOnce() -> T) -> (T, Requests) {
    capture_with(None, read)
}

pub(crate) fn capture_with<T>(hint: Option<Hint>, read: impl FnOnce() -> T) -> (T, Requests) {
    struct Reset(Option<Capture>);
    impl Drop for Reset {
        fn drop(&mut self) {
            REQUESTS.replace(self.0.take());
        }
    }
    let _reset = Reset(REQUESTS.replace(Some(Capture {
        hint,
        ..Default::default()
    })));
    let value = read();
    (value, REQUESTS.take().unwrap().requests)
}

pub(super) fn lookup(cwd: &str, canonical: &Value) -> Option<Value> {
    REQUESTS.with_borrow_mut(|current| {
        let Capture { requests, hint } = current.as_mut()?;
        if !valid_path(cwd) {
            return Some(empty("unavailable"));
        }
        let Some(target) = Target::observe(cwd, canonical) else {
            return Some(empty(if missing_directory(cwd) {
                "not_repo"
            } else {
                "unavailable"
            }));
        };
        let mut previous = None;
        if let Some((age, data)) = read_cache(&cache_path(cwd), cwd, &target) {
            if age < 15.0 {
                return Some(data);
            }
            // Never let an expired negative hide a newly initialized checkout.
            if age < 3600.0 && data["git_metadata_state"] == "ok" {
                previous = Some(data);
            }
        }
        if let Some(request) = requests.get_mut(cwd).filter(|r| r.target == target) {
            request.refresh |= previous.is_some();
            // A folder seen on multiple pages can account for most of a
            // catalog. Warm the disk cache without waiting for a worker.
            if let Some(hint) = hint.as_mut().filter(|_| !request.hinted) {
                hint(cwd, &target);
                request.hinted = true;
            }
        } else {
            requests.insert(cwd.to_owned(), Request::new(target, previous.is_some()));
        }
        Some(previous.unwrap_or_else(|| empty("unavailable")))
    })
}

pub(crate) fn probe(cwd: &str, target: &Target) -> Option<Value> {
    if !target.current(cwd) {
        return None;
    }
    let path = cache_path(cwd);
    // Another stream may have filled the cache while this folder waited.
    if let Some((age, data)) = read_cache(&path, cwd, target) {
        if age < 15.0 {
            return Some(data);
        }
    }
    let deadline = Instant::now() + Duration::from_millis(750);
    let mut data = inspect_git(cwd, deadline);
    // A cold Git launcher can overrun one command's 200 ms allowance.
    if data["git_metadata_state"] == "unavailable" && target.current(cwd) {
        data = inspect_git(cwd, deadline);
    }
    if data["git_metadata_state"] == "unavailable" || !target.current(cwd) {
        return None;
    }
    write_cache(&path, cwd, target, &data);
    Some(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::with_test_state_root;

    #[test]
    fn only_observed_directories_are_deferred_and_the_scope_is_restored() {
        let home = tempfile::tempdir().unwrap();
        let checkout = tempfile::tempdir().unwrap();
        let cwd = checkout.path().to_str().unwrap();
        with_test_state_root(home.path(), || {
            GIT_CALLS.with(|count| count.set(0));
            let mut rows = vec![
                json!({"cwd": cwd}),
                json!({"cwd": cwd}),
                json!({"cwd": checkout.path().join("gone")}),
            ];
            let (_, requests) = capture(|| enrich(&mut rows, &BTreeMap::new()));
            assert_eq!(GIT_CALLS.with(|count| count.get()), 0);
            assert_eq!(requests.len(), 1);
            assert_eq!(rows[0]["git_metadata_state"], "unavailable");
            assert_eq!(rows[1], rows[0]);
            assert_eq!(rows[2]["git_metadata_state"], "not_repo");
            assert!(lookup(cwd, &rows[0]["cwd_canonical"]).is_none());
            assert!(!cache_path(cwd).exists());
        });
    }

    #[test]
    fn last_known_git_fields_require_the_same_folder_and_a_bounded_age() {
        let home = tempfile::tempdir().unwrap();
        let parent = tempfile::tempdir().unwrap();
        let checkout = parent.path().join("checkout");
        fs::create_dir(&checkout).unwrap();
        let cwd = checkout.to_str().unwrap();
        with_test_state_root(home.path(), || {
            let path = cache_path(cwd);
            let canonical = json!(crate::platform::canonical(cwd).unwrap());
            let target = Target::observe(cwd, &canonical).unwrap();
            let load = || capture(|| lookup(cwd, &canonical).unwrap());
            let seed = |data: &Value, age: f64| {
                let entry = json!({"cwd":cwd,"target":target.stamp(),"at":now()-age,"data":data});
                atomic(&path, &entry.to_string()).unwrap();
            };
            let mut data = empty("ok");
            data["git_branch"] = json!("main");
            data["git_root"] = canonical.clone();
            seed(&data, 1.0);
            assert_eq!(load(), (data.clone(), Requests::new()));
            seed(&data, 20.0);
            let (stale, requests) = load();
            assert_eq!(stale, data);
            assert_eq!(requests[cwd].target, target);
            seed(&data, 3601.0);
            assert_eq!(load().0, empty("unavailable"));
            seed(&empty("not_repo"), 20.0);
            assert_eq!(load().0, empty("unavailable"));
            let mut invalid = data.clone();
            invalid["state"] = json!("running");
            seed(&invalid, 1.0);
            assert_eq!(load().0, empty("unavailable"));

            seed(&data, 1.0);
            fs::rename(&checkout, parent.path().join("old")).unwrap();
            fs::create_dir(&checkout).unwrap();
            assert!(probe(cwd, &target).is_none());
            let (row, next) = load();
            assert_eq!(row, empty("unavailable"));
            assert_ne!(next[cwd].target, target);
        });
    }
}
