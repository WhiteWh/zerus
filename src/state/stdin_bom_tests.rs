//! Windows PowerShell 5.1 pipes JSON with a UTF-8 BOM. Every reader that
//! parses JSON from stdin drops it: through the shared helper here, and below
//! by reading each reader's source, so a new reader that forgets it fails.

use serde_json::Value;

#[test]
fn the_helper_drops_only_a_leading_bom() {
    let bom = |text: &str| [&[0xEF, 0xBB, 0xBF][..], text.as_bytes()].concat();
    assert_eq!(super::without_bom(&bom("{\"a\":1}")), b"{\"a\":1}");
    assert_eq!(super::without_bom(b"{}"), b"{}");
    assert_eq!(super::without_bom(&bom("")), b"");
    let parsed: Value = serde_json::from_slice(super::without_bom(&bom("{\"text\":\"hi\"}"))).unwrap();
    assert_eq!(parsed["text"], "hi");
    assert!(serde_json::from_slice::<Value>(&bom("{}")).is_err(), "serde refuses a BOM, which is the bug");
}

#[test]
fn every_stdin_json_reader_drops_a_bom() {
    // Streams and framed protocols that never parse typed JSON from stdin.
    let streams: &[&str] = &STREAMS;
    // `send` drops it inside submit_core (every origin goes through it), before its digest.
    let input = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/state/input.rs")).unwrap();
    let submit = input.find("fn submit_core(").unwrap();
    assert!(input[submit..submit + 800].contains("without_bom(input)"));
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = vec![root.clone()];
    let mut missing = Vec::new();
    let mut readers = 0;
    while let Some(path) = files.pop() {
        if path.is_dir() {
            files.extend(std::fs::read_dir(&path).unwrap().flatten().map(|entry| entry.path()));
            continue;
        }
        if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
            continue;
        }
        let relative = path.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
        if streams.contains(&relative.as_str()) || relative == "state/stdin_bom_tests.rs" {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (at, line) in lines.iter().enumerate() {
            if !line.contains("stdin()") || line.contains("Stdio::") || line.contains("is_terminal") || line.trim_start().starts_with("//") {
                continue;
            }
            let window = lines[at..(at + 12).min(lines.len())].join("\n");
            if !(window.contains("from_slice") || window.contains("from_str") || window.contains("from_reader")) {
                continue;
            }
            readers += 1;
            if !window.contains("without_bom") {
                missing.push(format!("{relative}:{}", at + 1));
            }
        }
    }
    assert!(readers >= 10, "only {readers} readers found");
    assert!(missing.is_empty(), "stdin JSON readers that keep a BOM: {missing:?}");
}

const STREAMS: [&str; 2] = [
    // Reads the desktop service's framed replies, not JSON from stdin.
    "desktop/feed/io.rs",
    // Its test child reads length-framed binary requests from stdin.
    "platform/worktree_membership/objects/loan/peer/tests.rs",
];
