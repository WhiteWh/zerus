//! A first pair needs an explicit comparison code on the receiving desktop.
//! SSH authenticates the receiving account. The code binds the owner's
//! approval to the credential and exact catalog checkout on the other PC.
use super::*;
use rand_core::{OsRng, RngCore};
use std::{
    collections::BTreeMap,
    time::{SystemTime, UNIX_EPOCH},
};

const BOOK: &str = "project-tool-enrollment-v1.json";
const RECEIPTS: &str = "project-tool-enrollment-receipts-v1.json";
const DOMAIN: &str = "zerus/project-tool/enrollment/v1";
const LIFETIME: u64 = 300;
const ATTEMPTS: usize = 16;
const GUESSES: u8 = 5;
pub(crate) const COMMAND: &str = "__project-tools-enroll";

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Scope {
    executor: Uuid,
    agent: Uuid,
    project: String,
    folder: String,
    checkout: String,
    directory: String,
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Attempt {
    id: Uuid,
    issued: u64,
    scope: Scope,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    Prepare,
    Commit,
    Cancel,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Pending,
    Approved,
    Committed,
    Cancelled,
    Expired,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Sent {
    attempt: Attempt,
    alias: String,
    key: String,
    #[serde(default)]
    cancelled: bool,
    #[serde(default = "legacy_commit_possible")]
    commit_started: bool,
}

fn legacy_commit_possible() -> bool {
    // Earlier intents did not record whether their Commit left the broker.
    true
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Received {
    attempt: Attempt,
    credential: String,
    code_hash: String,
    misses: u8,
    status: Status,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Book {
    sent: Vec<Sent>,
    received: Vec<Received>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Completion {
    attempt: Uuid,
    proof: String,
    credential: String,
}

#[derive(Deserialize, Serialize, Default)]
#[serde(transparent)]
struct Receipts(BTreeMap<String, Completion>);

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LocalRequest {
    attempt: Uuid,
    phase: Phase,
    proof: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Wire {
    attempt: Attempt,
    phase: Phase,
    key: String,
    proof: String,
    offer: Option<Value>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Ack {
    status: Status,
    proof: String,
}

#[derive(Serialize)]
pub(super) struct Prompt {
    pub(super) attempt: Uuid,
    pub(super) verification_code: String,
    pub(super) expires_at: u64,
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum InboxRequest {
    List {
        project: String,
    },
    Approve {
        project: String,
        attempt: Uuid,
        code: String,
    },
    Cancel {
        project: String,
        attempt: Uuid,
    },
}

pub(super) fn active_desktop() -> bool {
    #[cfg(windows)]
    {
        crate::host::token::active_desktop_session().is_some()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn now() -> Decision<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|age| age.as_secs())
        .map_err(|_| Refusal::LocalUnavailable)
}

impl Attempt {
    fn expires(&self) -> u64 {
        self.issued.saturating_add(LIFETIME)
    }

    fn live(&self, now: u64) -> bool {
        !self.id.is_nil() && self.issued <= now.saturating_add(30) && now < self.expires()
    }
}

impl Book {
    fn read(config: &Config) -> Decision<Self> {
        match read_private_config::<Self>(config, BOOK) {
            Ok(book) => Ok(book),
            Err(Refusal::ToolNotGranted) => Ok(Self::default()),
            Err(reason) => Err(reason),
        }
    }

    fn save(&self, config: &Config) -> Decision<()> {
        pairing::write_private(config, BOOK, self)
    }

    fn expire_sent(&mut self, now: u64) -> bool {
        let previous = self.sent.len();
        self.sent
            .retain(|row| row.attempt.live(now) || row.commit_started);
        previous != self.sent.len()
    }
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn mac(key: &str, role: &str, value: impl Serialize) -> Decision<Hmac<Sha256>> {
    let bytes = STANDARD.decode(key).map_err(|_| Refusal::PeerMismatch)?;
    if bytes.len() != 32 {
        return Err(Refusal::PeerMismatch);
    }
    let mut mac = Hmac::<Sha256>::new_from_slice(&bytes).map_err(|_| Refusal::PeerMismatch)?;
    mac.update(&serde_json::to_vec(&(DOMAIN, role, value)).map_err(|_| Refusal::InvalidRequest)?);
    Ok(mac)
}

fn seal(mac: Hmac<Sha256>) -> String {
    STANDARD.encode(mac.finalize().into_bytes())
}

fn verify(mac: Hmac<Sha256>, proof: &str) -> Decision<()> {
    let proof = STANDARD.decode(proof).map_err(|_| Refusal::PeerMismatch)?;
    mac.verify_slice(&proof).map_err(|_| Refusal::PeerMismatch)
}

fn code(key: &str, attempt: &Attempt) -> Decision<String> {
    Ok(mac(key, "desktop-comparison", attempt)?
        .finalize()
        .into_bytes()[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn scope(binding: &Binding, checkout: &DirectoryBinding, peer: &pairing::Peer) -> Decision<Scope> {
    Ok(Scope {
        executor: binding.machine_id,
        agent: peer.machine_id,
        project: binding.project_id.clone(),
        folder: binding.folder_id.clone(),
        checkout: checkout
            .catalog_path
            .to_str()
            .ok_or(Refusal::WrongProject)?
            .to_owned(),
        directory: directory_stamp(checkout)?,
    })
}

fn directory_stamp(checkout: &DirectoryBinding) -> Decision<String> {
    Ok(digest(
        &serde_json::to_vec(&(&checkout.path, checkout.identity))
            .map_err(|_| Refusal::WrongProject)?,
    ))
}

fn recipient_scope(config: &Config, scope: &Scope) -> Decision<String> {
    if scope.agent != local_machine(config)?
        || scope.executor.is_nil()
        || scope.executor == scope.agent
        || !field(&scope.project, 128)
        || !field(&scope.folder, 256)
        || !field(&scope.checkout, 4096)
        || !hex(&scope.directory, 64)
    {
        return Err(Refusal::PeerMismatch);
    }
    let (name, checkout) = swarm::project_tool_enrollment_folder(
        config,
        &scope.project,
        &scope.folder,
        &scope.executor.to_string(),
    )
    .map_err(|_| Refusal::PairingScopeChanged)?;
    if checkout.to_str() != Some(scope.checkout.as_str()) {
        return Err(Refusal::PairingScopeChanged);
    }
    Ok(name)
}

fn hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn exchange(config: &Config, sent: &Sent, phase: Phase, deadline: Instant) -> Decision<Status> {
    let local = LocalRequest {
        attempt: sent.attempt.id,
        phase,
        proof: seal(mac(&sent.key, "local-owner", (phase, &sent.attempt))?),
    };
    let request = serde_json::to_vec(&local).map_err(|_| Refusal::InvalidRequest)?;
    let answer = crate::peer_channel::request_until(
        config,
        &sent.alias,
        &[COMMAND.into()],
        Some(request),
        deadline,
    )
    .ok_or(Refusal::UnsupportedPeer)?
    .map_err(|_| Refusal::OutcomeUnknown)?;
    if answer.code != 0 || answer.stdout.len() > 4096 {
        return Err(Refusal::PeerMismatch);
    }
    let value: Value = serde_json::from_slice(&answer.stdout).map_err(|_| Refusal::PeerMismatch)?;
    if let Some(reason) = value.get("refusal") {
        return Err(serde_json::from_value(reason.clone()).unwrap_or(Refusal::PeerMismatch));
    }
    let ack: Ack = serde_json::from_value(value).map_err(|_| Refusal::PeerMismatch)?;
    verify(
        mac(
            &sent.key,
            "recipient-reply",
            (phase, &sent.attempt, ack.status),
        )?,
        &ack.proof,
    )?;
    Ok(ack.status)
}

pub(super) fn begin(
    config: &Config,
    binding: &Binding,
    checkout: &DirectoryBinding,
    peer: &pairing::Peer,
    reusable_key: Option<&str>,
    deadline: Instant,
) -> Decision<Option<Prompt>> {
    pairing::verify_peer(config, peer)?;
    let scope = scope(binding, checkout, peer)?;
    let sent = pairing::update(config, |_| {
        let mut book = Book::read(config)?;
        let current_time = now()?;
        let expired = book.expire_sent(current_time);
        if let Some(existing) = book.sent.iter_mut().find(|row| {
            !row.cancelled
                && row.attempt.scope.project == scope.project
                && row.attempt.scope.agent == scope.agent
        }) {
            if existing.attempt.scope != scope || existing.alias != peer.alias {
                existing.cancelled = true;
                book.save(config)?;
                return Err(Refusal::PairingScopeChanged);
            }
            let sent = existing.clone();
            if expired {
                book.save(config)?;
            }
            return Ok((sent, false));
        }
        if book
            .sent
            .iter()
            .filter(|row| row.attempt.live(current_time))
            .count()
            >= ATTEMPTS
        {
            return Err(Refusal::LocalUnavailable);
        }
        let key = match reusable_key {
            Some(key) => key.to_owned(),
            None => {
                let mut bytes = [0; 32];
                OsRng
                    .try_fill_bytes(&mut bytes)
                    .map_err(|_| Refusal::LocalUnavailable)?;
                STANDARD.encode(bytes)
            }
        };
        let sent = Sent {
            attempt: Attempt {
                id: Uuid::new_v4(),
                issued: current_time,
                scope,
            },
            alias: peer.alias.clone(),
            key,
            cancelled: false,
            commit_started: false,
        };
        book.sent.push(sent.clone());
        book.save(config)?;
        Ok((sent, false))
    })?;
    match exchange(config, &sent, Phase::Prepare, deadline)? {
        Status::Pending => {
            return Ok(Some(Prompt {
                attempt: sent.attempt.id,
                verification_code: code(&sent.key, &sent.attempt)?,
                expires_at: sent.attempt.expires(),
            }));
        }
        Status::Approved | Status::Committed => {}
        Status::Cancelled | Status::Expired => {
            forget(config, sent.attempt.id)?;
            return Err(Refusal::PairingExpired);
        }
    }
    if exchange(config, &sent, Phase::Commit, deadline)? != Status::Committed {
        return Err(Refusal::PeerMismatch);
    }
    pairing::update(config, |grants| {
        let book = Book::read(config)?;
        if !book
            .sent
            .iter()
            .any(|entry| !entry.cancelled && entry.attempt == sent.attempt && entry.key == sent.key)
        {
            return Err(Refusal::PairingExpired);
        }
        if scope_stamp(config, &sent.attempt.scope)? != sent.attempt.scope.directory {
            return Err(Refusal::PairingScopeChanged);
        }
        let mut rows = grants.inbound.iter().filter(|row| {
            row.project.id == binding.project_id && row.peer_machine_id == peer.machine_id
        });
        if let Some(row) = rows.next() {
            if rows.next().is_some()
                || row.key != sent.key
                || !row.managed
                || row.peer_alias != peer.alias
                || Path::new(&row.project.root) != checkout.path
            {
                return Err(Refusal::PeerMismatch);
            }
            return Ok(((), false));
        }
        grants.inbound.push(Grant {
            peer_alias: peer.alias.clone(),
            peer_machine_id: peer.machine_id,
            project: Project {
                id: binding.project_id.clone(),
                root: checkout.path.to_string_lossy().into_owned(),
            },
            managed: true,
            tools: vec![],
            key: sent.key.clone(),
        });
        Ok(((), true))
    })?;
    forget(config, sent.attempt.id)?;
    Ok(None)
}

fn forget(config: &Config, id: Uuid) -> Decision<()> {
    pairing::update(config, |_| {
        let mut book = Book::read(config)?;
        book.sent.retain(|row| row.attempt.id != id);
        book.save(config)?;
        Ok(((), false))
    })
}

pub(super) fn cancel(
    config: &Config,
    binding: &Binding,
    peer: &pairing::Peer,
    attempt: Option<Uuid>,
) -> Decision<()> {
    pairing::verify_peer(config, peer)?;
    let sent = pairing::update(config, |_| {
        let mut book = Book::read(config)?;
        let row = book
            .sent
            .iter_mut()
            .rev()
            .find(|row| {
                row.attempt.scope.project == binding.project_id
                    && row.attempt.scope.agent == peer.machine_id
                    && row.alias == peer.alias
                    && attempt.is_none_or(|id| id == row.attempt.id)
            })
            .ok_or(Refusal::ToolNotGranted)?;
        row.cancelled = true;
        let row = row.clone();
        book.save(config)?;
        Ok((row, false))
    })?;
    match exchange(
        config,
        &sent,
        Phase::Cancel,
        Instant::now() + Duration::from_secs(25),
    )? {
        Status::Cancelled => forget(config, sent.attempt.id),
        Status::Committed => pairing::update(config, |_| {
            let mut book = Book::read(config)?;
            if let Some(row) = book.sent.iter_mut().find(|row| row.attempt == sent.attempt) {
                row.cancelled = false;
                book.save(config)?;
            }
            Err(Refusal::PairingAlreadyCommitted)
        }),
        _ => Err(Refusal::PeerMismatch),
    }
}

fn scope_stamp(config: &Config, scope: &Scope) -> Decision<String> {
    let binding = Binding {
        project_id: scope.project.clone(),
        folder_id: scope.folder.clone(),
        machine_id: scope.executor,
    };
    let selected = binding
        .verify(config)
        .map_err(|_| Refusal::PairingScopeChanged)?;
    if selected.catalog_path.to_str() != Some(scope.checkout.as_str()) {
        return Err(Refusal::PairingScopeChanged);
    }
    directory_stamp(&selected)
}

impl Receipts {
    fn read(config: &Config) -> Decision<Self> {
        match read_private_config(config, RECEIPTS) {
            Ok(receipts) => Ok(receipts),
            Err(Refusal::ToolNotGranted) => Ok(Self::default()),
            Err(reason) => Err(reason),
        }
    }

    fn save(&self, config: &Config) -> Decision<()> {
        pairing::write_private(config, RECEIPTS, self)
    }

    fn remember(&mut self, attempt: &Attempt, key: &str) -> Decision<()> {
        self.0.insert(
            attempt.scope.project.clone(),
            Completion {
                attempt: attempt.id,
                proof: seal(mac(key, "commit-receipt", attempt)?),
                credential: credential_stamp(key),
            },
        );
        Ok(())
    }

    fn applied(&self, pair: &Grant) -> Option<&Completion> {
        self.0
            .get(&pair.project.id)
            .filter(|receipt| receipt.belongs_to(pair))
    }

    fn committed(&self, pair: &Grant, attempt: &Attempt) -> bool {
        recipient_pair(pair, &attempt.scope)
            && self.applied(pair).is_some_and(|receipt| {
                receipt.attempt == attempt.id
                    && mac(&pair.key, "commit-receipt", attempt)
                        .is_ok_and(|mac| verify(mac, &receipt.proof).is_ok())
            })
    }
}

impl Completion {
    fn belongs_to(&self, pair: &Grant) -> bool {
        managed_origin(pair) && self.credential == credential_stamp(&pair.key)
    }
}

fn credential_stamp(key: &str) -> String {
    // A compact index for pruning. Replays still verify the full keyed proof.
    STANDARD.encode(&Sha256::digest(key.as_bytes())[..16])
}

fn managed_origin(grant: &Grant) -> bool {
    grant.managed && grant.peer_alias.is_empty() && grant.project.root.is_empty()
}

fn recipient_pair(grant: &Grant, scope: &Scope) -> bool {
    managed_origin(grant)
        && grant.project.id == scope.project
        && grant.peer_machine_id == scope.executor
}

fn legacy_completion(grant: &Grant, entry: &Received) -> bool {
    entry.status == Status::Approved
        && recipient_pair(grant, &entry.attempt.scope)
        && digest(grant.key.as_bytes()) == entry.credential
}

/// Read the bounded pending recipient state under the pairing lock. Upgrade
/// earlier completed records before removing their only recovery evidence.
fn receiver_state(
    config: &Config,
    grants: &mut Grants,
    current_time: u64,
) -> Decision<(Book, Receipts)> {
    let mut book = Book::read(config)?;
    let mut receipts = Receipts::read(config)?;
    let previous = receipts.0.len();
    receipts.0.retain(|project, receipt| {
        grants
            .outbound
            .iter()
            .any(|pair| pair.project.id == *project && receipt.belongs_to(pair))
    });
    let mut changed = receipts.0.len() != previous;
    for entry in &book.received {
        if let Ok(Some(pair)) = pairing::outbound_pair(grants, &entry.attempt.scope.project) {
            if receipts.applied(pair).is_none() && legacy_completion(pair, entry) {
                receipts.remember(&entry.attempt, &pair.key)?;
                changed = true;
            }
        }
    }
    if changed {
        receipts.save(config)?;
    }
    let previous = book.received.len();
    book.received.retain(|entry| {
        entry.attempt.live(current_time)
            && !grants
                .outbound
                .iter()
                .any(|pair| receipts.committed(pair, &entry.attempt))
    });
    if book.received.len() != previous {
        book.save(config)?;
    }
    Ok((book, receipts))
}

#[cfg(windows)]
/// The broker reads the owner-created private intent and proves it belongs
/// to its exact verified peer. The client cannot supply the wire credential.
pub(crate) fn wire(
    config: &Config,
    alias: &str,
    hello: &channel::Hello,
    executor: &channel::Executor,
    input: &[u8],
) -> Decision<Wire> {
    if input.len() > 1024 {
        return Err(Refusal::InvalidRequest);
    }
    let local: LocalRequest = request(input)?;
    let book = Book::read(config)?;
    let sent = book
        .sent
        .into_iter()
        .find(|row| row.attempt.id == local.attempt)
        .ok_or(Refusal::ToolNotGranted)?;
    verify(
        mac(&sent.key, "local-owner", (local.phase, &sent.attempt))?,
        &local.proof,
    )?;
    let scope = &sent.attempt.scope;
    if sent.alias != alias
        || scope.agent != hello.machine_id
        || scope.executor != local_machine(config)?
        || sent.cancelled != (local.phase == Phase::Cancel)
    {
        return Err(Refusal::PeerMismatch);
    }
    pairing::verify_peer(
        config,
        &pairing::Peer {
            alias: alias.into(),
            machine_id: scope.agent,
        },
    )?;
    if local.phase != Phase::Cancel && scope_stamp(config, scope).as_ref() != Ok(&scope.directory) {
        pairing::update(config, |_| {
            let mut book = Book::read(config)?;
            if let Some(row) = book.sent.iter_mut().find(|row| row.attempt == sent.attempt) {
                row.cancelled = true;
                book.save(config)?;
            }
            Ok(((), false))
        })?;
        return Err(Refusal::PairingScopeChanged);
    }
    let offer = if local.phase == Phase::Commit {
        let offer = executor.enrollment_offer(hello, &scope.project, &sent.key)?;
        // Persist the possibility of delivery before returning a Commit frame.
        // Once this bit is set, expiry alone cannot prove the receiver refused.
        pairing::update(config, |_| {
            let mut book = Book::read(config)?;
            let row = book
                .sent
                .iter_mut()
                .find(|row| !row.cancelled && row.attempt == sent.attempt && row.key == sent.key)
                .ok_or(Refusal::PairingExpired)?;
            if !row.commit_started {
                if !row.attempt.live(now()?) {
                    return Err(Refusal::PairingExpired);
                }
                row.commit_started = true;
                book.save(config)?;
            }
            Ok(((), false))
        })?;
        Some(offer)
    } else {
        None
    };
    let proof = seal(mac(
        &sent.key,
        "wire-request",
        (local.phase, &sent.attempt, hello, &offer),
    )?);
    Ok(Wire {
        attempt: sent.attempt,
        phase: local.phase,
        key: sent.key,
        proof,
        offer,
    })
}

#[cfg(windows)]
/// Only the broker receiver consumes this frame. Prepare and owner approval
/// never create a route. Commit needs the exact approved receipt and key.
pub(crate) fn receive(
    config: &Config,
    hello: &channel::Hello,
    wire: Wire,
) -> Decision<(Ack, Option<channel::Agent>)> {
    receive_at(config, hello, wire, now()?)
}

#[cfg(windows)]
fn receive_at(
    config: &Config,
    hello: &channel::Hello,
    wire: Wire,
    current_time: u64,
) -> Decision<(Ack, Option<channel::Agent>)> {
    let Wire {
        attempt,
        phase,
        key,
        proof,
        offer,
    } = wire;
    verify(
        mac(&key, "wire-request", (phase, &attempt, hello, &offer))?,
        &proof,
    )?;
    if hello.machine_id != attempt.scope.agent || hello.machine_id != local_machine(config)? {
        return Err(Refusal::PeerMismatch);
    }
    if phase == Phase::Commit {
        channel::verify_enrollment_offer(
            offer.as_ref().ok_or(Refusal::PeerMismatch)?,
            hello,
            attempt.scope.executor,
            &attempt.scope.project,
            &key,
        )?;
    } else if offer.is_some() {
        return Err(Refusal::InvalidRequest);
    }
    let credential = digest(key.as_bytes());
    if phase != Phase::Cancel {
        if let Err(reason) = recipient_scope(config, &attempt.scope) {
            pairing::update(config, |grants| {
                let (mut book, _) = receiver_state(config, grants, current_time)?;
                if let Some(row) = book
                    .received
                    .iter_mut()
                    .find(|row| row.attempt == attempt && row.credential == credential)
                {
                    row.status = Status::Cancelled;
                    book.save(config)?;
                }
                Ok(((), false))
            })?;
            return Err(reason);
        }
    }
    let status = pairing::update(config, |grants| {
        let (mut book, mut receipts) = receiver_state(config, grants, current_time)?;
        if let Some(row) = pairing::outbound_pair(grants, &attempt.scope.project)? {
            if row.key == key && receipts.committed(row, &attempt) {
                return Ok((Status::Committed, false));
            }
            return Err(Refusal::PeerMismatch);
        }
        let existing = book
            .received
            .iter_mut()
            .find(|row| row.attempt.id == attempt.id);
        if let Some(row) = existing {
            if row.attempt != attempt || row.credential != credential {
                return Err(Refusal::PeerMismatch);
            }
            match phase {
                Phase::Cancel => {
                    row.status = Status::Cancelled;
                    book.save(config)?;
                    return Ok((Status::Cancelled, false));
                }
                Phase::Prepare if attempt.live(current_time) => return Ok((row.status, false)),
                Phase::Commit if row.status == Status::Approved && attempt.live(current_time) => {
                    // Prepare the receipt before adding the pair. It only
                    // authorizes replay after both files are durable.
                    receipts.remember(&attempt, &key)?;
                    receipts.save(config)?;
                    grants.outbound.push(Grant {
                        peer_alias: String::new(),
                        peer_machine_id: attempt.scope.executor,
                        project: Project {
                            id: attempt.scope.project.clone(),
                            root: String::new(),
                        },
                        managed: true,
                        tools: vec![],
                        key: key.clone(),
                    });
                    return Ok((Status::Committed, true));
                }
                _ if !attempt.live(current_time) => return Err(Refusal::PairingExpired),
                Phase::Commit => return Err(Refusal::PairingVerification),
                Phase::Prepare => return Err(Refusal::PairingExpired),
            }
        }
        if !attempt.live(current_time) && phase == Phase::Cancel {
            return Ok((Status::Cancelled, false));
        }
        if phase == Phase::Prepare && attempt.expires() <= current_time {
            return Ok((Status::Expired, false));
        }
        if !attempt.live(current_time) {
            return Err(Refusal::PairingExpired);
        }
        if phase == Phase::Commit {
            return Err(Refusal::PairingVerification);
        }
        if book.received.len() >= ATTEMPTS
            || phase == Phase::Prepare
                && book.received.iter().any(|row| {
                    row.attempt.scope.project == attempt.scope.project
                        && row.status != Status::Cancelled
                })
        {
            return Err(Refusal::PeerMismatch);
        }
        let code_hash = digest(code(&key, &attempt)?.as_bytes());
        let status = if phase == Phase::Cancel {
            Status::Cancelled
        } else {
            Status::Pending
        };
        book.received.push(Received {
            attempt: attempt.clone(),
            credential,
            code_hash,
            misses: 0,
            status,
        });
        book.save(config)?;
        Ok((status, false))
    })?;
    if phase == Phase::Commit {
        // The installed pair and receipt are already durable. A failed cleanup
        // leaves a record that the next locked receiver operation can discard.
        let _ = pairing::update(config, |grants| {
            receiver_state(config, grants, current_time)?;
            Ok(((), false))
        });
    }
    let agent = if phase == Phase::Commit {
        let lane = channel::admit(config, hello, offer.ok_or(Refusal::PeerMismatch)?)
            .ok_or(Refusal::PeerMismatch)?;
        if !lane.is_enrollment(attempt.scope.executor, &attempt.scope.project) {
            return Err(Refusal::PeerMismatch);
        }
        Some(lane)
    } else {
        None
    };
    Ok((
        Ack {
            status,
            proof: seal(mac(&key, "recipient-reply", (phase, &attempt, status))?),
        },
        agent,
    ))
}

pub(super) fn inbox(config: &Config, request: InboxRequest) -> Decision<Value> {
    match request {
        InboxRequest::List { project } => {
            project_machine(config, &project)?;
            let now = now()?;
            let book = Book::read(config)?;
            let grants = pairing::read(config)?;
            let receipts = Receipts::read(config)?;
            let requests: Vec<_> = book.received.into_iter()
                .filter(|row| row.attempt.scope.project == project && row.attempt.live(now)
                    && row.status != Status::Cancelled
                    && !grants.outbound.iter().any(|pair| receipts.committed(pair, &row.attempt)
                        || (receipts.applied(pair).is_none() && legacy_completion(pair, row))))
                .filter_map(|row| {
                    let scope = &row.attempt.scope;
                    let label = recipient_scope(config, scope).ok()?;
                    Some(json!({"attempt":row.attempt.id,"project":label,"executor":scope.executor,
                        "checkout":scope.checkout,"expires_at":row.attempt.expires(),"approved":row.status==Status::Approved}))
                }).collect();
            Ok(json!({"requests":requests}))
        }
        InboxRequest::Approve {
            project,
            attempt,
            code,
        } => resolve(config, &project, attempt, Some(&code)),
        InboxRequest::Cancel { project, attempt } => resolve(config, &project, attempt, None),
    }
}

#[cfg(all(test, windows))]
mod tests;

pub(super) fn resolve(config: &Config, project: &str, attempt: Uuid, input: Option<&str>) -> Decision<Value> {
    pairing::update(config, |grants| {
        let current_time = now()?;
        let (mut book, receipts) = receiver_state(config, grants, current_time)?;
        if input.is_none()
            && pairing::outbound_pair(grants, project)?.is_some_and(|pair| {
                receipts
                    .applied(pair)
                    .is_some_and(|receipt| receipt.attempt == attempt)
            })
        {
            return Err(Refusal::PairingAlreadyCommitted);
        }
        let row = book
            .received
            .iter_mut()
            .find(|row| row.attempt.id == attempt && row.attempt.scope.project == project)
            .ok_or(Refusal::PairingExpired)?;
        if !row.attempt.live(current_time) || row.status == Status::Cancelled {
            return Err(Refusal::PairingExpired);
        }
        if let Err(error) = recipient_scope(config, &row.attempt.scope) {
            row.status = Status::Cancelled;
            book.save(config)?;
            return Err(error);
        }
        if let Some(code) = input {
            let code = code.trim();
            if !hex(code, 32) || digest(code.as_bytes()) != row.code_hash {
                if row.status == Status::Pending {
                    row.misses = row.misses.saturating_add(1);
                    if row.misses >= GUESSES {
                        row.status = Status::Cancelled;
                    }
                    book.save(config)?;
                }
                return Err(Refusal::PairingVerification);
            }
            row.status = Status::Approved;
        } else {
            if pairing::outbound_pair(grants, project)?.is_some() {
                return Err(Refusal::PairingAlreadyCommitted);
            }
            row.status = Status::Cancelled;
        }
        let status = row.status;
        book.save(config)?;
        Ok((json!({"status":status}), false))
    })
}
