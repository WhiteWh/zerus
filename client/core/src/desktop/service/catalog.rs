//! Bounded display-only catalog reads. Revisions stay exact decimal strings on the wire.
use super::{valid_computer, CATALOG_ROWS};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const CHANGES_ABI: &str = "desktop-catalog-changes-v1";
pub const CHANGES_HELP: &str = "Desktop catalog changes ABI: desktop-catalog-changes-v1";
pub const RELAY_ABI: &str = "desktop-catalog-relay-v1";
pub const RELAY_HELP: &str = "Desktop catalog relay ABI: desktop-catalog-relay-v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Revision(u64);
impl TryFrom<String> for Revision {
    type Error = &'static str;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        let number = value
            .parse::<u64>()
            .map_err(|_| "invalid_catalog_revision")?;
        if number > i64::MAX as u64 || number.to_string() != value {
            return Err("invalid_catalog_revision");
        }
        Ok(Self(number))
    }
}
impl From<Revision> for String {
    fn from(value: Revision) -> Self {
        value.0.to_string()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct CatalogIdentity {
    pub incarnation: u64,
    pub generation: u64,
    pub projection: Option<String>,
}
impl CatalogIdentity {
    pub fn valid(&self) -> bool {
        self.projection.as_ref().is_none_or(|p| {
            p.len() == 32
                && p.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
    }
}

#[derive(Debug, Deserialize)]
pub struct CatalogItem {
    pub key: String,
    pub row: Value,
}

#[derive(Debug, Deserialize)]
pub struct CatalogPage {
    #[serde(flatten)]
    pub identity: CatalogIdentity,
    pub start_revision: Option<Revision>,
    pub revision: Option<Revision>,
    pub online: bool,
    pub last_known: bool,
    pub stale: bool,
    pub complete: bool,
    #[serde(default)]
    pub loading: bool,
    pub items: Vec<CatalogItem>,
    #[serde(default)]
    pub preview: Vec<CatalogItem>,
    pub next_cursor: Option<String>,
}
fn envelope(value: &Value, request: &str, epoch: &str, computer: &str) -> bool {
    value["request_id"] == request
        && zerus_desktop_migration::canonical_uuid(request)
        && value["abi"] == "desktop-catalog-v1"
        && value["changes_abi"] == CHANGES_ABI
        && value["accepted"] == true
        && value["durable"] == false
        && value["epoch"] == epoch
        && zerus_desktop_migration::canonical_uuid(epoch)
        && value["computer"] == computer
        && valid_computer(computer)
        && value["display_only"] == true
        && value["authority"] == false
        && value.get("next_cursor").is_some_and(|v| {
            v.is_null()
                || v.as_str()
                    .is_some_and(zerus_desktop_migration::canonical_uuid)
        })
}
fn key_valid(key: &str) -> bool {
    !key.is_empty() && key.len() <= 4096
}
impl CatalogPage {
    pub fn checked(
        value: Value,
        request: &str,
        epoch: &str,
        computer: &str,
    ) -> Result<Self, &'static str> {
        if !envelope(&value, request, epoch, computer) {
            return Err("invalid_catalog_page");
        }
        let page: Self = serde_json::from_value(value).map_err(|_| "invalid_catalog_page")?;
        if page.loading {
            let mut keys = std::collections::BTreeSet::new();
            if !page.last_known
                || !page.preview.is_empty()
                || page.complete
                || page.stale
                || page.identity.projection.is_some()
                || page.revision.is_some()
                || page.start_revision.is_some()
                || !page.online
                || page.items.len() > CATALOG_ROWS
                || page.items.iter().any(|i| {
                    !keys.insert(&i.key)
                        || zerus_watch_protocol::catalog_key(&i.row).as_ref() != Some(&i.key)
                })
            {
                return Err("invalid_catalog_prefix");
            }
        }
        if !page.preview.is_empty() {
            let mut keys = std::collections::BTreeSet::new();
            if !page.online
                || !page.last_known
                || page.stale
                || page.complete
                || page.identity.projection.is_some()
                || page.start_revision.is_some()
                || page.revision.is_some()
                || page.next_cursor.is_some()
                || !page.items.is_empty()
                || page.preview.len() > zerus_watch_protocol::PREVIEW_ROWS
                || page.preview.iter().any(|i| {
                    !keys.insert(&i.key)
                        || !key_valid(&i.key)
                        || zerus_watch_protocol::preview_key(&i.row).as_ref() != Some(&i.key)
                })
            {
                return Err("invalid_catalog_preview");
            }
        }
        if !page.identity.valid()
            || page.items.len() > CATALOG_ROWS
            || page
                .items
                .iter()
                .any(|i| !key_valid(&i.key) || !i.row.is_object())
            || page.start_revision.is_some_and(|start| {
                !page.online
                    || page.identity.projection.is_none()
                    || page.revision.is_none_or(|r| r < start)
            })
            || (page.complete
                && (!page.online || page.last_known || page.stale || page.start_revision.is_none()))
        {
            return Err("invalid_catalog_page");
        }
        Ok(page)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ChangeItem {
    pub op: String,
    pub revision: Revision,
    pub key: String,
    pub row: Option<Value>,
    /// A removal's native reason, from services that journal it; older
    /// services omit it. Only removals use it, as `Change::Remove` reads it.
    #[serde(default)]
    pub reason: Option<String>,
}
#[derive(Debug, Deserialize)]
pub struct ChangePage {
    #[serde(flatten)]
    pub identity: CatalogIdentity,
    pub since_revision: Revision,
    pub through_revision: Revision,
    pub revision: Revision,
    pub online: bool,
    pub last_known: bool,
    pub stale: bool,
    pub complete: bool,
    pub items: Vec<ChangeItem>,
    pub next_cursor: Option<String>,
}
impl ChangePage {
    pub fn checked(
        value: Value,
        request: &str,
        epoch: &str,
        computer: &str,
    ) -> Result<Self, &'static str> {
        if !envelope(&value, request, epoch, computer) {
            return Err("catalog_changes_reset");
        }
        let page: Self = serde_json::from_value(value).map_err(|_| "invalid_catalog_changes")?;
        if !page.identity.valid()
            || page.identity.projection.is_none()
            || !page.online
            || page.last_known
            || !page.complete
            || page.since_revision > page.through_revision
            || page.revision < page.through_revision
            || page.stale != (page.revision > page.through_revision)
            || page.items.len() > CATALOG_ROWS
            || page.items.iter().any(|i| {
                !key_valid(&i.key)
                    || i.revision <= page.since_revision
                    || i.revision > page.through_revision
                    || match i.op.as_str() {
                        "upsert" => i.row.as_ref().is_none_or(|r| !r.is_object()),
                        "remove" => i.row.is_some(),
                        _ => true,
                    }
            })
        {
            return Err("invalid_catalog_changes");
        }
        Ok(page)
    }
}

/// Only affects which rows arrive first. The client owns local marks, draft
/// visibility, project membership, manual ordering and action eligibility.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct CatalogWindow {
    pub filter: WindowFilter,
    pub query: String,
    pub accounts: Vec<String>,
    pub folder: Option<WindowFolder>,
    /// Ranked names from the local project layout, scoped to this computer.
    pub names: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WindowFilter {
    #[default]
    All,
    Attention,
    Active,
    Paused,
    Archived,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WindowFolder {
    pub computer: String,
    pub path: String,
    pub checkout: bool,
    pub style: crate::paths::Style,
}

impl CatalogWindow {
    pub fn valid(&self) -> bool {
        let text = |s: &str, max| s.len() <= max && !s.chars().any(char::is_control);
        text(&self.query, 512)
            && self.accounts.len() <= 64
            && self.accounts.iter().all(|s| !s.is_empty() && text(s, 4096))
            && self.names.len() <= 48
            && self.names.iter().all(|s| !s.is_empty() && text(s, 1024))
            && self
                .folder
                .as_ref()
                .is_none_or(|f| text(&f.computer, 255) && !f.path.is_empty() && text(&f.path, 4096))
    }
}
