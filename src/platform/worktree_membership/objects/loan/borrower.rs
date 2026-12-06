//! One received DATA loan from the original native holder. This cannot
//! construct a stop permit, select an own-helper image, reconnect or retire a
//! phase. Keep it until the original helper and all its actual resources end.
use super::{peer::Peer, receive_transfer, transport, Scope};
use std::{
    io,
    mem::{offset_of, size_of},
    os::{
        fd::AsRawFd,
        unix::net::UnixStream,
    },
    time::{Duration, Instant},
};
use zerus_client_core::worktree_programs::{
    custody::{Binding, PHASE_MILLIS},
    invocation::Intent,
};

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "the original checkout holder is unavailable",
    )
}
fn check(until: Instant) -> io::Result<()> {
    if Instant::now() >= until {
        Err(io::ErrorKind::TimedOut.into())
    } else {
        Ok(())
    }
}
fn socket() -> io::Result<UnixStream> {
    zerus_client_core::unix_spawn::nonblocking_stream()
}
fn connect(path: &str, until: Instant) -> io::Result<UnixStream> {
    check(until)?;
    if !path.starts_with('/') || path.len() > 100 || path.as_bytes().contains(&0) {
        return Err(invalid());
    }
    let stream = socket()?;
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    address.sun_family = libc::AF_UNIX as _;
    for (target, source) in address.sun_path.iter_mut().zip(path.bytes()) {
        *target = source as _;
    }
    let length = offset_of!(libc::sockaddr_un, sun_path) + path.len() + 1;
    #[cfg(target_os = "macos")]
    {
        address.sun_len = length as _;
    }
    let result = unsafe {
        libc::connect(
            stream.as_raw_fd(),
            (&address as *const libc::sockaddr_un).cast(),
            length as _,
        )
    };
    if result < 0 {
        let error = io::Error::last_os_error();
        if !matches!(
            error.raw_os_error(),
            Some(libc::EINPROGRESS | libc::EALREADY | libc::EINTR | libc::EAGAIN)
        ) {
            return Err(error);
        }
        loop {
            check(until)?;
            let remaining = until
                .saturating_duration_since(Instant::now())
                .as_millis()
                .saturating_add(1)
                .min(i32::MAX as u128) as i32;
            let mut poll = libc::pollfd {
                fd: stream.as_raw_fd(),
                events: libc::POLLOUT,
                revents: 0,
            };
            let n = unsafe { libc::poll(&mut poll, 1, remaining) };
            if n < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                return Err(io::Error::last_os_error());
            }
            if n <= 0 {
                continue;
            }
            let mut error = 0i32;
            let mut length = size_of::<i32>() as libc::socklen_t;
            if unsafe {
                libc::getsockopt(
                    stream.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_ERROR,
                    (&mut error as *mut i32).cast(),
                    &mut length,
                )
            } != 0
            {
                return Err(io::Error::last_os_error());
            }
            if length as usize != size_of::<i32>() {
                return Err(invalid());
            }
            if error != 0 {
                return Err(io::Error::from_raw_os_error(error));
            }
            break;
        }
    }
    check(until)?;
    Ok(stream)
}

