//! A small dialect boundary, with identical transactions in both backends.
//! No SQL transaction holds a connection across a network delivery or idle poll.
use crate::{
    config::{self, Config},
    error::{Error, Result},
    json::digest,
};
use serde_json::{json, Value};
use sqlx::{
    any::{AnyConnectOptions, AnyPoolOptions, AnyTypeInfoKind},
    Any, AnyPool, Column, ConnectOptions, Connection, Row, Transaction, ValueRef,
};
use std::{
    collections::HashSet,
    path::Path,
    str::FromStr,
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::sync::{broadcast, OwnedSemaphorePermit, Semaphore};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

tokio::task_local! { static ORDINARY_CONTROL:bool; }
/// Housekeeping cannot consume reserved payload or highest-class auth pools.
pub async fn ordinary_control<T>(future: impl std::future::Future<Output = T>) -> T {
    ORDINARY_CONTROL.scope(true, future).await
}
/// Cleanup owns its existing tracked task and retries only an idempotent SQL
/// release, including an unknown COMMIT result. No new tasks or connections.
/// Do not stop on `Db::stop`: close cancels it before its five-second grace.
pub(crate) async fn retry_cleanup<F, T>(mut operation: F) -> Result<()>
where
    F: FnMut() -> T,
    T: std::future::Future<Output = Result<()>>,
{
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match operation().await {
                Err(error) if error.0 == Error::UNAVAILABLE.0 => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                result => return result,
            }
        }
    })
    .await
    .unwrap_or(Err(Error::UNAVAILABLE))
}
pub type RowValue = Value;
#[derive(Clone)]
pub struct Db {
    pub pool: AnyPool,
    auth_standard: Option<AnyPool>,
    auth_team: Option<AnyPool>,
    team_hashes: Arc<RwLock<HashSet<String>>>,
    control_slots: [Arc<Semaphore>; 2],
    pub postgres: bool,
    pub cfg: Arc<Config>,
    pub wake: broadcast::Sender<String>,
    pub stop: CancellationToken,
    pub tasks: TaskTracker,
    slots: Arc<Semaphore>,
    cleanup: Arc<Semaphore>,
    _lock: Option<Arc<std::fs::File>>,
}
pub struct Tx {
    pub inner: Transaction<'static, Any>,
    pub postgres: bool,
    _permit: OwnedSemaphorePermit,
}
/// Permanent v2 receipt/binding metadata remains charged after payload removal.
pub(crate) const ENCRYPTED_METADATA_BYTES: i64 = 1024;
#[derive(Clone)]
pub enum Arg<'a> {
    Text(&'a str),
    Int(i64),
    Float(f64),
    Null,
}
impl<'a> From<&'a str> for Arg<'a> {
    fn from(x: &'a str) -> Self {
        Self::Text(x)
    }
}
impl<'a> From<&'a String> for Arg<'a> {
    fn from(x: &'a String) -> Self {
        Self::Text(x)
    }
}
impl From<i64> for Arg<'_> {
    fn from(x: i64) -> Self {
        Self::Int(x)
    }
}
impl From<usize> for Arg<'_> {
    fn from(x: usize) -> Self {
        Self::Int(x as i64)
    }
}
impl From<f64> for Arg<'_> {
    fn from(x: f64) -> Self {
        Self::Float(x)
    }
}
impl From<bool> for Arg<'_> {
    fn from(x: bool) -> Self {
        Self::Int(i64::from(x))
    }
}
impl<'a> From<&'a Value> for Arg<'a> {
    fn from(v: &'a Value) -> Self {
        match v {
            Value::String(x) => Self::Text(x),
            Value::Number(x) => {
                if let Some(i) = x.as_i64() {
                    Self::Int(i)
                } else {
                    Self::Float(x.as_f64().unwrap_or(0.0))
                }
            }
            Value::Bool(x) => Self::Int(i64::from(*x)),
            _ => Self::Null,
        }
    }
}
#[macro_export]
macro_rules! args {($($x:expr),* $(,)?)=>{&[$($crate::db::Arg::from($x)),*]};}

