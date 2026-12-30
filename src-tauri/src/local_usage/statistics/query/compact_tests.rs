use super::*;

#[test]
fn selected_groups_retain_exact_values_names_and_counts_at_both_page_boundaries() {
    for total in [1, OPTIONS - 1, OPTIONS, OPTIONS + 1, 2 * OPTIONS + 7, 4_811] {
        for offset in [0, 1, OPTIONS, total - 1, total, usize::MAX] {
            let mut groups = Groups::default();
            let mut expected = Vec::new();
            for i in (0..total).rev() {
                let name = (i % 3 != 0).then(|| format!("项目-{}", i % 19));
                let tokens = (i % 13 != 0).then_some((i % 17) as u64);
                let id = format!("{i:064x}");
                let calls = i as u64 + 1;
                expected.push((tokens, id.clone(), name.clone(), calls));
                groups.0.insert(
                    id.into_boxed_str(),
                    Group {
                        calls,
                        tokens,
                        name: name.map(String::into_boxed_str),
                    },
                );
            }
            expected.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            let page = groups.finish(offset);
            let to = offset.saturating_add(OPTIONS).min(total);
            let slice = &expected[offset.min(total)..to];
            assert_eq!(page.entries.len(), slice.len());
            assert!(page.entries.capacity() <= OPTIONS);
            assert_eq!(page.more, to < total);
            for (actual, (tokens, value, name, calls)) in page.entries.iter().zip(slice) {
                assert_eq!(
                    (actual.tokens, &actual.value, &actual.name, actual.calls),
                    (*tokens, value, name, *calls)
                );
            }
        }
    }
}

#[test]
fn group_query_does_not_project_breakdown_columns() {
    let db = Connection::open_in_memory().unwrap();
    let filter = Filter::default();
    let predicate = Predicate::new(&db, &filter, 100, 200).unwrap();
    let compact = predicate.ordered("");
    assert!(compact.contains("tokens>0 OR complete=1"));
    assert!(compact.contains("account<>''"));
    assert!(compact.ends_with("ORDER BY time DESC,source,id"));
    assert!(!compact.contains("cache_write"));
    for paged in [false, true] {
        let details = predicate.select(paged);
        assert!(details.contains("cache_write,reasoning"));
        assert!(details.contains("tokens>0 OR complete=1"));
    }
}
