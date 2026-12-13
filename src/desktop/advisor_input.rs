//! Immutable native Composer admissions for Advisor eligibility only.
use super::{
    store::{self, Location, Store},
    ui_authority::Validated,
};
use anyhow::{ensure, Result};
use rusqlite::{
    params, Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior,
};
use serde_json::{json, Value};
use std::time::Duration;
use zerus_client_core::desktop::advisor_input::Intent;

pub(super) const SCHEMA: i64 = 44;
pub(crate) const MAX_AGE_MS: i64 = super::person_mark::TURN_MS;
const MAX_ROWS: i64 = 4096;

pub(super) fn migrate(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS desktop_advisor_inputs(
            request_id TEXT PRIMARY KEY, session TEXT NOT NULL, run TEXT NOT NULL,
            conversation TEXT NOT NULL, digest TEXT NOT NULL, at INTEGER NOT NULL);
         CREATE INDEX IF NOT EXISTS desktop_advisor_inputs_at ON desktop_advisor_inputs(at);
         CREATE TRIGGER IF NOT EXISTS desktop_advisor_input_original BEFORE UPDATE ON desktop_advisor_inputs
            BEGIN SELECT RAISE(ABORT,'immutable composer input'); END;",
    )?;
    Ok(())
}

pub(super) fn register(
    location: &Location,
    store: &mut Store,
    epoch: &str,
    permit: Validated,
) -> Value {
    let result = (|| -> Result<bool> {
        ensure!(
            super::ownership::service_granted(store, &location.configuration)?,
            "native composer service ownership changed"
        );
        let tx = store
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let input = permit.advisor_composer_input()?;
        ensure!(
            input.scope.configuration == location.configuration
                && input.scope.service_epoch == epoch,
            "composer input source changed"
        );
        let recorded = retain(&tx, &input, chrono::Utc::now().timestamp_millis())?;
        tx.commit()?;
        Ok(recorded)
    })();
    json!({"recorded":result.unwrap_or(false)})
}

fn retain(tx: &Transaction<'_>, input: &Intent, at: i64) -> Result<bool> {
    ensure!(input.valid() && at > 0, "invalid composer input");
    tx.execute(
        "DELETE FROM desktop_advisor_inputs WHERE at < ?1",
        [at - MAX_AGE_MS],
    )?;
    let count: i64 = tx.query_row("SELECT count(*) FROM desktop_advisor_inputs", [], |row| {
        row.get(0)
    })?;
    if count >= MAX_ROWS {
        return Ok(false);
    }
    Ok(tx.execute(
        "INSERT OR IGNORE INTO desktop_advisor_inputs VALUES (?1,?2,?3,?4,?5,?6)",
        params![
            input.request_id,
            input.session,
            input.run_id,
            input.conversation_id,
            input.input_sha256,
            at
        ],
    )? == 1)
}

/// A durable send can corroborate an earlier admission of those exact bytes.
pub(crate) fn matches(config: &crate::config::Config, receipt: &Value, now_ms: i64) -> bool {
    matches_inner(config, receipt, now_ms).unwrap_or(false)
}

fn matches_inner(config: &crate::config::Config, receipt: &Value, now_ms: i64) -> Result<bool> {
    let location = Location::new(config)?;
    location.check_existing()?;
    store::database_files(&location)?;
    let db = Connection::open_with_flags(
        location.root.join("state.sqlite3"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.busy_timeout(Duration::from_millis(20))?;
    let at = db.query_row(
        "SELECT at FROM desktop_advisor_inputs WHERE request_id=?1 AND session=?2 AND run=?3
           AND conversation=?4 AND digest=?5 AND (SELECT substr(configuration,1,65) FROM service WHERE id=1)=?6",
        params![receipt["request_id"].as_str(), receipt["name"].as_str(), receipt["run_id"].as_str(),
            receipt["conversation_id"].as_str(), receipt["digest"].as_str(), location.configuration],
        |row| row.get::<_, i64>(0),
    ).optional()?;
    Ok(at.is_some_and(|at| {
        (1..=now_ms).contains(&at)
            && now_ms - at <= MAX_AGE_MS
            && receipt["submitted_at"]
                .as_f64()
                .is_some_and(|sent| sent * 1000.0 >= at as f64)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use zerus_client_core::desktop::{creation_clone::Scope, ui_requests::Request, Build};

    #[test]
    fn advisor_composer_admission_is_immutable_and_requires_a_later_exact_receipt() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let config = crate::config::Config {
            home: root.display().to_string(),
            dir: root.join("config"),
            state: root.join("state"),
            selves: vec![],
            peers: vec![],
            base_peers: vec![],
            peers_from_environment: false,
            machines: Default::default(),
            tab: false,
            tab_colors: String::new(),
        };
        std::fs::create_dir(&config.dir).unwrap();
        let location = Location::new(&config).unwrap();
        location.prepare().unwrap();
        let epoch = uuid::Uuid::new_v4().to_string();
        let mut store = Store::open(&location, &epoch).unwrap();
        let origin = super::super::ownership::Origin::capture(
            &std::env::current_exe().unwrap(),
            Build {
                version: "1.2.3".into(),
                source_commit: "a".repeat(40),
                source_dirty: Some(false),
            },
        )
        .unwrap();
        let mut input = Intent {
            scope: Scope {
                configuration: location.configuration.clone(),
                service_epoch: epoch.clone(),
            },
            request_id: uuid::Uuid::new_v4().to_string(),
            session: "codex/example/requester".into(),
            run_id: uuid::Uuid::new_v4().to_string(),
            conversation_id: uuid::Uuid::new_v4().to_string(),
            input_sha256: "b".repeat(64),
        };
        let offer = |store: &mut Store, input: &Intent| {
            register(
                &location,
                store,
                &epoch,
                Validated::fixture(&json!(Request::AdvisorComposerInput {
                    intent: Box::new(input.clone())
                })),
            )
        };
        assert_eq!(offer(&mut store, &input)["recorded"], false);
        store.db.execute("UPDATE desktop_ownership SET state='service',owner_epoch=?1,origin=?2,rearm_required=0 WHERE id=1",
            params![epoch, serde_json::to_string(&origin).unwrap()]).unwrap();
        assert_eq!(offer(&mut store, &input)["recorded"], true);

        let now = chrono::Utc::now().timestamp_millis();
        let mut receipt = json!({"request_id":input.request_id,"name":input.session,"run_id":input.run_id,
            "conversation_id":input.conversation_id,"digest":input.input_sha256,"submitted_at":now as f64 / 1000.0 + 1.0});
        assert!(matches(&config, &receipt, now));
        assert!(!matches(&config, &receipt, now + MAX_AGE_MS + 1));
        assert!(super::super::person_mark::lookup(&config, &input.request_id).is_none());
        input.input_sha256 = "c".repeat(64);
        assert_eq!(offer(&mut store, &input)["recorded"], false);
        receipt["digest"] = json!(input.input_sha256);
        assert!(!matches(&config, &receipt, now));
        receipt["digest"] = json!("b".repeat(64));
        receipt["submitted_at"] = json!((now as f64 / 1000.0) - 1.0);
        assert!(!matches(&config, &receipt, now));
    }
}
