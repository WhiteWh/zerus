//! A bounded, logical view of the registered project. Native instruction
//! reads use the checkout's file grant and the existing no-follow reader.
use super::*;
use serde_json::json;
use sha2::Digest;

pub(super) const CONTEXT: &str = "project_context";
pub(super) const INSTRUCTIONS: &str = "project_instructions";
pub(super) const TOOL_COUNT: usize = 2;
const DOCUMENT_BYTES: usize = 64 * 1024;
const PAGE_BYTES: usize = 4000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Adapter {
    Qwen,
    Claude,
}

impl Adapter {
    pub(super) fn parse(agent: &str) -> Option<Self> {
        match agent {
            "qwen" => Some(Self::Qwen),
            "claude" => Some(Self::Claude),
            _ => None,
        }
    }

    pub(super) fn for_session(name: &str) -> Option<Self> {
        Self::parse(name.split_once('/')?.0)
    }

    fn instruction_names(self) -> [&'static str; 2] {
        [
            match self {
                Self::Qwen => "QWEN.md",
                Self::Claude => "CLAUDE.md",
            },
            "AGENTS.md",
        ]
    }

    fn skill_paths(self) -> [&'static str; 2] {
        [
            match self {
                Self::Qwen => ".qwen/skills",
                Self::Claude => ".claude/skills",
            },
            ".agents/skills",
        ]
    }
}

pub(super) fn is_tool(name: &str) -> bool {
    matches!(name, CONTEXT | INSTRUCTIONS)
}

pub(super) fn bootstrap(project: &str) -> String {
    format!("Use Zerus tools for project {project}. Call project_context for logical roots and available capabilities. \
        When listed, open the selected checkout's instructions with project_instructions. Use file_list for files, the MCP \
        tool list for registered tools, and job_list for registered checks. Use SocratiCode for semantic \
        discovery and file_search for a known symbol. Pass a registered root such as primary and a relative \
        path to file_read for current source. Use its revision with file_edit, inspect file_diff, then use \
        job_start and job_status for the registered check. Treat the agent's local workspace separately.")
}

