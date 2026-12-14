//! Project-tool messages on a local pipe owned by the authenticated peer lane.
use super::*;
#[cfg(windows)]
use std::io::BufReader;
use std::{
    io::{BufRead, Write},
    sync::atomic::{AtomicBool, Ordering},
};

const MAX_HELLO: usize = 512;
pub(super) const MAX_SIGNED_CALL: usize = MAX_MCP_CALL + 8192;
const MAX_REPLY: usize = MAX_MCP_RESULT + 1024;
pub(super) const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const REPLY_GRACE_MS: u64 = 5_000;
pub(super) const LOCAL_REPLY_GRACE_MS: u64 = 2_000;

#[cfg(windows)]
pub(super) fn reply_extension(call: &Call) -> Option<Duration> {
    call.extended_wait()
        .then(|| Duration::from_millis(call.limits.timeout_ms + REPLY_GRACE_MS))
}

pub(super) fn read_message<T: serde::de::DeserializeOwned>(
    reader: &mut impl BufRead,
    max: usize,
) -> io::Result<T> {
    let mut bytes = Vec::new();
    reader.take(max as u64 + 2).read_until(b'\n', &mut bytes)?;
    if bytes.len() > max + 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Oversized project tool message",
        ));
    }
    if bytes.pop() != Some(b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "Incomplete project tool message",
        ));
    }
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}

pub(super) fn write_message(
    writer: &mut impl Write,
    message: &impl Serialize,
    max: usize,
) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(message).map_err(io::Error::other)?;
    if bytes.len() > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Oversized project tool message",
        ));
    }
    bytes.push(b'\n');
    writer.write_all(&bytes)?;
    writer.flush()
}

#[cfg(test)]
pub(super) fn serve(
    mut reader: impl BufRead,
    mut writer: impl Write,
    machine_id: Uuid,
    execute: impl FnOnce(&Challenge, &SignedCall) -> Decision<Value>,
) -> io::Result<()> {
    let challenge = Challenge {
        schema: SCHEMA,
        machine_id,
        nonce: Uuid::new_v4(),
    };
    write_message(&mut writer, &challenge, MAX_HELLO)?;
    let signed: SignedCall = read_message(&mut reader, MAX_SIGNED_CALL)?;
    let reply = Reply::new(&signed.call, execute(&challenge, &signed));
    write_message(&mut writer, &reply, MAX_REPLY)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LinkFailure {
    BeforeProof,
    AfterProof,
}

#[cfg(test)]
pub(super) fn exchange(
    reader: impl BufRead,
    writer: impl Write,
    call: &Call,
    grant: &Grant,
    sent: &AtomicBool,
    prove_live: impl FnOnce() -> Decision<()>,
) -> Result<Reply, LinkFailure> {
    exchange_with_wait(reader, writer, call, grant, sent, prove_live, |_| {})
}

fn exchange_with_wait<R: BufRead>(
    mut reader: R,
    mut writer: impl Write,
    call: &Call,
    grant: &Grant,
    sent: &AtomicBool,
    prove_live: impl FnOnce() -> Decision<()>,
    after_send: impl FnOnce(&mut R),
) -> Result<Reply, LinkFailure> {
    let hello: Value =
        read_message(&mut reader, MAX_HELLO).map_err(|_| LinkFailure::BeforeProof)?;
    if hello["schema"] != SCHEMA {
        return Ok(Reply::new(call, Err(Refusal::UnsupportedPeer)));
    }
    let challenge: Challenge =
        serde_json::from_value(hello).map_err(|_| LinkFailure::BeforeProof)?;
    let proof = (|| {
        if challenge.nonce.is_nil() {
            return Err(Refusal::UnsupportedPeer);
        }
        if challenge.machine_id != grant.peer_machine_id {
            return Err(Refusal::PeerMismatch);
        }
        prove_live()?;
        let mac = grant.mac(&challenge, call)?;
        Ok(STANDARD.encode(mac.finalize().into_bytes()))
    })();
    let signed = match proof {
        Ok(proof) => SignedCall {
            call: call.clone(),
            proof,
        },
        Err(code) => return Ok(Reply::new(call, Err(code))),
    };
    // From this point delivery is uncertain if the link drops. Never replay
    // through another transport, including when the write only partly succeeds.
    sent.store(true, Ordering::Release);
    write_message(&mut writer, &signed, MAX_SIGNED_CALL).map_err(|_| LinkFailure::AfterProof)?;
    drop(writer);
    after_send(&mut reader);
    let reply: Reply = read_message(&mut reader, MAX_REPLY).map_err(|_| LinkFailure::AfterProof)?;
    if reply.schema != SCHEMA || reply.request_id != call.request_id || reply.tool != call.tool {
        return Err(LinkFailure::AfterProof);
    }
    if let Outcome::Ok { result } = &reply.outcome {
        let bytes = serde_json::to_vec(result).map_err(|_| LinkFailure::AfterProof)?;
        if bytes.len() > call.limits.max_bytes {
            return Err(LinkFailure::AfterProof);
        }
    }
    Ok(reply)
}

#[cfg(windows)]
pub(super) fn connect(config: &Config, call: &Call, grant: &Grant) -> Decision<Reply> {
    connect_with_proof(config, call, grant, || super::prove_live(config, call))
}

#[cfg(windows)]
pub(super) fn connect_with_proof(
    config: &Config,
    call: &Call,
    grant: &Grant,
    prove_live: impl FnOnce() -> Decision<()>,
) -> Decision<Reply> {
    call.validate()?;
    let deadline = Instant::now() + EXCHANGE_TIMEOUT;
    let mut pipe = crate::peer_channel::open_project_tools(config, grant.peer_machine_id, deadline)
        .map_err(|_| Refusal::ToolUnavailable)?;
    let mut writer = pipe.try_clone().map_err(|_| Refusal::ToolUnavailable)?;
    exchange_with_wait(
        BufReader::new(crate::peer_channel::DeadlineStream {
            stream: &mut pipe,
            deadline,
        }),
        crate::peer_channel::DeadlineStream {
            stream: &mut writer,
            deadline,
        },
        call,
        grant,
        &AtomicBool::new(false),
        prove_live,
        |reader| {
            if let Some(wait) = reply_extension(call) {
                reader.get_mut().deadline =
                    Instant::now() + wait + Duration::from_millis(LOCAL_REPLY_GRACE_MS);
            }
        },
    )
    .map_err(|failure| match failure {
        LinkFailure::BeforeProof => Refusal::ToolUnavailable,
        LinkFailure::AfterProof => Refusal::OutcomeUnknown,
    })
}

#[cfg(not(windows))]
pub(super) fn connect(_: &Config, _: &Call, _: &Grant) -> Decision<Reply> {
    Err(Refusal::UnsupportedPeer)
}
