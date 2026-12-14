//! SocratiCode uses its normal MCP tools with the exact registered checkout.
use super::*;
use std::process::Command;

fn path_text(path: &Path) -> Decision<&str> {
    path.to_str().ok_or(Refusal::WrongProject)
}

pub(super) fn configure(command: &mut Command, root: &Path, workspace: Option<&str>) -> Decision<()> {
    // SocratiCode's default collection is keyed by its resolved checkout path.
    // Pin that value even if a user or repository normally shares a collection.
    let identity = workspace.unwrap_or(path_text(root)?);
    let id = hex(&Sha256::digest(identity.as_bytes())[..6]);
    command
        .env("SOCRATICODE_PROJECT_ID", id)
        .env("SOCRATICODE_BRANCH_AWARE", "false")
        .env("SOCRATICODE_AUTO_RESUME", "off")
        .env_remove("SOCRATICODE_LINKED_PROJECTS");
    Ok(())
}

pub(super) fn schema(name: &str, item: &mut Value) {
    if let Some(properties) = item["inputSchema"]
        .get_mut("properties")
        .and_then(Value::as_object_mut)
    {
        properties.remove("projectPath");
        properties.remove("includeLinked");
    }
    if let Some(required) = item["inputSchema"]
        .get_mut("required")
        .and_then(Value::as_array_mut)
    {
        required.retain(|field| field != "projectPath" && field != "includeLinked");
    }
    if name == "codebase_status" {
        let description = item["description"]
            .as_str()
            .unwrap_or("Check the semantic index.");
        item["description"] = json!(format!(
            "{description} Use Zerus file_search when the index is unavailable or catching up."
        ));
    }
}

pub(super) fn arguments(
    params: &mut Value,
    root: &Path,
    has_project_selector: bool,
) -> Decision<()> {
    if params.get("arguments").is_none() {
        params["arguments"] = json!({});
    }
    let args = params["arguments"]
        .as_object_mut()
        .ok_or(Refusal::InvalidRequest)?;
    if args.contains_key("projectPath") || args.contains_key("includeLinked") {
        return Err(Refusal::ArgumentsNotGranted);
    }
    if has_project_selector {
        args.insert("projectPath".into(), json!(path_text(root)?));
    }
    Ok(())
}

pub(super) fn result(name: &str, stored: &Stored, root: &str, value: &mut Value) {
    if name != "codebase_search" || value["isError"] == true {
        return;
    }
    let Some(content) = value["content"].as_array_mut() else {
        return;
    };
    static HEADER: OnceLock<regex::Regex> = OnceLock::new();
    let header = HEADER.get_or_init(|| {
        regex::Regex::new(
            r"^--- (.+) \(lines ([1-9][0-9]*)-([1-9][0-9]*)\) \[[^\]]+\] score: [0-9.]+ ---$",
        )
        .unwrap()
    });
    let mut locations = Vec::new();
    for text in content
        .iter()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block["text"].as_str())
    {
        for line in text.lines() {
            let Some(hit) = header.captures(line) else {
                continue;
            };
            let logical = hit[1].replace('\\', "/");
            let Ok(start) = hit[2].parse::<usize>() else {
                continue;
            };
            let Ok(end) = hit[3].parse::<usize>() else {
                continue;
            };
            if start > end || files::code_location(stored, root, &logical).is_err() {
                continue;
            }
            locations.push(json!({"root":root,"path":logical,"start_line":start,"line_count":(end-start+1).min(200)}));
            if locations.len() >= 50 {
                break;
            }
        }
        if locations.len() >= 50 {
            break;
        }
    }
    if !locations.is_empty() {
        content
            .push(json!({"type":"text","text":json!({"zerus_locations":locations}).to_string()}));
        if value.get("_meta").is_none_or(Value::is_object) {
            value["_meta"]["zerus/locations"] = json!(locations);
        }
    }
}
