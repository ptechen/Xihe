use super::*;

#[tokio::test]
#[ignore = "uses live ClawHub and the locally installed OpenClaw CLI"]
async fn live_registry() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("packages")).unwrap();
    let market = Market::new(dir.path().into());
    for plugin in [false, true] {
        let list = market.search(plugin, "weather", None).await.unwrap().items;
        assert!(!list.is_empty());
        println!("{} {}", list.len(), list[0].source);
    }
    let installed = market
        .install("@steipete/weather", false, true)
        .await
        .unwrap();
    assert_eq!(installed.addon.skills, ["weather"]);
}

#[tokio::test]
#[ignore = "requires the macOS OpenClaw SDK and Node.js"]
async fn official_sdk_tool() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("package");
    fs::create_dir_all(&src).unwrap();
    fs::write(
        src.join("openclaw.plugin.json"),
        r#"{"id":"xihe-echo","configSchema":{"type":"object"}}"#,
    )
    .unwrap();
    fs::write(
        src.join("package.json"),
        r#"{"type":"module","openclaw":{"extensions":["./entry.ts"]}}"#,
    )
    .unwrap();
    fs::write(
        src.join("entry.ts"),
        r#"
        import {defineToolPlugin} from "openclaw/plugin-sdk/tool-plugin";
        import {Type} from "typebox";
        export default defineToolPlugin({
            id:"xihe-echo",name:"Xihe tool",
            tools:tool=>[tool({name:"echo",label:"Echo",description:"Return text",
                parameters:Type.Object({text:Type.String()}),
                execute:async({text}:{text:string})=>({text})})]
        });"#,
    )
    .unwrap();
    let host = Arc::new(Workspace::open(dir.path().join("workspace")).unwrap());
    let request = Request::Install {
        plugin: true,
        source: src.display().to_string(),
        trusted: true,
        icon: None,
    };
    let snap: Snapshot = serde_json::from_value(host.dispatch(request).await.unwrap()).unwrap();
    let addon = &snap.data.addons[0];
    let snap = host
        .dispatch(Request::Toggle {
            agent: "main".into(),
            id: addon.id.clone(),
            enable: true,
        })
        .await
        .unwrap();
    assert_eq!(
        snap["data"]["agents"][0]["bindings"][&addon.id]["registered"],
        json!(["echo"])
    );
    let market = Market::new(dir.path().join("workspace"));
    let tools = Toolbox::load(&market, &[(addon.clone(), json!({}))], "main")
        .await
        .unwrap();
    let response = tools
        .execute(&ToolCall::new("123", "echo", json!({"text":"hello"})))
        .await
        .unwrap();
    assert!(response.as_str().unwrap().contains("hello"));
}

#[tokio::test]
#[ignore = "downloads the official ClawHub Lobster plugin and runs a fixed, local echo pipeline"]
async fn live_clawhub_tool() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    let host = Arc::new(Workspace::open(root.clone()).unwrap());
    let request = Request::Install {
        source: "@openclaw/lobster".into(),
        plugin: true,
        trusted: true,
        icon: None,
    };
    let snap: Snapshot = serde_json::from_value(host.dispatch(request).await.unwrap()).unwrap();
    let addon = snap.data.addons[0].clone();
    assert_eq!(addon.tools, ["lobster"]);
    host.dispatch(Request::Toggle {
        agent: "main".into(),
        id: addon.id.clone(),
        enable: true,
    })
    .await
    .unwrap();
    let tools = Toolbox::load(&Market::new(root), &[(addon, json!({}))], "main")
        .await
        .unwrap();
    let result = tools
        .execute(&ToolCall::new(
            "test",
            "lobster",
            json!({"action":"run","pipeline":"exec --json /bin/echo 1729 | json"}),
        ))
        .await
        .unwrap();
    let v: Value = serde_json::from_str(result.as_str().unwrap()).unwrap();
    assert_eq!(v["ok"], true, "{v}");
    assert!(v["output"].to_string().contains("1729"), "{v}");
}
