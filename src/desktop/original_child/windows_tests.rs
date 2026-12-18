use super::*;
use std::os::windows::fs::OpenOptionsExt;

const PROBE: &str = "desktop::original_child::tests::custody_probe";

#[test]
#[ignore = "exact isolated subprocess only"]
fn custody_probe() {
    assert_eq!(
        std::env::var("ZERUS_WINDOWS_CUSTODY_TEST").as_deref(),
        Ok(PROBE)
    );
    let path = std::env::var_os("ZERUS_WINDOWS_TEST_LOCK").unwrap();
    // The parent drops its copy before sending EOF in the standalone test.
    let mut input = Vec::new();
    io::stdin().read_to_end(&mut input).unwrap();
    assert_eq!(input, b"frozen");
    assert_eq!(
        std::fs::File::open(path).unwrap_err().raw_os_error(),
        Some(32)
    );
    eprint!("bounded diagnostic");
}

#[test]
fn windows_original_process_holds_custody_and_drains_exact_input() {
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("lock");
    let file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .share_mode(0)
        .open(&path)
        .unwrap();
    let lock = InheritedLock::from_exclusive(file);
    let pin = own().unwrap();
    let program = pin.path();
    let args = ["--exact", PROBE, "--ignored", "--nocapture"].map(str::to_owned);
    let spec = || Spec {
        custody_env: "ZERUS_TEST_IGNORE_FD",
        input: Input::Frozen {
            stdin: Stdin::Bytes(b"frozen"),
            unwritten: "input",
        },
        output: Output::StderrPrefix(7),
        codes: Codes {
            unobserved: "wait",
            unreadable: "pipe",
            signalled: "signal",
            timed_out: "timeout",
            retained: "retained",
        },
        retain: None,
    };
    let until = Instant::now() + Duration::from_secs(30);
    assert_eq!(
        run(program, &args, spec(), &lock, until, |_| Err::<(), _>(
            io::ErrorKind::Interrupted.into()
        )),
        Ended::NotStarted
    );
    let setup = |cmd: &mut Command| {
        cmd.env("ZERUS_WINDOWS_CUSTODY_TEST", PROBE)
            .env("ZERUS_WINDOWS_TEST_LOCK", &path);
        Ok(())
    };
    assert_eq!(
        run(program, &args, spec(), &lock, until, setup),
        Ended::Exited {
            code: 0,
            output: b"bounded".to_vec()
        }
    );
    let input = scratch.path().join("frozen");
    std::fs::write(&input, b"frozen").unwrap();
    let input = std::fs::File::open(input).unwrap();
    for len in [6, 7] {
        let mut file_spec = spec();
        file_spec.input = Input::Frozen {
            stdin: Stdin::File(&input, len),
            unwritten: "input",
        };
        let expected = if len == 6 {
            Ended::Exited {
                code: 0,
                output: b"bounded".to_vec(),
            }
        } else {
            Ended::NotStarted
        };
        assert_eq!(
            run(program, &args, file_spec, &lock, until, setup),
            expected
        );
    }
    // Simulate the original service going away, using an exact test child.
    let mut cmd = Command::new(program);
    setup(&mut cmd).unwrap();
    let mut child = cmd
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    lock.duplicate_into(&child).unwrap();
    drop(lock);
    assert_eq!(
        std::fs::File::open(&path).unwrap_err().raw_os_error(),
        Some(32)
    );
    child.stdin.take().unwrap().write_all(b"frozen").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    std::fs::File::open(path).unwrap();
}
