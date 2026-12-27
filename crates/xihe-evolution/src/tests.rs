use super::*;
use std::fs;
#[test]
fn glimmer_accepts_only_the_matching_trainable_release() {
    let model = Model {
        name: "glimmer_1_5".into(),
        base: "http://127.0.0.1:8000/v1".into(),
        ..Default::default()
    };
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let path = dir.to_str().unwrap();
    let bind = || model.bind_weights(path, false);
    fs::write(dir.join("model.pte"), []).unwrap();
    assert!(bind().unwrap_err().contains("推理文件"));
    fs::remove_file(dir.join("model.pte")).unwrap();
    for file in ["tokenizer.json", "config.json", "chat_template.jinja"] {
        fs::write(dir.join(file), "{}").unwrap();
    }
    let index = json!({"weight_map":{"model.embed_tokens":"part1.safetensors","lm_head":"part2.safetensors"}});
    fs::write(dir.join("model.safetensors.index.json"), index.to_string()).unwrap();
    fs::write(dir.join("part1.safetensors"), []).unwrap();
    assert!(bind().unwrap_err().contains("part2.safetensors"));
    fs::write(dir.join("part2.safetensors"), []).unwrap();
    assert!(bind().unwrap_err().contains("BF16"));
    let mut cfg = json!({"model_type":"muse_glimmer","dtype":"bfloat16",
        "text_config":{"num_hidden_layers":52,"hidden_size":6656,"vocab_size":202048,
        "max_position_embeddings":131072}});
    fs::write(dir.join("config.json"), cfg.to_string()).unwrap();
    assert!(bind().is_err());
    cfg["text_config"]["max_position_embeddings"] = json!(1048576);
    fs::write(dir.join("config.json"), cfg.to_string()).unwrap();
    let bound = bind().unwrap();
    assert!(bound.glimmer);
    assert_eq!(bound.target, dir.canonicalize().unwrap().to_string_lossy());
    let other = Model {
        name: "unrelated".into(),
        ..model
    };
    assert!(other.bind_weights(path, false).is_err());
}

#[test]
fn training_rejects_nonlocal_or_invalid_connections() {
    let mut model = Model {
        name: "demo".into(),
        base: "https://example.invalid/v1".into(),
        ..Default::default()
    };
    assert!(model.check_local().is_err());
    model.base = "http://127.0.0.1:8000/v1".into();
    assert!(model.check_local().is_ok());
    model.context_tokens = 1;
    assert!(model.check_local().is_err());
    model.context_tokens = 0;
    model.anthropic = true;
    assert!(model.check_local().is_err());
}

#[test]
fn worker_commands_preserve_the_offline_protocol() {
    assert_eq!(
        WorkerCommand::Review {
            turn: "t".into(),
            accepted: false
        }
        .encode()
        .unwrap(),
        json!({"op":"review","turn":"t","accepted":false})
    );
    assert!(
        WorkerCommand::Import("x".repeat(4 * 1024 * 1024 + 1))
            .encode()
            .is_err()
    );
}
