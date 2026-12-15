//! A computer's machine card data, projected from its `catalog.meta`: the
//! host, hgs version, platform, the latest metrics sample, desktop presence,
//! whether it runs local sessions and its Windows session host. Every field is optional, as an older host may lack it; a field of
//! the wrong type reads as missing. Projects, peers, preferences and archive
//! paging stay out.
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One computer's card data.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MachineMeta {
    /// Physical identity from the current watch hello, separate from host/alias.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
    pub host: Option<String>,
    pub hgs_version: Option<String>,
    /// `metrics.platform`, such as `linux`, `macos` or `windows`.
    pub platform: Option<String>,
    /// Whether the listing behind the meta succeeded.
    pub ok: Option<bool>,
    /// `false` on a control console, which runs no local sessions; absent
    /// (None) means local sessions run.
    pub local_sessions: Option<bool>,
    /// The Windows session host as found; None elsewhere.
    pub local_host: Option<LocalHost>,
    /// None: an older peer needs the bounded binding poll. Some([]): this
    /// stream carries launch results, and currently has none (HgsClient.cpp:279).
    pub ended_launches: Option<Vec<crate::creation::EndedLaunch>>,
    /// Bounded display diagnostics. These are never session or action targets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_issues: Option<Vec<SessionIssue>>,
    pub metrics: Metrics,
    pub presence: Presence,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionIssue {
    pub file: String,
    pub code: String,
}

fn session_issues(meta: &Value) -> Option<Vec<SessionIssue>> {
    let values = meta.get("session_issues")?.as_array()?;
    if values.len() > 16 {
        return None;
    }
    values
        .iter()
        .map(|value| {
            let file = value.get("file")?.as_str()?;
            let code = value.get("code")?.as_str()?;
            (code == "invalid_json"
                && !file.is_empty()
                && file.len() <= 256
                && file.ends_with(".json")
                && file
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.'))
                && file
                    .split('/')
                    .all(|part| !part.is_empty() && part != "." && part != ".."))
            .then(|| SessionIssue {
                file: file.into(),
                code: code.into(),
            })
        })
        .collect()
}

/// The Windows session host of `local_host`, as `hgs ls --json` reports it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LocalHost {
    /// `not-installed`, `stopped`, `running` or `unavailable`.
    pub state: Option<String>,
    pub pid: Option<u64>,
    /// The host protocol version.
    pub protocol: Option<u64>,
    /// Which ConPTY the host uses, such as `bundled` or `inbox`.
    pub conpty: Option<String>,
    pub integrity: Option<String>,
    pub windows_session: Option<u64>,
    /// Why an unavailable host did not answer.
    pub error: Option<String>,
}

/// Telemetry for one physical GPU.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GpuMetrics {
    pub name: String,
    pub utilization_percent: Option<f64>,
    pub memory_used_bytes: Option<u64>,
    pub memory_total_bytes: Option<u64>,
}

/// The latest metrics sample.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Metrics {
    /// Present on a fast Dashboard sample from a supporting watch stream.
    #[serde(default)]
    pub dashboard_interval_ms: Option<u64>,
    pub gpu_percent: Option<f64>,
    pub gpu_shared_memory: Option<bool>,
    pub vram_total_bytes: Option<u64>,
    pub vram_used_bytes: Option<u64>,
    pub cpu_percent: Option<f64>,
    pub cpu_count: Option<u64>,
    /// The sampler's state, which sets the card's load colour and its "no
    /// sample yet" state.
    pub cpu_state: Option<String>,
    pub cpu_interval_seconds: Option<f64>,
    pub load_1: Option<f64>,
    pub load_5: Option<f64>,
    pub load_15: Option<f64>,
    pub memory_used_bytes: Option<u64>,
    pub memory_total_bytes: Option<u64>,
    pub memory_available_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gpus: Vec<GpuMetrics>,
    pub uptime_seconds: Option<f64>,
    /// When the sample was taken, in Unix seconds.
    pub sampled_at: Option<f64>,
}

