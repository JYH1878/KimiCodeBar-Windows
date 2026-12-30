use super::*;

#[test]
fn byte_exact_prefixes_blank_unicode_lossy_and_long_unterminated_tail() {
    let dir = std::env::temp_dir().join(format!("kcb-wire-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("wire.jsonl");
    let mut text = "\r\n碎片🙂\r\n  \t\n\u{3000}\nstray\r\r\n"
        .as_bytes()
        .to_vec();
    text.extend_from_slice(b"broken-\xf0\x9f\r\n");
    let offset = text.len();
    text.extend(std::iter::repeat(b'x').take(1_100_000));
    text.extend_from_slice(&[0xe4, 0xb8]);
    std::fs::write(&path, &text).unwrap();
    let (lines, position) = read_new_lines(&path, 0).unwrap();
    assert_eq!(lines, ["碎片🙂", "stray\r", "broken-\u{fffd}"]);
    assert_eq!(position, offset as u64);
    let first = tail_file(&path, LogKind::Kimi, None).unwrap();
    assert_eq!(first.partial_tail, 1_100_002);
    assert_eq!(first.cursor.prefix_hash, fnv_of(&text[..offset]));
    assert_eq!(first.cursor.anchor, fnv_of(&text[..offset]));
    text.extend_from_slice(&[0xad, b'\n']);
    text.extend_from_slice(b"again\nagain\n");
    std::fs::write(&path, &text).unwrap();
    let (appended, final_offset) = read_new_lines(&path, position).unwrap();
    assert_eq!(appended.len(), 3);
    assert_eq!(appended[0], "x".repeat(1_100_000) + "中");
    assert_eq!(&appended[1..], ["again", "again"]);
    assert_eq!(final_offset, text.len() as u64);
    for kind in [
        LogKind::Kimi,
        LogKind::Claude,
        LogKind::Codex,
        LogKind::ZCode,
    ] {
        let mut prior = first.cursor;
        prior.kind = kind;
        let next = tail_file(&path, kind, Some(&prior)).unwrap();
        assert!(!next.from_start);
        assert_eq!(next.partial_tail, 0);
        assert_eq!(next.cursor.prefix_hash, fnv_of(&text));
        assert_eq!(
            next.cursor.anchor,
            fnv_of(&text[text.len() - ANCHOR_BYTES as usize..])
        );
        assert_eq!(next.cursor.offset, final_offset);
        assert_eq!(next.cursor.ident, prior.ident);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_short_append_uses_the_anchor_without_feeding_it_to_the_parser() {
    let dir = std::env::temp_dir().join(format!("kcb-small-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("wire.jsonl");
    let mut wire = "a".repeat(4900) + "\n";
    std::fs::write(&path, &wire).unwrap();
    let mut prior = tail_file(&path, LogKind::Kimi, None).unwrap().cursor;
    for line in ["first", "数据", "last"] {
        wire += " \n";
        wire += line;
        wire += "\r\n";
        std::fs::write(&path, &wire).unwrap();
        let next = tail_file(&path, LogKind::Kimi, Some(&prior)).unwrap();
        let hash = fnv_of(wire.as_bytes());
        assert_eq!(
            next.lines().collect::<Vec<_>>(),
            [(Cow::Borrowed(line), hash)]
        );
        assert_eq!(next.cursor.offset, wire.len() as u64);
        assert_eq!(next.cursor.prefix_hash, hash);
        assert_eq!(
            next.cursor.anchor,
            fnv_of(&wire.as_bytes()[wire.len() - ANCHOR_BYTES as usize..])
        );
        prior = next.cursor;
    }
    std::fs::remove_dir_all(dir).unwrap();
}
