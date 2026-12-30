use super::*;

#[test]
fn panel_and_usage_publications_have_independent_order() {
    let mut sequence = PanelSequence::default();
    let initial = sequence.next(PanelState::default(), false);
    let progress = sequence.next(
        PanelState {
            loading: true,
            ..Default::default()
        },
        true,
    );
    let final_update = sequence.next(PanelState::default(), true);
    let recovery = sequence.next(PanelState::default(), false);
    let changed = sequence.next(PanelState::default(), true);
    assert!(initial.revision < progress.revision);
    assert_eq!(progress.usage_revision, initial.usage_revision);
    assert!(progress.revision < final_update.revision);
    assert_eq!(final_update.revision, final_update.usage_revision);
    assert!(final_update.revision < recovery.revision);
    assert_eq!(recovery.usage_revision, final_update.usage_revision);
    assert!(changed.usage_revision > recovery.usage_revision);
    let event = serde_json::to_value(&final_update).unwrap();
    let reply = serde_json::to_value(final_update).unwrap();
    assert_eq!(event, reply);
    assert_eq!(
        reply,
        serde_json::json!({"revision":3,"usage_revision":3,"accounts":[],"loading":false})
    );
}
