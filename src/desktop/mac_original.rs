//! Only a transport for existing CLI operations. All ordinary CLI request,
//! caller and custody checks still apply. The parent releases this frame
//! only after verifying the actual child. EOF cannot dispatch any operation.
use std::io::{self, Read};

pub const ENTRY: &str = "--desktop-original-stdin";
const LIMIT: usize = 64 * 1024;

fn valid(args: &[String]) -> bool {
    (match args.first().map(String::as_str) {
        Some("send" | "answer" | "session-action" | "compact-context") => true,
        Some("task") => matches!(
            args.get(1).map(String::as_str),
            Some("message" | "message-reviewed")
        ),
        _ => false,
    }) && args.iter().all(|arg| !arg.contains('\0'))
}

pub(super) fn header(args: &[String]) -> io::Result<Vec<u8>> {
    let bytes = serde_json::to_vec(args)?;
    if bytes.len() > LIMIT || !valid(args) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut header = (bytes.len() as u32).to_be_bytes().to_vec();
    header.extend(bytes);
    Ok(header)
}

fn decode(mut input: impl Read) -> io::Result<Vec<String>> {
    let mut size = [0; 4];
    input.read_exact(&mut size)?;
    let size = u32::from_be_bytes(size) as usize;
    if size > LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; size];
    input.read_exact(&mut bytes)?;
    let args: Vec<String> = serde_json::from_slice(&bytes)?;
    if !valid(&args) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(args)
}

pub(crate) fn read() -> io::Result<Vec<String>> {
    use std::os::fd::AsFd;
    // No read-ahead. Subsequent CLI consumers own the intact original stdin.
    decode(std::fs::File::from(
        io::stdin().as_fd().try_clone_to_owned()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::original_child::Pin;
    use std::{
        io::Write,
        process::{Command, Stdio},
    };

    #[test]
    fn header_is_bounded_and_leaves_the_original_input() {
        for action in [
            "send",
            "answer",
            "session-action",
            "compact-context",
            "task",
        ] {
            let args = vec![action.to_owned(), "message".to_owned(), "--json".to_owned()];
            let mut input = header(&args).unwrap();
            assert!(decode(&input[..input.len() - 1]).is_err());
            input.extend(b"original");
            let mut remaining = input.as_slice();
            assert_eq!(decode(&mut remaining).unwrap(), args);
            assert_eq!(remaining, b"original");
        }
        assert!(decode([0xff; 4].as_slice()).is_err());
        assert!(header(&["task".to_owned(), "delete".to_owned()]).is_err());
        assert!(header(&["send".to_owned(), "x".repeat(LIMIT)]).is_err());
    }

    #[test]
    fn held_child() {
        if std::env::var_os("HGS_MAC_ORIGINAL_TEST").is_none() {
            return;
        }
        assert_eq!(read().unwrap(), ["send", "original", "--json"]);
        let mut bytes = Vec::new();
        io::stdin().read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"original input");
    }

    #[test]
    fn live_service_image_accepts_only_its_own_waiting_child() {
        let image = Pin::own().unwrap();
        assert!(image.current());
        let mut other = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        assert!(image.observe(&mut other).is_err());
        assert!(other.stdin.is_none());
        assert!(other.wait_with_output().unwrap().stdout.is_empty());
        let mut child = Command::new(image.executable())
            .args(["--exact", "desktop::mac_original::tests::held_child"])
            .env("HGS_MAC_ORIGINAL_TEST", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let checked = image.observe(&mut child);
        if checked.is_ok() {
            let mut pipe = child.stdin.take().unwrap();
            pipe.write_all(&header(&["send".into(), "original".into(), "--json".into()]).unwrap())
                .unwrap();
            pipe.write_all(b"original input").unwrap();
        }
        let output = child.wait_with_output().unwrap();
        checked.unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    }
}