fn dialect(sql: &str, pg: bool) -> String {
    if !pg {
        return sql
            .replace("BYTES(", "length(CAST(")
            .replace(" AS_BYTES)", " AS BLOB))")
            .replace(" FOR UPDATE SKIP LOCKED", "")
            .replace(" FOR UPDATE", "")
            .replace(" FOR SHARE", "");
    }
    // Copy whole SQL spans. Most statements have only a handful of binds.
    use std::fmt::Write;
    let mut sql_parts = sql.split('?');
    let mut out = String::with_capacity(sql.len() + 8);
    out.push_str(sql_parts.next().unwrap_or_default());
    for (n, part) in sql_parts.enumerate() {
        write!(out, "${}{part}", n + 1).expect("writing to a String");
    }
    if out.contains("BYTES(") {
        out = out
            .replace("BYTES(", "octet_length(")
            .replace(" AS_BYTES)", ")");
    }
    out
}
fn bind<'q>(
    mut s: String,
    args: &'q [Arg<'q>],
    postgres: bool,
) -> sqlx::query::Query<'q, Any, sqlx::any::AnyArguments> {
    // The dialect rewrite produces SQL from application statements.
    // Request values stay separate and are bound below.
    // SQLx keys its per-connection prepared statements by SQL alone. Any
    // can bind different wire types to the same SQL (notably a text NULL
    // and a float expiry). Distinguish those shapes without including values.
    if postgres && !args.is_empty() {
        s.push_str(" /*");
        for arg in args {
            s.push(match arg {
                Arg::Text(_) | Arg::Null => 't',
                Arg::Int(_) => 'i',
                Arg::Float(_) => 'f',
            });
        }
        s.push_str("*/");
    }
    let mut q = sqlx::query(sqlx::AssertSqlSafe(s)).persistent(postgres);
    for a in args {
        q = match a {
            Arg::Text(x) => q.bind(*x),
            Arg::Int(x) => q.bind(*x),
            Arg::Float(x) => q.bind(*x),
            Arg::Null => q.bind(None::<String>),
        };
    }
    q
}
fn row(r: sqlx::any::AnyRow) -> Result<RowValue> {
    let mut o = serde_json::Map::new();
    for c in r.columns() {
        let i = c.ordinal();
        let raw = r.try_get_raw(i)?;
        let v = if raw.is_null() {
            Value::Null
        } else {
            match raw.type_info().kind() {
                AnyTypeInfoKind::Text => json!(r.try_get::<String, _>(i)?),
                AnyTypeInfoKind::SmallInt | AnyTypeInfoKind::Integer | AnyTypeInfoKind::BigInt => {
                    json!(r.try_get::<i64, _>(i)?)
                }
                AnyTypeInfoKind::Real | AnyTypeInfoKind::Double => json!(r.try_get::<f64, _>(i)?),
                AnyTypeInfoKind::Bool => json!(r.try_get::<bool, _>(i)?),
                _ => {
                    return Err(Error::UNAVAILABLE);
                }
            }
        };
        o.insert(c.name().to_string(), v);
    }
    Ok(Value::Object(o))
}
impl Tx {
    pub async fn all(&mut self, s: &str, a: &[Arg<'_>]) -> Result<Vec<RowValue>> {
        let s = dialect(s, self.postgres);
        bind(s, a, self.postgres)
            .fetch_all(&mut *self.inner)
            .await?
            .into_iter()
            .map(row)
            .collect()
    }
    pub async fn one(&mut self, s: &str, a: &[Arg<'_>]) -> Result<Option<RowValue>> {
        let s = dialect(s, self.postgres);
        bind(s, a, self.postgres)
            .fetch_optional(&mut *self.inner)
            .await?
            .map(row)
            .transpose()
    }
    pub async fn exec(&mut self, s: &str, a: &[Arg<'_>]) -> Result<u64> {
        let s = dialect(s, self.postgres);
        Ok(bind(s, a, self.postgres)
            .execute(&mut *self.inner)
            .await?
            .rows_affected())
    }
    pub async fn commit(self) -> Result<()> {
        Ok(self.inner.commit().await?)
    }
    pub async fn notify(&mut self, topic: &str) -> Result<()> {
        if self.postgres {
            self.exec("SELECT pg_notify('zerus_relay',?)", args![topic])
                .await?;
        }
        Ok(())
    }
}
/// The SQLite URL of a database file. WhiteWh fork: a Windows path keeps its
/// drive letter as a path, not a URL host (`sqlite:///C:/…`).
fn sqlite_url(path: &Path) -> String {
    if cfg!(windows) && path.is_absolute() {
        return format!(
            "sqlite:///{}?mode=rw",
            path.display().to_string().replace('\\', "/")
        );
    }
    format!("sqlite://{}?mode=rw", path.display())
}
fn pool_options(pg: bool, min: u32, max: u32) -> AnyPoolOptions {
    AnyPoolOptions::new()
        .min_connections(min)
        .max_connections(max)
        .acquire_timeout(Duration::from_secs(5))
        .after_release(|connection, _| {
            // PostgreSQL otherwise retains the largest read/write buffer
            // on every pooled socket after a maximum attachment transfer.
            connection.shrink_buffers();
            Box::pin(async { Ok(true) })
        })
        .after_connect(move |c, _| {
            Box::pin(async move {
                if pg {
                    for statement in [
                        "SET statement_timeout='15s'",
                        "SET lock_timeout='5s'",
                        "SET idle_in_transaction_session_timeout='20s'",
                        "SET application_name='zerus-mobile:rust'",
                    ] {
                        sqlx::query(statement).execute(&mut *c).await?;
                    }
                } else {
                    for statement in [
                        "PRAGMA foreign_keys=ON",
                        "PRAGMA journal_mode=DELETE",
                        "PRAGMA synchronous=FULL",
                        "PRAGMA secure_delete=ON",
                        "PRAGMA busy_timeout=5000",
                        "PRAGMA cache_size=-2048",
                    ] {
                        sqlx::query(statement).execute(&mut *c).await?;
                    }
                }
                Ok(())
            })
        })
}
impl Db {
    pub async fn open(path: &Path, cfg: Arc<Config>) -> Result<Self> {
        sqlx::any::install_default_drivers();
        let pg = cfg.database_url.is_some();
        let lock = if pg {
            None
        } else {
            Some(Arc::new(config::sqlite_file(path)?))
        };
        let url = cfg.database_url.clone().unwrap_or_else(|| sqlite_url(path));
        let options = AnyConnectOptions::from_str(&url)?.disable_statement_logging();
        let payload_max = if pg { cfg.payload_pool_max() } else { 1 };
        let pool = pool_options(
            pg,
            if pg { cfg.pool_min.min(payload_max) } else { 1 },
            payload_max,
        )
        .connect_with(options.clone())
        .await?;
        let (auth_standard, auth_team) = if pg && cfg.public_enrollment {
            (
                Some(
                    pool_options(true, 1, 2)
                        .connect_with(options.clone())
                        .await?,
                ),
                Some(pool_options(true, 1, 2).connect_with(options).await?),
            )
        } else {
            (None, None)
        };
        let (wake, _) = broadcast::channel(1024);
        let db = Self {
            pool,
            auth_standard,
            auth_team,
            team_hashes: Arc::new(RwLock::new(HashSet::new())),
            control_slots: [Arc::new(Semaphore::new(66)), Arc::new(Semaphore::new(66))],
            postgres: pg,
            cfg: cfg.clone(),
            wake,
            stop: CancellationToken::new(),
            tasks: TaskTracker::new(),
            slots: Arc::new(Semaphore::new(cfg.pool_max as usize + 64)),
            cleanup: Arc::new(Semaphore::new(
                cfg.max_polls_global + cfg.maintenance_batch as usize,
            )),
            _lock: lock,
        };
        db.initialize().await?;
        if cfg.public_enrollment {
            db.adopt_encrypted_metadata().await?;
        }
        if pg {
            db.start_listener().await?;
        }
        if cfg.public_enrollment {
            db.refresh_team_auth().await?;
            let worker = db.clone();
            db.tasks.spawn(async move {
                loop {tokio::select!{_=worker.stop.cancelled()=>break,_=tokio::time::sleep(Duration::from_secs(2))=>{
                    if worker.refresh_team_auth().await.is_err(){eprintln!("relay service authentication cache refresh deferred");}
                }}}
            });
        }
        Ok(db)
    }
    pub fn auth_class(&self, secret: &str) -> crate::store::ServiceClass {
        if self.cfg.public_enrollment
            && self
                .team_hashes
                .read()
                .expect("team hashes")
                .contains(&digest(secret))
        {
            crate::store::ServiceClass::Team
        } else {
            crate::store::ServiceClass::Standard
        }
    }
    async fn control_slot(
        &self,
        class: crate::store::ServiceClass,
        cleanup: bool,
    ) -> Result<(&AnyPool, OwnedSemaphorePermit)> {
        let team = class == crate::store::ServiceClass::Team;
        let pool = if team {
            &self.auth_team
        } else {
            &self.auth_standard
        };
        let permits = if self.cfg.public_enrollment {
            &self.control_slots[usize::from(team)]
        } else {
            &self.slots
        };
        // Public cleanup waits for its own class. Admission remains fail-fast.
        let permit = if cleanup && self.cfg.public_enrollment {
            permits
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| Error::UNAVAILABLE)?
        } else {
            permits
                .clone()
                .try_acquire_owned()
                .map_err(|_| Error::BUSY)?
        };
        Ok((pool.as_ref().unwrap_or(&self.pool), permit))
    }

    /// One atomic PostgreSQL statement, with the same class and cancellation
    /// boundaries as a control transaction. Wait for SQL completion, including
    /// the implicit commit, before handing out a permit.
    pub(crate) async fn pg_control_exec(
        &self,
        class: crate::store::ServiceClass,
        cleanup: bool,
        sql: &'static str,
        args: &[Arg<'_>],
    ) -> Result<u64> {
        debug_assert!(self.postgres);
        let (pool, _permit) = self.control_slot(class, cleanup).await?;
        Ok(bind(sql.to_owned(), args, true)
            .execute(pool)
            .await?
            .rows_affected())
    }

    pub async fn control(&self, class: crate::store::ServiceClass) -> Result<Tx> {
        self.control_tx(class, false).await
    }
    pub(crate) async fn cleanup_control(&self, class: crate::store::ServiceClass) -> Result<Tx> {
        self.control_tx(class, true).await
    }
    async fn control_tx(&self, class: crate::store::ServiceClass, cleanup: bool) -> Result<Tx> {
        let (pool, permit) = self.control_slot(class, cleanup).await?;
        let inner = pool
            .begin_with(if self.postgres {
                "BEGIN"
            } else {
                "BEGIN IMMEDIATE"
            })
            .await?;
        Ok(Tx {
            inner,
            postgres: self.postgres,
            _permit: permit,
        })
    }
    pub async fn control_one(
        &self,
        class: crate::store::ServiceClass,
        sql: &str,
        arguments: &[Arg<'_>],
    ) -> Result<Option<RowValue>> {
        let mut t = self.control(class).await?;
        let value = t.one(sql, arguments).await?;
        t.commit().await?;
        Ok(value)
    }
    pub async fn refresh_team_auth(&self) -> Result<()> {
        let mut hashes = HashSet::new();
        let mut after = String::new();
        loop {
            let mut t = self.control(crate::store::ServiceClass::Team).await?;
            let rows=t.all("WITH node_page AS (SELECT n.token_hash FROM nodes n JOIN workspaces w ON w.id=n.workspace_id WHERE n.revoked=0 AND w.service_class='team' AND n.token_hash>? ORDER BY n.token_hash LIMIT 256), device_page AS (SELECT d.token_hash FROM devices d JOIN workspaces w ON w.id=d.workspace_id WHERE d.revoked=0 AND w.service_class='team' AND d.token_hash>? ORDER BY d.token_hash LIMIT 256) SELECT token_hash FROM (SELECT token_hash FROM node_page UNION SELECT token_hash FROM device_page) members ORDER BY token_hash LIMIT 256",args![&after,&after]).await?;
            t.commit().await?;
            let count = rows.len();
            for row in rows {
                after = s(&row, "token_hash").to_owned();
                hashes.insert(after.clone());
                if hashes.len() > 4096 {
                    return Err(Error::BUSY);
                }
            }
            if count < 256 {
                break;
            }
        }
        *self.team_hashes.write().expect("team hashes") = hashes;
        Ok(())
    }
    pub async fn begin(&self) -> Result<Tx> {
        if self.cfg.public_enrollment && ORDINARY_CONTROL.try_with(|v| *v).unwrap_or(false) {
            return self.control(crate::store::ServiceClass::Standard).await;
        }
        self.transaction(false).await
    }
    pub async fn cleanup(&self) -> Result<Tx> {
        self.transaction(true).await
    }
    async fn transaction(&self, cleanup: bool) -> Result<Tx> {
        let permit = if cleanup { &self.cleanup } else { &self.slots }
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::BUSY)?;
        let inner = self
            .pool
            .begin_with(if self.postgres {
                "BEGIN"
            } else {
                "BEGIN IMMEDIATE"
            })
            .await?;
        Ok(Tx {
            inner,
            postgres: self.postgres,
            _permit: permit,
        })
    }
    pub async fn one(&self, s: &str, a: &[Arg<'_>]) -> Result<Option<RowValue>> {
        let mut t = self.begin().await?;
        let r = t.one(s, a).await?;
        t.commit().await?;
        Ok(r)
    }
    pub async fn exec(&self, s: &str, a: &[Arg<'_>]) -> Result<u64> {
        let mut t = self.begin().await?;
        let r = t.exec(s, a).await?;
        t.commit().await?;
        Ok(r)
    }
    /// Reserve disk capacity at each real accounting shard as well as HTTP
    /// lanes. Standard traffic cannot fill the team's retained-payload reserve.
    pub async fn payload_capacity(&self, t: &mut Tx, w: &str) -> Result<i64> {
        let capacity = self.control_payload_capacity(t, w).await?;
        Ok(if self.cfg.public_enrollment {
            capacity - 1024 * 1024
        } else {
            capacity
        })
    }
    pub async fn control_payload_capacity(&self, t: &mut Tx, w: &str) -> Result<i64> {
        let total = self.cfg.global_max_bytes / self.cfg.quota_shards;
        if !self.cfg.public_enrollment {
            return Ok(total);
        }
        let row = t
            .one("SELECT service_class FROM workspaces WHERE id=?", args![w])
            .await?
            .ok_or(Error::NOT_FOUND)?;
        Ok(if row["service_class"] == "team" {
            total
        } else {
            self.cfg.standard_capacity(total as usize) as i64
        })
    }
    pub fn shard(&self, w: &str) -> i64 {
        let h = digest(w);
        let n = u64::from_str_radix(&h[..16], 16).expect("SHA256 hex");
        (n % self.cfg.quota_shards as u64) as i64
    }
    pub async fn usage(&self, t: &mut Tx, w: &str) -> Result<Value> {
        t.one(
            "SELECT * FROM workspace_usage WHERE workspace_id=? FOR UPDATE",
            args![w],
        )
        .await?
        .ok_or(Error::NOT_FOUND)
    }
    pub async fn payload_usage(&self, t: &mut Tx, w: &str) -> Result<Value> {
        t.one(
            "SELECT payload_bytes FROM payload_shards WHERE id=? FOR UPDATE",
            args![self.shard(w)],
        )
        .await?;
        self.usage(t, w).await
    }
    pub async fn bytes(&self, t: &mut Tx, w: &str, delta: i64) -> Result<()> {
        t.exec(
            "UPDATE payload_shards SET payload_bytes=payload_bytes+? WHERE id=?",
            args![delta, self.shard(w)],
        )
        .await?;
        t.exec(
            "UPDATE workspace_usage SET payload_bytes=payload_bytes+? WHERE workspace_id=?",
            args![delta, w],
        )
        .await?;
        Ok(())
    }
    pub(crate) async fn retain_encrypted_metadata(&self, t: &mut Tx, w: &str) -> Result<()> {
        let usage = self.payload_usage(t, w).await?;
        let capacity = self.payload_capacity(t, w).await?;
        if i(&usage, "payload_bytes") + ENCRYPTED_METADATA_BYTES > self.cfg.max_queue_bytes {
            return Err(Error::BUSY);
        }
        if t.exec("UPDATE payload_shards SET payload_bytes=payload_bytes+? WHERE id=? AND payload_bytes+?<=?",args![ENCRYPTED_METADATA_BYTES,self.shard(w),ENCRYPTED_METADATA_BYTES,capacity]).await?==0{return Err(Error::BUSY);}
        t.exec(
            "UPDATE workspace_usage SET payload_bytes=payload_bytes+? WHERE workspace_id=?",
            args![ENCRYPTED_METADATA_BYTES, w],
        )
        .await?;
        Ok(())
    }
    pub fn signal(&self, topic: String) {
        let _ = self.wake.send(topic);
    }
    async fn start_listener(&self) -> Result<()> {
        let dsn = self.cfg.database_url.as_deref().ok_or(Error::BAD)?;
        let mut listener = sqlx::postgres::PgListener::connect(dsn).await?;
        listener.listen("zerus_relay").await?;
        let db = self.clone();
        self.tasks.spawn(async move {
            loop {tokio::select! {biased; _=db.stop.cancelled()=>break, r=listener.try_recv()=>match r {
                Ok(Some(n))=>{db.signal(n.payload().to_string());},
                Ok(None)=>{db.signal(String::new());},
                Err(_)=>{db.signal(String::new());tokio::select!{_=db.stop.cancelled()=>break,_=tokio::time::sleep(Duration::from_secs(1))=>{}}}
            }}}
        });
        Ok(())
    }
    async fn initialize(&self) -> Result<()> {
        let mut t = self.begin().await?;
        if self.postgres {
            t.exec("SELECT pg_advisory_xact_lock(735628109)", &[])
                .await?;
        } else {
            // Upgrade current Python SQLite databases in place without changing identities.
            for (table, columns) in [
                (
                    "workspaces",
                    vec![("service_class", "TEXT NOT NULL DEFAULT 'standard'")],
                ),
                (
                    "nodes",
                    vec![
                        ("computer_id", "TEXT"),
                        ("machine_id", "TEXT"),
                        ("manifest_hash", "TEXT"),
                        ("snapshot_hash", "TEXT"),
                        ("presence_at", "DOUBLE PRECISION"),
                        ("presence_until", "DOUBLE PRECISION"),
                        ("mobile_delivery", "TEXT"),
                        ("retirement_request_id", "TEXT"),
                    ],
                ),
                (
                    "requests",
                    vec![
                        ("target_computer_id", "TEXT"),
                        ("target_machine_id", "TEXT"),
                        ("route_id", "TEXT"),
                        ("expires_at", "DOUBLE PRECISION"),
                        ("result_read", "DOUBLE PRECISION"),
                        ("result_bytes", "INTEGER NOT NULL DEFAULT 0"),
                        ("reserved_bytes", "INTEGER NOT NULL DEFAULT 0"),
                    ],
                ),
                (
                    "workspace_usage",
                    vec![
                        ("events", "INTEGER NOT NULL DEFAULT 0"),
                        ("push_jobs", "INTEGER NOT NULL DEFAULT 0"),
                        ("active_polls", "INTEGER NOT NULL DEFAULT 0"),
                    ],
                ),
                (
                    "push_jobs",
                    vec![("lease_token", "TEXT"), ("lease_until", "DOUBLE PRECISION")],
                ),
                ("events", vec![("alert_kind", "TEXT")]),
                (
                    "devices",
                    vec![
                        ("paired_at", "DOUBLE PRECISION"),
                        ("last_seen", "DOUBLE PRECISION"),
                        ("added_by", "TEXT"),
                    ],
                ),
                ("invitations", vec![("added_by", "TEXT")]),
                (
                    "encrypted_requests",
                    vec![
                        ("metadata_bytes", "BIGINT NOT NULL DEFAULT 0"),
                        ("payload_class", "BIGINT NOT NULL DEFAULT 0"),
                    ],
                ),
                (
                    "encrypted_route_bindings",
                    vec![("metadata_bytes", "BIGINT NOT NULL DEFAULT 0")],
                ),
                (
                    "opaque_signals",
                    vec![("metadata_bytes", "BIGINT NOT NULL DEFAULT 0")],
                ),
                (
                    "computer_routes",
                    vec![
                        ("presence_at", "DOUBLE PRECISION"),
                        ("presence_until", "DOUBLE PRECISION"),
                    ],
                ),
            ] {
                let existing = t.all(&format!("PRAGMA table_info({table})"), &[]).await?;
                if !existing.is_empty() {
                    for (name, typ) in columns {
                        if !existing.iter().any(|r| r["name"] == name) {
                            t.exec(&format!("ALTER TABLE {table} ADD COLUMN {name} {typ}"), &[])
                                .await?;
                        }
                    }
                }
            }
        }
        let schema = if self.postgres {
            include_str!("postgres.sql")
        } else {
            include_str!("sqlite.sql")
        };
        // SQLite new tables need route columns before the common registry backfill.
        let schema = if !self.postgres {
            schema.replace("snapshot_hash text)","snapshot_hash text,computer_id TEXT,machine_id TEXT,manifest_hash TEXT,presence_at DOUBLE PRECISION,presence_until DOUBLE PRECISION,mobile_delivery TEXT,retirement_request_id TEXT)").replace("reserved_bytes INTEGER NOT NULL DEFAULT 0)","reserved_bytes INTEGER NOT NULL DEFAULT 0,target_computer_id TEXT,target_machine_id TEXT,route_id TEXT)")
        } else {
            schema.into()
        };
        // Only the embedded schemas and the static SQLite migration above.
        sqlx::raw_sql(sqlx::AssertSqlSafe(schema))
            .execute(&mut *t.inner)
            .await?;
        if t.one("SELECT max(version) AS version FROM relay_schema", &[])
            .await?
            .is_none_or(|r| r["version"] != 1)
        {
            return Err(Error::BAD);
        }
        t.exec(
            "INSERT INTO relay_allocation VALUES(1,?,?) ON CONFLICT DO NOTHING",
            args![self.cfg.global_max_bytes, self.cfg.quota_shards],
        )
        .await?;
        let a = t
            .one("SELECT * FROM relay_allocation WHERE id=1", &[])
            .await?
            .ok_or(Error::BAD)?;
        if a["global_max_bytes"] != self.cfg.global_max_bytes
            || a["quota_shards"] != self.cfg.quota_shards
        {
            return Err(Error::CONFLICT);
        }
        if !self.cfg.public_enrollment
            && t.one("SELECT lane FROM service_resources LIMIT 1", &[])
                .await?
                .is_some()
        {
            return Err(Error::CONFLICT);
        }
        if self.cfg.public_enrollment {
            t.exec("INSERT INTO service_resources(lane,total,standard) VALUES('registration',?,?) ON CONFLICT DO NOTHING",args![self.cfg.max_public_workspaces,self.cfg.max_public_workspaces]).await?;
            let policy = t
                .one(
                    "SELECT total FROM service_resources WHERE lane='registration'",
                    &[],
                )
                .await?
                .ok_or(Error::BAD)?;
            if policy["total"] != self.cfg.max_public_workspaces {
                return Err(Error::CONFLICT);
            }
            for (lane, total) in self.cfg.service_lanes() {
                let standard = self.cfg.standard_capacity(total);
                t.exec("INSERT INTO service_resources(lane,total,standard) VALUES(?,?,?) ON CONFLICT DO NOTHING", args![lane,total,standard]).await?;
                let row = t
                    .one(
                        "SELECT total,standard FROM service_resources WHERE lane=?",
                        args![lane],
                    )
                    .await?
                    .ok_or(Error::BAD)?;
                if i(&row, "total") != total as i64 || i(&row, "standard") != standard as i64 {
                    return Err(Error::CONFLICT);
                }
            }
        }
        for id in 0..self.cfg.quota_shards {
            t.exec(
                "INSERT INTO payload_shards(id) VALUES(?) ON CONFLICT DO NOTHING",
                args![id],
            )
            .await?;
        }
        if !self.postgres {
            // Exclusive SQLite startup can reconcile old counters; PostgreSQL never
            // scans or retires other workers' claims on startup.
            t.exec("INSERT INTO workspace_usage(workspace_id) SELECT id FROM workspaces WHERE 1=1 ON CONFLICT DO NOTHING",&[]).await?;
            t.exec("UPDATE workspace_usage SET events=(SELECT count(*) FROM events WHERE workspace_id=workspace_usage.workspace_id),push_jobs=(SELECT count(*) FROM push_jobs j JOIN devices d ON d.id=j.device_id WHERE d.workspace_id=workspace_usage.workspace_id),active_polls=0",&[]).await?;
            t.exec("UPDATE global_usage SET events=(SELECT count(*) FROM events),push_jobs=(SELECT count(*) FROM push_jobs) WHERE id=1",&[]).await?;
            t.exec("UPDATE payload_shards SET payload_bytes=0", &[])
                .await?;
            for row in t
                .all(
                    "SELECT workspace_id,payload_bytes FROM workspace_usage",
                    &[],
                )
                .await?
            {
                t.exec(
                    "UPDATE payload_shards SET payload_bytes=payload_bytes+? WHERE id=?",
                    args![&row["payload_bytes"], self.shard(s(&row, "workspace_id"))],
                )
                .await?;
            }
            t.exec("DELETE FROM poll_leases", &[]).await?;
            t.exec("DELETE FROM poll_credentials", &[]).await?;
        }
        t.commit().await
    }
    async fn adopt_encrypted_metadata(&self) -> Result<()> {
        for (table, keys) in [
            ("encrypted_requests", "id"),
            ("encrypted_route_bindings", "node_id,route_id"),
            ("opaque_signals", "workspace_id,node_id,scope_id,kind"),
        ] {
            loop {
                let mut t = self.begin().await?;
                let pending=t.one(&format!("SELECT workspace_id FROM {table} WHERE metadata_bytes=0 ORDER BY workspace_id LIMIT 1"),&[]).await?;
                let Some(pending) = pending else {
                    t.commit().await?;
                    break;
                };
                let w = s(&pending, "workspace_id");
                t.one(
                    "SELECT workspace_id FROM encrypted_workspaces WHERE workspace_id=? FOR UPDATE",
                    args![w],
                )
                .await?
                .ok_or(Error::BAD)?;
                self.payload_usage(&mut t, w).await?;
                let adopted=t.exec(&format!("UPDATE {table} SET metadata_bytes=? WHERE ({keys}) IN (SELECT {keys} FROM {table} WHERE workspace_id=? AND metadata_bytes=0 ORDER BY {keys} LIMIT 256) AND metadata_bytes=0"),args![ENCRYPTED_METADATA_BYTES,w]).await?;
                // Historical retained data is real usage even if it already
                // exceeds a quota. Never delete identities or raise limits to
                // adopt it; subsequent admissions observe the charged total.
                self.bytes(&mut t, w, adopted as i64 * ENCRYPTED_METADATA_BYTES)
                    .await?;
                t.commit().await?;
            }
        }
        Ok(())
    }
    pub async fn close(&self) {
        self.stop.cancel();
        self.tasks.close();
        // A partitioned database cannot acknowledge rollback or a maintenance
        // query. Final shutdown must still finish; durable leases can expire.
        let _ = tokio::time::timeout(Duration::from_secs(5), async {
            self.tasks.wait().await;
            self.pool.close().await;
            if let Some(pool) = &self.auth_standard {
                pool.close().await;
            }
            if let Some(pool) = &self.auth_team {
                pool.close().await;
            }
        })
        .await;
    }
}
pub fn s<'a>(r: &'a Value, k: &str) -> &'a str {
    r[k].as_str().unwrap_or("")
}
pub fn i(r: &Value, k: &str) -> i64 {
    r[k].as_i64().unwrap_or(0)
}
pub fn f(r: &Value, k: &str) -> f64 {
    r[k].as_f64().unwrap_or(0.0)
}
pub fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

#[cfg(test)]
mod cleanup_tests {
    use super::*;
    use crate::store::{Credential, Role, ServiceClass, Store};
    use std::{
        future::Future,
        pin::Pin,
        task::{Context, Poll, Waker},
    };

    async fn fixture() -> (tempfile::TempDir, Store) {
        let directory = tempfile::tempdir().unwrap();
        let config = Config {
            public_enrollment: true,
            large_payload_slots: 2,
            max_spool_bytes: 164 * 1024 * 1024,
            background: false,
            ..Config::default()
        };
        let db = Db::open(
            &directory.path().join("state/relay.sqlite3"),
            Arc::new(config),
        )
        .await
        .unwrap();
        (directory, Store::new(db))
    }

    fn poll_once<T: Future>(future: Pin<&mut T>) -> Poll<T::Output> {
        future.poll(&mut Context::from_waker(Waker::noop()))
    }

    async fn service_id(store: &Store, class: ServiceClass) -> String {
        let row = store
            .db
            .one(
                "SELECT id FROM service_leases WHERE lane='request' AND service_class=?",
                args![class.name()],
            )
            .await
            .unwrap()
            .unwrap();
        s(&row, "id").to_owned()
    }

    async fn service_counts(store: &Store) -> Value {
        let row = store
            .db
            .one(
                "SELECT used_total,used_standard FROM service_resources WHERE lane='request'",
                &[],
            )
            .await
            .unwrap()
            .unwrap();
        json!([row["used_total"], row["used_standard"]])
    }

    async fn node(store: &Store, class: ServiceClass) -> Credential {
        let provisioned = store.provision("Synthetic", "Computer").await.unwrap();
        let credential = Credential {
            id: s(&provisioned, "node_id").to_owned(),
            workspace: s(&provisioned, "workspace_id").to_owned(),
            role: Role::Node,
        };
        if class == ServiceClass::Team {
            store
                .set_service_class(&credential.workspace, class)
                .await
                .unwrap();
        }
        credential
    }

    async fn poll_counts(store: &Store, credential: &Credential) -> Value {
        let row = store
            .db
            .one(
                "SELECT u.active_polls,p.active FROM workspace_usage u JOIN poll_credentials p ON p.credential_id=? AND p.role=? WHERE u.workspace_id=?",
                args![&credential.id, credential.role.table(), &credential.workspace],
            )
            .await
            .unwrap()
            .unwrap();
        json!([row["active_polls"], row["active"]])
    }

    #[tokio::test]
    async fn public_service_cleanup_waits_for_its_class_and_decrements_once() {
        let (_directory, store) = fixture().await;
        let standard = store
            .acquire_service("request", ServiceClass::Standard, 1)
            .await
            .unwrap();
        let team = store
            .acquire_service("request", ServiceClass::Team, 1)
            .await
            .unwrap();
        let standard_id = service_id(&store, ServiceClass::Standard).await;
        let team_id = service_id(&store, ServiceClass::Team).await;
        assert_eq!(service_counts(&store).await, json!([2, 1]));
        let held = store.db.control_slots[0]
            .clone()
            .acquire_many_owned(66)
            .await
            .unwrap();
        let mut release =
            std::pin::pin!(store.release_service(&standard_id, ServiceClass::Standard));
        // Keep this exact future: the old fail-fast path returns BUSY here.
        assert!(
            poll_once(release.as_mut()).is_pending(),
            "cleanup must wait for its class instead of abandoning the durable lease"
        );
        assert!(matches!(
            store.db.control(ServiceClass::Standard).await,
            Err(error) if error.0 == Error::BUSY.0
        ));
        assert_eq!(service_counts(&store).await, json!([2, 1]));
        // Team cleanup never waits for or borrows the standard class.
        tokio::time::timeout(
            Duration::from_secs(2),
            store.release_service(&team_id, ServiceClass::Team),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(service_counts(&store).await, json!([1, 1]));
        drop(held);
        tokio::time::timeout(Duration::from_secs(2), release.as_mut())
            .await
            .unwrap()
            .unwrap();
        store
            .release_service(&standard_id, ServiceClass::Standard)
            .await
            .unwrap();
        assert_eq!(service_counts(&store).await, json!([0, 0]));
        assert!(store
            .db
            .one(
                "SELECT id FROM service_leases WHERE id=?",
                args![&standard_id]
            )
            .await
            .unwrap()
            .is_none());
        drop((standard, team));
        store.db.close().await;
    }

    #[tokio::test]
    async fn public_poll_cleanup_waits_for_its_class_and_decrements_once() {
        let (_directory, store) = fixture().await;
        let standard = node(&store, ServiceClass::Standard).await;
        let team = node(&store, ServiceClass::Team).await;
        let standard_id = store.acquire_poll(&standard, 35.0).await.unwrap();
        let team_id = store.acquire_poll(&team, 35.0).await.unwrap();
        let held = store.db.control_slots[0]
            .clone()
            .acquire_many_owned(66)
            .await
            .unwrap();
        let mut release =
            std::pin::pin!(store.release_poll_reserved(&standard_id, ServiceClass::Standard));
        assert!(
            poll_once(release.as_mut()).is_pending(),
            "poll cleanup must wait for its class instead of abandoning its durable counters"
        );
        assert_eq!(poll_counts(&store, &standard).await, json!([1, 1]));
        tokio::time::timeout(
            Duration::from_secs(2),
            store.release_poll_reserved(&team_id, ServiceClass::Team),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(poll_counts(&store, &team).await, json!([0, 0]));
        assert_eq!(poll_counts(&store, &standard).await, json!([1, 1]));
        drop(held);
        tokio::time::timeout(Duration::from_secs(2), release.as_mut())
            .await
            .unwrap()
            .unwrap();
        store
            .release_poll_reserved(&standard_id, ServiceClass::Standard)
            .await
            .unwrap();
        assert_eq!(poll_counts(&store, &standard).await, json!([0, 0]));
        assert!(store
            .db
            .one("SELECT id FROM poll_leases WHERE id=?", args![&standard_id])
            .await
            .unwrap()
            .is_none());
        store.db.close().await;
    }

    #[tokio::test]
    async fn public_service_cleanup_retries_a_transient_pool_timeout_with_the_same_id() {
        let (_directory, store) = fixture().await;
        let lease = store
            .acquire_service("request", ServiceClass::Standard, 1)
            .await
            .unwrap();
        let id = service_id(&store, ServiceClass::Standard).await;
        // This is the existing SQLite pool's only connection; no extra pool.
        let held = store.db.pool.acquire().await.unwrap();
        let mut release = std::pin::pin!(store.release_service(&id, ServiceClass::Standard));
        assert!(poll_once(release.as_mut()).is_pending());
        assert!(
            tokio::time::timeout(Duration::from_secs(6), release.as_mut())
                .await
                .is_err(),
            "a transient five-second pool timeout must retain the same cleanup future"
        );
        drop(held);
        tokio::time::timeout(Duration::from_secs(2), release.as_mut())
            .await
            .unwrap()
            .unwrap();
        store
            .release_service(&id, ServiceClass::Standard)
            .await
            .unwrap();
        assert_eq!(service_counts(&store).await, json!([0, 0]));
        drop(lease);
        store.db.close().await;
    }

    #[tokio::test]
    async fn pending_public_cleanup_does_not_extend_the_five_second_shutdown_grace() {
        let (_directory, store) = fixture().await;
        let lease = store
            .acquire_service("request", ServiceClass::Standard, 1)
            .await
            .unwrap();
        let held = store.db.control_slots[0]
            .clone()
            .acquire_many_owned(66)
            .await
            .unwrap();
        drop(lease);
        tokio::time::timeout(Duration::from_secs(6), store.db.close())
            .await
            .expect("cleanup cannot extend the existing shutdown grace");
        // close timed out waiting for cleanup, leaving the existing pool open.
        // Releasing only these owned permits lets its tracked task finish.
        assert!(!store.db.pool.is_closed());
        drop(held);
        tokio::time::timeout(Duration::from_secs(2), store.db.tasks.wait())
            .await
            .unwrap();
        assert_eq!(service_counts(&store).await, json!([0, 0]));
        store.db.close().await;
    }
}
