//! A single bounded page. Source checks, overlay selection, final enrichment
//! and publication stay on the listing thread, in the original row order.
use super::*;

type Pending<'a> = (usize, &'a str, &'a Value);

fn project((_, source, record): Pending<'_>, inputs: &SavedInputs<'_>) -> Value {
    let mut row = saved_row(record, inputs, false);
    row[WATCH_SAVED_SOURCE] = json!(source);
    row
}

fn inline(
    rows: &mut [Value],
    pending: &[Pending<'_>],
    inputs: &SavedInputs<'_>,
    until: Instant,
) -> anyhow::Result<()> {
    for &item in pending {
        anyhow::ensure!(Instant::now() < until, OVERLAY_DEADLINE);
        rows[item.0] = project(item, inputs);
    }
    Ok(())
}

fn helper(pending: &[Pending<'_>], inputs: &SavedInputs<'_>, until: Instant) -> Option<Vec<Value>> {
    let scope = storage::listing_scope::Scope::projection(until);
    let mut result = Vec::with_capacity(pending.len());
    for &item in pending {
        scope.verify().ok()?;
        result.push(project(item, inputs));
    }
    scope.verify().ok()?;
    Some(result)
}

pub(super) fn fill(
    rows: &mut [Value],
    pending: &[Pending<'_>],
    inputs: &SavedInputs<'_>,
    until: Instant,
) -> anyhow::Result<()> {
    if pending.len() < 96 || !std::thread::available_parallelism().is_ok_and(|n| n.get() >= 3) {
        return inline(rows, pending, inputs, until);
    }
    std::thread::scope(|scope| {
        let mut chunks = pending.chunks(pending.len().div_ceil(3));
        let local = chunks.next().unwrap();
        let jobs: Vec<_> = chunks
            .map(|chunk| {
                let job = std::thread::Builder::new()
                    .name("watch-saved".into())
                    .spawn_scoped(scope, move || helper(chunk, inputs, until));
                (chunk, job)
            })
            .collect();
        inline(rows, local, inputs, until)?;
        for (chunk, job) in jobs {
            let result = match job {
                Ok(job) => job
                    .join()
                    .map_err(|_| anyhow::anyhow!("Saved row worker failed"))?,
                Err(_) => None,
            };
            if let Some(result) = result {
                for (&(index, _, _), row) in chunk.iter().zip(result) {
                    rows[index] = row;
                }
            } else {
                inline(rows, chunk, inputs, until)?;
            }
        }
        Ok(())
    })
}

#[test]
fn saved_page_matches_serial_projection_with_interleaved_rows_and_a_deadline() {
    let records: Vec<_> = (0..131)
        .map(|n| {
            json!({
                "name":format!("codex/example/tag-{n}"), "agent":"codex",
                "run_id":format!("run-{n}"), "phase":"interrupted",
                "activity":"idle", "paused":n%2 == 0, "created":n
            })
        })
        .collect();
    let pending: Vec<_> = records
        .iter()
        .enumerate()
        .map(|(i, r)| (i * 2, string(r, "name"), r))
        .collect();
    let until = Instant::now() + Duration::from_secs(8);
    let scope = storage::listing_scope::Scope::enter(until);
    let inputs = SavedInputs {
        replies: &ListingReplies::default(),
        marks: &Value::Null,
        preferences: None,
        keep_warm: None,
        question_routing: None,
    };
    let mut expected = vec![json!({"live": true}); records.len() * 2];
    let mut actual = expected.clone();
    inline(&mut expected, &pending, &inputs, until).unwrap();
    fill(&mut actual, &pending, &inputs, until).unwrap();
    assert_eq!(
        serde_json::to_vec(&expected).unwrap(),
        serde_json::to_vec(&actual).unwrap()
    );
    assert!(helper(&pending, &inputs, Instant::now()).is_none());
    assert!(fill(&mut actual, &pending, &inputs, Instant::now()).is_err());
    scope.verify().unwrap();
}