#[derive(Clone, PartialEq)]
enum Original {
    Stop(Intent),
    Cleanup(zerus_client_core::worktree_programs::cleanup::Intent),
}
impl Original {
    fn valid(&self) -> bool {
        match self {
            Self::Stop(i) => i.valid(),
            Self::Cleanup(i) => i.valid(),
        }
    }
    fn custody(&self) -> Intent {
        match self {
            Self::Stop(i) => i.clone(),
            Self::Cleanup(i) => i.custody(),
        }
    }
    fn binding(&self) -> Binding {
        match self {
            Self::Stop(i) => Binding::for_input(&i.pipeline, &i.input),
            Self::Cleanup(i) => Binding::for_cleanup(&i.pipeline, &i.input),
        }
    }
}
pub(crate) struct Borrowed {
    scope: Scope,
    holder: Peer,
    stream: UnixStream,
    original: Original,
    holder_root_descriptor: i32,
    until: Instant,
}
impl Borrowed {
    /// The serialized holder PID is only the original parent's correlation
    /// data. Kernel credentials/birth/image pinning independently establish
    /// this socket peer; NONE of that supplies stop/Force consent.
    pub(crate) fn acquire(intent: &Intent, until: Instant) -> io::Result<Self> {
        let result = Self::acquire_original(Original::Stop(intent.clone()), until)?;
        result.current(intent)?;
        Ok(result)
    }
    pub(crate) fn acquire_cleanup(
        intent: &zerus_client_core::worktree_programs::cleanup::Intent,
        until: Instant,
    ) -> io::Result<Self> {
        let result = Self::acquire_original(Original::Cleanup(intent.clone()), until)?;
        result.current_cleanup(intent)?;
        Ok(result)
    }
    fn acquire_original(original: Original, until: Instant) -> io::Result<Self> {
        if !original.valid() {
            return Err(invalid());
        }
        let until = until.min(Instant::now() + Duration::from_millis(PHASE_MILLIS));
        let intent = original.custody();
        let holder = &intent.holder;
        let peer = Peer::pin(
            holder.pid,
            &holder.birth,
            holder.parent,
            holder.audit.as_ref(),
            until,
        )?;
        let stream = connect(&intent.socket, until)?;
        peer.current(&stream, until)?;
        let binding = original.binding();
        transport::send(
            &stream,
            &binding.bytes().map_err(io::Error::other)?,
            &[],
            until,
        )?;
        let (bytes, fds) = transport::receive(&stream, until)?;
        peer.current(&stream, until)?;
        let (scope, until, holder_root_descriptor) =
            receive_transfer(&bytes, fds, &binding, &intent.input.manifest, until)?;
        let result = Self {
            scope,
            holder: peer,
            stream,
            original,
            holder_root_descriptor,
            until,
        };
        result.current_native()?;
        Ok(result)
    }
    pub(crate) fn programs(
        &self,
        intent: &Intent,
    ) -> io::Result<Vec<zerus_client_core::worktree_programs::Program>> {
        self.current(intent)?;
        let rows = crate::platform::worktree_membership::programs_borrowed(
            &self.scope,
            &self.holder,
            &self.stream,
            self.holder_root_descriptor,
            self.until,
        )?;
        self.current(intent)?;
        Ok(rows)
    }
    pub(crate) fn deadline(&self) -> Instant {
        self.until
    }
    pub(crate) fn scope(&self) -> &Scope {
        &self.scope
    }
    pub(crate) fn current(&self, intent: &Intent) -> io::Result<()> {
        if !matches!(&self.original, Original::Stop(original) if original == intent) {
            return Err(invalid());
        }
        self.current_native()
    }
    pub(crate) fn current_cleanup(
        &self,
        intent: &zerus_client_core::worktree_programs::cleanup::Intent,
    ) -> io::Result<()> {
        if !matches!(&self.original, Original::Cleanup(original) if original == intent) {
            return Err(invalid());
        }
        self.current_native()
    }
    pub(crate) fn programs_cleanup(
        &self,
        intent: &zerus_client_core::worktree_programs::cleanup::Intent,
    ) -> io::Result<Vec<zerus_client_core::worktree_programs::Program>> {
        self.current_cleanup(intent)?;
        let rows = crate::platform::worktree_membership::programs_borrowed(
            &self.scope,
            &self.holder,
            &self.stream,
            self.holder_root_descriptor,
            self.until,
        )?;
        self.current_cleanup(intent)?;
        Ok(rows)
    }
    fn current_native(&self) -> io::Result<()> {
        check(self.until)?;
        self.holder.current(&self.stream, self.until)?;
        self.scope.current(self.until)?;
        self.holder.current(&self.stream, self.until)?;
        check(self.until)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    const TEST_CHURN: &str = "ZERUS_PROGRAM_LOAN_TEST_CHURN";

    #[test]
    fn local_connect_is_bounded_close_on_exec_and_never_accepts_a_non_socket_or_relative_name() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("holder");
        let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let stream = connect(
            path.to_str().unwrap(),
            Instant::now() + Duration::from_secs(2),
        )
        .unwrap();
        assert!(unsafe { libc::fcntl(stream.as_raw_fd(), libc::F_GETFD) } & libc::FD_CLOEXEC != 0);
        assert!(unsafe { libc::fcntl(stream.as_raw_fd(), libc::F_GETFL) } & libc::O_NONBLOCK != 0);
        assert!(connect(path.to_str().unwrap(), Instant::now()).is_err());
        assert!(connect("relative", Instant::now() + Duration::from_secs(2)).is_err());
        let file = temporary.path().join("regular");
        std::fs::write(&file, b"not a holder").unwrap();
        assert!(connect(
            file.to_str().unwrap(),
            Instant::now() + Duration::from_secs(2)
        )
        .is_err());
    }
    #[test]
    fn the_actual_original_peer_and_transferred_scope_live_through_the_receivers_release() {
        // Even the isolated libtest lender has its coordinator thread. Keep
        // the exact descriptor-table proof required by the original fixture.
        #[cfg(target_os = "linux")]
        if !crate::platform::worktree_membership::kcmp_available() {
            return;
        }
        #[cfg(target_os = "linux")]
        {
            assert_eq!(
                with_churning_harness(|path| check_lender(Some(path), true)),
                4,
            );
            assert_eq!(with_churning_harness(|path| isolated_lender(Some(path))), 1);
        }
        #[cfg(not(target_os = "linux"))]
        isolated_lender(None);
    }

