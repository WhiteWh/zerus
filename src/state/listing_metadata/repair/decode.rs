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

const HELPERS: usize = 3;
// Two rotations at full helper capacity. The publisher
// reserves bytes and consumes results in the original cursor order.
pub(super) const WINDOW: usize = HELPERS * 2;
const MAX_INPUT: usize = 384 << 10;
const LARGE_INPUT: u64 = 64 << 10;

#[derive(Default)]
pub(super) struct Pool {
    workers: Vec<(SyncSender<Work>, JoinHandle<()>)>,
    started: bool,
    next: usize,
}

impl Pool {
    pub(super) fn submit(&mut self, key: &Key, input: Input, parallel_small: bool) -> Submission {
        // Full cold pages can overlap even a small decode with SQLite.
        // Keep outliers inline to bound the number of expanded bodies.
        if input.length > MAX_INPUT as u64 || (!parallel_small && input.length < LARGE_INPUT) {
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
    fn compact_rows_only_use_helpers_on_full_cold_pages() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let name = "codex/example/small";
        let key = Key(format!("{}.json", crate::state::storage::label_key(name)));
        let path = root.join(&key.0);
        let record = serde_json::json!({"version":1,"name":name,"agent":"codex","phase":"idle"});
        fs::write(&path, record.to_string()).unwrap();
        let input = || {
            let file = File::open(&path).unwrap();
            let (stamp, length) = store::version_and_length(&file).unwrap();
            Input {
                parent: Directory::open_listing(&root).unwrap().into(),
                path: path.clone(),
                file,
                length,
                stamp,
            }
        };
        let mut pool = Pool::default();
        assert!(matches!(
            pool.submit(&key, input(), false),
            Submission::Inline(_)
        ));
        assert!(!pool.started);
        let expected = Seed::encode(&key, &record).unwrap();
        match pool.submit(&key, input(), true) {
            Submission::Queued(slot) => {
                let (stamp, result) = slot.receive().unwrap().unwrap();
                assert_eq!(stamp, input().stamp);
                assert_eq!(result.unwrap().seed.unwrap(), expected);
            }
            Submission::Inline(_) => assert!(pool.workers.is_empty()),
        }
        assert!(pool.started);
        fs::write(&path, vec![b'x'; MAX_INPUT + 1]).unwrap();
        assert!(matches!(
            pool.submit(&key, input(), true),
            Submission::Inline(_)
        ));
    }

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
