//! Account usage as `hgs [@host] account inspect ID --refresh` reports it,
//! and the cached `account_status` of `account ls`: limit windows, balances,
//! credits and the provider's identity (tray/src/AccountUsage.h). A reset
//! arrives as Unix seconds or an ISO 8601 date (`AccountUsage::reset`,
//! AccountUsage.h:33-36); both become seconds here, so the frontend only
//! compares them with its clock.
use super::{flag, items, number, text, whole};
use serde::Serialize;
use serde_json::Value;

/// The most windows and balances one usage keeps.
const WINDOWS: usize = 16;
const BALANCES: usize = 8;

/// An unavailable Cursor reply still reports the native login. There is no
/// credential revision binding a previous Grok meter to this inspection.
pub(super) fn replace_on_failure(previous: Option<&Value>, current: &Value) -> bool {
    (current["provider"] == "cursor" && current["auth_status"].is_string())
        || previous
            .is_some_and(|old| changed_claude_account(old, current) || replaces_plan(old, current))
}

/// A failed quota read may still positively identify a changed native account.
/// Last-good display fallback must not carry the previous account's windows.
/// Under the same plan marker the plan name is no identity field: it names the
/// plan, or Claude's own tier when a failed refresh came without a seed.
pub(super) fn changed_claude_account(previous: &Value, current: &Value) -> bool {
    let next = current.get("identity").unwrap_or(&Value::Null);
    let old = previous.get("identity").unwrap_or(&Value::Null);
    if !(text(current, "provider") == "claude"
        && text(current, "auth_status") == "signed_in"
        && !text(next, "email").is_empty())
    {
        return false;
    }
    // The same plan marker on both replies: only a failed refresh that came
    // without a seed names Claude's own tier where the retained reply named
    // the plan, and that is no change of account. Every other field counts.
    let same_plan = matches!(
        (binding(previous), binding(current)),
        (Binding::Plan(old), Binding::Plan(new)) if old == new
    );
    [
        "email",
        "organization",
        "organization_id",
        "plan",
        "auth_method",
    ]
    .iter()
    .filter(|field| !same_plan || **field != "plan")
    .any(|field| text(old, field) != text(next, field))
}

/// What an inspect reply's `usage_binding` field says about the usage it
/// reports.
pub(super) enum Binding {
    /// The marker object: the reply describes that coding plan's credential,
    /// whatever its status.
    Plan(Value),
    /// The field is absent: the reply is about no plan.
    None,
    /// The field is `null`: the binding could not be determined.
    Unknown,
}

/// The marker of one reply. Every object is a marker, also for a source this
/// version does not know; a field of any other kind says nothing and is no
/// plan.
pub(super) fn binding(value: &Value) -> Binding {
    match value.get("usage_binding") {
        None => Binding::None,
        Some(Value::Null) => Binding::Unknown,
        Some(marker) if marker.is_object() => Binding::Plan(marker.clone()),
        Some(_) => Binding::None,
    }
}

/// Whether `current` reports another plan than `previous`, or none. The
/// retained values then belong to a credential that is no longer in use and
/// are replaced, even by an unavailable reply. An undetermined binding and the
/// same plan replace nothing: such a failed refresh keeps the retained reply.
pub(super) fn replaces_plan(previous: &Value, current: &Value) -> bool {
    match (binding(previous), binding(current)) {
        (Binding::Plan(old), Binding::Plan(new)) => old != new,
        (Binding::Plan(_), Binding::None) => true,
        _ => false,
    }
}

