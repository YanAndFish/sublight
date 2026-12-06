use super::DataLines;

fn payloads(chunks: &[&[u8]]) -> Vec<String> {
    let mut lines = DataLines::default();
    let mut payloads: Vec<String> = chunks
        .iter()
        .flat_map(|chunk| lines.push(chunk).unwrap())
        .collect();
    payloads.extend(lines.finish());
    payloads
}

#[test]
fn a_payload_split_anywhere_comes_out_whole() {
    let body = "data: {\"text\":\"\u{e9}\u{1f30d}\"}\n\ndata: [DONE]\n\n".as_bytes();
    for split in 0..body.len() {
        let (head, tail) = body.split_at(split);

        assert_eq!(
            payloads(&[head, tail]),
            ["{\"text\":\"\u{e9}\u{1f30d}\"}", "[DONE]"],
            "split at {split}"
        );
    }
}

#[test]
fn only_data_lines_with_content_are_payloads() {
    let body = b": comment\r\nevent: delta\r\nid: 3\r\nretry: 10\r\ndata:\r\ndata:   \r\n\r\ndata:x\r\ndata:  y\n";

    assert_eq!(payloads(&[body]), ["x", " y"]);
}

#[test]
fn a_byte_order_mark_before_the_first_line_is_skipped() {
    assert_eq!(
        payloads(&[b"\xEF\xBB", b"\xBFdata: a\ndata: b\n"]),
        ["a", "b"]
    );
}

#[test]
fn an_unterminated_last_line_is_kept() {
    assert_eq!(payloads(&[b"data: a\ndata: b"]), ["a", "b"]);
    assert!(payloads(&[b": keepalive"]).is_empty());
}
