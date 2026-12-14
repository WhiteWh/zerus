//! Local entry point for an agent on a project-initiated SSH connection.
use super::*;
use crate::{
    host::{
        pipe::{self, PipeListener, PipeStream},
        token::Identity,
    },
    project_tool::channel,
};
use sha2::{Digest, Sha256};
use std::io::BufReader;
use uuid::Uuid;

pub(super) const PARALLEL_TOOLS: usize = 4;
const LOCAL_HELLO: u8 = 1;
type Replies = Arc<Mutex<Option<HashMap<Uuid, mpsc::SyncSender<Value>>>>>;

pub(super) fn pipe_name(config: &Config, machine: Uuid) -> io::Result<String> {
    let mut hash = Sha256::new();
    hash.update(crate::host::token::user_sid()?.as_bytes());
    hash.update([0]);
    hash.update(crate::host::endpoint::fold_case(&config.dir.to_string_lossy()).as_bytes());
    hash.update([0]);
    hash.update(machine.as_bytes());
    let digest: String = hash.finalize()[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(format!("{}{digest}", pipe::PROJECT_TOOLS_PIPE_PREFIX))
}

pub(crate) fn open(config: &Config, machine: Uuid, deadline: Instant) -> io::Result<PipeStream> {
    let name = pipe_name(config, machine)?;
    let reconnect = deadline.min(Instant::now() + Duration::from_secs(3));
    let mut stream = loop {
        match pipe::connect_project_tools(&name, deadline) {
            Ok(stream) => break stream,
            Err(pipe::ConnectError::NoHost) if Instant::now() < reconnect => {
                // The broker can be releasing the previous pipe. This wait
                // precedes even the local greeting, so it cannot replay work.
                thread::sleep(reconnect.saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(50)));
            }
            Err(error) => return Err(io::Error::other(error)),
        }
    };
    DeadlineStream {
        stream: &mut stream,
        deadline,
    }
    .write_all(&[LOCAL_HELLO])?;
    Ok(stream)
}

pub(super) struct AgentPipe {
    listener: Arc<PipeListener>,
    replies: Replies,
    agent: Arc<channel::Agent>,
}

impl AgentPipe {
    pub(super) fn start(
        config: &Config,
        agent: Arc<channel::Agent>,
        output: multiplex::Output,
    ) -> io::Result<Self> {
        let identity = Arc::new(Identity::current()?);
        let listener = Arc::new(
            PipeListener::bind_project_tools(&pipe_name(config, agent.executor())?, &identity)
                .map_err(|error| io::Error::other(error.to_string()))?,
        );
        let replies = Arc::new(Mutex::new(Some(HashMap::new())));
        let server = Self {
            listener: listener.clone(),
            replies: replies.clone(),
            agent: agent.clone(),
        };
        thread::spawn(move || {
            let active = Arc::new(AtomicUsize::new(0));
            while let Ok(mut pipe) = listener.accept() {
                if active.load(Ordering::SeqCst) >= PARALLEL_TOOLS {
                    pipe.shutdown();
                    continue;
                }
                active.fetch_add(1, Ordering::SeqCst);
                let (agent, output, replies, identity, active) = (
                    agent.clone(),
                    output.clone(),
                    replies.clone(),
                    identity.clone(),
                    active.clone(),
                );
                thread::spawn(move || {
                    let _ = relay(&mut pipe, &identity, &agent, &output, &replies);
                    pipe.shutdown();
                    active.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        Ok(server)
    }

    pub(super) fn extend(&self, incoming: &channel::Agent) -> bool {
        self.agent.extend(incoming)
    }

    pub(super) fn refresh(&self, incoming: &channel::Agent) -> bool {
        self.agent.refresh(incoming)
    }

    pub(super) fn deliver(&self, body: Value) {
        let Some(id) = body["request_id"]
            .as_str()
            .and_then(|text| Uuid::parse_str(text).ok())
        else {
            return;
        };
        let sender = self
            .replies
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|replies| replies.get(&id).cloned());
        if let Some(sender) = sender {
            let _ = sender.try_send(body);
        }
    }
}

impl Drop for AgentPipe {
    fn drop(&mut self) {
        self.listener.close();
        // Losing the SSH connection releases every waiting MCP caller.
        self.replies.lock().unwrap().take();
    }
}

fn relay(
    pipe: &mut PipeStream,
    identity: &Identity,
    agent: &channel::Agent,
    output: &multiplex::Output,
    replies: &Replies,
) -> io::Result<()> {
    let deadline = Instant::now() + channel::HANDSHAKE_WAIT;
    let mut stream = DeadlineStream {
        stream: pipe,
        deadline,
    };
    let mut hello = [0];
    stream.read_exact(&mut hello)?;
    // Windows can check the connection token after the first client write.
    if hello != [LOCAL_HELLO] || stream.stream.authenticate_project_tools(identity).is_err() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    agent.greet(&mut stream)?;
    let (id, wire, extension) = agent.authorize(&mut BufReader::new(&mut stream))?;
    if let Some(extension) = extension {
        stream.deadline = Instant::now() + extension;
    }
    let (sender, waiting) = mpsc::sync_channel(1);
    {
        use std::collections::hash_map::Entry;
        let mut entries = replies.lock().unwrap();
        let entries = entries.as_mut().ok_or(io::ErrorKind::BrokenPipe)?;
        match entries.entry(id) {
            Entry::Vacant(slot) => {
                slot.insert(sender);
            }
            Entry::Occupied(_) => return Err(io::ErrorKind::AlreadyExists.into()),
        }
    }
    // Use the existing writer and its reserved connection lane. A congested
    // connection can refuse a tool; it cannot stall normal session traffic.
    let answer = output.try_put(0, wire).and_then(|()| {
        waiting
            .recv_timeout(stream.deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| io::ErrorKind::BrokenPipe.into())
    });
    if let Some(entries) = replies.lock().unwrap().as_mut() {
        entries.remove(&id);
    }
    crate::project_tool::write_channel_reply(&mut stream, &answer?)
}
