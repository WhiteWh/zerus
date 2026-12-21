//! Operator-owned service classes and cross-worker resource reservations.
//! A lease owns capacity through body ingestion, blocking work and response
//! delivery. Ordinary work cannot borrow the team's reserved portion.
use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ServiceClass {
    #[default]
    Standard,
    Team,
}
impl ServiceClass {
    pub fn name(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Team => "team",
        }
    }
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "standard" => Ok(Self::Standard),
            "team" => Ok(Self::Team),
            _ => Err(Error::BAD),
        }
    }
}

/// Release is application-owned, including cancellation of the HTTP future.
pub struct ServiceLease {
    store: Store,
    id: String,
    class: ServiceClass,
}
impl Drop for ServiceLease {
    fn drop(&mut self) {
        let store = self.store.clone();
        let id = self.id.clone();
        let class = self.class;
        self.store.db.tasks.spawn(async move {
            let _ = store.release_service(&id, class).await;
        });
    }
}

// Keep the capacity change and durable lease in a single transaction. PostgreSQL
// rechecks the UPDATE predicates after waiting for a competing resource writer.
// A miss goes through the locked expiry/recovery path below.
const PG_RESERVE: &str = "
    WITH granted AS (
        UPDATE service_resources
           SET used_total=used_total+$2, used_standard=used_standard+$3
         WHERE lane=$1 AND used_total<=total-$2
           AND ($3=0 OR used_standard<=standard-$3)
           AND NOT EXISTS (SELECT 1 FROM service_leases WHERE lane=$1 AND expires<=$4)
         RETURNING lane
    )
    INSERT INTO service_leases(id,lane,service_class,units,expires)
        SELECT $5,lane,$6,$2,$4+300 FROM granted";

// Lock the resource before touching its lease, as in expiry recovery. Only a
// successful DELETE can contribute a refund, even after an uncertain commit.
const PG_RELEASE: &str = "
    WITH locked AS MATERIALIZED (
        SELECT r.lane FROM service_resources r
          JOIN service_leases l ON l.lane=r.lane
         WHERE l.id=$1 FOR UPDATE OF r
    ), released AS (
        DELETE FROM service_leases l USING locked r
         WHERE l.id=$1 AND l.lane=r.lane
         RETURNING l.lane,l.units,l.service_class
    )
    UPDATE service_resources r
       SET used_total=r.used_total-l.units,
           used_standard=r.used_standard-CASE WHEN l.service_class='standard' THEN l.units ELSE 0 END
      FROM released l WHERE r.lane=l.lane";

#[derive(Clone, Copy)]
pub(super) enum Queue {
    Events,
    PushJobs,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Eviction {
    None,
    Workspace,
    Fleet { standard_only: bool },
}

impl Store {
    /// The caller holds global_usage. Counters change inside the same
    /// transaction as queue inserts, expiry, coalescing and eviction.
    pub(super) async fn queue_eviction(
        &self,
        t: &mut crate::db::Tx,
        w: &str,
        queue: Queue,
    ) -> Result<Eviction> {
        let (local_cap, fleet_cap, usage, standard_usage) = match queue {
            Queue::Events => (
                10_000, 100_000,
                "SELECT u.events AS local_count,g.events AS total
                   FROM workspace_usage u CROSS JOIN global_usage g WHERE u.workspace_id=? AND g.id=1",
                "SELECT CAST(coalesce(sum(u.events),0) AS BIGINT) AS n
                   FROM workspace_usage u JOIN workspaces w ON w.id=u.workspace_id WHERE w.service_class='standard'",
            ),
            Queue::PushJobs => (
                1_000, 10_000,
                "SELECT u.push_jobs AS local_count,g.push_jobs AS total
                   FROM workspace_usage u CROSS JOIN global_usage g WHERE u.workspace_id=? AND g.id=1",
                "SELECT CAST(coalesce(sum(u.push_jobs),0) AS BIGINT) AS n
                   FROM workspace_usage u JOIN workspaces w ON w.id=u.workspace_id WHERE w.service_class='standard'",
            ),
        };
        let row = t.one(usage, args![w]).await?.ok_or(Error::BAD)?;
        if i(&row, "local_count") >= local_cap {
            return Ok(Eviction::Workspace);
        }
        let total = i(&row, "total");
        let limit = self.db.cfg.standard_capacity(fleet_cap) as i64;
        if total < limit {
            return Ok(Eviction::None);
        }
        let standard_only = self.db.cfg.public_enrollment
            && t.one("SELECT service_class FROM workspaces WHERE id=?", args![w])
                .await?
                .ok_or(Error::BAD)?["service_class"]
                != "team";
        if total >= fleet_cap as i64 {
            return Ok(Eviction::Fleet { standard_only });
        }
        // Only a standard caller in the reserved band needs the class sum.
        // Join the current class so an operator reclassification takes effect
        // without moving retained events or push jobs.
        if standard_only {
            let count = t.one(standard_usage, &[]).await?.ok_or(Error::BAD)?;
            if i(&count, "n") >= limit {
                return Ok(Eviction::Fleet {
                    standard_only: true,
                });
            }
        }
        Ok(Eviction::None)
    }

