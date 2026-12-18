//! Cold census helpers read only the files opened by the publisher.
//! Keep source selection, byte reservations, route decisions and all
//! database changes on the publisher thread in cursor order.
use super::{checked, store, Directory, File, Key, PathBuf, Seed};
use serde_json::Value;
use std::io::Read;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};

pub(super) struct Prepared {
    pub name: Value,
    pub shadow: bool,
    pub seed: anyhow::Result<String>,
}

type Parsed = serde_json::Result<Prepared>;
type Reply = anyhow::Result<(String, Parsed)>;
type Work = (Key, Input, SyncSender<Reply>);

pub(super) struct Input {
    pub parent: std::sync::Arc<Directory>,
    pub path: PathBuf,
    pub file: File,
    pub length: u64,
    pub stamp: String,
}

impl Input {
    pub fn read(mut self, bytes: &mut Vec<u8>) -> anyhow::Result<String> {
        bytes.clear();
        Read::by_ref(&mut self.file)
            .take(self.length)
            .read_to_end(bytes)?;
        anyhow::ensure!(
            bytes.len() as u64 == self.length && store::version(&self.file)? == self.stamp,
            "Display source changed during bounded read"
        );
        checked(self.parent.verify_listing())?;
        let current =
            crate::platform::no_follow(std::fs::OpenOptions::new().read(true)).open(&self.path)?;
        anyhow::ensure!(
            store::version(&current)? == self.stamp,
            "Display source route changed during bounded read"
        );
        Ok(self.stamp)
    }
}

pub(super) enum Submission {
    Queued(ResultSlot),
    Inline(Input),
}

pub(super) struct ResultSlot(Option<Receiver<Reply>>);

impl ResultSlot {
    pub fn receive(mut self) -> Result<Reply, mpsc::RecvError> {
        self.0.take().expect("unconsumed slot").recv()
    }
}

impl Drop for ResultSlot {
    fn drop(&mut self) {
        // A seed limit, deadline or database error can abandon a suffix.
        // Settle its file reads before releasing this slice's writer gate.
        if let Some(receiver) = self.0.take() {
            let _ = receiver.recv();
        }
    }
}

pub(super) fn prepare(key: &Key, bytes: &[u8]) -> Parsed {
    let mut record: Value = serde_json::from_slice(bytes)?;
    // Keep projection errors separate. The publisher must still check the
    // legacy route and its I/O budget before accepting any projection.
    let seed = Seed::encode(key, &record);
    Ok(Prepared {
        name: record.get_mut("name").map(Value::take).unwrap_or_default(),
        shadow: record["rename_shadow"] == true,
        seed,
    })
}

pub(super) const WINDOW: usize = 4;
const HELPERS: usize = 3;
const MAX_INPUT: usize = 384 << 10;
const INPUT: std::ops::RangeInclusive<usize> = 64 << 10..=MAX_INPUT;

#[derive(Default)]
pub(super) struct Pool {
    workers: Vec<(SyncSender<Work>, JoinHandle<()>)>,
    started: bool,
    next: usize,
}

impl Pool {
    pub(super) fn submit(&mut self, key: &Key, input: Input) -> Submission {
        // Keep small rows inline. Avoid retaining multiple expanded
        // outliers while waiting for earlier results.
        if !INPUT.contains(&(input.length as usize)) {
            return Submission::Inline(input);
        }
        if !self.started {
            self.started = true;
            let spare = thread::available_parallelism().map_or(0, |n| n.get() - 1);
            for _ in 0..HELPERS.min(spare) {
                let (send, receive) = mpsc::sync_channel::<Work>(WINDOW);
                let worker = thread::Builder::new()
                    .name("catalog-json".into())
                    .spawn(move || {
                        let mut bytes = Vec::with_capacity(MAX_INPUT);
                        while let Ok((key, input, reply)) = receive.recv() {
                            let result = input
                                .read(&mut bytes)
                                .map(|stamp| (stamp, prepare(&key, &bytes)));
                            let _ = reply.send(result);
                        }
                    });
                let Ok(handle) = worker else { break };
                self.workers.push((send, handle));
            }
        }
        if self.workers.is_empty() {
            return Submission::Inline(input);
        }
        let (reply, result) = mpsc::sync_channel(1);
        let worker = &self.workers[self.next];
        self.next = (self.next + 1) % self.workers.len();
        match worker.0.send((key.clone(), input, reply)) {
            Ok(()) => Submission::Queued(ResultSlot(Some(result))),
            Err(mpsc::SendError((_, input, _))) => Submission::Inline(input),
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        for (send, handle) in self.workers.drain(..) {
            drop(send);
            let _ = handle.join();
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn queued_reads_recheck_the_open_file_its_route_and_its_parent() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap().join("bindings");
        fs::create_dir(&dir).unwrap();
        let path = dir.join("record.json");
        let body = vec![b'x'; 80 << 10];
        fs::write(&path, &body).unwrap();
        let open = || {
            let file = File::open(&path).unwrap();
            let (stamp, length) = store::version_and_length(&file).unwrap();
            Input {
                parent: Directory::open_listing(&dir).unwrap().into(),
                path: path.clone(),
                file,
                length,
                stamp,
            }
        };
        let mut bytes = vec![b'z'; 128 << 10];
        open().read(&mut bytes).unwrap();
        assert_eq!(bytes, body);

        let changed = open();
        fs::write(&path, b"short").unwrap();
        assert!(changed.read(&mut bytes).is_err());
        fs::write(&path, &body).unwrap();

        // Keep the open object's stamp intact and select a different name.
        let mut redirected = open();
        redirected.path = dir.join("other.json");
        fs::write(&redirected.path, &body).unwrap();
        assert!(redirected.read(&mut bytes).is_err());

        let replaced = open();
        fs::rename(&dir, tmp.path().join("retired")).unwrap();
        fs::create_dir(&dir).unwrap();
        fs::write(&path, &body).unwrap();
        assert!(replaced.read(&mut bytes).is_err());
    }

    #[test]
    fn dropping_an_unpublished_slot_waits_for_the_read() {
        let (send, receive) = mpsc::sync_channel(0);
        let worker = thread::spawn(move || send.send(Err(anyhow::anyhow!("discarded"))).is_ok());
        drop(ResultSlot(Some(receive)));
        assert!(worker.join().unwrap());
    }
}
