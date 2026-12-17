//! Only public CLI display fields leave this probe. No credential lookup or disk cache.
use super::{now, window};
use crate::cursor::{capture_until, discover_until, executable, label, Dialect};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

fn read(program: &str, args: &[&str], deadline: Instant) -> Option<Value> {
    let output = capture_until(program, args, deadline).ok()?;
    serde_json::from_str(&output).ok()
}

fn email(reply: &Value) -> Option<&str> {
    let address = reply["userInfo"]["email"].as_str()?;
    let (user, domain) = address.split_once('@')?;
    (!user.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && address.len() <= 320
        && address.bytes().all(|b| b.is_ascii_graphic()))
    .then_some(address)
}

fn apply_login(report: &mut Value, reply: &Value) {
    report["identity"] = json!({});
    match reply["isAuthenticated"].as_bool() {
        Some(true) => {
            report["auth_status"] = json!("signed_in");
            if let Some(address) = email(reply) {
                report["identity"]["email"] = json!(address);
            }
        }
        Some(false) => {
            report["auth_status"] = json!("signed_out");
            report["status"] = json!("signed_out");
        }
        None => report["auth_status"] = json!("unknown"),
    }
}

fn apply_usage(report: &mut Value, usage: &Value) {
    if usage["status"] != "ok" || !usage["partialFailure"].is_null() {
        return;
    }
    if let Some(plan) = usage["plan"].as_str().map(str::trim).filter(|s| {
        !s.is_empty()
            && s.len() <= 64
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || " +-_.".contains(c))
    }) {
        report["identity"]["plan"] = json!(plan);
    }
    // usedPercent is already in percentage points. Calendar months vary in length.
    let used = usage["usedPercent"].as_f64().filter(|n| *n <= 100.);
    let reset = usage["resetsAt"]
        .as_str()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|date| date.timestamp())
        .filter(|seconds| *seconds > 0);
    let period = if usage["period"] == "monthly" {
        "Monthly"
    } else {
        ""
    };
    if let Some(meter) = window("grok", period, used, None, json!(reset)) {
        report["status"] = json!("ok");
        report["windows"] = json!([meter]);
    }
}

pub(super) fn inspect(id: &str) -> Value {
    let mut report = json!({
        "id":id, "provider":"cursor", "source":label(id),
        "status":"unavailable", "auth_status":"unknown", "identity":{}, "windows":[]
    });
    probe(id, &mut report);
    report["checked_at"] = json!(now());
    if report["status"] != "ok" {
        report["reason"] =
            json!("Check sign-in and subscription usage in the native CLI in Terminal.");
    }
    report
}

fn probe(id: &str, report: &mut Value) {
    let Some(program) = executable(id) else {
        return;
    };
    let program = program.to_string_lossy();
    // Share a budget below the desktop's 25 s timeout, including discovery.
    let start = Instant::now();
    let Ok((kind @ (Dialect::Grok | Dialect::Cursor), _)) =
        discover_until(&program, start + Duration::from_secs(8))
    else {
        return;
    };
    let whoami = || {
        read(
            &program,
            &["whoami", "--format", "json"],
            (Instant::now() + Duration::from_secs(5)).min(start + Duration::from_secs(22)),
        )
    };
    let Some(login) = whoami() else {
        return;
    };
    apply_login(report, &login);
    if kind != Dialect::Grok || report["auth_status"] != "signed_in" || email(&login).is_none() {
        return;
    }
    let usage = read(
        &program,
        &["usage", "--json"],
        start + Duration::from_secs(18),
    );
    // Login may change even if the request times out or returns malformed JSON.
    let Some(current) = whoami() else {
        return;
    };
    apply_login(report, &current);
    let Some(usage) = usage else {
        return;
    };
    // Usage has no identity. Compare the optional native ID only in memory:
    // two different accounts can report the same email.
    if report["auth_status"] == "signed_in"
        && email(&login) == email(&current)
        && login["userInfo"]["userId"] == current["userInfo"]["userId"]
    {
        apply_usage(report, &usage);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentages_are_not_rescaled_and_unknown_dates_stay_unknown() {
        for used in [0., 0.5, 100.] {
            let mut report = json!({"identity":{}});
            apply_usage(
                &mut report,
                &json!({
                    "status":"ok", "usedPercent":used, "period":"unrecognized",
                    "resetsAt":"invalid", "plan":"not\na plan"
                }),
            );
            assert_eq!(report["status"], "ok");
            assert_eq!(report["identity"], json!({}));
            assert_eq!(
                report["windows"],
                json!([{
                    "id":"grok", "label":"", "used_percent":used,
                    "window_minutes":null, "resets_at":null
                }])
            );
        }
    }

    #[test]
    fn invalid_shares_never_create_a_meter() {
        for used in [json!(-1), json!(100.01), json!("10%"), Value::Null] {
            let mut report = json!({"identity":{}, "windows":[], "status":"unavailable"});
            apply_usage(
                &mut report,
                &json!({"status":"ok","plan":"Pro","usedPercent":used}),
            );
            assert_eq!(report["status"], "unavailable");
            assert_eq!(report["identity"], json!({"plan":"Pro"}));
            assert_eq!(report["windows"], json!([]));
        }
    }

    #[test]
    fn malformed_identity_does_not_override_a_boolean_login_verdict() {
        for address in [
            "other",
            "@example.com",
            "first@example.com\nsecond@example.com",
        ] {
            let mut report = json!({});
            apply_login(
                &mut report,
                &json!({
                    "isAuthenticated":true, "userInfo":{"email":address}
                }),
            );
            assert_eq!(report["auth_status"], "signed_in");
            assert_eq!(report["identity"], json!({}));
        }
    }
}
