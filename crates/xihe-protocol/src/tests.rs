use super::*;
use serde_json::{from_value, json, to_value};

#[test]
fn old_workspace_grants_keep_their_meaning() {
    for (key, value, expected) in [
        ("all_workspaces", true, ChatFileScope::All),
        ("manage_agents", false, ChatFileScope::Ask),
    ] {
        let config: Connections = from_value(json!({(key): value,"delegation":"ask"})).unwrap();
        assert_eq!(config.chat_files, expected);
        assert_eq!(config.delegation, DelegationScope::Automatic);
        assert_eq!(
            from_value::<Connections>(to_value(&config).unwrap()).unwrap(),
            config
        );
    }
}

#[test]
fn request_tags_and_snapshot_defaults_are_stable() {
    let request = Request::Devices {
        action: device::Action::Pulse,
    };
    let wire = to_value(&request).unwrap();
    assert_eq!(wire["op"], "devices");
    assert!(matches!(
        from_value(wire),
        Ok(Request::Devices {
            action: device::Action::Pulse
        })
    ));
    let old: Library = from_value(json!({"agents":[{"id":"a","prompt":"legacy"}]})).unwrap();
    assert_eq!(old.agents[0].legacy_prompt.as_deref(), Some("legacy"));
    assert!(old.rooms.is_empty());
    assert_eq!(Turn::default().mode, PermissionMode::Manual);
}
