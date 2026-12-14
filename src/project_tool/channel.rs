//! Authenticate the reverse lane on the connection opened by the project PC.
use super::*;
use serde_json::json;
use sha2::Digest;
use std::sync::RwLock;

const CHANNEL_DOMAIN: &str = "zerus/project-tool/channel/v1";
const MAX_PROJECTS: usize = 32;
pub(crate) const HANDSHAKE_WAIT: Duration = transport::EXCHANGE_TIMEOUT;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Hello {
    pub(crate) machine_id: Uuid,
    nonce: Uuid,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Offer {
    challenge: Challenge,
    grants: Vec<Tag>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Tag {
    project: String,
    proof: String,
}

fn mac(grant: &Grant, hello: &Hello, challenge: &Challenge) -> Decision<Hmac<Sha256>> {
    let mut mac = grant.keyed_mac()?;
    let envelope = serde_json::to_vec(&(CHANNEL_DOMAIN, hello, challenge, grant.wire_project()))
        .map_err(|_| Refusal::LocalUnavailable)?;
    mac.update(&envelope);
    Ok(mac)
}

pub(crate) fn hello(config: &Config) -> Option<Hello> {
    Some(Hello {
        machine_id: local_machine(config).ok()?,
        nonce: Uuid::new_v4(),
    })
}

pub(crate) struct Executor {
    config: Config,
    alias: String,
    agent: Uuid,
    challenge: Challenge,
}

pub(crate) fn enabled(config: &Config, alias: &str) -> bool {
    Grants::load(config).is_ok_and(|grants| {
        grants
            .inbound
            .iter()
            .any(|grant| grant.peer_alias == alias && grant.enabled())
    })
}

#[cfg(test)]
pub(crate) fn offer(config: &Config, alias: &str, hello: &Value) -> Option<(Executor, Value)> {
    let hello: Hello = serde_json::from_value(hello.clone()).ok()?;
    let executor = Executor::new(config, alias, &hello)?;
    let wire = executor.initial_offer(&hello)?;
    Some((executor, wire))
}

impl Executor {
    pub(crate) fn new(config: &Config, alias: &str, hello: &Hello) -> Option<Self> {
        if config.is_self(alias) || !config.peers.iter().any(|peer| peer == alias)
            || hello.machine_id.is_nil() || hello.nonce.is_nil()
        {
            return None;
        }
        Some(Self { config: config.clone(), alias: alias.into(), agent: hello.machine_id,
            challenge: Challenge { schema: SCHEMA, machine_id: local_machine(config).ok()?, nonce: Uuid::new_v4() } })
    }

    fn tag(&self, grant: &Grant, hello: &Hello) -> Decision<Tag> {
        let proof = STANDARD.encode(mac(grant, hello, &self.challenge)?.finalize().into_bytes());
        Ok(Tag { project: grant.project.id.clone(), proof })
    }

    pub(crate) fn initial_offer(&self, hello: &Hello) -> Option<Value> {
        let grants = Grants::load(&self.config).ok()?;
        let eligible: Vec<_> = grants.inbound.into_iter().filter(|grant| {
            grant.peer_alias == self.alias && grant.peer_machine_id == self.agent && grant.enabled()
        }).take(MAX_PROJECTS + 1).collect();
        if eligible.len() > MAX_PROJECTS { return None; }
        let grants: Vec<_> = eligible.iter().filter_map(|grant| self.tag(grant, hello).ok()).collect();
        (!grants.is_empty()).then(|| json!({"project_tools":"offer","body":Offer {
            challenge:self.challenge.clone(), grants,
        }}))
    }

    pub(crate) fn enrollment_offer(&self, hello: &Hello, project: &str, key: &str) -> Decision<Value> {
        let grant = Grant { peer_alias: self.alias.clone(), peer_machine_id: self.agent,
            project:Project {id:project.into(),root:String::new()}, tools:vec![], managed:true, key:key.into() };
        Ok(json!(Offer { challenge:self.challenge.clone(), grants:vec![self.tag(&grant, hello)?] }))
    }

    pub(crate) fn answer(&self, body: Value) -> Option<Value> {
        let signed = signed_call(body)?;
        let result = if signed.call.session.machine_id == self.agent {
            authorize_and_dispatch(
                &self.config,
                &self.alias,
                &self.challenge,
                &signed,
                |approved| profile::execute(&self.config, approved),
            )
        } else {
            Err(Refusal::PeerMismatch)
        };
        Some(json!({"project_tools":"reply", "body":Reply::new(&signed.call, result)}))
    }
}

pub(crate) struct Agent {
    config: Config,
    executor: Uuid,
    agent: Uuid,
    challenge: Challenge,
    projects: RwLock<Vec<AdmittedProject>>,
}

#[derive(Clone, PartialEq, Eq)]
struct AdmittedProject {
    wire: Project,
    alias: String,
    key_hash: [u8; 32],
}

pub(crate) fn admit(config: &Config, hello: &Hello, body: Value) -> Option<Agent> {
    let offer: Offer = serde_json::from_value(body).ok()?;
    let challenge = offer.challenge;
    if challenge.schema != SCHEMA
        || challenge.machine_id.is_nil()
        || challenge.nonce.is_nil()
        || offer.grants.is_empty()
        || offer.grants.len() > MAX_PROJECTS
    {
        return None;
    }
    let grants = Grants::load(config).ok()?;
    let projects: Vec<_> = grants
        .outbound
        .into_iter()
        .filter(|grant| {
            grant.peer_machine_id == challenge.machine_id
                && offer.grants.iter().any(|tag| {
                    tag.project == grant.project.id
                        && STANDARD.decode(&tag.proof).ok().is_some_and(|proof| {
                            mac(grant, hello, &challenge)
                                .is_ok_and(|mac| mac.verify_slice(&proof).is_ok())
                        })
                })
        })
        .map(|grant| AdmittedProject {
            wire: grant.wire_project(),
            alias: grant.peer_alias,
            key_hash: Sha256::digest(grant.key.as_bytes()).into(),
        })
        .collect();
    (!projects.is_empty()).then_some(Agent {
        config: config.clone(),
        executor: challenge.machine_id,
        agent: hello.machine_id,
        challenge,
        projects: RwLock::new(projects),
    })
}

pub(crate) fn verify_enrollment_offer(
    body: &Value, hello: &Hello, executor: Uuid, project: &str, key: &str,
) -> Decision<()> {
    let offer: Offer = serde_json::from_value(body.clone()).map_err(|_| Refusal::InvalidRequest)?;
    let [tag] = &offer.grants[..] else { return Err(Refusal::PeerMismatch) };
    if offer.challenge.schema != SCHEMA || offer.challenge.machine_id != executor
        || offer.challenge.nonce.is_nil() || tag.project != project {
        return Err(Refusal::PeerMismatch);
    }
    let row = Grant { peer_alias:String::new(), peer_machine_id:executor,
        project:Project {id:project.into(),root:String::new()}, tools:vec![], managed:true, key:key.into() };
    let proof = STANDARD.decode(&tag.proof).map_err(|_| Refusal::PeerMismatch)?;
    mac(&row, hello, &offer.challenge)?.verify_slice(&proof).map_err(|_| Refusal::PeerMismatch)
}

impl Agent {
    pub(crate) fn executor(&self) -> Uuid {
        self.executor
    }

    fn same_connection(&self, incoming: &Self) -> bool {
        self.executor == incoming.executor && self.agent == incoming.agent
            && self.challenge.nonce == incoming.challenge.nonce
    }

    pub(crate) fn is_enrollment(&self, executor: Uuid, project: &str) -> bool {
        self.executor == executor && self.projects.read().is_ok_and(|rows| {
            matches!(&rows[..], [row] if row.wire.id == project && row.wire.root.is_empty())
        })
    }

    pub(crate) fn extend(&self, incoming: &Self) -> bool {
        if !self.same_connection(incoming) { return false; }
        let Ok(other) = incoming.projects.read() else { return false };
        let [addition] = &other[..] else { return false };
        let Ok(mut current) = self.projects.write() else { return false };
        if let Some(existing) = current.iter().find(|row| row.wire.id == addition.wire.id) {
            return existing == addition;
        }
        if current.len() >= MAX_PROJECTS { return false; }
        current.push(addition.clone());
        true
    }

    /// Same connection and challenge, with a fresh set of individually
    /// authenticated routes. Existing pipe clients can finish their calls.
    pub(crate) fn refresh(&self, incoming: &Self) -> bool {
        if !self.same_connection(incoming) {
            return false;
        }
        let Ok(other) = incoming.projects.read() else { return false };
        let Ok(mut current) = self.projects.write() else { return false };
        current.clone_from(&other);
        true
    }

    pub(crate) fn greet(&self, writer: &mut impl io::Write) -> io::Result<()> {
        transport::write_message(writer, &self.challenge, 512)
    }

    fn allows_project(&self, project: &Project) -> bool {
        let route = {
            let Ok(projects) = self.projects.read() else { return false };
            let mut admitted = projects.iter().filter(|row| row.wire.id == project.id);
            let Some(route) = admitted.next() else { return false };
            if admitted.next().is_some() { return false; }
            route.clone()
        };
        if route.wire == *project {
            return true;
        }
        if !project.root.is_empty() {
            return false;
        }
        // The live lane may have been admitted with the fixed checkout
        // spelling. Recognize only the same pair's durable managed upgrade.
        let current = Grants::load(&self.config).and_then(|grants| {
            unique_grant(
                grants.outbound.into_iter().filter(|row| row.project.id == project.id),
                Refusal::WrongProject,
            )
        });
        current.is_ok_and(|row| {
            let key_hash: [u8; 32] = Sha256::digest(row.key.as_bytes()).into();
            row.managed
                && row.project == *project
                && row.peer_machine_id == self.executor
                && row.peer_alias == route.alias
                && key_hash == route.key_hash
        })
    }

    pub(crate) fn authorize(
        &self,
        reader: &mut impl io::BufRead,
    ) -> io::Result<(Uuid, Value, Option<Duration>)> {
        let signed: SignedCall = transport::read_message(reader, transport::MAX_SIGNED_CALL)?;
        if signed.call.session.machine_id != self.agent
            || !self.allows_project(&signed.call.project)
            || signed.call.validate().is_err()
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok((
            signed.call.request_id,
            json!({"project_tools":"request","body":signed}),
            transport::reply_extension(&signed.call),
        ))
    }
}

fn signed_call(body: Value) -> Option<SignedCall> {
    if serde_json::to_vec(&body).ok()?.len() > transport::MAX_SIGNED_CALL {
        return None;
    }
    serde_json::from_value(body).ok()
}
