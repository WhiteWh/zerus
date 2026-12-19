//! One read-only tmux invocation for a small Watch refresh. Never used
//! for input, approval, launch or any operation requiring a fresh frame.
use super::*;
use crate::state::{kimi_tui_choice::PLAIN_SCREEN_LIMIT, watch_source::LIVE_REFRESH_LIMIT};
use std::time::Instant;

const GROUP_BYTES: usize = 4 << 20;

pub(super) fn capture(panes: &[(&str, &str)], until: Instant) -> Option<Vec<Vec<u8>>> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if crate::state::effort::picker_entered() {
        return None;
    }
    if !(2..=LIVE_REFRESH_LIMIT).contains(&panes.len()) {
        return None;
    }
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let header = format!("{nonce}\t#{{pane_id}}\t#{{pane_dead}}\t#{{@hgs_run}}\t#{{pane_height}}");
    let mut command = Command::new("tmux");
    for (index, &(pane, run)) in panes.iter().enumerate() {
        let digits = pane.strip_prefix('%')?;
        if digits.parse::<u32>().ok()?.to_string() != digits
            || !zerus_client_core::creation::canonical_uuid(run)
            || panes[..index].iter().any(|&(other, _)| other == pane)
        {
            return None;
        }
        if index != 0 {
            command.arg(";");
        }
        command.args([
            "display-message",
            "-p",
            "-t",
            pane,
            &header,
            ";",
            "capture-pane",
            "-p",
            "-t",
            pane,
        ]);
    }
    let (status, out, err) =
        platform::run_bounded(&mut command, [GROUP_BYTES, 4096], until, &|| false).ok()?;
    if !status.success() || !err.is_empty() {
        return None;
    }
    decode(panes, &nonce, &out)
}

fn decode(panes: &[(&str, &str)], nonce: &str, out: &[u8]) -> Option<Vec<Vec<u8>>> {
    // Plain capture emits one newline per visible row. Count rows instead
    // of looking for a separator in untrusted terminal output. Check the
    // next header and the end of the stream before exposing any screen.
    let mut lines = out.split_inclusive(|&byte| byte == b'\n');
    let mut at = 0;
    let mut screens = Vec::with_capacity(panes.len());
    for &(pane, run) in panes {
        let header = lines.next()?;
        let prefix = format!("{nonce}\t{pane}\t0\t{run}\t");
        let height = std::str::from_utf8(header)
            .ok()?
            .strip_prefix(&prefix)?
            .strip_suffix('\n')?
            .parse::<u16>()
            .ok()?;
        if height == 0 {
            return None;
        }
        at += header.len();
        let start = at;
        for _ in 0..height {
            let line = lines.next()?;
            at += line.len();
            if !line.ends_with(b"\n")
                || at - start > PLAIN_SCREEN_LIMIT
                || line.starts_with(nonce.as_bytes())
            {
                return None;
            }
        }
        screens.push(out[start..at].to_vec());
    }
    (at == out.len()).then_some(screens)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_screens_preserve_bytes_blank_lines_and_header_like_text() {
        let panes = [("%3", "a"), ("%4", "b")];
        let out = b"nonce\t%3\t0\ta\t3\nfirst\nother\t%4\t0\tb\t1\n\nnonce\t%4\t0\tb\t1\n\xff\n";
        assert_eq!(
            decode(&panes, "nonce", out).unwrap(),
            [
                b"first\nother\t%4\t0\tb\t1\n\n".to_vec(),
                b"\xff\n".to_vec(),
            ]
        );
    }

    #[test]
    fn any_invalid_pane_disqualifies_the_whole_group() {
        let panes = [("%3", "a"), ("%4", "b")];
        let start = "nonce\t%3\t0\ta\t1\nrow\n";
        for tail in [
            "",
            "nonce\t%5\t0\tb\t1\nrow\n",
            "nonce\t%4\t1\tb\t1\nrow\n",
            "nonce\t%4\t0\ta\t1\nrow\n",
            "nonce\t%4\t0\tb\t1\nrow",
            "nonce\t%4\t0\tb\t1\nrow\nother\n",
            "nonce\t%4\t0\tb\t0\n",
            "nonce\t%4\t0\tb\t2\nrow\n",
            "other\t%4\t0\tb\t1\nrow\n",
            "nonce\t%4\t0\tb\t1\nnonce\t%5\t0\tc\t1\n",
        ] {
            assert!(
                decode(&panes, "nonce", format!("{start}{tail}").as_bytes()).is_none(),
                "{tail:?}"
            );
        }
        let oversized = format!(
            "{start}nonce\t%4\t0\tb\t1\n{}\n",
            "x".repeat(PLAIN_SCREEN_LIMIT)
        );
        assert!(decode(&panes, "nonce", oversized.as_bytes()).is_none());
    }
}
