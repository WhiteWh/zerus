//! A shared connection belongs to one broker generation. Only setup and
//! capability probes can retry on another generation, before sending work.
use super::*;
use crate::{
    host::pipe::{PipeListener, PipeStream},
    project_tool::channel::{Executor, Hello},
};
use std::{fs::File, path::Path};

const RETIRE_PROBE: Duration = Duration::from_secs(2);
const RETIRE: Duration = Duration::from_secs(7);

pub(super) fn generation() -> Option<String> {
    let path = running_image()?;
    image_generation(&File::open(path).ok()?)
        .ok()
        .map(|(stamp, _)| stamp)
}

fn running_image() -> Option<PathBuf> {
    // The kernel reports the mapped image's aside name after CLI staging.
    // A process still running that image must keep its own generation.
    platform::describe(std::process::id()).map(|image| image.executable.into())
}

fn image_generation(image: &File) -> io::Result<(String, u64)> {
    let (file, meta) = platform::FileIdentity::with_metadata(image)?;
    if !meta.is_file() {
        return Err(unavailable("the peer broker image is not a regular file"));
    }
    let size = meta.len();
    let stamp = format!(
        "{:x}:{:x}:{}:{}:{}",
        file.device, file.inode, file.modified, file.modified_nanos, size
    );
    Ok((stamp, size))
}

pub(super) fn failed(config: &Config, alias: &str, managed: bool) -> bool {
    if !failed_recently(config, alias, None) {
        return false;
    }
    if !managed {
        return true;
    }
    let Some(generation) = generation() else {
        return true;
    };
    std::fs::File::open(failed_marker(config, alias))
        .ok()
        .and_then(|file| {
            let mut prefix = String::new();
            file.take(256).read_to_string(&mut prefix).ok()?;
            Some(prefix.lines().next() == Some(generation.as_str()))
        })
        .unwrap_or(true)
}

fn unavailable(message: &'static str) -> io::Error {
    io::Error::other(message)
}

fn control(stream: &mut PipeStream, request: Value, deadline: Instant) -> io::Result<Value> {
    let mut timed = DeadlineStream { stream, deadline };
    write_frame(&mut timed, &request)?;
    read_frame(&mut timed)?.ok_or_else(|| unavailable("peer broker capability reply ended"))
}

pub(super) fn connect_current(
    config: &Config,
    name: &str,
    alias: &str,
    deadline: Instant,
) -> io::Result<PipeStream> {
    current(config, name, alias, deadline).map(|(stream, _)| stream)
}

/// Share the watch capability probe. No data is consumed before the selected
/// broker is ready, and the admitted pipe comes from the same process.
pub(super) fn current(
    config: &Config,
    name: &str,
    alias: &str,
    deadline: Instant,
) -> io::Result<(PipeStream, Value)> {
    let unavailable_pipe = || unavailable("peer broker is unavailable");
    let deadline = deadline.min(Instant::now() + START);
    let local = running_image().ok_or_else(unavailable_pipe)?;
    let (local_generation, _) = image_generation(&File::open(&local)?)?;
    for retry in 0..=1 {
        let mut probe =
            connect(config, name, alias, true, deadline).ok_or_else(unavailable_pipe)?;
        let pid = probe.server_pid()?;
        let birth = platform::process_birth(pid);
        let capabilities = control(&mut probe, json!({"channel":"capabilities"}), deadline)?;
        probe.shutdown();
        if capabilities["hello"] != 1 || capabilities["protocol"] != 2 {
            return Err(unavailable("peer broker does not advertise protocol 2"));
        }
        let advertised = capabilities["broker_generation"].as_str();
        if capabilities["project_tools_transport"] == true
            && advertised.is_some_and(|stamp| {
                stamp == local_generation
                    || same_build(pid, stamp, &local, &local_generation, deadline)
            })
        {
            let stream = crate::host::pipe::connect(name, deadline).map_err(io::Error::other)?;
            if stream.server_pid()? == pid
                && platform::process_birth(pid) == birth
                && birth.is_some()
            {
                return Ok((stream, capabilities));
            }
            continue;
        }
        if retry == 1 {
            break;
        }
        let retire_deadline = deadline.min(Instant::now() + RETIRE);
        let birth =
            birth.ok_or_else(|| unavailable("cannot verify the obsolete broker process"))?;
        let exact = match platform::PinnedProcess::pin(pid, &birth) {
            Ok(exact) => exact,
            Err(_) if platform::process_birth(pid).as_deref() != Some(birth.as_str()) => continue,
            Err(reason) => return Err(io::Error::other(reason)),
        };
        if let Some(old_generation) = advertised {
            let mut stream = connect(config, name, alias, false, retire_deadline)
                .ok_or_else(unavailable_pipe)?;
            if stream.server_pid()? != pid {
                continue;
            }
            if control(
                &mut stream,
                json!({"channel":"retire","broker_generation":old_generation}),
                retire_deadline.min(Instant::now() + RETIRE_PROBE),
            )?["retiring"]
                != true
            {
                return Err(unavailable("the broker did not verify its replacement"));
            }
            stream.shutdown();
        } else if capabilities.get("broker_generation").is_none() {
            retire_legacy(config, alias, pid, &exact)?;
        } else {
            return Err(unavailable(
                "the peer broker did not report a usable generation",
            ));
        }
        while exact.alive() && Instant::now() < retire_deadline {
            thread::sleep(Duration::from_millis(20));
        }
        if exact.alive() {
            return Err(unavailable("the obsolete peer broker is still draining"));
        }
    }
    Err(unavailable(
        "a current peer broker could not be established",
    ))
}

