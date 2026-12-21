use super::*;

const UPGRADE_DOMAIN: &str = "zerus/project-tool/desktop-pair-upgrade/v1";

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Peer {
    pub(super) alias: String,
    pub(super) machine_id: Uuid,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Run {
    pub(super) peer: Peer,
    pub(super) session_id: String,
    pub(super) name: String,
    pub(super) run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) native: Option<TeamRun>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TeamRun {
    pub(super) directory: String,
    pub(super) conversation_id: String,
    pub(super) launch_id: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum PeerRequest {
    Pair {
        executor: Uuid,
        project: String,
        key: String,
    },
    Upgrade {
        executor: Uuid,
        project: String,
        proof: String,
    },
    Run {
        executor: Uuid,
        project: String,
        key_sha256: String,
        selection: Run,
    },
    /// WhiteWh fork (docs/fork-project-panel.md): the project computer enters
    /// the pairing code on this computer over the verified SSH connection,
    /// when the project's setup allows pairing over SSH.
    Approve {
        executor: Uuid,
        project: String,
        attempt: Uuid,
        code: String,
    },
}

pub(super) fn read(config: &Config) -> Decision<Grants> {
    match Grants::load(config) {
        Ok(grants) => Ok(grants),
        Err(Refusal::ToolNotGranted) => Ok(Grants {
            schema: SCHEMA,
            outbound: vec![],
            inbound: vec![],
        }),
        Err(reason) => Err(reason),
    }
}

pub(super) fn update<T>(
    config: &Config,
    edit: impl FnOnce(&mut Grants) -> Decision<(T, bool)>,
) -> Decision<T> {
    let unavailable = |_| Refusal::LocalUnavailable;
    let lock = platform::no_follow(platform::private_open(
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false),
    ))
    .open(config.dir.join("project-tools-desktop.lock"))
    .map_err(unavailable)?;
    if !platform::verify_private_file(&lock).map_err(unavailable)? {
        return Err(Refusal::LocalUnavailable);
    }
    fs2::FileExt::try_lock_exclusive(&lock).map_err(unavailable)?;
    let mut current = read(config)?;
    let (result, changed) = edit(&mut current)?;
    if changed {
        write_private(config, CONFIG_FILE, &current)?;
    }
    Ok(result)
}

pub(super) fn write_private(config: &Config, name: &str, value: &impl Serialize) -> Decision<()> {
    let unavailable = |_| Refusal::LocalUnavailable;
    let bytes = serde_json::to_vec(value).map_err(|_| Refusal::InvalidRequest)?;
    if bytes.len() as u64 > MAX_CONFIGURATION {
        return Err(Refusal::RequestTooLarge);
    }
    let mut file = tempfile::NamedTempFile::new_in(&config.dir).map_err(unavailable)?;
    platform::owner_only_file(file.path()).map_err(unavailable)?;
    if !platform::verify_private_file(file.as_file()).map_err(unavailable)? {
        return Err(Refusal::LocalUnavailable);
    }
    file.write_all(&bytes).map_err(unavailable)?;
    file.as_file().sync_all().map_err(unavailable)?;
    platform::persist(file, config.dir.join(name)).map_err(|_| Refusal::LocalUnavailable)?;
    platform::sync_dir(&config.dir).map_err(unavailable)
}

pub(super) fn configured(config: &Config) -> Decision<Vec<Peer>> {
    swarm::project_tool_peers(config)
        .map_err(catalog_refusal)?
        .into_iter()
        .map(|(alias, machine)| {
            let machine_id = Uuid::parse_str(&machine).map_err(|_| Refusal::PeerMismatch)?;
            if machine_id.is_nil() || machine_id.to_string() != machine {
                return Err(Refusal::PeerMismatch);
            }
            Ok(Peer { alias, machine_id })
        })
        .collect()
}

pub(super) fn verify_peer(config: &Config, peer: &Peer) -> Decision<()> {
    if configured(config)?
        .iter()
        .any(|entry| entry.alias == peer.alias && entry.machine_id == peer.machine_id)
    {
        Ok(())
    } else {
        Err(Refusal::PeerMismatch)
    }
}

fn inbound_route(row: &Grant, binding: &Binding, checkout: &DirectoryBinding, peer: &Peer) -> bool {
    row.peer_alias == peer.alias
        && row.peer_machine_id == peer.machine_id
        && row.project.id == binding.project_id
        && directory(Path::new(&row.project.root)).is_ok_and(|path| path == checkout.path)
        && row.keyed_mac().is_ok()
}

fn inbound(row: &Grant, binding: &Binding, checkout: &DirectoryBinding, peer: &Peer) -> bool {
    row.managed && inbound_route(row, binding, checkout, peer)
}

pub(super) fn peers(
    config: &Config,
    binding: &Binding,
    checkout: &DirectoryBinding,
) -> Decision<Vec<Value>> {
    let grants = read(config)?;
    Ok(configured(config)?
        .iter()
        .map(|peer| {
            json!({
                "alias":peer.alias,"machine_id":peer.machine_id,
                "paired":grants.inbound.iter().any(|row| inbound(row,binding,checkout,peer)),
                "legacy_pair":grants.inbound.iter().any(|row| !row.managed && inbound_route(row,binding,checkout,peer)),
            })
        })
        .collect())
}

fn fingerprint(key: &str) -> String {
    format!("{:x}", Sha256::digest(key.as_bytes()))
}

pub(super) fn upgrade_mac(
    grant: &Grant,
    executor: Uuid,
    origin: Uuid,
    project: &str,
) -> Decision<Hmac<Sha256>> {
    let mut mac = grant.keyed_mac()?;
    let envelope = serde_json::to_vec(&(UPGRADE_DOMAIN, executor, origin, project))
        .map_err(|_| Refusal::InvalidRequest)?;
    mac.update(&envelope);
    Ok(mac)
}

fn remote(config: &Config, target: &Peer, body: &PeerRequest, deadline: Instant) -> Decision<Value> {
    verify_peer(config, target)?;
    let input = serde_json::to_vec(body).map_err(|_| Refusal::InvalidRequest)?;
    let args = vec![
        "--expect-machine".into(),
        target.machine_id.to_string(),
        "project-tool".into(),
        "desktop".into(),
        "peer".into(),
        "--json".into(),
    ];
    let reply = crate::peer_channel::request_until(
        config,
        &target.alias,
        &args,
        Some(input),
        deadline,
    )
    .ok_or(Refusal::UnsupportedPeer)?
    .map_err(|_| Refusal::OutcomeUnknown)?;
    if reply.code != 0 || reply.stdout.len() > 4096 {
        return Err(Refusal::PeerMismatch);
    }
    let answer: Value = serde_json::from_slice(&reply.stdout).map_err(|_| Refusal::PeerMismatch)?;
    if answer["machine_id"] != target.machine_id.to_string() {
        return Err(Refusal::PeerMismatch);
    }
    if let Some(reason) = answer.get("refusal") {
        return Err(serde_json::from_value(reason.clone()).unwrap_or(Refusal::PeerMismatch));
    }
    Ok(answer)
}

pub(super) fn bind(
    config: &Config,
    binding: &Binding,
    checkout: &DirectoryBinding,
    peer: &Peer,
) -> Decision<Option<enrollment::Prompt>> {
    verify_peer(config, peer)?;
    let deadline = Instant::now() + Duration::from_secs(25);
    // Save the local secret before the scoped peer instruction. An interrupted
    // setup reuses this exact secret and cannot replace any existing pairing.
    let existing = update(config, |grants| {
        let existing = grants
            .inbound
            .iter()
            .filter(|row| {
                row.project.id == binding.project_id && row.peer_machine_id == peer.machine_id
            })
            .collect::<Vec<_>>();
        match existing.as_slice() {
            [row] if inbound_route(row, binding, checkout, peer) => {
                let mac = upgrade_mac(row, binding.machine_id, peer.machine_id, &binding.project_id)?;
                let proof = STANDARD.encode(mac.finalize().into_bytes());
                Ok((Some((row.key.clone(), proof, row.managed)), false))
            }
            [row] if !row.managed && row.peer_alias == peer.alias
                && !directory(Path::new(&row.project.root)).is_ok_and(|path| path == checkout.path) =>
            {
                Err(Refusal::LegacyPairRootConflict)
            }
            [] => Ok((None, false)),
            _ => Err(Refusal::PeerMismatch),
        }
    })?;
    let Some((key, proof, managed)) = existing else {
        return enrollment::begin(config, binding, checkout, peer, None, deadline);
    };
    let check = fingerprint(&key);
    let ack = match remote(config, peer, &PeerRequest::Upgrade {
        executor: binding.machine_id,
        project: binding.project_id.clone(),
        proof,
    }, deadline) {
        Err(Refusal::ToolNotGranted) if managed => {
            // Windows R5 could already have reserved a key before lost delivery.
            // Resume with the same key, with the new recipient consent gate.
            return enrollment::begin(config, binding, checkout, peer, Some(&key), deadline);
        }
        reply => reply?,
    };
    if ack["key_sha256"] != check || ack["project_id"] != binding.project_id {
        return Err(Refusal::PeerMismatch);
    }
    // A matching fixed pairing keeps its existing secret. The local route
    // changes only after the peer acknowledges the managed counterpart.
    update(config, |grants| {
        let mut routes = grants
            .inbound
            .iter_mut()
            .filter(|row| row.project.id == binding.project_id && row.peer_machine_id == peer.machine_id);
        let route = routes.next().ok_or(Refusal::PeerMismatch)?;
        if routes.next().is_some()
            || !inbound_route(route, binding, checkout, peer)
            || fingerprint(&route.key) != check
        {
            return Err(Refusal::PeerMismatch);
        }
        let changed = !route.managed || Path::new(&route.project.root) != checkout.path;
        route.managed = true;
        route.project.root = checkout.path.to_string_lossy().into_owned();
        Ok((None, changed))
    })
}

pub(super) fn team_pair(
    config: &Config, binding: &Binding, checkout: &DirectoryBinding, peer: &Peer,
) -> Decision<String> {
    verify_peer(config, peer)?;
    let paired = unique_grant(read(config)?.inbound.into_iter().filter(|row| {
        inbound(row, binding, checkout, peer)
    }), Refusal::ToolNotGranted)?;
    Ok(fingerprint(&paired.key))
}

pub(super) fn verify_run(
    config: &Config,
    binding: &Binding,
    checkout: &DirectoryBinding,
    selection: &Run,
) -> Decision<Access> {
    verify_run_metadata(config, binding, checkout, selection, None).map(|(access, _)| access)
}

pub(super) fn verify_run_metadata(
    config: &Config,
    binding: &Binding,
    checkout: &DirectoryBinding,
    selection: &Run,
    pair: Option<&str>,
) -> Decision<(Access, Value)> {
    if !field(&selection.name, 512)
        || !field(&selection.run_id, 128)
        || !field(&selection.session_id, 128)
    {
        return Err(Refusal::InvalidRequest);
    }
    let grants = read(config)?;
    let paired = unique_grant(
        grants
            .inbound
            .into_iter()
            .filter(|row| inbound(row, binding, checkout, &selection.peer)),
        Refusal::ToolNotGranted,
    )?;
    let key_sha256 = fingerprint(&paired.key);
    if pair.is_some_and(|expected| expected != key_sha256) {
        return Err(Refusal::PeerMismatch);
    }
    let name = selection.name.clone();
    let run_id = selection.run_id.clone();
    let session_id = selection.session_id.clone();
    let selection = Run {
        peer: selection.peer.clone(),
        name: selection.name.clone(),
        run_id: selection.run_id.clone(),
        session_id: selection.session_id.clone(),
        native: selection.native.clone(),
    };
    let peer = selection.peer.clone();
    let answer = remote(
        config,
        &peer,
        &PeerRequest::Run {
            executor: binding.machine_id,
            project: binding.project_id.clone(),
            key_sha256,
            selection,
        },
        Instant::now() + Duration::from_secs(25),
    )?;
    if answer["project_id"] != binding.project_id {
        return Err(Refusal::WrongProject);
    }
    let active: Access =
        serde_json::from_value(answer["session"].clone()).map_err(|_| Refusal::StaleSession)?;
    if active.machine_id != peer.machine_id {
        return Err(Refusal::PeerMismatch);
    }
    if active.name != name || active.run_id != run_id || answer["session_id"] != session_id {
        return Err(Refusal::StaleSession);
    }
    Ok((active, answer))
}

pub(super) fn outbound_pair<'a>(grants: &'a mut Grants, project: &str) -> Decision<Option<&'a mut Grant>> {
    let mut rows = grants.outbound.iter_mut().filter(|row| row.project.id == project);
    let row = rows.next();
    if rows.next().is_some() {
        return Err(Refusal::PeerMismatch);
    }
    Ok(row)
}