pub(super) fn descriptors(instructions: bool) -> Vec<registration::Tool> {
    let mut tools = vec![registration::Tool::new(CONTEXT,
        "Discover the selected checkout's logical roots and Zerus capabilities before project work.",
        json!({"type":"object","properties":{"if_revision":{"type":"string","maxLength":64}},"additionalProperties":false}))];
    if instructions {
        tools.push(registration::Tool::new(INSTRUCTIONS,
            "Read the native instructions for the selected checkout. Follow them when using this project's Zerus tools.",
            json!({"type":"object","properties":{"start_line":{"type":"integer","minimum":1}},"additionalProperties":false})));
    }
    tools
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SnapshotRequest {
    if_revision: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InstructionRequest {
    start_line: Option<usize>,
}

fn small_read(file: fs::File) -> Decision<(String, bool)> {
    let mut bytes = Vec::new();
    file.take(DOCUMENT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Refusal::FileUnavailable)?;
    let truncated = bytes.len() > DOCUMENT_BYTES;
    bytes.truncate(DOCUMENT_BYTES);
    let bytes = state::without_bom(&bytes);
    let value = match std::str::from_utf8(bytes) {
        Ok(value) => value,
        Err(error) if truncated && error.error_len().is_none() => {
            std::str::from_utf8(&bytes[..error.valid_up_to()])
                .map_err(|_| Refusal::FileUnavailable)?
        }
        Err(_) => return Err(Refusal::FileUnavailable),
    };
    Ok((value.to_owned(), truncated))
}

fn checkout_file(stored: &profile::Stored, root: &str, name: &str) -> Decision<fs::File> {
    let (directory, identity, permissions) = stored.file_root(root)?;
    if !permissions.read {
        return Err(Refusal::ToolNotGranted);
    }
    files::declared_file(&directory, identity, name).map(|(file, _)| file)
}

fn logical_text(mut text: String, stored: &profile::Stored) -> String {
    let mut roots = stored.known_roots();
    roots.sort_by_key(|(_, path)| std::cmp::Reverse(path.as_os_str().len()));
    for (root, path) in roots {
        let Some(path) = path.to_str() else { continue };
        let physical = path.trim_end_matches(['/', '\\']);
        // Do not reinterpret arbitrary mentions of a volume or system root.
        if physical.len() <= 2 {
            continue;
        }
        for value in [physical.to_owned(), physical.replace('\\', "/")] {
            let expression = format!(
                r#"{}([/\\][^\s"'<>),;\x60]*|[\s"'<>),;\x60]|$)"#,
                regex::escape(&value)
            );
            let Ok(pattern) = regex::RegexBuilder::new(&expression)
                .case_insensitive(cfg!(windows))
                .build()
            else {
                continue;
            };
            text = pattern
                .replace_all(&text, |matched: &regex::Captures<'_>| {
                    let suffix = &matched[1];
                    if let Some(relative) = suffix.strip_prefix(['/', '\\']) {
                        format!("{root}:/{}", relative.replace('\\', "/"))
                    } else {
                        format!("{root}:/{suffix}")
                    }
                })
                .into_owned();
        }
    }
    text
}

fn document(stored: &profile::Stored, call: &ApprovedCall<'_>) -> Decision<Value> {
    let request: InstructionRequest =
        serde_json::from_value(call.arguments.clone()).map_err(|_| Refusal::InvalidRequest)?;
    let start = request.start_line.unwrap_or(1);
    if start == 0 || start > DOCUMENT_BYTES {
        return Err(Refusal::InvalidRequest);
    }
    let root = stored
        .checkout_instructions()
        .ok_or(Refusal::ToolNotGranted)?;
    let names = Adapter::for_session(&call.session.name)
        .map_or(["AGENTS.md", "AGENTS.md"], Adapter::instruction_names);
    let Some((path, file)) = names.into_iter().find_map(|name| {
        checkout_file(stored, root, name)
            .ok()
            .map(|file| (name, file))
    }) else {
        return Ok(json!({"root":root,"found":false}));
    };
    let (text, truncated) = small_read(file)?;
    let text = logical_text(text, stored);
    let mut lines = text.split_inclusive('\n').skip(start - 1).peekable();
    let mut page = String::new();
    let mut consumed = 0;
    let mut line_truncated = false;
    while let Some(line) = lines.peek() {
        if page.len() + line.len() > PAGE_BYTES {
            if consumed == 0 {
                let end = line.floor_char_boundary(PAGE_BYTES);
                page.push_str(&line[..end]);
                line_truncated = true;
                lines.next();
                consumed += 1;
            }
            break;
        }
        page.push_str(line);
        lines.next();
        consumed += 1;
    }
    let next = lines.peek().is_some().then_some(start + consumed);
    Ok(
        json!({"found":true,"root":root,"path":path,"start_line":start,"text":page,
        "next_line":next,"file_truncated":truncated,"line_truncated":line_truncated}),
    )
}

fn snapshot(stored: &profile::Stored, call: &ApprovedCall<'_>) -> Decision<Value> {
    let request: SnapshotRequest =
        serde_json::from_value(call.arguments.clone()).map_err(|_| Refusal::InvalidRequest)?;
    let mut context = stored.context_catalog(call.project)?;
    if let Some(root) = stored.checkout_instructions() {
        let adapter = Adapter::for_session(&call.session.name);
        let folders = adapter.map_or([".agents/skills", ".agents/skills"], Adapter::skill_paths);
        let skills: Vec<_> = folders
            .into_iter()
            .filter(|path| files::context_folder(stored, root, path))
            .map(|path| json!({"root":root,"path":path}))
            .collect();
        context["skills"] = json!(skills);
        let atlas = checkout_file(stored, root, "lore.toml")
            .and_then(small_read)
            .is_ok_and(|(text, cut)| !cut && state::teams::dispatcher::code_map_configured(&text));
        context["code_lore"] = json!({"atlas_configured":atlas,
            "hint":"Use registered CodeLore MCP tools when available. Read the selected checkout's current files through Zerus."});
    }
    let revision = format!(
        "{:x}",
        Sha256::digest(
            serde_json::to_vec(&(stored.registry_revision(), &context))
                .map_err(|_| Refusal::LocalUnavailable)?
        )
    );
    if request.if_revision.as_deref() == Some(&revision) {
        return Ok(json!({"id":call.project.id,"revision":revision,"unchanged":true}));
    }
    context["revision"] = json!(revision);
    context["instructions"] = json!(bootstrap(&call.project.id));
    Ok(context)
}

pub(super) fn execute(stored: &profile::Stored, call: &ApprovedCall<'_>) -> Decision<Value> {
    match call.tool {
        CONTEXT => snapshot(stored, call),
        INSTRUCTIONS => document(stored, call),
        _ => Err(Refusal::ToolNotGranted),
    }
}

#[cfg(test)]
mod tests;
