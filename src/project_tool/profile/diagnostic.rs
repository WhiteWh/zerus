//! Owner diagnostics contain schema labels and logical registration names.
//! Never serialize parser errors, input values, local paths, or peer records.
use super::*;
use serde_path_to_error::Segment;

#[derive(Debug, Serialize)]
pub(super) struct Diagnostic {
    pub(super) reason: Refusal,
    #[serde(skip_serializing_if = "Option::is_none")]
    field: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    collection: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    registration: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    limit_bytes: Option<u64>,
}

impl From<Refusal> for Diagnostic {
    fn from(reason: Refusal) -> Self {
        Self { reason, field: None, collection: None, registration: None, limit_bytes: None }
    }
}

impl Diagnostic {
    pub(super) fn field(mut self, field: &'static str) -> Self {
        self.field.get_or_insert(field);
        self
    }

    pub(super) fn member(mut self, collection: &'static str, name: &str) -> Self {
        if self.collection.is_none() {
            self.collection = Some(collection);
            self.registration = registration::valid_name(name).then(|| name.to_owned());
        }
        self
    }

    pub(super) fn limit(field: &'static str) -> Self {
        Self { limit_bytes: Some(MAX_CONFIGURATION), ..Self::from(Refusal::RequestTooLarge).field(field) }
    }
}

pub(super) fn parse<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, Diagnostic> {
    serde_path_to_error::deserialize(value).map_err(|error| {
        let mut diagnostic = Diagnostic::from(Refusal::InvalidRequest);
        let mut path = error.path().iter().filter_map(|segment| match segment {
            Segment::Map { key } => Some(key.as_str()),
            _ => None,
        }).peekable();
        if path.peek() == Some(&"action") {
            path.next();
        }
        if path.peek() == Some(&"profile") {
            path.next();
        }
        let first = path.next();
        if let Some(collection) = match first {
            Some("mcp") => Some("mcp"),
            Some("cli") => Some("cli"),
            Some("applications") => Some("applications"),
            Some("extra_roots" | "file_access") => Some("file_access"),
            _ => None,
        } {
            if let Some(name) = path.next() {
                diagnostic = diagnostic.member(collection, name);
            }
            return diagnostic.field(path.next().and_then(known_field).unwrap_or("definition"));
        }
        diagnostic.field(first.and_then(known_field).unwrap_or("definition"))
    })
}

fn known_field(name: &str) -> Option<&'static str> {
    [
        "action", "binding", "checkout", "project_id", "primary_root", "root", "definition",
        "transport", "disabled", "adapter", "overrides", "fixed_read", "executable", "script",
        "python", "timeout_seconds", "artifacts", "args", "env", "parameters", "process_name",
        "probe", "mode", "startup_seconds", "actions", "desktop_sid", "revision", "name",
        "peer", "session", "read", "write", "delete",
    ].into_iter().find(|field| *field == name)
}