/// Whether someone is at the computer's desktop.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Presence {
    pub idle_seconds: Option<f64>,
    pub locked: Option<bool>,
    pub locked_seconds: Option<f64>,
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn number(value: &Value, key: &str) -> Option<f64> {
    value
        .get(key)
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
}

fn count(value: &Value, key: &str) -> Option<u64> {
    let found = value.get(key)?;
    found.as_u64().or_else(|| {
        // A count sent as a float, such as 8.0, is still a count.
        found
            .as_f64()
            .filter(|number| number.is_finite() && *number >= 0.0 && number.fract() == 0.0)
            .map(|number| number as u64)
    })
}

fn gpu_metrics(metrics: &Value) -> Vec<GpuMetrics> {
    metrics
        .get("gpus")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(16)
        .filter_map(|gpu| {
            let name = text(gpu, "name")?;
            if name.trim().is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
                return None;
            }
            let utilization_percent =
                number(gpu, "utilization_percent").filter(|p| (0.0..=100.0).contains(p));
            let memory = count(gpu, "memory_used_bytes")
                .zip(count(gpu, "memory_total_bytes"))
                .filter(|(used, total)| *total > 0 && used <= total);
            (utilization_percent.is_some() || memory.is_some()).then_some(GpuMetrics {
                name,
                utilization_percent,
                memory_used_bytes: memory.map(|(used, _)| used),
                memory_total_bytes: memory.map(|(_, total)| total),
            })
        })
        .collect()
}

fn flag(value: &Value, key: &str) -> Option<bool> {
    value.get(key).and_then(Value::as_bool)
}