    fn isolated_lender(churn: Option<&Path>) {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "platform::worktree_membership::objects::loan::borrower::tests::isolated_lender_fixture",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_remove(TEST_CHURN);
        if let Some(path) = churn {
            child.env(TEST_CHURN, path);
        }
        let output = child.output().unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    #[ignore = "run by the private lender fixture wrapper"]
    fn isolated_lender_fixture() {
        let churn = std::env::var_os(TEST_CHURN).map(std::path::PathBuf::from);
        check_lender(churn.as_deref(), false);
    }

    #[cfg(target_os = "linux")]
    fn with_churning_harness(run: impl FnOnce(&Path)) -> usize {
        use std::{
            io::{Read, Write},
            os::unix::net::UnixListener,
            sync::mpsc,
        };

        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("churn");
        let listener = UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        std::thread::scope(|scope| {
            let churn = scope.spawn(|| {
                let deadline = Instant::now() + Duration::from_secs(8);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock
                            && Instant::now() < deadline =>
                        {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        Err(error) => panic!("test churn connection: {error}"),
                    }
                };
                stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                stream.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut parked = Vec::new();
                let mut byte = [0];
                while stream.read(&mut byte).unwrap() == 1 {
                    assert_eq!(byte, *b"P");
                    assert!(parked.len() < 4);
                    let (release, stay) = mpsc::channel::<()>();
                    let (entered, started) = mpsc::sync_channel(0);
                    scope.spawn(move || {
                        entered.send(()).unwrap();
                        let _ = stay.recv();
                    });
                    started.recv_timeout(Duration::from_secs(3)).unwrap();
                    parked.push(release);
                    stream.write_all(b"P").unwrap();
                }
                parked.len()
            });
            run(&path);
            churn.join().unwrap()
        })
    }