/// One limit window.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Window {
    pub id: String,
    /// The provider's name ("Sonnet", "Monthly"); empty for the plain 5 h and 7 d windows.
    pub label: String,
    /// The used share as reported, normally 0 to 100.
    pub used: f64,
    /// The window length; None when the provider reports none (Kimi's monthly windows).
    pub minutes: Option<u64>,
    /// The reset in Unix seconds; None when unknown or unreadable.
    pub resets_at: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Identity {
    pub email: String,
    pub name: String,
    pub plan: String,
    pub organization: String,
    pub account_id: String,
    pub auth_method: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Balance {
    pub kind: String,
    pub balance: String,
    pub currency: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Credits {
    pub balance: String,
    pub unlimited: bool,
}

/// One currency's spend in a period, from the account's balance readings.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SpendAmount {
    pub currency: String,
    /// Topped-up and granted spend together.
    pub spent: String,
    /// The granted part, which can also be grants expiring.
    pub granted: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SpendPeriod {
    /// `today` or `month`.
    pub period: String,
    pub amounts: Vec<SpendAmount>,
    /// A check interval in this period had a top-up and is not counted.
    pub top_up: bool,
    /// The previous balance check, when the first counted interval began before the period.
    pub gap_from: Option<f64>,
}

/// Account-wide DeepSeek spend from successive balance readings.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Spend {
    /// The first reading in Unix seconds: spend before it is unknown.
    pub since: f64,
    /// The computer's local date of "today".
    pub today: String,
    pub periods: Vec<SpendPeriod>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ModelUsage {
    pub model: String,
    pub requests: u64,
    pub cache_hit: u64,
    pub cache_miss: u64,
    pub output: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DayUsage {
    pub day: String,
    pub models: Vec<ModelUsage>,
}

/// Requests and tokens of this computer's DeepSeek sessions, per day, newest first.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LocalUsage {
    /// The computer's local date of "today".
    pub today: String,
    /// The totals are incomplete: logs wait to be read, or some could not be read.
    pub partial: bool,
    /// Some session logs wait for a later refresh; totals may grow.
    pub reading: bool,
    /// Session logs that could not be read; their requests are not counted.
    pub unreadable: u64,
    pub days: Vec<DayUsage>,
}

/// The most days and per-day models a local usage keeps, as hgs reports them.
const USAGE_DAYS: usize = 31;
const USAGE_MODELS: usize = 8;

fn spend(value: &Value) -> Option<Spend> {
    let spend = value.get("spend").filter(|s| s.is_object())?;
    Some(Spend {
        since: number(spend, "since")?,
        today: text(spend, "today"),
        periods: items(spend, "periods")
            .iter()
            .take(2)
            .map(|p| SpendPeriod {
                period: text(p, "period"),
                amounts: items(p, "amounts")
                    .iter()
                    .take(4)
                    .map(|a| SpendAmount {
                        currency: text(a, "currency"),
                        spent: text(a, "spent"),
                        granted: text(a, "granted"),
                    })
                    .collect(),
                top_up: flag(p, "top_up"),
                gap_from: number(p, "gap_from"),
            })
            .collect(),
    })
}

fn local_usage(value: &Value) -> Option<LocalUsage> {
    let usage = value.get("local_usage").filter(|u| u.is_object())?;
    let partial = flag(usage, "partial");
    Some(LocalUsage {
        today: text(usage, "today"),
        partial,
        // Before hgs reported unreadable logs separately, partial meant reading.
        reading: usage
            .get("reading")
            .and_then(Value::as_bool)
            .unwrap_or(partial),
        unreadable: whole(usage, "unreadable").unwrap_or(0),
        days: items(usage, "days")
            .iter()
            .take(USAGE_DAYS)
            .map(|d| DayUsage {
                day: text(d, "day"),
                models: items(d, "models")
                    .iter()
                    .take(USAGE_MODELS)
                    .map(|m| ModelUsage {
                        model: text(m, "model"),
                        requests: whole(m, "requests").unwrap_or(0),
                        cache_hit: whole(m, "cache_hit").unwrap_or(0),
                        cache_miss: whole(m, "cache_miss").unwrap_or(0),
                        output: whole(m, "output").unwrap_or(0),
                    })
                    .collect(),
            })
            .collect(),
    })
}

/// Safe display choices on an OpenCode session inspection only.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PlanKey {
    pub id: String,
    pub label: String,
    pub opencode: bool,
}

/// One account's usage as the screens show it.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Usage {
    /// The account profile id, when the source reports one.
    pub id: String,
    /// `ok`, `loading`, `unavailable`, `offline`, `configured`, `signed_out`,
    /// `expired`, `credentials_locked`, `desktop_session_unavailable` or
    /// `credentials_unavailable`.
    pub status: String,
    pub provider: String,
    pub label: String,
    pub auth_status: String,
    pub checked_at: Option<f64>,
    /// Provider cooldown in Unix seconds; Refresh must also respect it.
    pub retry_at: Option<f64>,
    pub identity: Identity,
    pub windows: Vec<Window>,
    pub balances: Vec<Balance>,
    /// DeepSeek's `is_available` with an API-key balance: false when the
    /// balance no longer covers API calls; None when the provider says nothing.
    pub balance_available: Option<bool>,
    /// DeepSeek API-key spend from balance readings; None for other accounts and older peers.
    pub spend: Option<Spend>,
    /// This computer's DeepSeek session usage; None for other accounts and older peers.
    pub local_usage: Option<LocalUsage>,
    pub credits: Option<Credits>,
    /// An inspect runs; the values shown are the previous ones.
    pub refreshing: bool,
    /// The last inspect failed; the values shown are the previous ones.
    pub refresh_error: bool,
    /// The machine is offline.
    pub offline: bool,
    /// The windows, balances and credits come from the cached `account_status`
    /// of `account ls`; the view shows "Checked HH:MM" until inspect answers.
    pub seeded: bool,
    /// The reply carried a `usage_binding` marker: the usage describes the
    /// coding plan of a key, so `status` says nothing about the sign-in.
    /// The marker itself stays in the core.
    #[serde(skip)]
    pub plan_bound: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub plan_keys: Vec<PlanKey>,
}

