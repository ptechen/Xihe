//! 运行真实的 xihe-task 和本机 HTTP 服务。无需解释器或在线模型。
#![cfg(feature = "desk")]

use rusqlite::Connection;
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
};
use xihe_ecs_agent::agent_host::{Result, desk::*};

fn open(path: &Path, profiles: Option<Value>) -> Result<Desk> {
    Desk::open(
        path,
        Path::new(env!("CARGO_BIN_EXE_xihe-task")),
        Mode::Demo,
        profiles,
    )
}

fn send(desk: &Desk, body: Value) -> Result<Value> {
    desk.handle(Channel::Web, serde_json::from_value(body)?)
}
async fn wait(desk: &Desk, state: &str) -> Result<Value> {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let row = desk.snapshot()?["tasks"][0].clone();
            if row["state"] == state {
                return Ok(row);
            }
            if row["state"] != "running" {
                return Err(format!("expected {state}, got {row}").into());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?
}

fn decision(row: &Value, action: &str) -> Value {
    json!({"action":action,"key":row["id"],"revision":row["revision"],"event":format!("{}-{}-{}",row["id"],row["revision"],action)})
}

#[cfg(unix)]
#[tokio::test]
async fn parked_studio_workers_remove_their_private_copies() -> Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = tempfile::tempdir()?;
    let temp = root.path().join("scratch");
    std::fs::create_dir(&temp)?;
    // Run the real worker with an offline provider and a private, observable temp root.
    let script = root.path().join("worker");
    symlink(env!("CARGO_BIN_EXE_xihe-task"), root.path().join("task"))?;
    std::fs::write(
        &script,
        r#"#!/bin/sh
here=${0%/*}
export TMPDIR="$here/scratch"
exec "$here/task" --demo
"#,
    )?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700))?;
    let desk = Desk::studio(
        &root.path().join("desk.sqlite"),
        &script,
        json!({"model":"fixture","base":"","local":true,"anthropic":false,"bearer":false}),
        json!({"default":{"profile":{"allow":["read_file","write_file"]}}}),
    )?;
    send(
        &desk,
        json!({"action":"submit","event":"start","question":"记录","source":"私有资料"}),
    )?;
    for (state, action) in [
        ("approval", "approve"),
        ("review", "accept"),
        ("accepted", ""),
    ] {
        let row = wait(&desk, state).await?;
        tokio::time::timeout(Duration::from_secs(4), async {
            while std::fs::read_dir(&temp).unwrap().next().is_some() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        if !action.is_empty() {
            send(&desk, decision(&row, action))?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn approvals_resume_without_replaying_or_changing_scope() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("desk.sqlite");
    let desk = open(&path, None)?;
    let submit = json!({"action":"submit","question":"记录","source":"测试资料","event":"submit"});
    let first = send(&desk, submit.clone())?;
    let pending = wait(&desk, "approval").await?;
    assert_eq!(send(&desk, submit)?["id"], first["id"]);
    assert!(open(&path, None).is_err());
    assert_eq!(desk.snapshot()?["tasks"].as_array().unwrap().len(), 1);
    drop(desk);
    tokio::task::yield_now().await;
    {
        let db = Connection::open(&path)?;
        let scope: String = db.query_row("SELECT scope FROM inputs", [], |r| r.get(0))?;
        assert_eq!(
            scope,
            "352135e9302a9f29b3a316c366575c606a2f00280875fd678253525c3e6d3b2b"
        );
        db.execute("UPDATE inputs SET history='[]'", [])?;
    }
    let different = open(
        &path,
        Some(json!({"default":{"profile":{"allow":["read_file"]}}})),
    )?;
    different.recover()?;
    assert_eq!(different.snapshot()?["tasks"][0]["state"], "suspended");
    drop(different);
    let desk = open(&path, None)?;
    desk.recover()?;
    let approval = wait(&desk, "approval").await?;
    assert_eq!(
        approval["detail"]["arguments"],
        pending["detail"]["arguments"]
    );
    assert!(send(&desk, decision(&pending, "approve")).is_err());
    send(&desk, decision(&approval, "approve"))?;
    let review = wait(&desk, "review").await?;
    drop(desk);
    tokio::task::yield_now().await;
    let desk = open(&path, None)?;
    desk.recover()?;
    let current = wait(&desk, "review").await?;
    assert_eq!(current["detail"]["spend"], review["detail"]["spend"]);
    assert!(
        current["detail"]["artifact"]
            .as_str()
            .unwrap()
            .contains("测试资料")
    );
    assert!(send(&desk, decision(&review, "accept")).is_err());
    send(&desk, decision(&current, "accept"))?;
    wait(&desk, "accepted").await?;
    drop(desk);
    let db = Connection::open(path)?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM training", [], |r| r
            .get::<_, usize>(0))?,
        1
    );
    assert!(db.query_row(
        "SELECT source='' AND checkpoint IS NULL FROM inputs",
        [],
        |r| r.get::<_, bool>(0)
    )?);
    Ok(())
}

#[tokio::test]
async fn periodic_tasks_cannot_overlap_and_only_checked_success_auto_accepts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("desk.sqlite");
    let profiles = json!({"default":{"profile":{"allow":["read_file","write_file"]},
        "target":{"files":{"result.md":"# 任务记录\n\nweekly\n\nx"}},"auto_review":true}});
    let desk = open(&path, Some(profiles))?;
    let req = json!({"action":"schedule","event":"weekly","period":60,"count":2,"question":"weekly","source":"x"});
    let key = send(&desk, req.clone())?["goal"].clone();
    assert_eq!(send(&desk, req)?["goal"], key);
    let due = desk.snapshot()?["goals"][0]["due"].as_u64().unwrap();
    send(
        &desk,
        json!({"event":"p","action":"pause","key":key,"revision":0}),
    )?;
    desk.tick(due)?;
    assert_eq!(desk.snapshot()?["tasks"], json!([]));
    assert!(
        send(
            &desk,
            json!({"event":"c","action":"continue","key":key,"revision":0})
        )
        .is_err()
    );
    send(
        &desk,
        json!({"event":"c","action":"continue","key":key,"revision":1}),
    )?;
    desk.tick(due)?;
    let pending = wait(&desk, "approval").await?;
    desk.tick(due + 120)?;
    assert_eq!(desk.snapshot()?["goals"][0]["remaining"], 1);
    send(&desk, decision(&pending, "approve"))?;
    let done = wait(&desk, "accepted").await?;
    assert_eq!(done["detail"]["assessment"]["verdict"], "pass");
    desk.tick(due + 140)?;
    assert_eq!(desk.snapshot()?["goals"], json!([]));
    let next = wait(&desk, "approval").await?;
    assert_ne!(next["id"], pending["id"]);
    send(&desk, decision(&next, "deny"))?;
    wait(&desk, "cancelled").await?;
    Ok(())
}

#[tokio::test]
async fn invalid_checkpoint_stops_recovery_and_pauses_the_goal() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("desk.sqlite");
    let desk = open(&path, None)?;
    let goal = send(
        &desk,
        json!({"event":"a","action":"schedule","question":"now","period":60,"count":2}),
    )?;
    let now = desk.snapshot()?["goals"][0]["due"].as_u64().unwrap();
    desk.tick(now)?;
    let row = wait(&desk, "approval").await?;
    drop(desk);
    tokio::task::yield_now().await;
    Connection::open(&path)?.execute(
        "UPDATE inputs SET checkpoint=json_set(checkpoint,'$.catalog','changed')",
        [],
    )?;
    let desk = open(&path, None)?;
    desk.recover()?;
    let failed = wait(&desk, "interrupted").await?;
    assert_eq!(failed["detail"]["reason"], "checkpoint_mismatch");
    desk.tick(now + 60)?;
    assert_eq!(desk.snapshot()?["goals"][0]["paused"], true);
    send(
        &desk,
        json!({"action":"continue","event":"b","key":goal["goal"],"revision":2}),
    )?;
    desk.tick(now + 61)?;
    let next = wait(&desk, "approval").await?;
    assert_ne!(next["id"], row["id"]);
    send(&desk, decision(&next, "cancel"))?;
    assert_eq!(desk.snapshot()?["tasks"].as_array().unwrap().len(), 2);
    Ok(())
}

#[tokio::test]
async fn profile_selection_and_skill_pins_are_checked_before_dispatch() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("owner");
    let root = dir.path().join("word-check");
    std::fs::create_dir(&root)?;
    std::fs::write(
        root.join("SKILL.md"),
        "---\nname: word-check\ndescription: Word check\nallowed-tools: read_file write_file\n---\nReview words.",
    )?;
    let dest = dir.path().join("skills");
    let skill = install_skill(&root, &dest)?;
    assert_eq!(install_skill(&root, &dest)?, skill);
    let mut profiles = json!({"default":{"profile":{"allow":["read_file","write_file"]}},
        "docs":{"match":"word","profile":{"allow":["read_file","write_file"],"skill":skill}}});
    assert!(open(&path, Some(profiles.clone())).is_err());
    profiles["docs"]["match"] = json!(["word"]);
    let desk = open(&path, Some(profiles))?;
    let req = json!({"action":"submit","event":"d","question":"WORD"});
    assert_eq!(send(&desk, req)?["profile"], "docs");
    let row = wait(&desk, "approval").await?;
    assert_eq!(row["detail"]["skill"], "word-check");
    send(&desk, decision(&row, "cancel"))?;
    std::fs::write(
        Path::new(skill["path"].as_str().unwrap()).join("extra.txt"),
        "changed",
    )?;
    assert!(
        send(
            &desk,
            json!({"action":"submit","event":"e","question":"word"})
        )
        .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn http_runs_with_empty_path_and_separates_accounts_and_channels() -> Result<()> {
    let root = tempfile::tempdir()?;
    let accounts = root.path().join("owners.json");
    std::fs::write(
        &accounts,
        json!({"XIHE_DESK_TEST":{"default":{"profile":{"allow":["read_file","write_file"]}}}})
            .to_string(),
    )?;
    let other = "test-only-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";
    let mut server = Command::new(env!("CARGO_BIN_EXE_xihe-desk"))
        .env_clear()
        .env("PATH", "")
        .env("XIHE_DESK_TEST", other)
        .env("XIHE_TG_USER", "1234")
        .env("XIHE_TG_SECRET", "test-secret")
        .env("XIHE_FEISHU_TOKEN", "challenge-secret")
        .arg("--db")
        .arg(root.path().join("state"))
        .arg("--accounts")
        .arg(accounts)
        .arg("--demo")
        .arg("--recover")
        .kill_on_drop(true)
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    let mut url = String::new();
    tokio::time::timeout(
        Duration::from_secs(10),
        BufReader::new(server.stdout.take().unwrap()).read_line(&mut url),
    )
    .await??;
    let (base, token) = url.trim().split_once('#').ok_or("server failed")?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()?;
    let api = format!("{base}tasks");
    assert_eq!(client.get(&api).send().await?.status(), 403);
    let response = client
        .post(&api)
        .bearer_auth(token)
        .json(&json!({"action":"submit","event":"w","question":"private text"}))
        .send()
        .await?;
    assert_eq!(response.headers()["cache-control"], "no-store");
    let task = response.error_for_status()?.json::<Value>().await?;
    assert_eq!(
        client
            .get(&api)
            .bearer_auth(other)
            .send()
            .await?
            .json::<Value>()
            .await?["tasks"],
        json!([])
    );
    let query = json!({"action":"status","key":task["id"],"event":"r"});
    assert_eq!(
        client
            .post(&api)
            .bearer_auth(other)
            .json(&query)
            .send()
            .await?
            .status(),
        400
    );
    let tg = json!({"update_id":123,"message":{"from":{"id":1234},"chat":{"id":1234,"type":"private"},
        "text":format!("/status {}",task["id"].as_str().unwrap())}});
    let request = || client.post(format!("{base}telegram")).json(&tg);
    assert_eq!(request().send().await?.status(), 403);
    let summary = request()
        .header("X-Telegram-Bot-Api-Secret-Token", "test-secret")
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(summary["method"], "sendMessage");
    assert!(!summary.to_string().contains("private text"));
    let challenge = client
        .post(format!("{base}feishu"))
        .json(&json!({"type":"url_verification","token":"challenge-secret","challenge":"ok"}))
        .send()
        .await?
        .json::<Value>()
        .await?;
    assert_eq!(challenge["challenge"], "ok");
    server.kill().await?;
    Ok(())
}
