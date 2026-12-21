//! A saved row that needed its canonical record is never a point-update
//! candidate. A short periodic read can still prove its display unchanged.
use super::*;

const FILES: usize = 32;
const BYTES: u64 = 2 << 20;

#[derive(Debug, PartialEq)]
struct Check {
    source: String,
    stamp: String,
    identity: Value,
    slot: Option<usize>,
}

/// Private to the walk. Keep neither the full records nor any display bodies.
#[derive(Default, Debug, PartialEq)]
pub(crate) struct SavedChecks {
    rows: BTreeMap<String, Check>,
    bytes: u64,
    overflow: bool,
}

impl SavedChecks {
    pub(super) fn remember(&mut self, source: &str, stamp: &str, record: &Value) {
        if self.overflow {
            return;
        }
        let run = string(record, "run_id");
        let identity = record_identity(record);
        let length = store::version_length(stamp);
        self.bytes = self.bytes.saturating_add(length.unwrap_or(u64::MAX));
        if self.rows.len() >= FILES
            || self.bytes > BYTES
            || source.len() > 256
            || identity.to_string().len() > 4096
            || !zerus_client_core::creation::canonical_uuid(run)
        {
            self.overflow = true;
            return;
        }
        let check = Check {
            source: source.into(),
            stamp: stamp.into(),
            identity,
            slot: None,
        };
        self.overflow = self.rows.insert(format!("run:{run}"), check).is_some();
    }

    pub(crate) fn bind(&mut self, key: &str, row: &Value, index: usize) -> bool {
        let Some(check) = self.rows.get_mut(key) else {
            return false;
        };
        if self.overflow
            || check.slot.is_some()
            || row["cwd_source"] != "saved"
            || IDENTITY_FIELDS
                .iter()
                .any(|&field| row[field] != check.identity[field])
        {
            return false;
        }
        check.slot = Some(index);
        true
    }

    pub(crate) fn complete(&self) -> bool {
        !self.overflow && !self.rows.is_empty() && self.rows.values().all(|c| c.slot.is_some())
    }

    /// The caller can only keep the existing catalog or request a new walk.
    /// No row, revision or authorization is ever published by this probe.
    pub(crate) fn unchanged(&self, same: impl Fn(usize, &Value) -> bool) -> bool {
        self.complete() && self.verify(&root(), same).unwrap_or(false)
    }

    fn verify(&self, root: &Path, same: impl Fn(usize, &Value) -> bool) -> anyhow::Result<bool> {
        let until = Instant::now() + Duration::from_millis(100);
        let scope = storage::listing_scope::Scope::enter(until);
        let root = crate::platform::canonical(root)?;
        let (mut bytes, mut files) = (0, 0);
        let mut records = Vec::with_capacity(self.rows.len());
        for check in self.rows.values() {
            let seed = json!({"native_stamp": check.stamp});
            let (record, _) = selected_record_at(
                &root,
                &check.source,
                &seed,
                (&mut bytes, &mut files),
                FILES,
                until,
                false,
            )?;
            if record_identity(&record) != check.identity {
                return Ok(false);
            }
            records.push(record);
        }
        scope.verify().map_err(anyhow::Error::msg)?;
        drop(scope);
        let projected = project_saved_rows(&records, until, |rows, marks| {
            finish_rows(rows, marks, &BTreeMap::new())
        })?;
        Ok(projected.len() == self.rows.len()
            && self
                .rows
                .values()
                .zip(&projected)
                .all(|(check, row)| check.slot.is_some_and(|index| same(index, row)))
            && Instant::now() < until)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(i: usize) -> Value {
        json!({"run_id":uuid::Uuid::from_u128(i as u128 + 1), "name":format!("codex/test/{i}"),
               "conversation_id":"example", "cwd_source":"saved"})
    }

    #[test]
    fn only_a_complete_unambiguous_bounded_set_can_be_checked() {
        let stamp = "[1,2,3,4,10,[5,6]]";
        let mut checks = SavedChecks::default();
        for index in 0..FILES {
            let item = row(index);
            let key = format!("run:{}", string(&item, "run_id"));
            checks.remember("row.json", stamp, &item);
            assert!(!checks.complete());
            let mut other = item.clone();
            other["conversation_id"] = json!("new");
            assert!(!checks.bind(&key, &other, index));
            assert!(checks.bind(&key, &item, index));
            assert!(!checks.bind(&key, &item, index + 1));
            assert!(checks.complete());
        }
        checks.remember("row.json", stamp, &row(FILES));
        assert!(!checks.complete());

        let mut checks = SavedChecks::default();
        checks.remember("row.json", "[1,2,3,4,2097153,[5,6]]", &row(0));
        assert!(checks.overflow);
        let mut checks = SavedChecks::default();
        checks.remember("row.json", stamp, &row(0));
        checks.remember("other.json", stamp, &row(0));
        assert!(checks.overflow);
    }

    #[cfg(unix)]
    #[test]
    fn replacing_an_identical_saved_record_invalidates_the_probe() {
        let temp = tempfile::tempdir().unwrap();
        let item = row(0);
        let source = format!("{}.json", storage::label_key(string(&item, "name")));
        let file = temp.path().join(&source);
        storage::atomic(&file, &item.to_string()).unwrap();
        let stamp = store::version(&File::open(&file).unwrap()).unwrap();
        let mut checks = SavedChecks::default();
        checks.remember(&source, &stamp, &item);
        assert!(checks.bind(&format!("run:{}", string(&item, "run_id")), &item, 0));
        storage::atomic(&file, &item.to_string()).unwrap();
        let error = checks
            .verify(temp.path(), |_, _| panic!("unverified projection"))
            .unwrap_err();
        assert!(error.is::<OverlaySourceChanged>());
    }
}