const MONTH_DAYS: [i64; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

fn leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn digits(text: &str, from: usize, len: usize) -> Option<i64> {
    let part = text.get(from..from + len)?;
    part.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| part.parse().ok())
        .flatten()
}

/// Unix seconds of an ISO 8601 date and time: `YYYY-MM-DDTHH:MM:SS`, an
/// optional fraction, then `Z`, `+HH:MM`, `+HHMM` or nothing. A time without
/// an offset is read as UTC (the providers behind hgs send one; Qt would read
/// it as local time).
pub fn parse_iso(text: &str) -> Option<f64> {
    let text = text.trim();
    let bytes = text.as_bytes();
    if bytes.len() < 19
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't' | b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let (year, month, day) = (
        digits(text, 0, 4)?,
        digits(text, 5, 2)?,
        digits(text, 8, 2)?,
    );
    let (hour, minute, second) = (
        digits(text, 11, 2)?,
        digits(text, 14, 2)?,
        digits(text, 17, 2)?,
    );
    if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let last = if month == 2 && leap(year) {
        29
    } else {
        MONTH_DAYS[month as usize - 1]
    };
    if !(1..=last).contains(&day) {
        return None;
    }
    let mut rest = &text[19..];
    let mut fraction = 0.0;
    if let Some(after) = rest.strip_prefix(['.', ',']) {
        let count = after.bytes().take_while(u8::is_ascii_digit).count();
        if count == 0 {
            return None;
        }
        fraction = format!("0.{}", &after[..count]).parse().ok()?;
        rest = &after[count..];
    }
    let offset = match rest {
        "" | "Z" | "z" => 0,
        zone => {
            let sign = match zone.as_bytes()[0] {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let clock = zone[1..].replace(':', "");
            if clock.len() != 4 {
                return None;
            }
            let (hours, minutes) = (digits(&clock, 0, 2)?, digits(&clock, 2, 2)?);
            if hours > 23 || minutes > 59 {
                return None;
            }
            sign * (hours * 3600 + minutes * 60)
        }
    };
    let seconds =
        days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset;
    Some(seconds as f64 + fraction)
}

/// `resets_at` as Unix seconds: a number is seconds, a string an ISO 8601 date.
pub fn reset_seconds(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(number) => number.as_f64().filter(|n| n.is_finite()),
        Value::String(text) => parse_iso(text),
        _ => None,
    }
}

/// One window, or None when its used share is not a number.
pub fn window(value: &Value) -> Option<Window> {
    Some(Window {
        used: number(value, "used_percent")?,
        id: text(value, "id"),
        label: text(value, "label"),
        minutes: whole(value, "window_minutes").filter(|minutes| *minutes > 0),
        resets_at: reset_seconds(value.get("resets_at")),
    })
}