impl MachineMeta {
    /// The card data of one `catalog.meta` value.
    pub fn project(meta: &Value) -> Self {
        let metrics = meta.get("metrics").unwrap_or(&Value::Null);
        let presence = meta.get("desktop_presence").unwrap_or(&Value::Null);
        let local_host = meta
            .get("local_host")
            .filter(|host| host.is_object())
            .map(|host| LocalHost {
                state: text(host, "state"),
                pid: count(host, "pid"),
                protocol: count(host, "protocol"),
                conpty: text(host, "conpty"),
                integrity: text(host, "integrity"),
                windows_session: count(host, "windows_session"),
                error: text(host, "error"),
            });
        Self {
            machine_id: text(meta, "machine_id").filter(|id| crate::creation::canonical_uuid(id)),
            host: text(meta, "host"),
            hgs_version: text(meta, "hgs_version"),
            platform: text(metrics, "platform"),
            ok: flag(meta, "ok"),
            local_sessions: flag(meta, "local_sessions"),
            local_host,
            ended_launches: meta
                .get("ended_launches")
                .filter(|value| value.is_array())
                .map(crate::creation::ended_launches),
            session_issues: session_issues(meta),
            metrics: Metrics {
                dashboard_interval_ms: metrics["dashboard_interval_ms"].as_u64(),
                gpu_percent: number(metrics, "gpu_percent").filter(|p| (0.0..=100.0).contains(p)),
                gpu_shared_memory: flag(metrics, "gpu_shared_memory"),
                vram_total_bytes: count(metrics, "vram_total_bytes"),
                vram_used_bytes: count(metrics, "vram_used_bytes"),
                cpu_percent: number(metrics, "cpu_percent"),
                cpu_count: count(metrics, "cpu_count"),
                cpu_state: text(metrics, "cpu_state"),
                cpu_interval_seconds: number(metrics, "cpu_interval_seconds"),
                load_1: number(metrics, "load_1"),
                load_5: number(metrics, "load_5"),
                load_15: number(metrics, "load_15"),
                memory_used_bytes: count(metrics, "memory_used_bytes"),
                memory_total_bytes: count(metrics, "memory_total_bytes"),
                memory_available_bytes: count(metrics, "memory_available_bytes"),
                gpus: gpu_metrics(metrics),
                uptime_seconds: number(metrics, "uptime_seconds"),
                sampled_at: number(metrics, "sampled_at"),
            },
            presence: Presence {
                idle_seconds: number(presence, "idle_seconds"),
                locked: flag(presence, "locked"),
                locked_seconds: number(presence, "locked_seconds"),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn gpu_metrics_preserve_idle_and_partial_samples() {
        let older = super::MachineMeta::project(&serde_json::json!({"metrics": {"cpu_percent": 20}}));
        assert!(older.metrics.gpus.is_empty());

        let data = serde_json::json!({"metrics": {"gpus": [
            {"name": "NVIDIA", "utilization_percent": 0, "memory_used_bytes": 6_000_000_000_u64,
             "memory_total_bytes": 8_000_000_000_u64},
            {"name": "Partial", "utilization_percent": 37, "memory_total_bytes": 0},
            {"name": "Invalid", "utilization_percent": 101}
        ]}});
        let meta = super::MachineMeta::project(&data);
        assert_eq!(meta.metrics.gpus.len(), 2);
        let gpu = &meta.metrics.gpus[0];
        assert_eq!(gpu.name, "NVIDIA");
        assert_eq!(gpu.utilization_percent, Some(0.0));
        assert_eq!(gpu.memory_used_bytes, Some(6_000_000_000));
        assert_eq!(gpu.memory_total_bytes, Some(8_000_000_000));
        assert_eq!(meta.metrics.gpus[1].utilization_percent, Some(37.0));
        assert_eq!(meta.metrics.gpus[1].memory_total_bytes, None);
    }
    use super::*;
    use serde_json::json;

    #[test]
    fn damaged_source_diagnostics_are_bounded_optional_display_data() {
        let issue = json!({"file":"sessions/00000000-0000-4000-8000-000000000001.json","code":"invalid_json"});
        let meta = MachineMeta::project(&json!({"ok":true,"session_issues":[issue.clone()]}));
        assert_eq!(meta.ok, Some(true));
        assert_eq!(
            serde_json::to_value(&meta).unwrap()["session_issues"],
            json!([issue])
        );
        assert_eq!(MachineMeta::project(&json!({})).session_issues, None);
        assert_eq!(
            MachineMeta::project(&json!({"session_issues":[]})).session_issues,
            Some(vec![])
        );
        for file in [
            "../secret.json",
            "/secret.json",
            "sessions//x.json",
            "sessions/x\n.json",
            "not-a-binding",
        ] {
            assert_eq!(
                MachineMeta::project(
                    &json!({"session_issues":[{"file":file,"code":"invalid_json"}]})
                )
                .session_issues,
                None,
                "{file:?}"
            );
        }
        assert_eq!(
            MachineMeta::project(&json!({"session_issues":[{"file":"a.json","code":"unknown"}]}))
                .session_issues,
            None
        );
        assert_eq!(
            MachineMeta::project(&json!({"session_issues":vec![issue;17]})).session_issues,
            None
        );
    }

    #[test]
    fn a_meta_projects_to_its_card_and_missing_or_mistyped_fields_are_none() {
        let meta = json!({
            "host": "workstation", "hgs_version": "1.56.0", "ok": true,
            "peers": ["studio"], "projects": {}, "preferences": {}, "archive_paging": true,
            "metrics": {"dashboard_interval_ms": 2000, "gpu_percent": 0.0, "gpu_shared_memory": false, "vram_total_bytes": 2048, "vram_used_bytes": 507,
                        "cpu_percent": 12.5, "cpu_count": 16, "cpu_state": "ok", "cpu_interval_seconds": 5.0,
                        "load_1": 1.25, "load_5": 1.5, "load_15": 1.75, "memory_used_bytes": 8_000_000_000_u64,
                        "memory_total_bytes": 32_000_000_000_u64, "memory_available_bytes": 24_000_000_000_u64,
                        "uptime_seconds": 3600.0, "platform": "linux", "sampled_at": 1787840000.5},
            "desktop_presence": {"idle_seconds": 12.0, "locked": false, "locked_seconds": 0.0}
        });
        let machine = MachineMeta::project(&meta);
        assert_eq!(machine.host.as_deref(), Some("workstation"));
        assert_eq!(machine.platform.as_deref(), Some("linux"));
        assert_eq!(machine.ok, Some(true));
        assert_eq!(machine.metrics.cpu_count, Some(16));
        assert_eq!(machine.metrics.gpu_percent, Some(0.0));
        assert_eq!(machine.metrics.dashboard_interval_ms, Some(2000));
        assert_eq!(machine.metrics.gpu_shared_memory, Some(false));
        assert_eq!(machine.metrics.vram_total_bytes, Some(2048));
        assert_eq!(machine.metrics.vram_used_bytes, Some(507));
        assert_eq!(machine.metrics.cpu_state.as_deref(), Some("ok"));
        assert_eq!(machine.metrics.sampled_at, Some(1787840000.5));
        assert_eq!(machine.metrics.memory_total_bytes, Some(32_000_000_000));
        assert_eq!(machine.presence.locked, Some(false));
        let value = serde_json::to_value(&machine).unwrap();
        assert!(value.get("peers").is_none() && value.get("projects").is_none());
        assert_eq!(value["metrics"]["load_15"], 1.75);
        // An older host without metrics or presence, and mistyped fields.
        let older = MachineMeta::project(&json!({"host": "studio", "ok": "yes",
            "metrics": {"cpu_count": 8.0, "cpu_percent": "12", "memory_used_bytes": -1}}));
        assert_eq!(older.host.as_deref(), Some("studio"));
        assert_eq!(older.ok, None);
        assert_eq!(older.metrics.cpu_count, Some(8));
        assert_eq!(older.metrics.cpu_percent, None);
        assert_eq!(older.metrics.gpu_percent, None);
        assert_eq!(older.metrics.dashboard_interval_ms, None);
        assert_eq!(older.metrics.gpu_shared_memory, None);
        assert_eq!(older.metrics.memory_used_bytes, None);
        assert_eq!(older.presence, Presence::default());
        assert_eq!(MachineMeta::project(&Value::Null), MachineMeta::default());
    }

    #[test]
    fn a_control_console_and_its_windows_session_host_are_carried() {
        let console = json!({
            "host": "office-pc", "ok": true, "local_sessions": false,
            "local_host": {"state": "running", "pid": 4242, "protocol": 1, "conpty": "bundled",
                           "integrity": "medium", "windows_session": 1, "error": null},
            "metrics": {"platform": "windows"}
        });
        let machine = MachineMeta::project(&console);
        assert_eq!(machine.local_sessions, Some(false));
        assert_eq!(
            machine.local_host,
            Some(LocalHost {
                state: Some("running".into()),
                pid: Some(4242),
                protocol: Some(1),
                conpty: Some("bundled".into()),
                integrity: Some("medium".into()),
                windows_session: Some(1),
                error: None,
            })
        );
        // A host that did not answer keeps only its state and error, and a
        // mistyped field reads as None.
        let unavailable = MachineMeta::project(&json!({"local_sessions": "no", "local_host":
            {"state": "unavailable", "pid": null, "protocol": "1", "conpty": true, "error": "busy"}}));
        assert_eq!(unavailable.local_sessions, None);
        let host = unavailable.local_host.unwrap();
        assert_eq!(
            (host.state.as_deref(), host.error.as_deref()),
            (Some("unavailable"), Some("busy"))
        );
        assert_eq!((host.pid, host.protocol, host.conpty), (None, None, None));
        // Unix listings have neither; a non-object host is none.
        let unix = MachineMeta::project(&json!({"host": "workstation", "local_host": "x"}));
        assert_eq!((unix.local_sessions, unix.local_host), (None, None));
        // Both take part in the change comparison.
        let mut stopped = console.clone();
        stopped["local_host"]["state"] = json!("stopped");
        assert_ne!(MachineMeta::project(&stopped), machine);
    }
}
