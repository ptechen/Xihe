mod bindings;
mod catalog;
mod dispatch;
mod scripts;
mod versions;

use super::*;
#[cfg(target_os = "macos")]
use crate::tests::read_request;
use crate::tests::send_and_wait;
use std::path::Path;
#[cfg(target_os = "macos")]
use tokio::io::AsyncWriteExt;
use xihe_ecs_agent::agent_llm::{ToolCall, ToolDescriptor};

pub(super) fn skill(dir: &Path, name: &str, metadata: &str, body: &str) -> Request {
    fs::create_dir_all(dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: 整理财务发票\n{metadata}---\n{body}"),
    )
    .unwrap();
    Request::Install {
        source: dir.display().to_string(),
        plugin: false,
        trusted: true,
        icon: None,
    }
}

pub(super) fn toggle(id: &str, enable: bool) -> Request {
    Request::Toggle {
        agent: "main".into(),
        id: id.into(),
        enable,
    }
}

pub(super) async fn install(host: &Arc<Workspace>, req: Request) -> Addon {
    let snap: Snapshot = serde_json::from_value(host.dispatch(req).await.unwrap()).unwrap();
    snap.data.addons.last().unwrap().clone()
}

fn local(name: &str) -> Request {
    Request::Desk {
        agent: "main".into(),
        model: "m".into(),
        action: DeskAction::Write {
            id: String::new(),
            title: name.into(),
            body: "先核对，再发布。".into(),
            skill: true,
            pinned: false,
            allowed: vec!["inspect".into()],
        },
    }
}

pub(super) fn setup(root: &Path, port: u16) -> Arc<Workspace> {
    let app = root.join("app");
    fs::create_dir_all(&app).unwrap();
    fs::write(
        app.join("library.json"),
        json!({
            "models":[{"id":"m","name":"demo","base":format!("http://127.0.0.1:{port}/v1")}],
            "agents":[{"id":"main","name":"助手","model":"m"}]
        })
        .to_string(),
    )
    .unwrap();
    Arc::new(Workspace::open(app).unwrap())
}

async fn second_agent(host: &Arc<Workspace>) -> String {
    let snapshot = host
        .dispatch(Request::SaveAgent {
            agent: Agent {
                name: "另一助手".into(),
                model: "m".into(),
                ..Default::default()
            },
        })
        .await
        .unwrap();
    snapshot["data"]["agents"][1]["id"].as_str().unwrap().into()
}

fn set(agent: &str, addon: &Addon, settings: BindingSettings) -> Request {
    Request::SetBinding {
        agent: agent.into(),
        id: addon.id.clone(),
        version: addon.version_id().into(),
        settings,
    }
}
