//! Project-facing names, resource URIs and numbered catalog snapshots.
use super::*;

const MAX_NAME: usize = 64;

pub(super) fn server_prefix(server: &str) -> String {
    if server.len() <= 30 {
        return format!("mcp_{}_{server}_", server.len());
    }
    format!("mcp_0_{}_", hex(&Sha256::digest(server.as_bytes())[..12]))
}

pub(super) fn stable_name(server: &str, upstream: &str) -> String {
    let prefix = server_prefix(server);
    if registration::valid_name(upstream) && prefix.len() + 2 + upstream.len() <= MAX_NAME {
        return format!("{prefix}r_{upstream}");
    }
    format!(
        "{prefix}h_{}",
        hex(&Sha256::digest(upstream.as_bytes())[..12])
    )
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(super) fn expose(
    kind: Method,
    server: &str,
    definition: &McpServer,
    item: &Value,
) -> Decision<Option<Value>> {
    let mut item = item.clone();
    match kind {
        Method::Tools | Method::Prompts => {
            if let Some(meta) = item.get_mut("_meta").and_then(Value::as_object_mut) {
                meta.remove("zerus/python_application");
            }
            let name = item["name"]
                .as_str()
                .filter(|name| upstream_name(name))
                .ok_or(Refusal::ToolUnavailable)?
                .to_owned();
            let options = definition
                .overrides
                .as_ref()
                .and_then(|value| value.tools.get(&name))
                .filter(|_| kind == Method::Tools);
            if options.is_some_and(|settings| settings.disabled) {
                return Ok(None);
            }
            let target = options
                .and_then(|value| value.name.as_deref())
                .unwrap_or(&name);
            item["name"] = json!(stable_name(server, target));
            if let Some(settings) = options {
                if let Some(app) = &settings.python_application {
                    if !item["_meta"].is_object() {
                        item["_meta"] = json!({});
                    }
                    item["_meta"]["zerus/python_application"] = json!(app);
                }
                for (field, value) in [
                    ("title", &settings.title),
                    ("description", &settings.description),
                ] {
                    if let Some(value) = value {
                        item[field] = json!(value);
                    }
                }
            }
            if kind == Method::Tools && !item["inputSchema"].is_object() {
                return Err(Refusal::ToolUnavailable);
            }
            if kind == Method::Tools && definition.adapter == Some(Adapter::Socraticode) {
                socraticode::schema(&name, &mut item);
            }
        }
        Method::Resources => rename_uri(server, &mut item, "uri")?,
        Method::Templates => rename_uri(server, &mut item, "uriTemplate")?,
        _ => return Err(Refusal::InvalidRequest),
    }
    Ok(Some(item))
}

const URI_PREFIX: &str = "zerus-mcp://";

pub(super) fn split_uri(uri: &str) -> Decision<(&str, &str)> {
    let (name, original) = uri
        .strip_prefix(URI_PREFIX)
        .and_then(|uri| uri.split_once('/'))
        .ok_or(Refusal::ToolNotGranted)?;
    if !registration::valid_name(name)
        || original.is_empty()
        || original.len() > 8192
        || original.chars().any(char::is_control)
    {
        return Err(Refusal::InvalidRequest);
    }
    Ok((name, original))
}

fn rename_uri(server: &str, value: &mut Value, field: &str) -> Decision<()> {
    let uri = value[field]
        .as_str()
        .filter(|uri| uri.contains(':') && uri.len() <= 8192)
        .ok_or(Refusal::ToolUnavailable)?;
    value[field] = json!(format!("{URI_PREFIX}{server}/{uri}"));
    Ok(())
}

fn namespace_block(server: &str, block: &mut Value) {
    let _ = match block["type"].as_str() {
        Some("resource_link") => rename_uri(server, block, "uri"),
        Some("resource") if block["resource"].is_object() => {
            rename_uri(server, &mut block["resource"], "uri")
        }
        _ => Ok(()),
    };
}

pub(super) fn namespace_result(server: &str, method: Method, result: &mut Value) {
    match method {
        Method::Read => {
            if let Some(contents) = result["contents"].as_array_mut() {
                for item in contents {
                    let _ = rename_uri(server, item, "uri");
                }
            }
        }
        Method::Get => {
            if let Some(messages) = result["messages"].as_array_mut() {
                for item in messages {
                    if let Some(content) = item.get_mut("content") {
                        namespace_block(server, content);
                    }
                }
            }
        }
        Method::Call => {
            if let Some(contents) = result["content"].as_array_mut() {
                for item in contents {
                    namespace_block(server, item);
                }
            }
        }
        _ => {}
    }
}

pub(super) fn listing(
    kind: Method,
    entries: Vec<Value>,
    unavailable: Vec<String>,
    builtin: &Value,
    params: &Value,
    limit: usize,
) -> Decision<Value> {
    let fingerprint = hex(&digest((
        &entries,
        &unavailable,
        &builtin["project"],
        &builtin["registry_revision"],
    ))?);
    if kind == Method::Tools
        && params.get("cursor").is_none()
        && params["_meta"]["zerus/if_revision"] == fingerprint
    {
        return Ok(wire::Answer::Result(json!({"_meta":{
            "zerus/revision":fingerprint,"zerus/unchanged":true
        }}))
        .wire());
    }
    let mut at = match params.get("cursor") {
        None => 0,
        Some(cursor) => {
            let (old, index) = cursor
                .as_str()
                .and_then(|value| value.split_once(':'))
                .ok_or(Refusal::InvalidRequest)?;
            if old != fingerprint {
                return Ok(wire::Answer::Error(
                    json!({"code":-32602,"message":"Catalog changed. Restart discovery."}),
                )
                .wire());
            }
            index
                .parse::<usize>()
                .ok()
                .filter(|at| *at < entries.len())
                .ok_or(Refusal::InvalidRequest)?
        }
    };
    let mut data = json!({"_meta":{"zerus/unavailable":unavailable}});
    if kind == Method::Tools {
        data["_meta"]["zerus/project"] = profile::logical_context(&builtin["project"])?;
        data["_meta"]["zerus/revision"] = json!(fingerprint);
    }
    // Budget the full envelope including the final continuation and metadata.
    let mut bytes = serde_json::to_vec(&data)
        .map_err(|_| Refusal::ToolUnavailable)?
        .len()
        + 256;
    let mut page = Vec::new();
    for entry in entries.iter().skip(at) {
        bytes += serde_json::to_vec(entry)
            .map_err(|_| Refusal::ToolUnavailable)?
            .len()
            + 1;
        if bytes > limit || page.len() >= 128 {
            break;
        }
        page.push(entry);
        at += 1;
    }
    if at < entries.len() {
        if page.is_empty() {
            return Err(Refusal::ResultTooLarge);
        }
        data["nextCursor"] = json!(format!("{fingerprint}:{at}"));
    }
    data[kind.field()] = json!(page);
    Ok(wire::Answer::Result(data).wire())
}