fn same_build(
    pid: u32,
    advertised: &str,
    local: &Path,
    local_generation: &str,
    deadline: Instant,
) -> bool {
    let Some(broker) = platform::describe(pid) else {
        return false;
    };
    let compare = || -> io::Result<bool> {
        let mut broker = File::open(broker.executable)?;
        let mut local = File::open(local)?;
        let (broker_stamp, broker_size) = image_generation(&broker)?;
        let (local_stamp, local_size) = image_generation(&local)?;
        if broker_stamp != advertised
            || local_stamp != local_generation
            || broker_size != local_size
        {
            return Ok(false);
        }
        if !same_bytes(&mut broker, &mut local, broker_size, deadline)? {
            return Ok(false);
        }
        Ok(image_generation(&broker)?.0 == broker_stamp
            && image_generation(&local)?.0 == local_stamp)
    };
    compare().unwrap_or(false)
}

fn same_bytes(
    left: &mut impl Read,
    right: &mut impl Read,
    mut remaining: u64,
    deadline: Instant,
) -> io::Result<bool> {
    let mut a = vec![0; 64 * 1024];
    let mut b = vec![0; a.len()];
    while remaining != 0 {
        if Instant::now() >= deadline {
            return Ok(false);
        }
        let count = remaining.min(a.len() as u64) as usize;
        left.read_exact(&mut a[..count])?;
        right.read_exact(&mut b[..count])?;
        if a[..count] != b[..count] {
            return Ok(false);
        }
        remaining -= count as u64;
    }
    Ok(true)
}

fn retire_legacy(
    config: &Config,
    alias: &str,
    pid: u32,
    exact: &platform::PinnedProcess,
) -> io::Result<()> {
    let expected = std::env::current_exe()?;
    let verified_image =
        platform::describe(pid).is_some_and(|image| legacy_broker(&image, &expected, alias));
    if !verified_peer(config, alias) || !verified_image || pid == std::process::id() {
        return Err(unavailable(
            "the legacy peer broker identity could not be verified",
        ));
    }
    // This broker predates a retire command. It owns its SSH client in a
    // kill-on-close job. No session host or native process is in that job.
    // Any client with a submitted command sees link loss on its original call.
    exact.kill().map_err(io::Error::other)
}

pub(super) fn verified_peer(config: &Config, alias: &str) -> bool {
    crate::swarm::project_tool_peers(config)
        .is_ok_and(|peers| peers.iter().any(|(peer, _)| peer == alias))
}

