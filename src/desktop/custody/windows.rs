//! An exclusive Windows file handle survives in the original process.
//! Recovery requires exclusive access to the exact recorded object again.
use super::*;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;

fn identity(file: &fs::File, bytes: &[u8]) -> Result<FileIdentity> {
    zerus_windows_private::verify(file, false)?;
    let (id, metadata) = platform::FileIdentity::with_metadata(file)?;
    ensure!(
        metadata.len() == bytes.len() as u64 && bytes.len() <= 4096,
        "custody file changed"
    );
    // NTFS can defer last-write timestamps until the last handle closes.
    // The creation stamp supplements the file ID and exact ticket digest.
    let stamp = metadata.creation_time();
    Ok(FileIdentity {
        device: id.device,
        inode: id.inode,
        changed: (stamp / 10_000_000) as i64,
        changed_ns: (stamp % 10_000_000) as i64 * 100,
        bytes: metadata.len(),
        sha256: format!("{:x}", Sha256::digest(bytes)),
    })
}

fn exclusive(path: &std::path::Path, create: bool) -> std::io::Result<fs::File> {
    fs::OpenOptions::new()
        .read(true)
        .write(create)
        .create_new(create)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

pub(in crate::desktop) fn prepare(
    location: &Location,
    ticket: &Ticket,
) -> Result<(Prepared, Arc<InheritedLock>)> {
    let dir = directory(location)?;
    let _pin = zerus_windows_private::directory(&dir, true)?;
    let mut file = exclusive(&dir.join(filename(ticket)?), true)?;
    let bytes = header(location, ticket)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    let pid = std::process::id();
    let service = platform::process_identity(pid).context("service birth unavailable")?;
    let prepared = Prepared {
        version: 1,
        configuration: location.configuration.clone(),
        ticket: ticket.clone(),
        boot: crate::desktop::windows_registration::boot_id()?,
        service: Birth {
            pid,
            birth: service.birth,
        },
        file: identity(&file, &bytes)?,
    };
    prepared.validate()?;
    Ok((prepared, InheritedLock::from_exclusive(file)))
}

pub(super) fn inspect(location: &Location, record: &Record) -> Result<Observation> {
    record.prepared.validate()?;
    ensure!(
        record.prepared.configuration == location.configuration,
        "custody configuration changed"
    );
    let dir = directory(location)?;
    let _pin = zerus_windows_private::directory(&dir, false)?;
    let path = dir.join(filename(&record.prepared.ticket)?);
    let mut file = match exclusive(&path, false) {
        Ok(file) => file,
        Err(e)
            if e.raw_os_error()
                == Some(windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION as i32) =>
        {
            return Ok(Observation::Held)
        }
        Err(e) => return Err(e.into()),
    };
    zerus_windows_private::verify(&file, false)?;
    let mut bytes = Vec::new();
    (&mut file).take(4097).read_to_end(&mut bytes)?;
    ensure!(
        identity(&file, &bytes)? == record.prepared.file
            && bytes == header(location, &record.prepared.ticket)?,
        "custody file changed"
    );
    Ok(Observation::Released {
        record: Box::new(record.clone()),
        _lock: InheritedLock::from_exclusive(file),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::original_store::{read, Failure, Roots};

    const PROBE: &str = "desktop::custody::windows::tests::owned_probe";

    #[test]
    fn windows_service_pins_original_receipt_and_detects_custody_replacement() {
        let scratch = tempfile::tempdir().unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", PROBE, "--ignored", "--nocapture"])
            .env("ZERUS_WINDOWS_SERVICE_TEST", PROBE)
            .current_dir(scratch.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }

    #[test]
    #[ignore = "exact isolated subprocess only"]
    fn owned_probe() {
        assert_eq!(
            std::env::var("ZERUS_WINDOWS_SERVICE_TEST").as_deref(),
            Ok(PROBE)
        );
        zerus_windows_private::own_new_files().unwrap();
        let temp = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let state = temp.path().join("state");
        let location = Location {
            root: state.join("desktop"),
            configuration: "a".repeat(64),
        };
        location.prepare().unwrap();
        let id = || uuid::Uuid::new_v4().to_string();
        let ticket = Ticket {
            operation_id: "d".repeat(64),
            binding_sha256: "e".repeat(64),
            revision: 1,
            admission_id: id(),
            attempt_id: id(),
            writer_epoch: id(),
            service_epoch: id(),
            lease: id(),
        };
        let (prepared, lock) = prepare(&location, &ticket).unwrap();
        let record = Record {
            prepared,
            helper: None,
        };
        assert!(matches!(probe(&location, &record), Observation::Held));
        assert!(prepare(&location, &ticket).is_err());
        drop(lock);
        assert!(matches!(
            probe(&location, &record),
            Observation::Released { .. }
        ));
        let path = directory(&location)
            .unwrap()
            .join(filename(&ticket).unwrap());
        let other = path.with_extension("other");
        fs::rename(&path, &other).unwrap();
        fs::copy(&other, &path).unwrap();
        assert!(matches!(
            probe(&location, &record),
            Observation::Unavailable
        ));

        let receipts = Roots::open(&state, "input_receipts").unwrap();
        let request = uuid::Uuid::new_v4();
        assert_eq!(
            read(&receipts, &request, 1024, &|| {}).0,
            Err(Failure::Missing)
        );
        let folder = state.join("input_receipts");
        fs::create_dir(&folder).unwrap();
        let path = folder.join(format!("{request}.json"));
        fs::write(&path, b"receipt").unwrap();
        assert_eq!(
            read(&receipts, &request, 3, &|| {}).0,
            Err(Failure::Unavailable)
        );
        let (value, held) = read(&receipts, &request, 1024, &|| {
            assert!(fs::write(&path, b"new").is_err());
        });
        assert_eq!(value.unwrap(), b"receipt");
        assert!(fs::remove_file(&path).is_err());
        drop(held);
        fs::remove_file(&path).unwrap();
        assert!(receipts.open_file(&["..", "outside"]).is_err());
    }
}
