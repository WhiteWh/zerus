//! Test fixture only: the mobile public phone-cache path, never native custody.
use anyhow::{bail, ensure, Result};
use serde_json::{json, Value};
use std::io::{self, Read};
use std::time::{SystemTime, UNIX_EPOCH};
use zerus_replica::{Actor, Position, ProjectStore, Stage, Target, TaskDoc};

fn view(task: &TaskDoc) -> Result<Value> {
    let mut value = serde_json::to_value(task.view()?)?;
    value["ref"] = json!(format!("orchard/{}", value["id"].as_str().unwrap()));
    Ok(value)
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [root, project, operation] = args.as_slice() else {
        bail!("expected private ROOT PROJECT OPERATION");
    };
    let mut bytes = Vec::new();
    io::stdin().take((1 << 20) + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= 1 << 20,
        "phone fixture request exceeds 1 MiB"
    );
    let input: Value = serde_json::from_slice(&bytes)?;
    let store = ProjectStore::open_phone(root.as_ref(), project)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as i64;
    let result = match operation.as_str() {
        "exchange" => serde_json::to_value(zerus_replica::phone::answer(
            &store,
            serde_json::from_value(input)?,
        )?)?,
        "inventory" => json!({"inventory":store.inventory()?.0}),
        "digest" => json!({"digest":store.live_inventory()?.0.digest()}),
        "list" => {
            let (tasks, damaged) = store.listing()?;
            json!({"tasks":tasks.iter().map(view).collect::<Result<Vec<_>>>()?,"damaged":damaged})
        }
        "get" => {
            json!({"task":view(&store.find(input["reference"].as_str().unwrap().rsplit('/').next().unwrap())?)?})
        }
        "add" => {
            let mut task = store.new_task(
                input["text"].as_str().unwrap(),
                Stage::Todo,
                Target::Any,
                Actor::Person,
                &Position::End,
                "orchard",
                now,
            )?;
            store.save(&mut task)?;
            json!({"task":view(&task)?})
        }
        "comment" | "stage" => {
            let mut task = store.find(
                input["reference"]
                    .as_str()
                    .unwrap()
                    .rsplit('/')
                    .next()
                    .unwrap(),
            )?;
            if operation == "comment" {
                task.comment(input["text"].as_str().unwrap(), &Actor::Person, now)?;
            } else {
                store.change_stage(
                    &mut task,
                    serde_json::from_value(input["stage"].clone())?,
                    &Actor::Person,
                    now,
                )?;
            }
            store.save(&mut task)?;
            json!({"task":view(&task)?})
        }
        _ => bail!("unknown phone fixture operation"),
    };
    println!("{result}");
    Ok(())
}