    fn check_lender(churn: Option<&Path>, expect_unsettled: bool) {
        // Native DATA mechanism only. The test harness peer supplies neither
        // canonical frontend registration nor a stop/Force confirmation.
        use super::super::{
            holder::Holder,
            peer::{own_audit, tests::Fixture},
        };
        use std::io::Write;
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let scope = Scope::open(&root, Instant::now() + Duration::from_secs(3)).unwrap();
        let capture = zerus_client_core::termination_cleanup::Capture {
            target: zerus_client_core::Target {
                computer: String::new(),
                name: "codex/example/original".into(),
                run_id: "run".into(),
                conversation_id: "conversation".into(),
            },
            machine: uuid::Uuid::new_v4().to_string(),
            root: root.to_str().unwrap().into(),
            common_dir: "/srv/example/main/.git".into(),
            owner_id: uuid::Uuid::new_v4().to_string(),
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let original = String::from_utf8(
            capture
                .invocation(&uuid::Uuid::new_v4().to_string())
                .unwrap()
                .stdin
                .unwrap(),
        )
        .unwrap();
        let input = zerus_client_core::worktree_programs::stop::Input {
            request_id: uuid::Uuid::new_v4().to_string(),
            confirmation_id: uuid::Uuid::new_v4().to_string(),
            source: zerus_client_core::worktree_programs::stop::Source::Service {
                epoch: uuid::Uuid::new_v4().to_string(),
            },
            original,
            archive_id: uuid::Uuid::new_v4().to_string(),
            stop: zerus_client_core::worktree_programs::stop::Kind::Normal,
            manifest: zerus_client_core::worktree_programs::Manifest {
                abi: zerus_client_core::worktree_programs::ABI.into(),
                id: uuid::Uuid::new_v4().to_string(),
                capture,
                configuration: "a".repeat(64),
                boot: uuid::Uuid::new_v4().to_string(),
                checkout: scope.identity().clone(),
                issued: now,
                expires: now + 300,
                programs: vec![],
            },
        };
        let pipeline = uuid::Uuid::new_v4().to_string();
        let mut holder = Holder::new(scope, input.manifest.clone(), pipeline.clone(), now).unwrap();
        let mut receiver = match churn {
            Some(path) => Fixture::with_churn(path),
            None => Fixture::start("original"),
        };
        let bound = Instant::now() + Duration::from_secs(3);
        holder.arm(&input, receiver.original(), now, bound).unwrap();
        let native = crate::platform::process_identity(std::process::id()).unwrap();
        let intent = Intent {
            input: Box::new(input),
            pipeline,
            holder: zerus_client_core::worktree_programs::custody::NativeChild {
                pid: std::process::id(),
                parent: native.parent,
                birth: native.birth,
                audit: own_audit().unwrap(),
            },
            socket: receiver.path.to_str().unwrap().into(),
        };
        assert!(intent.valid());
        let bytes = serde_json::to_vec(&intent).unwrap();
        let pipe = receiver.child.stdin.as_mut().unwrap();
        pipe.write_all(if expect_unsettled { b"U" } else { b"B" })
            .unwrap();
        pipe.write_all(&(bytes.len() as u32).to_be_bytes()).unwrap();
        pipe.write_all(&bytes).unwrap();
        pipe.flush().unwrap();
        let socket = loop {
            match receiver.listener.accept() {
                Ok((socket, _)) => break socket,
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < bound =>
                {
                    std::thread::sleep(Duration::from_millis(1))
                }
                Err(error) => panic!("original borrower connection: {error}"),
            }
        };
        holder.lend_next(&socket).unwrap();
        let (bytes, fds) = transport::receive(&receiver.socket, bound).unwrap();
        let expected: &[u8] = if expect_unsettled {
            b"unsettled lender refused"
        } else {
            b"borrowed original native objects"
        };
        assert_eq!(bytes, expected);
        assert!(fds.is_empty());
        let binding = Binding::for_input(&intent.pipeline, &intent.input);
        assert!(
            holder.joined(&binding.bytes().unwrap()).is_err(),
            "live receiver is not settled"
        );
        receiver
            .child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(b"R")
            .unwrap();
        drop(receiver.child.stdin.take());
        assert!(receiver.child.wait().unwrap().success());
        holder.joined(&binding.bytes().unwrap()).unwrap();
        assert!(holder.settled());
    }
}
