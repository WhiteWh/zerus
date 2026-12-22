use super::*;
use crate::desktop::store::Location;
use zerus_watch_protocol::CatalogItem;

struct Fixture {
    _temp: tempfile::TempDir,
    store: Store,
    feed: feed::Broker,
    producer: std::sync::Arc<feed::Producer>,
    epoch: String,
}
impl Fixture {
    fn new(rows: usize) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let location = Location {
            root: temp.path().canonicalize().unwrap().join("state/desktop"),
            configuration: "a".repeat(64),
        };
        location.prepare().unwrap();
        let epoch = uuid::Uuid::new_v4().to_string();
        let store = Store::open(&location, &epoch).unwrap();
        let mut feed = feed::Broker::new(&epoch);
        let producer = feed.open(Some(&json!({"abi":feed::ABI,"producer":uuid::Uuid::new_v4().to_string(),"mode":"display_only"}))).unwrap();
        let mut fixture = Self {
            _temp: temp,
            store,
            feed,
            producer,
            epoch,
        };
        fixture.replace(rows, 1);
        fixture
    }
    fn replace(&mut self, rows: usize, generation: u64) {
        let pages = rows.div_ceil(128).max(1);
        self.apply(feed::Packet::LegacyBegin {
            computer: "peer".into(),
            generation,
            metadata: json!({"machine_id":"example-machine"}),
            rows,
            pages,
        });
        for index in 0..pages {
            let items = (index * 128..((index + 1) * 128).min(rows))
                .map(item)
                .collect();
            self.apply(feed::Packet::LegacyPage {
                computer: "peer".into(),
                generation,
                index,
                items,
            });
        }
        self.apply(feed::Packet::LegacyComplete {
            computer: "peer".into(),
            generation,
        });
    }
    fn apply(&mut self, packet: feed::Packet) {
        self.feed
            .apply(&mut self.store, &self.producer, &packet)
            .unwrap();
    }
    fn read(&self, reader: &mut Reader, cursor: Option<&str>, now: Instant) -> Value {
        reader.at(
            &self.store,
            &self.feed,
            &self.epoch,
            &query("catalog_page", "peer", cursor),
            now,
        )
    }
}
fn item(n: usize) -> CatalogItem {
    CatalogItem {
        key: format!("run:run-{n}"),
        row: json!({"run_id":format!("run-{n}"),"name":format!("codex/example/{n}"),"process_work":{"count":3,"future":true},"unknown":{"kept":"exact"}}),
    }
}
fn query(op: &str, computer: &str, cursor: Option<&str>) -> Value {
    json!({"request_id":uuid::Uuid::new_v4().to_string(),"op":op,"computer":computer,"cursor":cursor})
}
fn token(value: &Value) -> String {
    assert_eq!(value["accepted"], true, "{value}");
    value["next_cursor"].as_str().unwrap().to_owned()
}

#[test]
fn viewport_hints_are_bounded_and_do_not_advance_the_normal_cursor() {
    let f = Fixture::new(360);
    let mut reader = Reader::default();
    let now = Instant::now();
    let mut request = query("catalog_page", "peer", None);
    request["preferred"] = json!(vec!["run:run-350"; 49]);
    let invalid = reader.at(&f.store, &f.feed, &f.epoch, &request, now);
    assert_eq!(invalid["code"], "invalid_catalog_request");
    request["preferred"] = json!(["run:run-350", "run:run-350", "run:absent"]);
    let mut page = reader.at(&f.store, &f.feed, &f.epoch, &request, now);
    assert_eq!(page["items"][0]["key"], "run:run-350");
    let mut keys = std::collections::BTreeSet::new();
    loop {
        assert_eq!(page["authority"], false);
        for item in page["items"].as_array().unwrap() {
            assert!(keys.insert(item["key"].as_str().unwrap().to_owned()));
        }
        if page["next_cursor"].is_null() {
            break;
        }
        page = f.read(&mut reader, Some(&token(&page)), now);
    }
    assert_eq!(keys.len(), 360);
}

