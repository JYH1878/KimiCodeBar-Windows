use super::*;
use std::fs;

fn compare(path: &Path, previous: Option<FileCursor>, windows: usize) -> FileCursor {
    let expected = tail_file(path, LogKind::Kimi, previous.as_ref()).unwrap();
    let mut lines = expected.lines();
    let mut count = 0;
    let (cursor, partial) = wire_windows(path, previous.as_ref(), |batch| {
        count += 1;
        for (line, prefix) in batch.lines() {
            let (want, hash) = lines.next().unwrap();
            assert_eq!(line.len(), want.len());
            assert_eq!(prefix, hash);
            assert!(line == want);
        }
    })
    .unwrap();
    assert!(lines.next().is_none());
    assert_eq!(count, windows);
    assert_eq!(cursor, expected.cursor);
    assert_eq!(partial, expected.partial_tail);
    cursor
}

#[test]
fn same_file_position_identity_and_raw_hashes_across_windows() {
    let root = std::env::temp_dir().join(format!("kcb-window-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    let file = root.join("wire.jsonl");
    let size = WIRE_WINDOW as usize;
    let mut data = b"first\r\n  \n".to_vec();
    data.resize(4999, b'Q');
    data.push(b'\n');
    fs::write(&file, &data).unwrap();
    let seed = compare(&file, None, 1);
    data.resize(size - 2, b'R');
    data.extend_from_slice("🙂\r\n\t\n".as_bytes());
    data.extend_from_slice(b"invalid-\xf0\x9f\r\n");
    data.resize(size * 2 - 1, b'S');
    data.extend_from_slice(b"\r\nlast\npartial");
    fs::write(&file, &data).unwrap();
    let all = compare(&file, None, 3);
    let added = compare(&file, Some(seed), 2);
    assert_eq!(added, all);
    assert_eq!(all.offset as usize, data.len() - 7);
    assert_eq!(all.prefix_hash, fnv_of(&data[..data.len() - 7]));
    assert_eq!(compare(&file, Some(all), 1), all);
    let mut changed = seed;
    changed.anchor ^= 1;
    assert_eq!(compare(&file, Some(changed), 2), all);
    assert_eq!(
        compare(&file, Some(FileCursor::legacy(seed.offset)), 2),
        all
    );
    // Replace the file, keeping the last 4 KiB of the old prefix unchanged.
    // A same-file edit before the anchor is outside the existing contract.
    data[0] = b'Z';
    fs::rename(&file, root.join("previous.jsonl")).unwrap();
    fs::write(&file, &data).unwrap();
    assert_eq!(compare(&file, Some(seed), 3), compare(&file, None, 3));
    // Also check same-name, same-length in-place changes inside the anchor.
    let previous = compare(&file, None, 3);
    data[previous.offset as usize - 2] ^= 1;
    fs::write(&file, &data).unwrap();
    assert_eq!(compare(&file, Some(previous), 3), compare(&file, None, 3));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn very_long_record_and_short_or_unterminated_first_window_are_not_truncated() {
    let root = std::env::temp_dir().join(format!("kcb-long-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    let file = root.join("wire.jsonl");
    let mut data = b"x\n".to_vec();
    data.resize(WIRE_WINDOW as usize * 2 + 7, b'a');
    fs::write(&file, &data).unwrap();
    let first = compare(&file, None, 1);
    assert_eq!(first.offset, 2);
    data.extend_from_slice(b"\n\nfinal\r\n");
    fs::write(&file, &data).unwrap();
    let last = compare(&file, Some(first), 1);
    assert_eq!(last.offset, data.len() as u64);
    assert_eq!(last.prefix_hash, fnv_of(&data));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn truncate_during_a_window_rejects_the_file_until_the_next_scan() {
    let root = std::env::temp_dir().join(format!("kcb-cut-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    let file = root.join("wire.jsonl");
    let mut bytes = b"before\n".to_vec();
    bytes.resize(WIRE_WINDOW as usize - 1, b' ');
    bytes.extend_from_slice(b"\nafter\n");
    fs::write(&file, bytes).unwrap();
    let mut visits = 0;
    let result = wire_windows(&file, None, |_| {
        visits += 1;
        if visits == 1 {
            fs::OpenOptions::new()
                .write(true)
                .open(&file)
                .unwrap()
                .set_len(7)
                .unwrap();
        }
    });
    let fresh = compare(&file, None, 1);
    fs::remove_dir_all(root).unwrap();
    assert_eq!(fresh.offset, 7);
    assert!(
        result.is_none(),
        "must not install a checkpoint beyond the new EOF"
    );
    assert_eq!(visits, 1);
}

#[test]
fn rotation_uses_one_handle_and_append_after_the_snapshot_waits_for_next_scan() {
    use std::io::Write;
    for rotate in [false, true] {
        let root = std::env::temp_dir().join(format!("kcb-roll-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let file = root.join("wire.jsonl");
        let mut bytes = b"first\n".to_vec();
        bytes.resize(WIRE_WINDOW as usize - 1, b' ');
        bytes.extend_from_slice(b"\nsecond\n");
        fs::write(&file, &bytes).unwrap();
        let expected = tail_file(&file, LogKind::Kimi, None).unwrap().cursor;
        let mut lines = Vec::new();
        let (cursor, partial) = wire_windows(&file, None, |batch| {
            if lines.is_empty() {
                if rotate {
                    fs::rename(&file, root.join("previous")).unwrap();
                    fs::write(&file, b"next\n").unwrap();
                } else {
                    fs::OpenOptions::new()
                        .append(true)
                        .open(&file)
                        .unwrap()
                        .write_all(b"next\n")
                        .unwrap();
                }
            }
            lines.extend(batch.lines().map(|(line, _)| line.into_owned()));
        })
        .unwrap();
        assert_eq!(lines, ["first", "second"]);
        assert_eq!(cursor, expected);
        assert_eq!(partial, 0);
        lines.clear();
        let (next, _) = wire_windows(&file, Some(&cursor), |batch| {
            lines.extend(batch.lines().map(|(line, _)| line.into_owned()));
        })
        .unwrap();
        assert_eq!(lines, ["next"]);
        assert_eq!(next.offset, if rotate { 5 } else { expected.offset + 5 });
        fs::remove_dir_all(root).unwrap();
    }
}
