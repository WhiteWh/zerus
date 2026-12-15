//! Single-document JSON requests preserve all bytes after the transport BOM.
use super::{stdin_json_bytes, without_bom, UTF8_BOM};
use serde_json::Value;

#[test]
fn json_readers_keep_the_exact_request_including_user_text_and_whitespace() {
    let request = " \t{\"text\": \"\u{feff}hi\"}\r\n".as_bytes();
    for input in [request.to_vec(), [UTF8_BOM, request].concat()] {
        assert_eq!(without_bom(&input), request);
        assert_eq!(stdin_json_bytes(input), request);
    }
    let parsed: Value = serde_json::from_slice(request).unwrap();
    assert_eq!(parsed["text"], "\u{feff}hi");
}

#[test]
fn only_one_complete_prefix_at_byte_zero_is_removed() {
    for invalid in [
        Vec::new(),
        [UTF8_BOM, b"{}"].concat(),
        [b" ".as_slice(), UTF8_BOM, b"{}"].concat(),
        b"\xEF\xBB{}".to_vec(),
    ] {
        let input = [UTF8_BOM, &invalid].concat();
        assert_eq!(without_bom(&input), invalid);
        assert_eq!(stdin_json_bytes(input), invalid);
        assert!(serde_json::from_slice::<Value>(&invalid).is_err());
    }
}