fn promote(row: &mut Grant) -> Decision<(String, bool)> {
    let changed = !row.managed;
    if changed {
        row.managed = true;
        row.project.root.clear();
        row.tools.clear();
    } else if !row.project.root.is_empty() {
        return Err(Refusal::PeerMismatch);
    }
    Ok((fingerprint(&row.key), changed))
}

/// WhiteWh fork: approves `prompt` on `peer` with its code, over the verified
/// SSH connection (the person allowed pairing over SSH for this project).
pub(super) fn approve_remote(config: &Config, peer: &Peer, binding: &Binding, prompt: &enrollment::Prompt) -> Decision<()> {
    let deadline = Instant::now() + Duration::from_secs(25);
    let answer = remote(config, peer, &PeerRequest::Approve {
        executor: binding.machine_id,
        project: binding.project_id.clone(),
        attempt: prompt.attempt,
        code: prompt.verification_code.clone(),
    }, deadline)?;
    if answer["status"] != "approved" {
        return Err(Refusal::PairingVerification);
    }
    Ok(())
}

pub(super) fn answer(config: &Config, action: PeerRequest) -> Decision<Value> {
    let machine = local_machine(config)?;
    match action {
        PeerRequest::Approve { executor, project, attempt, code } => {
            project_machine(config, &project)?;
            if executor == machine || !configured(config)?.iter().any(|peer| peer.machine_id == executor) {
                return Err(Refusal::PeerMismatch);
            }
            let status = enrollment::resolve(config, &project, attempt, Some(&code))?;
            Ok(json!({"machine_id":machine,"project_id":project,"status":status["status"]}))
        }
        PeerRequest::Pair {
            executor,
            project,
            key,
        } => {
            project_machine(config, &project)?;
            let peer = configured(config)?
                .into_iter()
                .find(|peer| peer.machine_id == executor)
                .ok_or(Refusal::PeerMismatch)?;
            // On this peer the pair only selects an existing configured
            // executor for the logical project. It creates no incoming grant.
            let candidate = Grant {
                peer_alias: peer.alias,
                peer_machine_id: executor,
                project: Project {
                    id: project.clone(),
                    root: String::new(),
                },
                tools: vec![],
                managed: true,
                key,
            };
            candidate.keyed_mac()?;
            let check = update(config, |grants| {
                match outbound_pair(grants, &project)? {
                    Some(row) => {
                        if row.peer_machine_id != executor
                            || row.peer_alias != candidate.peer_alias
                            || row.key != candidate.key
                        {
                            return Err(Refusal::PeerMismatch);
                        }
                        promote(row)
                    }
                    None => Err(Refusal::PeerMismatch),
                }
            })?;
            Ok(json!({"machine_id":machine,"project_id":project,"key_sha256":check}))
        }
        PeerRequest::Upgrade { executor, project, proof } => {
            project_machine(config, &project)?;
            let proof = STANDARD.decode(proof).map_err(|_| Refusal::PeerMismatch)?;
            let check = update(config, |grants| {
                let row = outbound_pair(grants, &project)?.ok_or(Refusal::ToolNotGranted)?;
                if executor.is_nil() || executor == machine || row.peer_machine_id != executor {
                    return Err(Refusal::PeerMismatch);
                }
                // This path needs the already pinned pair and only promotes
                // that row. Its proof is safe to replay on the same binding.
                upgrade_mac(row, executor, machine, &project)?
                    .verify_slice(&proof)
                    .map_err(|_| Refusal::PeerMismatch)?;
                promote(row)
            })?;
            Ok(json!({"machine_id":machine,"project_id":project,"key_sha256":check}))
        }
        PeerRequest::Run {
            executor,
            project,
            key_sha256,
            selection,
        } => {
            if selection.peer.machine_id != machine {
                return Err(Refusal::PeerMismatch);
            }
            let grants = read(config)?;
            let exists = grants.outbound.iter().any(|row| {
                row.managed
                    && row.peer_machine_id == executor
                    && row.project.id == project
                    && row.project.root.is_empty()
                    && fingerprint(&row.key) == key_sha256
            });
            if !exists {
                return Err(Refusal::ToolNotGranted);
            }
            let check = || {
                crate::state::session_graph::indexed_project_tool_record(
                    &selection.session_id,
                    &selection.name,
                    &selection.run_id,
                )
                .filter(|row| {
                    row["name"] == selection.name || row["launch_label"] == selection.name
                })
                .ok_or(Refusal::StaleSession)
            };
            let entry = check()?;
            if swarm::project_tool_membership(
                config,
                &machine.to_string(),
                &selection.name,
                &selection.session_id,
                entry["layout"] == "id",
                &project,
            )
            .map_err(catalog_refusal)?
                != Some(true)
            {
                return Err(Refusal::WrongProject);
            }
            let record = check()?;
            let name = record["name"]
                .as_str()
                .filter(|name| *name == selection.name)
                .ok_or(Refusal::StaleSession)?;
            let mut answer = json!({"machine_id":machine,"project_id":project,"session_id":selection.session_id,
                "session":Access {machine_id:machine,name:name.into(),run_id:selection.run_id.clone()}});
            if let Some(expected) = &selection.native {
                let prepared = &record["project_tools_native"];
                if prepared["project_id"] != project || prepared["executor"] != json!(executor)
                    || prepared["run_id"] != selection.run_id
                {
                    return Err(Refusal::ToolNotGranted);
                }
                let actual = record["launch_dir"].as_str().filter(|path| !path.is_empty())
                    .or_else(|| record["cwd"].as_str()).ok_or(Refusal::StaleSession)?;
                if expected.directory.len() > 8192 || !Path::new(&expected.directory).is_absolute()
                    || platform::canonical(&expected.directory).ok().is_none_or(|path| {
                        platform::canonical(actual).ok().as_ref() != Some(&path)
                    })
                    || record["conversation_id"] != expected.conversation_id
                    || expected.launch_id.as_deref().is_some_and(|id| record["launch_id"] != id)
                {
                    return Err(Refusal::StaleSession);
                }
                answer["native_verified"] = json!(true);
            }
            Ok(answer)
        }
    }
}
