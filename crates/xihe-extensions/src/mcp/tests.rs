use super::*;
#[cfg(unix)]
use xihe_ecs_agent::agent_llm::ToolCall;

#[cfg(unix)]
#[tokio::test]
async fn named_servers_require_explicit_trust_and_background_allowlists() {
    let dir = tempfile::tempdir().unwrap();
    let market = Market::new(dir.path().into());
    let script = r#"
set -eu
test "$XIHE_FIXTURE" = "only-this-process"
test -z "${XIHE_MODEL:-}"
read -r hello
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}}}}'
read -r ready
read -r first
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"lookup","inputSchema":{"type":"object"}}]}}'
read -r call
printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"success"}]}}'
"#;
    let server = json!({"command":"/bin/sh","args":["-c",script],"env":{"XIHE_FIXTURE":"only-this-process"}});
    let mut servers = market
        .import_mcp(&json!({"mcpServers":{"alpha":server,"beta":server}}).to_string())
        .unwrap();
    for s in &mut servers {
        assert!(!s.enabled && !s.trusted);
        assert!(market.inspect_mcp(s).await.is_err());
        s.trusted = true;
        s.tools = market.inspect_mcp(s).await.unwrap().items;
        s.enabled = true;
    }
    servers[0].tools[0].automatic = true;
    let mut settings = Connections {
        servers,
        ..Default::default()
    };
    let call = |name: &str| ToolCall::new("call", name, json!({}));
    let mut interactive = Toolbox::default();
    interactive.connect(&market, &settings, true).await.unwrap();
    assert_eq!(interactive.descriptors.len(), 2);
    assert!(interactive.execute(&call("mcp_beta_lookup")).await.is_err());
    assert_eq!(
        interactive
            .execute(&call("mcp_alpha_lookup"))
            .await
            .unwrap(),
        "success"
    );
    let mut background = Toolbox::default();
    background.connect(&market, &settings, false).await.unwrap();
    assert_eq!(background.descriptors.len(), 1);
    assert!(background.route("mcp_beta_lookup").is_none());
    assert!(background.route("mcp_alpha_lookup").is_some());
    settings.servers[0].tools[0].fingerprint = "stale".into();
    let mut changed = Toolbox::default();
    assert_eq!(
        changed
            .bind_mcp(&market, &settings, true, true)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(changed.route("mcp_alpha_lookup").is_none());
    assert!(changed.route("mcp_beta_lookup").is_some());
    market.forget_mcp(&settings.servers[1].credential).unwrap();
    assert!(market.inspect_mcp(&settings.servers[1]).await.is_err());
}

#[test]
fn identities_and_credentials_do_not_move_across_endpoints() {
    let dir = tempfile::tempdir().unwrap();
    let market = Market::new(dir.path().into());
    let imported=market.import_mcp(r#"{"mcpServers":{"docs":{"type":"streamable-http","url":"https://example.com/mcp","headers":{"Authorization":"Bearer fixture"}}}}"#).unwrap();
    assert!(!json!(imported).to_string().contains("Bearer fixture"));
    let mut s = imported[0].clone();
    assert!(market.mcp.get(&s).is_ok());
    s.url = "https://other.example/mcp".into();
    assert!(market.mcp.get(&s).is_err());
    assert!(
        market
            .import_mcp(r#"{"mcpServers":{"bad":{"command":"node","trusted":true}}}"#)
            .is_err()
    );
    let mut legacy:Connections=serde_json::from_value(json!({"entry":"/tmp/example.cjs","tools":[{"name":"x","description":"test","schema":{"type":"object"}}]})).unwrap();
    assert!(legacy.mcp_servers()[0].tools[0].automatic);
    legacy.servers = legacy.mcp_servers();
    assert!(legacy.validate_mcp().is_err());
}