    pub async fn service_class(&self, workspace: &str) -> Result<ServiceClass> {
        let row = self
            .db
            .one(
                "SELECT service_class FROM workspaces WHERE id=?",
                args![workspace],
            )
            .await?
            .ok_or(Error::NOT_FOUND)?;
        ServiceClass::parse(s(&row, "service_class"))
    }

    /// This is local operator administration, never an HTTP/client option.
    pub async fn set_service_class(&self, workspace: &str, class: ServiceClass) -> Result<()> {
        if self
            .db
            .exec(
                "UPDATE workspaces SET service_class=? WHERE id=?",
                args![class.name(), workspace],
            )
            .await?
            == 0
        {
            return Err(Error::NOT_FOUND);
        }
        if self.db.cfg.public_enrollment {
            self.db.refresh_team_auth().await?;
        }
        Ok(())
    }

    pub async fn acquire_service(
        &self,
        lane: &str,
        class: ServiceClass,
        units: usize,
    ) -> Result<Option<ServiceLease>> {
        if !self.db.cfg.public_enrollment || units == 0 {
            return Ok(None);
        }
        let amount = i64::try_from(units).map_err(|_| Error::BAD)?;
        let id = Uuid::new_v4().to_string();
        let lease = |id| {
            Some(ServiceLease {
                store: self.clone(),
                id,
                class,
            })
        };
        if self.db.postgres {
            let ordinary = if class == ServiceClass::Standard {
                amount
            } else {
                0
            };
            if self
                .db
                .pg_control_exec(
                    class,
                    false,
                    PG_RESERVE,
                    args![lane, amount, ordinary, now(), &id, class.name()],
                )
                .await?
                == 1
            {
                return Ok(lease(id));
            }
        }
        let mut t = self.db.control(class).await?;
        let row = t
            .one(
                "SELECT * FROM service_resources WHERE lane=? FOR UPDATE",
                args![lane],
            )
            .await?
            .ok_or(Error::BAD)?;
        // A crashed worker's leases expire. Each pass stays bounded even when
        // all workers crash at once; healthy drops release immediately.
        let old = t.all("SELECT id,units,service_class FROM service_leases WHERE lane=? AND expires<=? ORDER BY expires,id LIMIT 256", args![lane, now()]).await?;
        let mut total = i(&row, "used_total");
        let mut standard = i(&row, "used_standard");
        for lease in old {
            if t.exec("DELETE FROM service_leases WHERE id=?", args![&lease["id"]])
                .await?
                != 0
            {
                total -= i(&lease, "units");
                if lease["service_class"] == "standard" {
                    standard -= i(&lease, "units");
                }
            }
        }
        if total
            .checked_add(amount)
            .is_none_or(|n| n > i(&row, "total"))
            || (class == ServiceClass::Standard
                && standard
                    .checked_add(amount)
                    .is_none_or(|n| n > i(&row, "standard")))
        {
            t.exec(
                "UPDATE service_resources SET used_total=?,used_standard=? WHERE lane=?",
                args![total, standard, lane],
            )
            .await?;
            t.commit().await?;
            return Err(Error::BUSY);
        }
        total += amount;
        if class == ServiceClass::Standard {
            standard += amount;
        }
        // All request/response deadlines, including the 120s connection
        // ceiling, fit within this conservative crash-recovery interval.
        t.exec(
            "INSERT INTO service_leases(id,lane,service_class,units,expires) VALUES(?,?,?,?,?)",
            args![&id, lane, class.name(), amount, now() + 300.0],
        )
        .await?;
        t.exec(
            "UPDATE service_resources SET used_total=?,used_standard=? WHERE lane=?",
            args![total, standard, lane],
        )
        .await?;
        t.commit().await?;
        Ok(lease(id))
    }

    pub async fn release_service(&self, id: &str, class: ServiceClass) -> Result<()> {
        crate::db::retry_cleanup(|| self.release_service_once(id, class)).await
    }

    async fn release_service_once(&self, id: &str, class: ServiceClass) -> Result<()> {
        if self.db.postgres {
            self.db
                .pg_control_exec(class, true, PG_RELEASE, args![id])
                .await?;
            return Ok(());
        }
        let mut t = self.db.cleanup_control(class).await?;
        if let Some(row) = t
            .one("SELECT lane FROM service_leases WHERE id=?", args![id])
            .await?
        {
            // Same resource-before-lease lock order as acquisition.
            t.one(
                "SELECT lane FROM service_resources WHERE lane=? FOR UPDATE",
                args![&row["lane"]],
            )
            .await?;
            if let Some(lease) = t
                .one(
                    "DELETE FROM service_leases WHERE id=? RETURNING lane,units,service_class",
                    args![id],
                )
                .await?
            {
                t.exec("UPDATE service_resources SET used_total=used_total-?,used_standard=used_standard-? WHERE lane=?",args![&lease["units"],if lease["service_class"]=="standard" {i(&lease,"units")}else{0},&lease["lane"]]).await?;
            }
        }
        t.commit().await
    }
}

#[cfg(test)]
mod tests;
