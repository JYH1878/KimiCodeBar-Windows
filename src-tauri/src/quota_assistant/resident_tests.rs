use super::*;

fn add(ledger: &mut Ledger, i: i64, step: i64) {
    let at = 1_800_000_000 + i * step;
    let used = i as f64 * 2.;
    assert!(ledger.observe_prediction(
        WindowKind::FiveHour,
        Some(Sample {
            at,
            reset: 1_800_018_000,
            used,
            remaining: 1_000. - used,
            limit: 1_000.,
        }),
        at,
        Some(18_000),
    ));
}

fn verify(step: i64, retained: usize) {
    let mut ledger = Ledger::default();
    for i in 0..retained {
        add(&mut ledger, i as i64, step);
    }
    let kind = WindowKind::FiveHour;
    let initial = ledger.active[&kind].recent.capacity();
    for i in retained..=200 {
        add(&mut ledger, i as i64, step);
        let recent = &ledger.active[&kind].recent;
        assert_eq!(recent.len(), retained);
        let start = (i + 1 - retained) as i64;
        for (index, sample) in recent.iter().enumerate() {
            assert_eq!(sample.at, 1_800_000_000 + (start + index as i64) * step);
        }
        let estimate = &ledger.estimates(1_800_000_000 + i as i64 * step, 360)[0];
        assert_eq!(estimate.span_seconds, (retained as i64 - 1) * step);
        assert_eq!(estimate.sample_count, retained);
    }
    let recent = &ledger.active[&kind].recent;
    println!(
        "step={step} slots={initial} retained={} bytes_per_sample={}",
        recent.capacity(),
        std::mem::size_of::<Sample>()
    );
    assert!(recent.capacity() <= initial);
    let bytes = serde_json::to_vec(&ledger).unwrap();
    let loaded: Ledger = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(loaded.active[&kind].recent, *recent);
}

#[test]
fn expire_before_growing_at_the_hour_boundary() {
    verify(57, 64);
}

#[test]
fn full_prediction_window_does_not_double_its_allocation() {
    verify(10, 128);
}