fn legacy_broker(image: &platform::ProcessImage, installed: &Path, alias: &str) -> bool {
    fn normalized(value: &str) -> String {
        crate::host::endpoint::fold_case(value.trim_start_matches(r"\\?\"))
    }
    let Some(installed) = installed.to_str() else {
        return false;
    };
    let installed_path = Path::new(installed.trim_start_matches(r"\\?\"));
    let observed_path = Path::new(image.executable.trim_start_matches(r"\\?\"));
    let parent = |path: &Path| path.parent().and_then(Path::to_str).map(normalized);
    // Windows reports the image's maintained aside name after a stable CLI
    // update. The original argv still names the stable CLI.
    let maintained_aside = installed_path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("hgs.exe"))
        && parent(observed_path) == parent(installed_path)
        && observed_path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(crate::host::staging::is_aside);
    let expected = normalized(installed);
    (normalized(&image.executable) == expected || maintained_aside) && image.argv.as_deref().is_some_and(|args| {
        matches!(args, [program, private, verb, target] if
            normalized(program) == expected && private == "__peer" && verb == "broker" && target == alias)
    })
}

pub(super) fn watch_pairing(
    executor: Arc<Executor>,
    hello: Hello,
    mut last: Option<Value>,
    writer: Arc<Mutex<impl Write + Send + 'static>>,
    listener: Arc<PipeListener>,
) {
    thread::spawn(move || loop {
        thread::sleep(Duration::from_secs(2));
        if let Some(offer) = offer_change(&executor, &hello, &mut last) {
            if write_frame(&mut *writer.lock().unwrap(), &offer).is_err() {
                listener.close();
                return;
            }
        }
    });
}

pub(crate) fn offer_change(
    executor: &Executor,
    hello: &Hello,
    last: &mut Option<Value>,
) -> Option<Value> {
    let next = executor.initial_offer(hello);
    if *last == next {
        return None;
    }
    *last = next.clone();
    let mut offer = next?;
    offer["project_tools"] = json!("refresh");
    Some(offer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_comparison_checks_contents_across_chunks_and_respects_the_budget() {
        let original = vec![0x42; 64 * 1024 + 1];
        let mut modified = original.clone();
        *modified.last_mut().unwrap() = 0x41;
        let now = Instant::now();
        let deadline = now + Duration::from_secs(2);
        let bytes = original.len() as u64;
        assert!(same_bytes(
            &mut original.as_slice(),
            &mut original.as_slice(),
            bytes,
            deadline
        )
        .unwrap());
        assert!(!same_bytes(
            &mut original.as_slice(),
            &mut modified.as_slice(),
            bytes,
            deadline
        )
        .unwrap());
        assert!(!same_bytes(
            &mut original.as_slice(),
            &mut original.as_slice(),
            bytes,
            now
        )
        .unwrap());
    }

    #[test]
    fn legacy_broker_retirement_requires_the_exact_image_and_command() {
        let installed = Path::new(r"C:\example\Zerus\hgs.exe");
        let image = |path: &str, argv: &[&str]| platform::ProcessImage {
            executable: path.into(),
            argv: Some(argv.iter().map(|arg| (*arg).into()).collect()),
        };
        let path = r"c:\example\zerus\hgs.exe";
        let broker = image(path, &[path, "__peer", "broker", "agent"]);
        assert!(legacy_broker(&broker, installed, "agent"));
        assert!(legacy_broker(
            &image(
                r"C:\example\Zerus\hgs.exe.old-1760371200-0a1b2c3d",
                &[path, "__peer", "broker", "agent"]
            ),
            installed,
            "agent"
        ));
        assert!(!legacy_broker(
            &image(
                r"C:\example\other\hgs.exe.old-1760371200-0a1b2c3d",
                &[path, "__peer", "broker", "agent"]
            ),
            installed,
            "agent"
        ));
        assert!(!legacy_broker(&broker, installed, "other"));
        assert!(!legacy_broker(
            &image(
                r"C:\example\other\hgs.exe",
                &[path, "__peer", "broker", "agent"]
            ),
            installed,
            "agent",
        ));
        assert!(!legacy_broker(
            &image(path, &[path, "__peer", "serve", "agent"]),
            installed,
            "agent"
        ));
        assert!(!legacy_broker(
            &image(path, &[path, "__host", "serve", "agent"]),
            installed,
            "agent"
        ));
    }
}
