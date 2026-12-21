//! Additive encrypted-transport identities. Native v1 hashes and retention
//! stay unchanged; these tombstones prevent replay even after a native read
//! receipt has expired. Normal admission uses indexed queries and quota
//! counters; upgrading an existing journal aggregates its usage once.
use super::*;
use zerus_mobile_crypto::{self as crypto, DevicePublic, Identity};

pub(crate) const SNAPSHOT_SLOTS: usize = 4096;
const IDENTITIES: i64 = 1_000_000;
const PAYLOAD_BYTES: i64 = 256 * 1024 * 1024;
const INVENTORY_READER_SECONDS: u64 = 24 * 60 * 60;
pub(crate) const INVENTORY_OPT_IN: &str = "encrypted_inventory_first_opt_in_v1";

/// One durable gateway attestation, independent of expiring reader leases
/// and pruned result payloads. The signed digest binds the admitted wire.
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct InventoryOptIn<'a> {
    request_id: &'a str,
    digest: &'a str,
    signature: String,
}

impl<'a> InventoryOptIn<'a> {
    pub(crate) fn sign(
        workspace: &str,
        gateway: &Identity,
        request_id: &'a str,
        digest: &'a str,
    ) -> Self {
        let signature = gateway.sign(&Self::message(workspace, request_id, digest));
        Self {
            request_id,
            digest,
            signature,
        }
    }

    fn message(workspace: &str, request_id: &str, digest: &str) -> Vec<u8> {
        // Workspace and request IDs are validated UUIDs. The digest is base64url.
        format!("zerus-inventory-first-opt-in-v1\0{workspace}\0{request_id}\0{digest}").into_bytes()
    }

    fn verify(&self, workspace: &str, gateway: &DevicePublic) -> bool {
        let Ok(key) = crypto::decode_fixed::<32>(&gateway.signing_public_key) else {
            return false;
        };
        let Ok(signature) = crypto::decode_fixed::<64>(&self.signature) else {
            return false;
        };
        crate::pyvalue::canonical_uuid(self.request_id)
            && crypto::decode_fixed::<32>(self.digest).is_ok()
            && ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key)
                .verify(
                    &Self::message(workspace, self.request_id, self.digest),
                    &signature,
                )
                .is_ok()
    }
}

/// Read the bounded admission marker and verify it against the configured
/// gateway and the exact durable encrypted request. Both callers use their
/// existing read transaction so the evidence comes from one journal view.
pub(crate) fn inventory_proof(
    db: &Connection,
    authority: Option<(&str, &DevicePublic)>,
) -> rusqlite::Result<Option<bool>> {
    let record: Option<Vec<u8>> = db
        .query_row(
            "SELECT CASE WHEN typeof(value)='text' AND length(CAST(value AS BLOB))<=512
                         THEN CAST(value AS BLOB) ELSE X'' END FROM metadata WHERE key=?",
            [INVENTORY_OPT_IN],
            |row| row.get(0),
        )
        .optional()?;
    let Some(record) = record else {
        return Ok(None);
    };
    let proof = serde_json::from_slice::<InventoryOptIn<'_>>(&record)
        .ok()
        .filter(|proof| {
            authority.is_some_and(|(workspace, gateway)| proof.verify(workspace, gateway))
        });
    let Some(proof) = proof else {
        return Ok(Some(false));
    };
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM encrypted_requests WHERE request_id=? AND digest=?)",
        params![proof.request_id, proof.digest],
        |row| row.get(0),
    )
    .map(Some)
}