/// The usage of one inspect reply, or of a cached `account_status`.
pub fn usage(value: &Value) -> Usage {
    let identity = value.get("identity").unwrap_or(&Value::Null);
    Usage {
        id: text(value, "id"),
        status: text(value, "status"),
        provider: text(value, "provider"),
        label: text(value, "label"),
        auth_status: text(value, "auth_status"),
        checked_at: number(value, "checked_at"),
        retry_at: number(value, "retry_at"),
        identity: Identity {
            email: text(identity, "email"),
            name: text(identity, "name"),
            plan: text(identity, "plan"),
            organization: text(identity, "organization"),
            account_id: text(identity, "account_id"),
            auth_method: text(identity, "auth_method"),
        },
        windows: items(value, "windows")
            .iter()
            .filter_map(window)
            .take(WINDOWS)
            .collect(),
        balances: items(value, "balances")
            .iter()
            .take(BALANCES)
            .map(|b| Balance {
                kind: text(b, "kind"),
                balance: text(b, "balance"),
                currency: text(b, "currency"),
            })
            .collect(),
        balance_available: value.get("balance_available").and_then(Value::as_bool),
        spend: spend(value),
        local_usage: local_usage(value),
        credits: value
            .get("credits")
            .filter(|c| c.as_object().is_some_and(|o| !o.is_empty()))
            .map(|c| Credits {
                balance: text(c, "balance"),
                unlimited: flag(c, "unlimited"),
            }),
        plan_bound: matches!(binding(value), Binding::Plan(_)),
        ..Usage::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rate_limited_sample_keeps_its_age_and_server_retry_time() {
        let sample = usage(
            &json!({"provider":"claude","status":"rate_limited","auth_status":"signed_in",
            "checked_at":100,"retry_at":300,"windows":[{"id":"five_hour","used_percent":42,"window_minutes":300}]}),
        );
        assert_eq!(sample.status, "rate_limited");
        assert_eq!(sample.auth_status, "signed_in");
        assert_eq!(sample.checked_at, Some(100.0));
        assert_eq!(sample.retry_at, Some(300.0));
        assert_eq!(sample.windows[0].used, 42.0);
    }

    #[test]
    fn iso_and_number_resets_become_seconds() {
        assert_eq!(parse_iso("2026-10-28T17:00:00+00:00"), Some(1793206800.0));
        assert_eq!(parse_iso("2026-10-28T20:00:00+03:00"), Some(1793206800.0));
        assert_eq!(parse_iso("2026-10-28T17:00:00.250Z"), Some(1793206800.25));
        assert_eq!(parse_iso("2026-11-04T09:30:00-0130"), Some(1793790000.0));
        assert_eq!(parse_iso("2024-02-29T00:00:00Z"), Some(1709164800.0));
        assert_eq!(parse_iso("1970-01-01T00:00:00"), Some(0.0));
        for bad in [
            "",
            "tomorrow",
            "2026-02-30T00:00:00Z",
            "2026-13-01T00:00:00Z",
            "2026-10-28T24:00:00Z",
            "2026-10-28T17:00:00+5",
            "2026-10-28T17:00:00.Z",
            "2026-10-28T17:00:00 UTC",
        ] {
            assert_eq!(parse_iso(bad), None, "{bad:?}");
        }
        assert_eq!(reset_seconds(Some(&json!(1793206800))), Some(1793206800.0));
        assert_eq!(
            reset_seconds(Some(&json!("2026-10-28T17:00:00Z"))),
            Some(1793206800.0)
        );
        assert_eq!(reset_seconds(Some(&json!(null))), None);
        assert_eq!(reset_seconds(Some(&json!(true))), None);
        assert_eq!(reset_seconds(None), None);
    }

    // Review Focus 3: ISO, null and unlengthed resets keep their labels, and no NaN reaches the view.
    #[test]
    fn windows_keep_iso_null_and_unlengthed_resets() {
        let reply = json!({"status": "ok", "provider": "kimi", "checked_at": 1793000000, "windows": [
        {"id": "limit_5h", "label": "", "used_percent": 34.5, "window_minutes": 300, "resets_at": "2026-10-28T17:00:00Z"},
        {"id": "limit_7d", "label": "", "used_percent": 12, "window_minutes": 10080.0, "resets_at": null},
        {"id": "limit_month_total", "label": "Monthly", "used_percent": 50, "window_minutes": null, "resets_at": 1793206800},
        {"id": "broken", "used_percent": "lots"}],
        "balances": [{"kind": "Topped up", "balance": "18.40", "currency": "USD"}], "credits": {"balance": "3", "unlimited": false}});
        let u = usage(&reply);
        assert_eq!(
            u.windows.len(),
            3,
            "a window without a numeric share is left out"
        );
        assert_eq!(
            u.windows[0],
            Window {
                id: "limit_5h".into(),
                label: String::new(),
                used: 34.5,
                minutes: Some(300),
                resets_at: Some(1793206800.0)
            }
        );
        assert_eq!(
            (u.windows[1].minutes, u.windows[1].resets_at),
            (Some(10080), None)
        );
        assert_eq!(
            (
                u.windows[2].label.as_str(),
                u.windows[2].minutes,
                u.windows[2].resets_at
            ),
            ("Monthly", None, Some(1793206800.0))
        );
        assert!(u.windows.iter().all(|w| w.used.is_finite()));
        assert_eq!(
            u.balances,
            vec![Balance {
                kind: "Topped up".into(),
                balance: "18.40".into(),
                currency: "USD".into()
            }]
        );
        assert_eq!(
            u.credits,
            Some(Credits {
                balance: "3".into(),
                unlimited: false
            })
        );
        assert_eq!(u.checked_at, Some(1793000000.0));
        let value = serde_json::to_value(&u).unwrap();
        assert_eq!(value["windows"][1]["resets_at"], json!(null));
        assert_eq!(value["windows"][2]["minutes"], json!(null));
        assert_eq!(usage(&json!({"status": "ok", "credits": {}})).credits, None);
    }

    #[test]
    fn deepseek_spend_and_local_usage_are_kept_bounded() {
        let days: Vec<Value> = (0..40)
            .map(|i| json!({"day": format!("2026-10-{:02}", i % 28 + 1), "models": (0..12).map(|m| json!({"model": format!("m{m}"), "requests": 2, "cache_hit": 30.0, "cache_miss": 4, "output": 5})).collect::<Vec<_>>()}))
            .collect();
        let reply = json!({"status": "configured", "provider": "dsh",
            "spend": {"since": 1793000000, "today": "2026-11-10", "periods": [
                {"period": "today", "amounts": [{"currency": "USD", "spent": "0.14", "granted": "0.00"}], "top_up": false, "gap_from": null},
                {"period": "month", "amounts": [{"currency": "USD", "spent": "1.20", "granted": "0.10"}], "top_up": true, "gap_from": 1792990000},
                {"period": "year", "amounts": []}]},
            "local_usage": {"today": "2026-11-10", "partial": true, "days": days}});
        let u = usage(&reply);
        let spend = u.spend.unwrap();
        assert_eq!(spend.since, 1793000000.0);
        assert_eq!(spend.periods.len(), 2);
        assert_eq!(
            spend.periods[1],
            SpendPeriod {
                period: "month".into(),
                amounts: vec![SpendAmount {
                    currency: "USD".into(),
                    spent: "1.20".into(),
                    granted: "0.10".into()
                }],
                top_up: true,
                gap_from: Some(1792990000.0),
            }
        );
        let local = u.local_usage.unwrap();
        assert!(
            local.partial && local.reading,
            "an older hgs's partial means still reading"
        );
        assert_eq!(local.unreadable, 0);
        let unreadable = usage(&json!({"local_usage": {"today": "2026-11-10", "partial": true, "reading": false, "unreadable": 2, "days": []}}))
            .local_usage
            .unwrap();
        assert_eq!(
            (
                unreadable.partial,
                unreadable.reading,
                unreadable.unreadable
            ),
            (true, false, 2)
        );
        assert_eq!(local.days.len(), USAGE_DAYS);
        assert_eq!(local.days[0].models.len(), USAGE_MODELS);
        assert_eq!(
            local.days[0].models[0],
            ModelUsage {
                model: "m0".into(),
                requests: 2,
                cache_hit: 30,
                cache_miss: 4,
                output: 5
            }
        );
        let plain = usage(&json!({"status": "ok", "spend": "no", "local_usage": null}));
        assert_eq!((plain.spend, plain.local_usage), (None, None));
        assert_eq!(
            usage(&json!({"spend": {"today": "2026-11-10"}})).spend,
            None,
            "a summary without its coverage start says nothing"
        );
    }

    #[test]
    fn deepseek_api_key_balance_keeps_its_availability() {
        let reply = json!({"status": "configured", "provider": "dsh", "windows": [],
            "identity": {"auth_method": "API key", "account_id": "api-key:abc"},
            "balances": [{"kind": "Total", "balance": "6.20", "currency": "USD"},
                         {"kind": "Topped up", "balance": "6.20", "currency": "USD"},
                         {"kind": "Granted", "balance": "0.00", "currency": "USD"}],
            "balance_available": false});
        let u = usage(&reply);
        assert_eq!(u.status, "configured");
        assert_eq!(u.balances.len(), 3);
        assert_eq!(u.balance_available, Some(false));
        let value = serde_json::to_value(&u).unwrap();
        assert_eq!(value["balance_available"], json!(false));
        // Older peers and other providers report nothing: no claim either way.
        assert_eq!(usage(&json!({"status": "ok"})).balance_available, None);
        assert_eq!(
            usage(&json!({"status": "ok", "balance_available": "no"})).balance_available,
            None
        );
        assert_eq!(
            serde_json::to_value(usage(&json!({"status": "ok"}))).unwrap()["balance_available"],
            json!(null)
        );
    }

    #[test]
    fn binding_reads_three_states_and_flags_the_usage_without_sending_it() {
        let marker = json!({"source": "zai", "credential": "7777aaaa3333ffff"});
        assert!(matches!(
            binding(&json!({"usage_binding": marker})),
            Binding::Plan(_)
        ));
        assert!(matches!(
            binding(&json!({"usage_binding": null})),
            Binding::Unknown
        ));
        assert!(matches!(
            binding(&json!({"usage_binding": "zai"})),
            Binding::None
        ));
        assert!(matches!(binding(&json!({})), Binding::None));
        let bound = usage(&json!({"status": "unavailable", "usage_binding": marker}));
        assert!(bound.plan_bound);
        assert!(!serde_json::to_string(&bound)
            .unwrap()
            .contains("7777aaaa3333ffff"));
        assert!(!usage(&json!({"status": "ok"})).plan_bound);
    }

    #[test]
    fn plan_bound_is_not_serialized() {
        let bound = Usage {
            plan_bound: true,
            status: "ok".into(),
            ..Usage::default()
        };
        let json = serde_json::to_string(&bound).unwrap();
        assert!(!json.contains("plan_bound"), "{json}");
        assert!(serde_json::to_value(&bound)
            .unwrap()
            .get("plan_bound")
            .is_none());
        assert!(
            json.contains(r#""status":"ok""#),
            "the other fields still are"
        );
    }

    #[test]
    fn the_same_plan_marker_leaves_out_the_plan_name_and_no_other_field() {
        let marker = json!({"source": "zai", "credential": "7777aaaa3333ffff"});
        let reply = |marker: Option<Value>, identity: Value| {
            let mut reply =
                json!({"provider": "claude", "auth_status": "signed_in", "identity": identity});
            if let Some(marker) = marker {
                reply["usage_binding"] = marker;
            }
            reply
        };
        let plan = json!({"email": "person@example.test", "plan": "GLM Coding Plan Max", "auth_method": "oauth"});
        let tier = json!({"email": "person@example.test", "plan": "max", "auth_method": "oauth"});
        let retained = reply(Some(marker.clone()), plan.clone());
        // Under the same marker only the plan name differs: no change of account.
        assert!(!changed_claude_account(
            &retained,
            &reply(Some(marker.clone()), tier.clone())
        ));
        // Every other field is compared as before.
        for (field, value) in [
            ("email", "other@example.test"),
            ("organization", "Another"),
            ("organization_id", "org-2"),
            ("auth_method", "claude.ai"),
        ] {
            let mut other = reply(Some(marker.clone()), tier.clone());
            other["identity"][field] = json!(value);
            assert!(changed_claude_account(&retained, &other), "{field}");
        }
        // Without a marker on either side the plan name counts, as before.
        let unbound = |identity: Value| reply(None, identity);
        assert!(changed_claude_account(
            &unbound(plan.clone()),
            &unbound(json!({"email": "person@example.test", "plan": "pro"}))
        ));
        assert!(changed_claude_account(&retained, &unbound(tier.clone())));
        assert!(changed_claude_account(
            &unbound(plan),
            &reply(Some(marker), tier)
        ));
    }
}
