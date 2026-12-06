//! A one-shot device-wide sample for Diagnostics, independent of WebKit's renderer.

use serde::Serialize;
use std::{process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, process::Command};

const OUTPUT_LIMIT: u64 = 1024;

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(super) struct GpuMemory {
    index: u32,
    used_mib: u32,
    total_mib: u32,
}

pub(super) async fn sample() -> Option<Vec<GpuMemory>> {
    tokio::time::timeout(Duration::from_secs(1), query())
        .await
        .ok()
        .flatten()
}

async fn query() -> Option<Vec<GpuMemory>> {
    let mut child = Command::new("/usr/bin/nvidia-smi")
        .args([
            "--query-gpu=index,memory.used,memory.total",
            "--format=csv,noheader,nounits",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut output = Vec::new();
    child
        .stdout
        .take()?
        .take(OUTPUT_LIMIT + 1)
        .read_to_end(&mut output)
        .await
        .ok()?;
    if output.len() as u64 > OUTPUT_LIMIT || !child.wait().await.ok()?.success() {
        return None;
    }
    parse(&output)
}

fn parse(output: &[u8]) -> Option<Vec<GpuMemory>> {
    let devices: Vec<_> = std::str::from_utf8(output)
        .ok()?
        .lines()
        .map(|line| {
            let mut fields = line.split(',').map(|field| field.trim().parse::<u32>());
            let index = fields.next()?.ok()?;
            let used_mib = fields.next()?.ok()?;
            let total_mib = fields.next()?.ok()?;
            (fields.next().is_none() && total_mib > 0 && used_mib <= total_mib).then_some(
                GpuMemory {
                    index,
                    used_mib,
                    total_mib,
                },
            )
        })
        .collect::<Option<_>>()?;
    (!devices.is_empty()).then_some(devices)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_per_device_memory_without_identifying_a_webkit_device() {
        assert_eq!(
            parse(b"0, 23888, 24564\n2, 0, 8192\n"),
            Some(vec![
                GpuMemory {
                    index: 0,
                    used_mib: 23888,
                    total_mib: 24564
                },
                GpuMemory {
                    index: 2,
                    used_mib: 0,
                    total_mib: 8192
                },
            ]),
        );
    }

    #[test]
    fn unknown_or_invalid_samples_stay_unavailable() {
        for output in ["", "0, N/A, 8192", "0, 8193, 8192", "0, 1, 0", "0, 1, 2, 3"] {
            assert_eq!(parse(output.as_bytes()), None, "{output}");
        }
    }
}