impl Journal {
    pub fn encrypted_init(&self, now: f64) -> Result<()> {
        self.db.execute_batch("CREATE TABLE IF NOT EXISTS encrypted_requests (
            request_id TEXT PRIMARY KEY, digest TEXT NOT NULL, header TEXT NOT NULL,
            result TEXT, delivered INTEGER NOT NULL DEFAULT 0,
            created_at REAL NOT NULL, updated_at REAL NOT NULL);
            CREATE INDEX IF NOT EXISTS encrypted_pending ON encrypted_requests(delivered,request_id);
            CREATE INDEX IF NOT EXISTS encrypted_payload_retention ON encrypted_requests(updated_at,request_id) WHERE delivered=1 AND result IS NOT NULL;
            CREATE TABLE IF NOT EXISTS encrypted_snapshots (
            slot TEXT PRIMARY KEY, fingerprint TEXT NOT NULL, envelope TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS encrypted_usage (
            id INTEGER PRIMARY KEY CHECK(id=1), identities INTEGER NOT NULL,
            result_bytes INTEGER NOT NULL,snapshots INTEGER NOT NULL,snapshot_bytes INTEGER NOT NULL);")?;
        let has_class = self
            .db
            .prepare("PRAGMA table_info(encrypted_requests)")?
            .query_map([], |r| r.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .iter()
            .any(|name| name == "read_cache_class");
        if !has_class {
            self.db.execute_batch("ALTER TABLE encrypted_requests ADD COLUMN read_cache_class INTEGER NOT NULL DEFAULT 0")?;
        }
        self.db.execute_batch(
            "CREATE INDEX IF NOT EXISTS encrypted_read_classify
            ON encrypted_requests(updated_at,request_id)
            WHERE read_cache_class=0 AND delivered=1 AND result IS NOT NULL;
            CREATE INDEX IF NOT EXISTS encrypted_read_pressure
            ON encrypted_requests(updated_at,request_id)
            WHERE read_cache_class=1 AND delivered=1 AND result IS NOT NULL;",
        )?;
        let tx = self.db.unchecked_transaction()?;
        if tx.execute(
            "INSERT OR IGNORE INTO encrypted_usage VALUES(1,0,0,0,0)",
            [],
        )? == 1
        {
            // One-time adoption only. Normal admission never scans history.
            tx.execute("UPDATE encrypted_usage SET identities=(SELECT count(*) FROM encrypted_requests),result_bytes=(SELECT coalesce(sum(length(result)),0) FROM encrypted_requests),snapshots=(SELECT count(*) FROM encrypted_snapshots),snapshot_bytes=(SELECT coalesce(sum(length(envelope)),0) FROM encrypted_snapshots) WHERE id=1",[])?;
        }
        tx.execute_batch("CREATE TRIGGER IF NOT EXISTS encrypted_request_admit AFTER INSERT ON encrypted_requests BEGIN UPDATE encrypted_usage SET identities=identities+1,result_bytes=result_bytes+coalesce(length(new.result),0) WHERE id=1; END;
            CREATE TRIGGER IF NOT EXISTS encrypted_request_result AFTER UPDATE OF result ON encrypted_requests BEGIN UPDATE encrypted_usage SET result_bytes=result_bytes+coalesce(length(new.result),0)-coalesce(length(old.result),0) WHERE id=1; END;
            CREATE TRIGGER IF NOT EXISTS encrypted_snapshot_admit AFTER INSERT ON encrypted_snapshots BEGIN UPDATE encrypted_usage SET snapshots=snapshots+1,snapshot_bytes=snapshot_bytes+length(new.envelope) WHERE id=1; END;
            CREATE TRIGGER IF NOT EXISTS encrypted_snapshot_replace AFTER UPDATE OF envelope ON encrypted_snapshots BEGIN UPDATE encrypted_usage SET snapshot_bytes=snapshot_bytes+length(new.envelope)-length(old.envelope) WHERE id=1; END;
            CREATE TRIGGER IF NOT EXISTS encrypted_snapshot_remove AFTER DELETE ON encrypted_snapshots BEGIN UPDATE encrypted_usage SET snapshots=snapshots-1,snapshot_bytes=snapshot_bytes-length(old.envelope) WHERE id=1; END;")?;
        tx.commit()?;
        self.encrypted_maintenance(now)
    }
    pub fn encrypted_maintenance(&self, now: f64) -> Result<()> {
        self.db.execute(
            "UPDATE encrypted_requests SET result=NULL WHERE request_id IN (
            SELECT request_id FROM encrypted_requests INDEXED BY encrypted_payload_retention
            WHERE delivered=1 AND updated_at<? AND result IS NOT NULL LIMIT 1000)",
            [now - MUTATION_SECONDS],
        )?;
        if self.has_inventory_readers()? {
            self.db.execute(
                "DELETE FROM encrypted_inventory_readers WHERE rowid IN (
                 SELECT rowid FROM encrypted_inventory_readers WHERE expires_at<=? LIMIT 1000)",
                [now as u64],
            )?;
        }
        Ok(())
    }

    fn has_inventory_readers(&self) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='encrypted_inventory_readers' AND type='table')",
            [],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn inventory_record_reader(
        &self,
        workspace: &str,
        device: &str,
        generation: u64,
        now: u64,
        admission: &InventoryOptIn<'_>,
    ) -> Result<()> {
        // Keep pre-opt-in journals unchanged. The schema and the first reader
        // record become visible together after authenticated admission.
        let first = !self.has_inventory_readers()?;
        let tx = self.db.unchecked_transaction()?;
        if first {
            let proof =
                serde_json::to_string(admission).map_err(|_| refused(JOURNAL_UNAVAILABLE))?;
            if tx.execute(
                "INSERT INTO metadata(key,value) SELECT ?1,?2 FROM encrypted_requests
                 WHERE request_id=?3 AND digest=?4",
                params![
                    INVENTORY_OPT_IN,
                    proof,
                    admission.request_id,
                    admission.digest
                ],
            )? != 1
            {
                return Err(refused(JOURNAL_UNAVAILABLE));
            }
            tx.execute_batch(
                "CREATE TABLE encrypted_inventory_readers (
             workspace TEXT NOT NULL, device TEXT NOT NULL, generation INTEGER NOT NULL,
             opted_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, PRIMARY KEY(workspace,device));
             CREATE INDEX encrypted_inventory_reader_expiry
                ON encrypted_inventory_readers(expires_at);",
            )?;
        }
        tx.execute(
            "INSERT INTO encrypted_inventory_readers VALUES(?1,?2,?3,?4,?5)
             ON CONFLICT(workspace,device) DO UPDATE SET generation=excluded.generation,
                 opted_at=excluded.opted_at,expires_at=excluded.expires_at",
            params![
                workspace,
                device,
                generation,
                now,
                now + INVENTORY_READER_SECONDS
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn inventory_reader_until(
        &self,
        workspace: &str,
        gateway: &DevicePublic,
        device: &str,
        generation: u64,
        now: u64,
    ) -> Result<Option<u64>> {
        if !self.has_inventory_readers()? {
            return Ok(None);
        }
        let tx = self.db.unchecked_transaction()?;
        let until = tx.query_row(
            "SELECT expires_at FROM encrypted_inventory_readers WHERE workspace=?1 AND device=?2
             AND generation=?3 AND opted_at<=?4 AND expires_at>?4",
            params![workspace, device, generation, now],
            |row| row.get(0),
        ).optional()?;
        if until.is_some() && inventory_proof(&tx, Some((workspace, gateway)))? != Some(true) {
            return Ok(None);
        }
        tx.commit()?;
        Ok(until)
    }

    /// Bounded pressure turns commit independently of the later result admission.
    /// The verifier runs outside any SQLite transaction and never decrypts data.
    pub(crate) fn encrypted_reclaim_read_cache(
        &self,
        now: f64,
        required: usize,
        verified_read: impl FnMut(&str, &str, &str, &str) -> bool,
    ) -> Result<()> {
        self.encrypted_reclaim_read_cache_bound(now, required, PAYLOAD_BYTES, verified_read)
    }

    // Production always supplies PAYLOAD_BYTES; a smaller synthetic bound keeps
    // focused grace/refund/frontier tests small without fabricated usage counters.
    pub(crate) fn encrypted_reclaim_read_cache_bound(
        &self,
        now: f64,
        required: usize,
        limit: i64,
        verified_read: impl FnMut(&str, &str, &str, &str) -> bool,
    ) -> Result<()> {
        let end = std::time::Instant::now() + std::time::Duration::from_millis(20);
        self.encrypted_reclaim_read_cache_turn(
            now,
            required,
            limit,
            || std::time::Instant::now() >= end,
            verified_read,
        )
    }

    // The clock seam is deterministic in tests. Runtime supplies the ONE
    // original deadline above; it is checked between finite rows, not before
    // the first useful step of either committed frontier.
    pub(crate) fn encrypted_reclaim_read_cache_turn(
        &self,
        now: f64,
        required: usize,
        limit: i64,
        expired: impl Fn() -> bool,
        mut verified_read: impl FnMut(&str, &str, &str, &str) -> bool,
    ) -> Result<()> {
        const ROWS: usize = 64;
        const BYTES: usize = 8 * 1024 * 1024;
        const ENVELOPE: usize = 2 * 1024 * 1024;
        const GRACE: f64 = 120.0;
        if !now.is_finite() || required > ENVELOPE || limit < required as i64 {
            return Ok(());
        }
        let fits = || -> Result<bool> {
            let used: i64 = self.db.query_row(
                "SELECT result_bytes FROM encrypted_usage WHERE id=1",
                [],
                |r| r.get(0),
            )?;
            Ok(used <= limit - required as i64)
        };
        if fits()? {
            return Ok(());
        }
        let mut freed = 0usize;
        let mut trim_steps = 0usize;
        let mut trim = || -> Result<()> {
            let rows: Vec<(String, i64)> = self
                .db
                .prepare(
                    "SELECT request_id,length(CAST(result AS BLOB)) FROM encrypted_requests
             INDEXED BY encrypted_read_pressure WHERE read_cache_class=1
             AND delivered=1 AND result IS NOT NULL AND updated_at<=?
             ORDER BY updated_at,request_id LIMIT 64",
                )?
                .query_map([now - GRACE], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            for (id, size) in rows {
                if trim_steps >= ROWS || (trim_steps > 0 && expired()) || fits()? {
                    break;
                }
                trim_steps += 1;
                if size < 0 || size as usize > ENVELOPE {
                    self.db.execute("UPDATE encrypted_requests SET read_cache_class=2
                    WHERE request_id=? AND read_cache_class=1 AND delivered=1 AND result IS NOT NULL", [id])?;
                    continue;
                }
                if freed + size as usize > BYTES {
                    break;
                }
                self.db.execute(
                    "UPDATE encrypted_requests SET result=NULL
                WHERE request_id=? AND read_cache_class=1 AND delivered=1
                AND result IS NOT NULL AND updated_at<=?",
                    params![id, now - GRACE],
                )?;
                freed += size as usize;
            }
            Ok(())
        };
        // Previously classified rows are reclaimed first, so a full crypto
        // budget cannot starve evictions behind an adoption backlog.
        trim()?;
        if fits()? {
            return Ok(());
        }
        // Class 0 is unexamined, 1 is a verified Read pair, 2 is conservative.
        // Persist the frontier even when this turn cannot free enough bytes.
        let candidates: Vec<(i64, i64, i64, i64, i64)> = self.db.prepare(
            "SELECT rowid,length(CAST(request_id AS BLOB)),length(CAST(header AS BLOB)),length(CAST(result AS BLOB)),length(CAST(digest AS BLOB))
             FROM encrypted_requests INDEXED BY encrypted_read_classify
             WHERE read_cache_class=0 AND delivered=1 AND result IS NOT NULL
             ORDER BY updated_at,request_id LIMIT 64",
        )?.query_map([], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut bytes = 0usize;
        for (examined, (row, id_len, header_len, result_len, digest_len)) in
            candidates.into_iter().enumerate()
        {
            if examined > 0 && expired() {
                break;
            }
            if digest_len != 43
                || !(1..=128).contains(&id_len)
                || !(1..=8192).contains(&header_len)
                || !(1..=ENVELOPE as i64).contains(&result_len)
            {
                self.db.execute(
                    "UPDATE encrypted_requests SET read_cache_class=2
                    WHERE rowid=? AND read_cache_class=0 AND delivered=1 AND result IS NOT NULL",
                    [row],
                )?;
                continue;
            }
            let size = header_len as usize + result_len as usize;
            if bytes + size > BYTES {
                break;
            }
            bytes += size;
            let pair: Option<(String,String,String,String)> = self.db.query_row(
                "SELECT request_id,digest,header,result FROM encrypted_requests
                 WHERE rowid=? AND read_cache_class=0 AND delivered=1
                 AND length(CAST(request_id AS BLOB))<=128 AND length(CAST(header AS BLOB))<=8192 AND length(CAST(digest AS BLOB))=43
                 AND length(CAST(result AS BLOB))<=2097152", [row],
                |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
            ).optional()?;
            let Some((id, digest, header, result)) = pair else {
                continue;
            };
            let class = if verified_read(&id, &digest, &header, &result) {
                1
            } else {
                2
            };
            // Exact immutable bytes, not a parsed prefix or current-row adoption.
            self.db.execute(
                "UPDATE encrypted_requests SET read_cache_class=?
                WHERE rowid=? AND read_cache_class=0 AND delivered=1
                AND request_id=? AND digest=? AND header=? AND result=?",
                params![class, row, id, digest, header, result],
            )?;
        }
        // Separate committed turns: insufficient headroom never rolls back a
        // prior safe eviction. The original result trigger performs the refund.
        trim()?;
        Ok(())
    }

    /// Commits the signed wire identity before any native admission. An
    /// existing ID never permits a second native execution, including reads.
    pub fn encrypted_reserve(
        &self,
        id: &str,
        digest: &str,
        header: &str,
        now: f64,
    ) -> Result<bool> {
        let tx = self.db.unchecked_transaction()?;
        let prior: Option<String> = tx
            .query_row(
                "SELECT digest FROM encrypted_requests WHERE request_id=?",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(prior) = prior {
            if prior != digest {
                return Err(refused(CONFLICT));
            }
            return Ok(false);
        }
        let count: i64 = tx.query_row(
            "SELECT identities FROM encrypted_usage WHERE id=1",
            [],
            |r| r.get(0),
        )?;
        if count >= IDENTITIES {
            return Err(refused(RETAINED_LIMIT));
        }
        tx.execute("INSERT INTO encrypted_requests(request_id,digest,header,created_at,updated_at) VALUES(?,?,?,?,?)",params![id,digest,header,now,now])?;
        tx.commit()?;
        Ok(true)
    }

    pub fn encrypted_pending(&self) -> Result<Vec<(String, String, Option<String>)>> {
        let mut statement=self.db.prepare("SELECT request_id,header,result FROM encrypted_requests INDEXED BY encrypted_pending WHERE delivered=0 ORDER BY request_id LIMIT 4")?;
        let rows = statement.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Reads without changing the native journal's delivery state.
    pub fn encrypted_native_receipt(&self, id: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row(
                "SELECT response FROM requests WHERE request_id=?",
                [id],
                |r| r.get(0),
            )
            .optional()?
            .flatten())
    }

    pub fn encrypted_result(&self, id: &str, envelope: &str, now: f64) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        let (prior, delivered): (Option<String>, bool) = tx.query_row(
            "SELECT result,delivered FROM encrypted_requests WHERE request_id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if let Some(prior) = prior {
            if prior != envelope {
                return Err(refused(CONFLICT));
            }
            return Ok(());
        }
        if delivered {
            return Err(refused(CONFLICT));
        }
        let bytes: i64 = tx.query_row(
            "SELECT result_bytes FROM encrypted_usage WHERE id=1",
            [],
            |r| r.get(0),
        )?;
        if bytes + envelope.len() as i64 > PAYLOAD_BYTES {
            return Err(refused(RETAINED_LIMIT));
        }
        tx.execute(
            "UPDATE encrypted_requests SET result=?,updated_at=? WHERE request_id=?",
            params![envelope, now, id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn encrypted_delivered(&self, id: &str, now: f64) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "UPDATE encrypted_requests SET delivered=1,updated_at=? WHERE request_id=?",
            params![now, id],
        )?;
        tx.execute(
            "UPDATE requests SET delivered=1,delivered_at=?,updated_at=? WHERE request_id=?",
            params![now, now, id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn encrypted_snapshot(&self, slot: &str, fingerprint: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row(
                "SELECT envelope FROM encrypted_snapshots WHERE slot=? AND fingerprint=?",
                params![slot, fingerprint],
                |r| r.get(0),
            )
            .optional()?)
    }
    pub fn encrypted_save_snapshot(
        &self,
        slot: &str,
        fingerprint: &str,
        envelope: &str,
    ) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        let (count, bytes): (i64, i64) = tx.query_row(
            "SELECT snapshots,snapshot_bytes FROM encrypted_usage WHERE id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let old: Option<i64> = tx
            .query_row(
                "SELECT length(envelope) FROM encrypted_snapshots WHERE slot=?",
                [slot],
                |r| r.get(0),
            )
            .optional()?;
        if count + if old.is_some() { 0 } else { 1 } > SNAPSHOT_SLOTS as i64
            || bytes - old.unwrap_or(0) + envelope.len() as i64 > 64 * 1024 * 1024
        {
            return Err(refused(RETAINED_LIMIT));
        }
        tx.execute("INSERT INTO encrypted_snapshots(slot,fingerprint,envelope) VALUES(?,?,?) ON CONFLICT(slot) DO UPDATE SET fingerprint=excluded.fingerprint,envelope=excluded.envelope",params![slot,fingerprint,envelope])?;
        tx.commit()?;
        Ok(())
    }
    pub fn encrypted_drop_snapshots(&self, valid_slots: &HashSet<String>) -> Result<()> {
        let slots: Vec<String> = self
            .db
            .prepare("SELECT slot FROM encrypted_snapshots LIMIT ?")?
            .query_map([SNAPSHOT_SLOTS + 1], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        if slots.len() > SNAPSHOT_SLOTS {
            return Err(refused(RETAINED_LIMIT));
        }
        let tx = self.db.unchecked_transaction()?;
        for slot in slots {
            if !valid_slots.contains(&slot) {
                tx.execute("DELETE FROM encrypted_snapshots WHERE slot=?", [slot])?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
include!("encrypted_pressure_fixture.rs");

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn transport_identity_outlives_read_receipt_and_exact_ciphertext_is_immutable() {
        let directory = tempfile::tempdir().unwrap();
        let state = directory.path().join("state");
        let journal = Journal::open(&state, "protected", 1.0).unwrap();
        journal.encrypted_init(1.0).unwrap();
        assert!(journal
            .encrypted_reserve("id", "signed-digest", "header", 1.0)
            .unwrap());
        assert!(journal
            .claim("id", "inspect", Some("native-hash"), 1.0)
            .unwrap());
        journal
            .finish(
                "id",
                &receipt("completed", json!({"private":true}), None),
                2.0,
            )
            .unwrap();
        journal.encrypted_result("id", "ciphertext", 2.0).unwrap();
        assert!(journal
            .encrypted_result("id", "another ciphertext", 2.0)
            .is_err());
        journal.encrypted_delivered("id", 2.0).unwrap();
        journal.prune(READ_SECONDS + 10.0).unwrap();
        assert!(journal.encrypted_native_receipt("id").unwrap().is_none());
        assert!(!journal
            .encrypted_reserve("id", "signed-digest", "header", READ_SECONDS + 10.0)
            .unwrap());
        assert!(journal
            .encrypted_reserve("id", "changed", "header", READ_SECONDS + 10.0)
            .is_err());
        drop(journal);
        let reopened =
            Journal::reopen_fixture(&state, "protected", MUTATION_SECONDS + 20.0).unwrap();
        reopened.encrypted_init(MUTATION_SECONDS + 20.0).unwrap();
        assert!(!reopened
            .encrypted_reserve("id", "signed-digest", "header", MUTATION_SECONDS + 20.0)
            .unwrap());
        assert!(reopened
            .encrypted_result("id", "resealed after retention", MUTATION_SECONDS + 20.0)
            .is_err());
        assert!(reopened.encrypted_pending().unwrap().is_empty());
    }
}
