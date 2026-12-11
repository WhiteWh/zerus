//! An opt-in quota reserve for Zerus background dispatch.
use super::*;
use std::io::Read;

const FILE: &str = "automatic-usage-budgets.json";
const MAX_AGE_SECONDS: f64 = 900.0;
const UNKNOWN: &str = "Refresh account usage to release the automatic quota hold";

fn load(config: &Config) -> Result<BTreeMap<String, u8>> {
    let path = config.dir.join(FILE);
    let mut options = fs::OpenOptions::new();
    options.read(true);
    let file = match platform::no_follow(&mut options).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error.into()),
    };
    if !file.metadata()?.is_file() {
        return Err(Error::new(
            1,
            "Automatic quota policy must be a regular file",
        ));
    }
    let mut bytes = Vec::new();
    file.take(65_537).read_to_end(&mut bytes)?;
    if bytes.len() > 65_536 {
        return Err(Error::new(1, "Automatic quota policy exceeds 64 KiB"));
    }
    let policy: BTreeMap<String, u8> = serde_json::from_slice(&bytes)
        .map_err(|_| Error::new(1, "Invalid automatic quota policy"))?;
    if policy.values().any(|value| !(1..=100).contains(value)) {
        return Err(Error::new(
            1,
            "Automatic quota thresholds must be between 1 and 100",
        ));
    }
    Ok(policy)
}

pub(super) fn configure(config: &Config, args: &[String], dry: bool) -> Result<Value> {
    let account = args.get(1).map(String::as_str).unwrap_or("");
    lookup(config, account)?;
    let value = match &args[2..] {
        [] => {
            return Ok(json!({"account_id":account,"max_used_percent":load(config)?.get(account)}))
        }
        [option] if option == "--off" => None,
        [option, value] if option == "--max-used" => Some(
            value
                .parse::<u8>()
                .ok()
                .filter(|n| (1..=100).contains(n))
                .ok_or_else(|| Error::new(2, "Choose a percent between 1 and 100"))?,
        ),
        _ => {
            return Err(Error::new(
                2,
                "Use hgs account automatic-budget ID [--max-used PERCENT|--off]",
            ))
        }
    };
    let _lock = locked(config)?;
    let mut policy = load(config)?;
    if let Some(value) = value {
        policy.insert(account.to_owned(), value);
    } else {
        policy.remove(account);
    }
    if !dry {
        let mut file = tempfile::NamedTempFile::new_in(&config.dir)?;
        platform::make_private(file.as_file())?;
        serde_json::to_writer_pretty(&mut file, &policy)
            .map_err(|_| Error::new(1, "Cannot encode automatic quota policy"))?;
        file.as_file().sync_all()?;
        platform::persist(file, config.dir.join(FILE))
            .map_err(|error| Error::new(1, error.to_string()))?;
        platform::sync_dir(&config.dir)?;
    }
    Ok(json!({"account_id":account,"max_used_percent":value}))
}

/// Uses only the credential-validated account cache. A background decision
/// must neither start an account probe nor consume a model request.
pub(crate) fn hold(record: &Value, now: f64) -> Option<String> {
    if record["account_id"].as_str().is_none_or(str::is_empty) {
        return None;
    }
    let checked = (|| -> Result<Option<String>> {
        let config = Config::load()?;
        let account = record["account_id"].as_str().unwrap();
        let Some(max_used) = load(&config)?.get(account).copied() else {
            return Ok(None);
        };
        let (profile, home, _) = lookup(&config, account)?;
        let recorded_home = record["agent_home"]
            .as_str()
            .filter(|home| !home.is_empty())
            .or_else(|| {
                record["account_home"]
                    .as_str()
                    .filter(|home| !home.is_empty())
            });
        if record["agent"] != profile.provider
            || recorded_home.is_none_or(|recorded| Path::new(recorded) != home)
        {
            return Ok(Some(UNKNOWN.into()));
        }
        let (usage, _, _) =
            inspection::catalog_snapshot(&config, account, &profile.provider, &home);
        Ok(reason(&usage, now, max_used))
    })();
    checked.unwrap_or_else(|_| Some("Automatic quota policy is unavailable".into()))
}

fn reason(usage: &Value, now: f64, threshold: u8) -> Option<String> {
    let checked_at = usage["checked_at"].as_f64().unwrap_or(0.0);
    if usage["status"] != "ok" || !(0.0..=MAX_AGE_SECONDS).contains(&(now - checked_at)) {
        return Some(UNKNOWN.into());
    }
    let mut verified = false;
    for window in usage["windows"].as_array().into_iter().flatten() {
        let (Some(used), Some(reset)) = (
            window["used_percent"].as_f64(),
            window["resets_at"].as_f64(),
        ) else {
            continue;
        };
        if !(0.0..=100.0).contains(&used) || reset <= now {
            continue;
        }
        verified = true;
        if used >= f64::from(threshold) {
            return Some(format!("Automatic quota reserve at {threshold}% used"));
        }
    }
    (!verified).then(|| UNKNOWN.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threshold_uses_fresh_unexpired_windows_and_never_treats_unknown_as_empty() {
        let mut usage = json!({"status":"ok","checked_at":1000,
            "windows":[{"used_percent":84,"resets_at":4000}]});
        assert_eq!(reason(&usage, 1010.0, 85), None);
        usage["windows"][0]["used_percent"] = json!(85);
        assert!(reason(&usage, 1010.0, 85).unwrap().contains("85%"));
        assert_eq!(reason(&usage, 1910.0, 85).as_deref(), Some(UNKNOWN));
        usage["checked_at"] = json!(3999);
        assert_eq!(reason(&usage, 4000.0, 85).as_deref(), Some(UNKNOWN));
    }
}
