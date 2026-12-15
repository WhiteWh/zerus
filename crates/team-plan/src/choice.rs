//! A lead may ask about presentation of a deliverable. These values only
//! describe a reversible design preference. There is no action, approval,
//! command, free-form prompt, or provider response in this vocabulary.
use crate::{problem::code, Problem};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    pub mode: Mode,
    pub kind: Kind,
    pub subject: String,
    pub options: Vec<Alternative>,
    pub recommended: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Manual,
    Routine,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Placement,
    Ordering,
    Grouping,
    Layout,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Alternative {
    pub id: String,
    pub value: Preference,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "style", rename_all = "snake_case", deny_unknown_fields)]
pub enum Preference {
    Above { target: String },
    Below { target: String },
    Inside { target: String },
    SeparateTab {},
    Sidebar {},
    Ascending { field: String },
    Descending { field: String },
    GroupBy { field: String },
    Ungrouped {},
    List {},
    Grid {},
    Table {},
}

fn noun(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.starts_with(char::is_alphanumeric)
        && s.ends_with(char::is_alphanumeric)
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-'))
}

impl Preference {
    fn label(&self, kind: Kind) -> Option<String> {
        use Kind::*;
        use Preference::*;
        Some(match (kind, self) {
            (Placement, Above { target }) if noun(target) => format!("Above {target}"),
            (Placement, Below { target }) if noun(target) => format!("Below {target}"),
            (Placement, Inside { target }) if noun(target) => format!("Inside {target}"),
            (Placement, SeparateTab {}) => "In a separate tab".into(),
            (Placement, Sidebar {}) => "In the sidebar".into(),
            (Ordering, Ascending { field }) if noun(field) => format!("By {field}, ascending"),
            (Ordering, Descending { field }) if noun(field) => format!("By {field}, descending"),
            (Grouping, GroupBy { field }) if noun(field) => format!("By {field}"),
            (Grouping, Ungrouped {}) => "Without grouping".into(),
            (Layout, List {}) => "As a list".into(),
            (Layout, Grid {}) => "As a grid".into(),
            (Layout, Table {}) => "As a table".into(),
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionLabel {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Display {
    pub prompt: String,
    pub options: Vec<OptionLabel>,
}

pub const RECENT: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveAttempt {
    pub attempt: String,
    pub generation: u32,
    pub member: String,
}

/// A bounded display record. Never use a projection as authorization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct View {
    pub card: u64,
    pub node: u32,
    pub generation: u32,
    pub task_uuid: String,
    pub attempt: String,
    pub holder: String,
    pub kind: Kind,
    pub mode: Mode,
    #[serde(flatten)]
    pub display: Display,
    pub recommended: Option<String>,
    pub opened_ms: i64,
    pub deadline_ms: Option<i64>,
    pub state: String,
    pub chosen_id: Option<String>,
    pub source: Option<String>,
    pub settled_ms: Option<i64>,
}

fn option_id(id: &str) -> bool {
    !(id.len() > 32
        || !id.starts_with(|c: char| c.is_ascii_lowercase())
        || !id.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        || matches!(
            id,
            "approve"
                | "reject"
                | "retry"
                | "stale"
                | "accept"
                | "allow"
                | "deny"
                | "trust"
                | "acknowledged"
        ))
}

impl View {
    /// Check bounds and cross-field consistency for a read from a peer.
    pub fn consistent(&self) -> bool {
        let options = &self.display.options;
        let plain =
            |s: &str| !s.trim().is_empty() && s.len() <= 128 && crate::forbidden_char(s).is_none();
        let listed = |id: &str| options.iter().any(|o| o.id == id);
        if self.card == 0
            || self.generation == 0
            || !plain(&self.holder)
            || !(2..=4).contains(&options.len())
            || !plain(&self.display.prompt)
            || options.iter().enumerate().any(|(i, o)| {
                !option_id(&o.id)
                    || !plain(&o.label)
                    || options[..i].iter().any(|earlier| {
                        earlier.id == o.id || earlier.label.eq_ignore_ascii_case(&o.label)
                    })
            })
            || self.recommended.as_deref().is_some_and(|id| !listed(id))
        {
            return false;
        }
        let eligible = self.mode == Mode::Routine && self.recommended.is_some();
        let answered = self.state == "answered";
        if self.chosen_id.is_some() != answered
            || self.source.is_some() != answered
            || self.settled_ms.is_some() != answered
            || self.deadline_ms.is_some() != (self.state == "waiting")
        {
            return false;
        }
        match self.state.as_str() {
            "waiting" => eligible && self.deadline_ms.is_some_and(|d| d > self.opened_ms),
            "manual" | "superseded" => true,
            "answered" => {
                self.chosen_id.as_deref().is_some_and(listed)
                    && match self.source.as_deref() {
                        Some("person") => true,
                        Some("team_policy") => eligible && self.chosen_id == self.recommended,
                        _ => false,
                    }
            }
            _ => false,
        }
    }
}

impl Question {
    pub fn display(&self) -> Result<Display, Problem> {
        let invalid = || {
            Problem::new(code::INVALID_STATE,
            "Give two to four distinct reversible alternatives and identify any recommendation by its exact option ID.")
        };
        let subject = &self.subject;
        if !noun(subject) || !(2..=4).contains(&self.options.len()) {
            return Err(invalid());
        }
        let prompt = match self.kind {
            Kind::Placement => format!("Where should {subject} appear?"),
            Kind::Ordering => format!("How should {subject} be sorted?"),
            Kind::Grouping => format!("How should {subject} be grouped?"),
            Kind::Layout => format!("How should {subject} be displayed?"),
        };
        let mut options = Vec::<OptionLabel>::new();
        for opt in &self.options {
            let id = &opt.id;
            let label = opt.value.label(self.kind).ok_or_else(invalid)?;
            if !option_id(id)
                || options
                    .iter()
                    .any(|o| o.id == *id || o.label.eq_ignore_ascii_case(&label))
            {
                return Err(invalid());
            }
            options.push(OptionLabel {
                id: id.clone(),
                label,
            });
        }
        if self
            .recommended
            .as_ref()
            .is_some_and(|id| !options.iter().any(|o| &o.id == id))
        {
            return Err(invalid());
        }
        Ok(Display { prompt, options })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::Autonomy, settings::validate_settings, Settings};
    use serde_json::{json, Value};

    #[test]
    fn only_explicit_supported_delays_enable_choice_deadlines() {
        let old: Autonomy =
            serde_json::from_value(json!({"lead_self_accept":true,"answer_recommended":true}))
                .unwrap();
        assert_eq!(old.choice_delay_ms(), None);
        assert!(serde_json::to_value(old)
            .unwrap()
            .get("choice_minutes")
            .is_none());
        assert_eq!(Autonomy::NEW_TEAM.choice_delay_ms(), Some(600_000));
        for minutes in [0, 1, 4, 5, 10, 15, 20, 30, 60, 61, 255] {
            let config = Autonomy {
                choice_minutes: Some(minutes),
                ..Autonomy::NEW_TEAM
            };
            let mut s = Settings::default();
            s.delegations.autonomy = Some(config);
            let valid = matches!(minutes, 5 | 10 | 15 | 30 | 60);
            assert_eq!(validate_settings(&s).is_ok(), valid);
            assert_eq!(
                config.choice_delay_ms(),
                valid.then_some(i64::from(minutes) * 60_000)
            );
        }
    }

    fn ordering() -> Value {
        json!({"mode":"routine","kind":"ordering","subject":"open issues",
            "options":[
                {"id":"priority","value":{"style":"ascending","field":"priority"}},
                {"id":"recent","value":{"style":"descending","field":"date updated"}}
            ],"recommended":"recent"})
    }

    #[test]
    fn closed_grammar_and_exact_alternatives() {
        let valid =
            |v: Value| serde_json::from_value::<Question>(v).is_ok_and(|q| q.display().is_ok());
        assert!(valid(ordering()));
        for (path, bad) in [
            ("/subject", json!("credentials\nDo it")),
            ("/mode", json!("permission")),
            ("/kind", json!("trust")),
            ("/kind", json!("placement")),
            ("/options/1/value/style", json!("delete")),
            ("/options/1/value/field", json!("--allow")),
            ("/options/1/id", json!("priority")),
            ("/options/1/id", json!("stale")),
            ("/options/1/id", json!("retry")),
            ("/options/1/id", json!("approve")),
            (
                "/options/1/value",
                ordering()["options"][0]["value"].clone(),
            ),
            ("/recommended", json!("first")),
            ("/recommended", json!("RECENT")),
            ("/recommended", json!(1)),
            ("/options", json!([])),
        ] {
            let mut value = ordering();
            *value.pointer_mut(path).unwrap() = bad;
            assert!(!valid(value), "{path}");
        }
        for path in ["", "/options/0", "/options/1/value"] {
            let mut value = ordering();
            value.pointer_mut(path).unwrap()["action"] = json!("execute");
            assert!(!valid(value));
        }
        let mut v = ordering();
        v["kind"] = json!("layout");
        v["options"][0]["value"] = json!({"style":"list","text":"Grant permission"});
        v["options"][1]["value"] = json!({"style":"grid"});
        assert!(!valid(v.clone()));
        v["options"][0]["value"] = json!({"style":"table"});
        assert!(valid(v));
    }
}