#[test]
fn many_pages_keep_one_cursor_and_preserve_raw_rows_without_writes() {
    let f = Fixture::new(10_000);
    let mut reader = Reader::default();
    let now = Instant::now();
    let changes = f.store.db.total_changes();
    let mut cursor = None;
    let mut count = 0;
    let mut pages = 0;
    loop {
        let value = f.read(&mut reader, cursor.as_deref(), now);
        assert_eq!(value["accepted"], true, "{value}");
        assert_eq!(value["complete"], true);
        assert_eq!(value["authority"], false);
        assert_eq!(value["durable"], false);
        let rows = value["items"].as_array().unwrap();
        assert!(rows.len() <= 128);
        for row in rows {
            assert_eq!(row["key"], item(count).key);
            assert_eq!(row["row"], item(count).row);
            count += 1;
        }
        protocol::encode(&crate::desktop::frame(
            &f.epoch,
            u64::MAX,
            "response",
            value.clone(),
        ))
        .unwrap();
        cursor = value["next_cursor"].as_str().map(str::to_owned);
        assert_eq!(reader.walks.len(), usize::from(cursor.is_some()));
        pages += 1;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(count, 10_000);
    assert_eq!(pages, 79);
    assert_eq!(f.store.db.total_changes(), changes);
    f.producer.close();
    assert_eq!(
        f.read(&mut reader, None, now)["complete"],
        false,
        "atomic closure must invalidate coverage before retirement"
    );
}

#[test]
fn cursors_are_one_use_scoped_private_and_closed_explicitly() {
    let f = Fixture::new(1000);
    let mut reader = Reader::default();
    let now = Instant::now();
    let first = token(&f.read(&mut reader, None, now));
    let wrong = reader.at(
        &f.store,
        &f.feed,
        &f.epoch,
        &query("catalog_page", "other", Some(&first)),
        now,
    );
    assert_eq!(wrong["code"], "catalog_cursor_scope");
    assert_eq!(reader.walks.len(), 1);
    let mut restarted = Reader::default();
    assert_eq!(
        f.read(&mut restarted, Some(&first), now)["code"],
        "catalog_cursor_expired"
    );
    let second = token(&f.read(&mut reader, Some(&first), now));
    assert_ne!(first, second);
    assert_eq!(
        f.read(&mut reader, Some(&first), now)["code"],
        "catalog_cursor_expired"
    );
    let close = query("catalog_close", "peer", Some(&second));
    assert_eq!(
        reader.at(&f.store, &f.feed, &f.epoch, &close, now)["closed"],
        true
    );
    assert_eq!(
        reader.at(&f.store, &f.feed, &f.epoch, &close, now)["accepted"],
        false
    );
    assert!(reader.walks.is_empty());
    for value in [
        query("catalog_page", "bad alias", None),
        query("catalog_close", "peer", None),
        query("catalog_page", "peer", Some("bad")),
        json!({"op":"catalog_page","computer":"peer"}),
        json!({"op":"catalog_page","request_id":uuid::Uuid::new_v4().to_string(),"computer":"peer","after":1}),
    ] {
        assert_eq!(
            reader.at(&f.store, &f.feed, &f.epoch, &value, now)["accepted"],
            false
        );
    }
}

#[test]
fn walk_capacity_idle_and_absolute_expiry_never_grow_metadata() {
    let f = Fixture::new(1000);
    let mut reader = Reader::default();
    let now = Instant::now();
    let mut tokens = Vec::new();
    for _ in 0..WALKS {
        tokens.push(token(&f.read(&mut reader, None, now)));
    }
    assert_eq!(reader.walks.len(), WALKS);
    assert_eq!(
        f.read(&mut reader, None, now)["code"],
        "catalog_walk_capacity"
    );
    let next = token(&f.read(&mut reader, Some(&tokens[0]), now + Duration::from_secs(1)));
    assert_eq!(reader.walks.len(), WALKS, "rotation needs no extra slot");
    assert_eq!(
        f.read(
            &mut reader,
            Some(&next),
            now + IDLE + Duration::from_secs(1)
        )["code"],
        "catalog_cursor_expired"
    );
    assert!(reader.walks.is_empty());
    let mut current = token(&f.read(&mut reader, None, now));
    for seconds in [100, 200, 300, 400, 500] {
        current = token(&f.read(
            &mut reader,
            Some(&current),
            now + Duration::from_secs(seconds),
        ));
    }
    assert_eq!(
        f.read(&mut reader, Some(&current), now + LIFETIME)["code"],
        "catalog_cursor_expired"
    );
    assert!(reader.walks.is_empty());
}

#[test]
fn replaced_generation_and_storage_failures_refuse_only_the_read() {
    let mut f = Fixture::new(300);
    let mut reader = Reader::default();
    let now = Instant::now();
    let old = token(&f.read(&mut reader, None, now));
    f.replace(300, 2);
    assert_eq!(
        f.read(&mut reader, Some(&old), now)["code"],
        "catalog_read_refused"
    );
    assert!(reader.walks.is_empty());
    f.store
        .db
        .execute_batch("ALTER TABLE desktop_catalog_sources RENAME TO broken_sources")
        .unwrap();
    assert_eq!(
        f.read(&mut reader, None, now)["code"],
        "catalog_read_refused"
    );
    f.store
        .db
        .execute_batch("ALTER TABLE broken_sources RENAME TO desktop_catalog_sources")
        .unwrap();
    assert_eq!(f.read(&mut reader, None, now)["complete"], true);
    assert_eq!(f.store.effect_status()["revoked"], true);
}

#[test]
fn encoded_output_and_corrupt_row_failures_release_the_walk() {
    let f = Fixture::new(300);
    let mut reader = Reader::default();
    let now = Instant::now();
    let old = token(&f.read(&mut reader, None, now));
    // Seed a bounded stored row whose escaped key pushes the IPC envelope over
    // its limit. Stored size is checked before allocation, encoded size after.
    let key = "\u{1}".repeat(200_000);
    f.store.db.execute("UPDATE desktop_catalog_rows SET key=?1,json='{}',bytes=200066 WHERE id=(SELECT min(id)+128 FROM desktop_catalog_rows)",[&key]).unwrap();
    assert_eq!(
        f.read(&mut reader, Some(&old), now)["code"],
        "catalog_read_refused"
    );
    assert!(reader.walks.is_empty());
    assert_eq!(
        f.read(&mut reader, Some(&old), now)["code"],
        "catalog_cursor_expired"
    );
    // Simulate damaged stored bytes, bypassing the normal writer's JSON
    // validation and derived-count trigger.
    f.store.db.execute_batch("DROP TRIGGER desktop_counts_update;
        UPDATE desktop_catalog_rows SET key='repaired',json='not-json',bytes=80 WHERE length(key)>1000").unwrap();
    // The malformed private body is never returned as a diagnostic.
    let first = token(&f.read(&mut reader, None, now));
    let result = f.read(&mut reader, Some(&first), now);
    assert_eq!(result["code"], "catalog_read_refused");
    assert!(!result.to_string().contains("not-json"));
}

impl Fixture {
    fn watch(rows: usize) -> (Self, u64) {
        use zerus_watch_protocol::{Body, Frame, Hello, Limits, Snapshot};
        let mut f = Self::new(0);
        f.apply(feed::Packet::Watch {
            computer: "peer".into(),
            generation: 2,
            frame: Box::new(Frame {
                v: 1,
                seq: 1,
                body: Body::Hello(Hello {
                    machine_id: Some("example-machine".into()),
                    host: "example-host".into(),
                    hgs_version: "1.56.0".into(),
                    stream: "fixture-stream".into(),
                    heartbeat_ms: 1000,
                    max_frame_bytes: zerus_watch_protocol::MAX_FRAME_BYTES,
                    topics: vec!["catalog".into()],
                    limits: Limits::default(),
                }),
            }),
        });
        let pages = rows.div_ceil(128).max(1);
        for p in 0..pages {
            f.apply(feed::Packet::Watch {
                computer: "peer".into(),
                generation: 2,
                frame: Box::new(Frame {
                    v: 1,
                    seq: p as u64 + 2,
                    body: Body::Snapshot(Snapshot {
                        topic: "catalog".into(),
                        key: None,
                        value: None,
                        items: Some(
                            (p * 128..((p + 1) * 128).min(rows))
                                .map(|n| serde_json::to_value(item(n)).unwrap())
                                .collect(),
                        ),
                        page: p as u32,
                        last: p + 1 == pages,
                        cursor: 0,
                    }),
                }),
            });
        }
        (f, pages as u64 + 2)
    }
    fn delta(
        &mut self,
        seq: u64,
        revision: i64,
        upsert: Vec<CatalogItem>,
        remove: Vec<String>,
    ) -> Value {
        let remove = remove.into_iter().map(|key| (key, None)).collect();
        self.reasoned_delta(seq, revision, upsert, remove)
    }
    fn reasoned_delta(
        &mut self,
        seq: u64,
        revision: i64,
        upsert: Vec<CatalogItem>,
        remove: Vec<(String, Option<&str>)>,
    ) -> Value {
        use zerus_watch_protocol::{Body, Delta, Frame, Removal};
        self.feed
            .apply(
                &mut self.store,
                &self.producer,
                &feed::Packet::Watch {
                    computer: "peer".into(),
                    generation: 2,
                    frame: Box::new(Frame {
                        v: 1,
                        seq,
                        body: Body::Delta(Delta {
                            topic: "catalog".into(),
                            cursor: revision,
                            upsert,
                            remove: remove
                                .into_iter()
                                .map(|(key, reason)| Removal {
                                    key,
                                    reason: reason.map(str::to_owned),
                                })
                                .collect(),
                        }),
                    }),
                },
            )
            .unwrap()
            .unwrap()
    }
    fn changes(
        &self,
        reader: &mut Reader,
        mark: &Value,
        since: &str,
        cursor: Option<&str>,
        now: Instant,
    ) -> Value {
        let q = json!({"request_id":uuid::Uuid::new_v4().to_string(),"op":"catalog_changes","computer":"peer",
            "epoch":mark["epoch"],"incarnation":mark["incarnation"],"generation":mark["generation"],"projection":mark["projection"],
            "since_revision":since,"cursor":cursor});
        reader.at(&self.store, &self.feed, &self.epoch, &q, now)
    }
}
#[test]
fn large_baseline_keeps_first_watermark_and_busy_hints_need_only_one_change_page() {
    let (mut f, seq) = Fixture::watch(20_000);
    let mut reader = Reader::default();
    let now = Instant::now();
    let first = f.read(&mut reader, None, now);
    let mut next = first["next_cursor"].as_str().map(str::to_owned);
    assert_eq!(first["start_revision"], "0");
    assert_eq!(first["changes_abi"], CHANGES_ABI);
    let mut changed = item(0);
    changed.row["name"] = json!("renamed");
    let hint = f.delta(
        seq,
        1,
        vec![changed.clone(), item(20_000)],
        vec![item(500).key],
    );
    assert_eq!(hint["revision"], "1");
    assert_eq!(hint["projection"], first["projection"]);
    assert_eq!(hint["reset_required"], false);
    let mut count = first["items"].as_array().unwrap().len();
    let mut requests = 1;
    while let Some(c) = next {
        let p = f.read(&mut reader, Some(&c), now);
        assert_eq!(p["accepted"], true, "{p}");
        assert_eq!(p["start_revision"], "0");
        assert_eq!(p["revision"], "1");
        assert_eq!(p["stale"], true);
        assert_eq!(p["complete"], false);
        count += p["items"].as_array().unwrap().len();
        requests += 1;
        next = p["next_cursor"].as_str().map(str::to_owned);
    }
    assert_eq!(requests, 157);
    assert_eq!(count, 19_999);
    let deltas = f.changes(&mut reader, &first, "0", None, now);
    assert_eq!(deltas["accepted"], true, "{deltas}");
    assert_eq!(deltas["through_revision"], "1");
    assert_eq!(deltas["next_cursor"], Value::Null);
    let rows = deltas["items"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows
        .iter()
        .any(|r| r["key"] == changed.key && r["row"] == changed.row));
    assert!(rows
        .iter()
        .any(|r| r["key"] == item(500).key && r["op"] == "remove"));
    assert!(reader.walks.is_empty());
}
#[test]
fn changes_share_capacity_one_use_ttl_and_fixed_highwater() {
    let (mut f, seq) = Fixture::watch(0);
    let mut reader = Reader::default();
    let now = Instant::now();
    let mark = f.read(&mut reader, None, now);
    f.delta(seq, 1, (0..300).map(item).collect(), vec![]);
    let mut tokens = Vec::new();
    for _ in 0..WALKS {
        tokens.push(token(&f.changes(&mut reader, &mark, "0", None, now)));
    }
    assert_eq!(
        f.changes(&mut reader, &mark, "0", None, now)["code"],
        "catalog_walk_capacity"
    );
    f.delta(seq + 1, 2, vec![], (0..300).map(|n| item(n).key).collect());
    let second = f.changes(&mut reader, &mark, "0", Some(&tokens[0]), now);
    assert_eq!(second["through_revision"], "1");
    assert_eq!(second["revision"], "2");
    assert_eq!(second["stale"], true);
    assert!(second["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["op"] == "upsert"));
    assert_eq!(
        f.changes(&mut reader, &mark, "0", Some(&tokens[0]), now)["code"],
        "catalog_cursor_expired"
    );
    assert_eq!(
        f.changes(&mut reader, &mark, "0", Some(&tokens[1]), now + IDLE)["code"],
        "catalog_cursor_expired"
    );
    assert!(reader.walks.is_empty());
}
#[test]
fn changes_gap_and_disconnect_reset_without_complete_zero_or_retained_cursor() {
    let (mut f, seq) = Fixture::watch(300);
    let mut reader = Reader::default();
    let now = Instant::now();
    let mark = f.read(&mut reader, None, now);
    let baseline = token(&mark);
    f.delta(seq, 1, (0..300).map(item).collect(), vec![]);
    let changes = token(&f.changes(&mut reader, &mark, "0", None, now));
    f.store
        .db
        .execute(
            "UPDATE desktop_catalog_change_views SET floor=1,dirty=1",
            [],
        )
        .unwrap();
    let gap = f.changes(&mut reader, &mark, "0", Some(&changes), now);
    assert_eq!(gap["code"], "catalog_changes_gap");
    assert_eq!(gap["reset_required"], true);
    f.apply(feed::Packet::Offline {
        computer: "peer".into(),
        generation: 2,
    });
    assert_eq!(
        f.read(&mut reader, Some(&baseline), now)["code"],
        "catalog_read_refused"
    );
    let offline = f.read(&mut reader, None, now);
    assert_eq!(offline["online"], false);
    assert_eq!(offline["complete"], false);
    assert_eq!(offline["last_known"], true);
    assert_eq!(offline["start_revision"], Value::Null);
    assert_eq!(offline["items"].as_array().unwrap().len(), 128);
    let reset = f.changes(&mut reader, &mark, "1", None, now);
    assert_eq!(reset["code"], "catalog_changes_reset");
    let new_epoch = uuid::Uuid::new_v4().to_string();
    assert_eq!(
        reader.at(
            &f.store,
            &f.feed,
            &new_epoch,
            &query("catalog_page", "peer", None),
            now
        )["online"],
        false
    );
}

#[test]
fn actor_epoch_and_change_start_cannot_be_rebound_by_a_continuation() {
    let (mut f, seq) = Fixture::watch(300);
    let mut reader = Reader::default();
    let now = Instant::now();
    let mark = f.read(&mut reader, None, now);
    let baseline = token(&mark);
    let new_epoch = uuid::Uuid::new_v4().to_string();
    let wrong_epoch = reader.at(
        &f.store,
        &f.feed,
        &new_epoch,
        &query("catalog_page", "peer", Some(&baseline)),
        now,
    );
    assert_eq!(wrong_epoch["code"], "catalog_cursor_expired");
    assert!(reader.walks.is_empty());
    f.delta(seq, 1, (0..300).map(item).collect(), vec![]);
    let cursor = token(&f.changes(&mut reader, &mark, "0", None, now));
    let changed_start = f.changes(&mut reader, &mark, "1", Some(&cursor), now);
    assert_eq!(changed_start["code"], "catalog_changes_reset");
    assert!(reader.walks.is_empty());
    assert_eq!(
        f.changes(&mut reader, &mark, "0", Some(&cursor), now)["code"],
        "catalog_cursor_expired"
    );
    for invalid in ["01", "-1", "1.0", "9223372036854775808"] {
        assert_eq!(
            f.changes(&mut reader, &mark, invalid, None, now)["accepted"],
            false
        );
    }
}
#[test]
fn change_items_carry_only_known_native_removal_reasons() {
    // zerus-ic13: the replacement's successor may be in another native frame.
    let (mut f, seq) = Fixture::watch(4);
    let mut reader = Reader::default();
    let now = Instant::now();
    let first = f.read(&mut reader, None, now);
    let removals = vec![
        (item(0).key, Some("replaced")),
        (item(1).key, Some("forgotten")),
        (item(2).key, Some("unknown-future-reason")),
        (item(3).key, None),
    ];
    f.reasoned_delta(seq, 1, vec![], removals);
    f.delta(seq + 1, 2, vec![item(4)], vec![]);
    let deltas = f.changes(&mut reader, &first, "0", None, now);
    assert_eq!(deltas["accepted"], true, "{deltas}");
    let items = deltas["items"].as_array().unwrap();
    let expected = [
        json!({"op":"remove","revision":"1","key":item(0).key,"row":null,"reason":"replaced"}),
        json!({"op":"remove","revision":"1","key":item(1).key,"row":null,"reason":"forgotten"}),
        json!({"op":"remove","revision":"1","key":item(2).key,"row":null}),
        json!({"op":"remove","revision":"1","key":item(3).key,"row":null}),
        json!({"op":"upsert","revision":"2","key":item(4).key,"row":item(4).row}),
    ];
    assert_eq!(items, &expected.to_vec());
}

#[test]
fn startup_sample_is_ephemeral_and_yields_to_the_first_real_view() {
    use zerus_watch_protocol::{topic, Body, Frame, Hello, Limits, Snapshot};
    for gap in [false, true] {
        let mut f = Fixture::new(0);
        let mut reader = Reader::default();
        let packet = |seq, body| feed::Packet::Watch {
            computer: "fresh".into(),
            generation: 1,
            frame: Box::new(Frame { v: 1, seq, body }),
        };
        let hello = packet(
            1,
            Body::Hello(Hello {
                machine_id: Some("example".into()),
                host: "fresh".into(),
                hgs_version: "1.56.0".into(),
                stream: "fixture".into(),
                heartbeat_ms: 1000,
                max_frame_bytes: zerus_watch_protocol::MAX_FRAME_BYTES,
                topics: vec![topic::CATALOG.into(), topic::CATALOG_PREVIEW.into()],
                limits: Limits::default(),
            }),
        );
        let mark = f.feed.apply(&mut f.store, &f.producer, &hello).unwrap().unwrap();
        assert!(f.feed.subscribe_startup(&hello, &mark).is_some());
        let snapshot = |seq, topic: &str, page, last, items: Vec<usize>| {
            packet(
                seq,
                Body::Snapshot(Snapshot {
                    topic: topic.into(),
                    page,
                    last,
                    cursor: 0,
                    key: None,
                    value: None,
                    items: Some(
                        items
                            .into_iter()
                            .map(|n| {
                                let mut i = item(n);
                                i.row["state"] = json!("stopped");
                                i.row["cwd_source"] = json!("saved");
                                json!(i)
                            })
                            .collect(),
                    ),
                }),
            )
        };
        let mut request = query("catalog_page", "fresh", None);
        request["preferred"] = json!(["run:run-2"]);
        let read = |f: &Fixture, r: &mut Reader| r.at(&f.store, &f.feed, &f.epoch, &request, Instant::now());
        f.apply(snapshot(2, topic::CATALOG_PREVIEW, 0, true, vec![1, 1]));
        assert!(read(&f, &mut reader).get("preview").is_none());
        let preview = snapshot(3, topic::CATALOG_PREVIEW, 0, true, vec![1, 2]);
        let hint = f
            .feed
            .apply(&mut f.store, &f.producer, &preview)
            .unwrap()
            .unwrap();
        assert_eq!(hint["reset_required"], true);
        let page = read(&f, &mut reader);
        assert_eq!(page["preview"][0]["key"], "run:run-2", "{page}");
        assert_eq!(page["items"], json!([]));
        assert!(page["projection"].is_null() && page["revision"].is_null());
        assert_eq!(page["last_known"], true);
        assert_eq!(page["complete"], false);
        assert!(!f.feed.coverage("fresh"));
        let staging = snapshot(4, topic::CATALOG, 0, false, vec![2]);
        let started = f
            .feed
            .apply(&mut f.store, &f.producer, &staging)
            .unwrap()
            .unwrap();
        assert_eq!(started["complete"], false);
        assert!(started["projection"].is_null());
        assert_eq!(read(&f, &mut reader)["preview"], page["preview"]);
        let mut progressive = request.clone();
        progressive["progressive"] = json!(true);
        let first = reader.request(&f.store, &f.feed, &f.epoch, &progressive);
        assert_eq!(first["loading"], true, "{first}");
        assert_eq!(first["items"][0]["key"], "run:run-2");
        assert!(first["start_revision"].is_null() && first["projection"].is_null());
        assert_eq!(first["last_known"], true);
        assert_eq!(first["authority"], false);
        assert_eq!(first["complete"], false);
        assert!(!f.feed.coverage("fresh"));
        assert_eq!(first["window_limit"], 48);
        let mut probe = query("catalog_page", "fresh", Some(&token(&first)));
        probe["window"] = json!({"query":"codex/example/5"});
        let miss = reader.request(&f.store, &f.feed, &f.epoch, &probe);
        assert_eq!(miss["items"], json!([]));
        assert_eq!(miss["window_more"], false);
        let mut next = query("catalog_page", "fresh", Some(&token(&miss)));
        let query_text = if gap { "codex/example/5" } else { "example/5" };
        next["window"] = json!({"query":query_text});
        let other = reader.request(&f.store, &f.feed, &f.epoch, &progressive);
        assert!(other.get("loading_advanced").is_none());
        let continued = snapshot(5, topic::CATALOG, 1, false, vec![3,4,5]);
        assert!(f.feed.apply(&mut f.store, &f.producer, &continued).unwrap().is_none());
        // Observe growth on a second cursor, independent of the search.
        let advanced = reader.request(&f.store, &f.feed, &f.epoch,
            &query("catalog_page", "fresh", Some(&token(&other))));
        assert_eq!(advanced["loading_advanced"], true);
        let caught = reader.request(&f.store, &f.feed, &f.epoch,
            &query("catalog_page", "fresh", Some(&token(&advanced))));
        assert!(caught.get("loading_advanced").is_none());
        let second = reader.request(&f.store, &f.feed, &f.epoch, &next);
        assert_eq!(second["items"].as_array().unwrap().len(), 1);
        assert_eq!(second["items"][0]["key"], "run:run-5");
        assert_eq!(second["window_more"], gap);
        assert_eq!(reader.request(&f.store,&f.feed,&f.epoch,&next)["accepted"], false);
        let rest = reader.request(&f.store, &f.feed, &f.epoch,
            &query("catalog_page", "fresh", Some(&token(&second))));
        assert_eq!(rest["items"].as_array().unwrap().len(), 2);
        assert_eq!(rest["items"][0]["key"], "run:run-3");
        assert_eq!(rest["items"][1]["key"], "run:run-4");
        if gap {
            f.apply(packet(
                6,
                Body::Gap(zerus_watch_protocol::Gap {
                    topic: topic::CATALOG.into(),
                    key: None,
                    reason: "overflow".into(),
                }),
            ));
        } else {
            f.apply(snapshot(6, topic::CATALOG, 2, true, vec![6]));
        }
        let last = reader.request(&f.store, &f.feed, &f.epoch,
            &query("catalog_page", "fresh", Some(&token(&rest))));
        assert_eq!(last["loading"], true);
        assert_eq!(last["items"], json!([]));
        assert!(last["next_cursor"].is_null());
        let after = read(&f, &mut reader);
        assert!(after.get("preview").is_none());
        assert_eq!(after["complete"], !gap);
        assert_eq!(after["items"].as_array().unwrap().len(), if gap { 0 } else { 5 });
        assert!(!after.to_string().contains("run:run-1"));
    }
}

#[test]
fn full_name_promotes_once_then_resumes_substrings_without_passing_the_fence() {
    let (mut f, seq) = Fixture::watch(400);
    let mut partial = item(200);
    partial.row["name"] = json!("codex/example/399-extra");
    f.delta(seq, 1, vec![partial], vec![]);
    let mut reader = Reader::default();
    let now = Instant::now();
    let first = f.read(&mut reader, None, now);
    let search = |reader: &mut Reader, f: &Fixture, previous: &Value, window: Value| {
        let mut request = query("catalog_page", "peer", Some(&token(previous)));
        request["window"] = window;
        reader.at(&f.store, &f.feed, &f.epoch, &request, now)
    };
    let filtered = search(&mut reader, &f, &first,
        json!({"query":"codex/example/399","filter":"paused"}));
    assert_eq!(filtered["items"], json!([]));
    let scoped = search(&mut reader, &f, &filtered,
        json!({"query":"codex/example/399","names":["codex/example/399-extra"]}));
    assert_eq!(scoped["items"][0]["key"], item(200).key);
    let mut later = item(400);
    later.row["name"] = json!("codex/example/399-new");
    f.delta(seq + 1, 2, vec![later], vec![]);
    let beyond = search(&mut reader, &f, &scoped, json!({"query":"codex/example/399-new"}));
    assert_eq!(beyond["items"], json!([]));
    let exact = json!({"query":" codex/example/399 "});
    let hit = search(&mut reader, &f, &beyond, exact.clone());
    assert_eq!(hit["items"].as_array().unwrap().len(), 1);
    assert_eq!(hit["items"][0]["key"], item(399).key);
    assert_eq!(hit["window_more"], true);
    let rest = search(&mut reader, &f, &hit, exact);
    assert_eq!(rest["items"], json!([]));
    assert_eq!(rest["window_more"], false);
    let mut page = first;
    let mut keys = std::collections::BTreeSet::from([item(200).key, item(399).key]);
    let mut next = Some(token(&rest));
    loop {
        for row in page["items"].as_array().unwrap() {
            assert!(keys.insert(row["key"].as_str().unwrap().to_owned()));
        }
        let Some(cursor) = next else { break };
        page = f.read(&mut reader, Some(&cursor), now);
        next = page["next_cursor"].as_str().map(str::to_owned);
    }
    assert_eq!(keys.len(), 400);
    assert!(!keys.contains(&item(400).key));
}

#[test]
fn an_exact_match_does_not_exhaust_the_wider_query() {
    let f = Fixture::new(200);
    let mut reader = Reader::default();
    let now = Instant::now();
    let mut request = query("catalog_page", "peer", None);
    request["window"] = json!({"query":"codex/example/1"});
    let first = reader.at(&f.store, &f.feed, &f.epoch, &request, now);
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    assert_eq!(first["items"][0]["key"], item(1).key);
    request["cursor"] = json!(token(&first));
    let rest = reader.at(&f.store, &f.feed, &f.epoch, &request, now);
    assert_eq!(rest["items"].as_array().unwrap().len(), catalog::VIEWPORT_KEYS);
    assert_eq!(rest["items"][0]["key"], item(10).key);
    assert!(rest["items"].as_array().unwrap().iter().all(|i| i["key"] != item(1).key));
}

#[test]
fn tag_probe_keeps_other_projects_and_exact_layout_names_distinct() {
    let (mut f, seq) = Fixture::watch(320);
    let renamed = ["codex/wood/sky", "claude/lake/sky", "codex/example/skyline", "/sky"]
        .into_iter()
        .enumerate()
        .map(|(i, name)| {
            let mut entry = item(200 + i);
            entry.row["name"] = json!(name);
            entry
        }).collect();
    f.delta(seq, 1, renamed, vec![]);
    let mut reader = Reader::default();
    let now = Instant::now();
    let mut request = query("catalog_page", "peer", None);
    request["window"] = json!({"query":"sky"});
    let first = reader.at(&f.store, &f.feed, &f.epoch, &request, now);
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    assert_eq!(first["items"][0]["key"], item(203).key);
    request["cursor"] = json!(token(&first));
    let rest = reader.at(&f.store, &f.feed, &f.epoch, &request, now);
    let keys: std::collections::BTreeSet<_> = rest["items"].as_array().unwrap().iter()
        .map(|i| i["key"].as_str().unwrap().to_owned()).collect();
    assert_eq!(keys, (200..203).map(|i| item(i).key).collect());
    request["cursor"] = Value::Null;
    request["window"] = json!({"names":["sky","codex/wood/sky"]});
    let layout = reader.at(&f.store, &f.feed, &f.epoch, &request, now);
    assert_eq!(layout["items"].as_array().unwrap().len(), 1);
    assert_eq!(layout["items"][0]["key"], item(200).key);
    request["window"] = json!({"query":"SKY"});
    let folded = reader.at(&f.store, &f.feed, &f.epoch, &request, now);
    assert_eq!(folded["items"].as_array().unwrap().len(), 4);
}

#[test]
fn sparse_windows_resume_switch_queries_and_keep_the_original_walk() {
    let (mut f, seq) = Fixture::watch(10_000);
    let mut reader = Reader::default();
    let now = Instant::now();
    let mut request = query("catalog_page", "peer", None);
    // A short miss still yields at the ranked scan budget.
    for step in 0..3 {
        request["window"] = json!({"query":"@z"});
        let p = reader.at(&f.store, &f.feed, &f.epoch, &request, now);
        assert_eq!(p["items"], json!([]));
        assert_eq!(p["window_more"], step < 2);
        request = query("catalog_page", "peer", Some(&token(&p)));
    }
    // A selective fragment can now reach the end in one bounded read.
    request["window"] = json!({"query":"EXAMPLE/9999"});
    let hit = reader.at(&f.store, &f.feed, &f.epoch, &request, now);
    assert_eq!(hit["items"].as_array().unwrap().len(), 1);
    assert_eq!(hit["items"][0]["key"], item(9999).key);
    assert_eq!(hit["window_more"], false);
    let mut keys = std::collections::BTreeSet::from([item(9999).key]);
    request = query("catalog_page", "peer", Some(&token(&hit)));
    let mut recent = item(9000);
    recent.row["last_event_at"] = json!(1890000000);
    f.delta(seq, 1, vec![recent, item(10_000)], vec![item(9001).key]);
    let mut bad = request.clone();
    bad["window"] = json!({"query":"x".repeat(513)});
    assert_eq!(
        reader.at(&f.store, &f.feed, &f.epoch, &bad, now)["code"],
        "invalid_catalog_request"
    );
    request["window"] = json!({"query":"example/9"});
    let mut page = reader.at(&f.store, &f.feed, &f.epoch, &request, now);
    assert_eq!(page["items"][0]["key"], item(9000).key);
    assert_eq!(
        page["items"].as_array().unwrap().len(),
        catalog::VIEWPORT_KEYS
    );
    loop {
        assert_eq!(page["start_revision"], "0");
        assert_eq!(page["revision"], "1");
        assert_eq!(page["stale"], true);
        for i in page["items"].as_array().unwrap() {
            assert!(keys.insert(i["key"].as_str().unwrap().to_string()));
        }
        if page["next_cursor"].is_null() {
            break;
        }
        page = f.read(&mut reader, Some(&token(&page)), now);
    }
    assert_eq!(keys.len(), 9999);
    assert!(!keys.contains(&item(10_000).key));
    assert!(!keys.contains(&item(9001).key));
    let delta = f.changes(&mut reader, &page, "0", None, now);
    assert_eq!(delta["items"].as_array().unwrap().len(), 3);
    assert!(reader.walks.is_empty());
}

#[test]
fn window_combines_masks_scope_and_layout_order_and_tracks_transaction_rollback() {
    let (mut f, seq) = Fixture::watch(400);
    let mut rows = vec![item(395), item(397), item(399)];
    for i in &mut rows {
        i.row["state"] = json!("paused");
        i.row["agent"] = json!("codex");
        i.row["account_id"] = json!("a🐈");
        i.row["cwd_canonical"] = json!("/sample");
    }
    rows[1].row["account_id"] = json!("other");
    f.delta(seq, 1, rows, vec![]);
    let mut reader = Reader::default();
    let mut request = query("catalog_page", "peer", None);
    request["window"] = json!({"filter":"paused", "names":["codex/example/399","codex/example/397","codex/example/395"],
        "folder":{"computer":"peer","path":"/sample","style":"posix","checkout":false},
        "accounts":["4:peer5:codex2:id3:a🐈"]});
    f.store
        .db
        .execute_batch("BEGIN; DELETE FROM desktop_catalog_rows; ROLLBACK;")
        .unwrap();
    let p = reader.request(&f.store, &f.feed, &f.epoch, &request);
    assert_eq!(
        p["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["key"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["run:run-399", "run:run-395"]
    );
    assert_eq!(p["window_more"], false);
    assert_eq!(
        reader.request(
            &f.store,
            &f.feed,
            &f.epoch,
            &query("catalog_close", "peer", Some(&token(&p)))
        )["closed"],
        true
    );
}

#[test]
fn fragment_pages_match_ranked_search_after_changes_and_rollback() {
    let (mut f, seq) = Fixture::watch(2_000);
    let updates = (0..91).map(|i| {
        let mut row = item(1700 + i);
        row.row["name"] = json!(format!("codex/example/проект-север-{i}"));
        row.row["last_event_at"] = json!(1890000000 + (i % 7));
        if i < 10 {
            row.row["git_branch"] = json!("testing/東京-branch");
            row.row["account_id"] = json!("sample");
            row.row["agent"] = json!("codex");
            row.row["cwd_canonical"] = json!("/sample");
        }
        if i % 2 == 0 {
            row.row["state"] = json!("paused");
        }
        row
    }).collect();
    f.delta(seq, 1, updates, vec![]);
    f.store.db.execute_batch(
        "BEGIN;
         UPDATE desktop_catalog_rows SET json=json_set(json,'$.name','codex/old/ghost-alpine')
         WHERE key='run:run-1710';
         DELETE FROM desktop_catalog_rows WHERE key='run:run-1711';
         ROLLBACK;"
    ).unwrap();
    f.delta(seq + 1, 2, vec![item(1712)], vec![item(1713).key]);
    let read = |f: &Fixture, window: Value| {
        let mut reader = Reader::default();
        let mut request = query("catalog_page", "peer", None);
        request["window"] = window;
        let mut keys = Vec::new();
        for _ in 0..4 {
            let page = reader.request(&f.store, &f.feed, &f.epoch, &request);
            assert_eq!(page["accepted"], true);
            for row in page["items"].as_array().unwrap() {
                keys.push(row["key"].as_str().unwrap().to_string());
            }
            if page["window_more"] == false {
                return keys;
            }
            request["cursor"] = json!(token(&page));
        }
        panic!("fragment pagination stalled")
    };
    for (window, expected) in [
        (json!({"query":"еКТ-Сев"}), 89),
        (json!({"query":"СЕВЕР","filter":"paused"}), 45),
        (json!({"query":"東京-BR","accounts":["4:peer5:codex2:id6:sample"],
                "folder":{"computer":"peer","path":"/sample","style":"posix","checkout":false}}), 10),
        (json!({"query":"東京-BR","accounts":["4:peer5:codex2:id7:another"]}), 0),
        (json!({"query":"ghost-alpine"}), 0),
    ] {
        let keys = read(&f, window.clone());
        assert_eq!(keys.len(), expected);
        // An empty filter has no coverage and forces the original ranked walk.
        let filters = std::mem::take(&mut f.store.fragments);
        assert_eq!(keys, read(&f, window));
        f.store.fragments = filters;
    }
}
