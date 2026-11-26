use huaidj_library_inventory::Inventory;
use serde_json::json;
#[test]
fn conflicting_normalized_preferences_are_rejected_instead_of_first_key_wins() {
    let i:Inventory=serde_json::from_value(json!({"schema":"mixtape.inventory.v1","module_version":"test","inventory_sha256":"test","sources":[],"objects":[],"placements":[],"source_assertions":{},"can_write":false})).unwrap();
    let q = json!({"schema":"mixtape.library-assistant-request.v1","profile_source":"用户","preferred_genres":{" Techno ":1,"techno":5},"use_context":"暖场"});
    assert!(huaidj_library_inventory::workflow::assistant(&i, &q).is_err());
}
