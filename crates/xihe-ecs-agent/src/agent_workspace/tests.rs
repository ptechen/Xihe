use super::*;
use WorkspaceFile::*;
use std::fs;

#[test]
fn files_survive_reopening_and_are_scoped_to_agent_and_purpose() {
    let dir = tempfile::tempdir().unwrap();
    let files = AgentWorkspace::open(dir.path(), "main").unwrap();
    files.initialize(true).unwrap();
    assert!(!files.read(Bootstrap).unwrap().is_empty());
    assert!(files.path().join("skills").is_dir());
    for (file, value) in [
        (Soul, "plain language"),
        (Rules, "verify claims"),
        (User, "preferred name"),
        (Memory, "private facts"),
    ] {
        files.save(file, "", value).unwrap();
    }
    let files = AgentWorkspace::open(dir.path(), "main").unwrap();
    files.initialize(false).unwrap();
    let mut role = files.role("Writer").unwrap();
    for expected in ["Writer", "plain language", "verify claims"] {
        assert!(role.contains(expected));
    }
    for private in ["preferred name", "private facts", "BOOTSTRAP"] {
        assert!(!role.contains(private));
    }
    files.personal(&mut role, false).unwrap();
    assert!(role.contains("preferred name"));
    assert!(!role.contains("private facts"));
    let mut prompt = String::new();
    files.personal(&mut prompt, true).unwrap();
    assert!(prompt.contains("private facts"));
    let peer = AgentWorkspace::open(dir.path(), "reviewer").unwrap();
    peer.initialize(false).unwrap();
    assert!(peer.read(Bootstrap).unwrap().is_empty());
    assert!(peer.read(Memory).unwrap().is_empty());
    fs::write(files.path().join("SOUL.md"), "revised").unwrap();
    assert!(files.role("Writer").unwrap().contains("revised"));
    assert!(files.save(Soul, "plain language", "conflict").is_err());
    assert_eq!(files.read(Soul).unwrap(), "revised");
}

#[test]
fn limits_and_paths_apply_to_disk_and_api() {
    let dir = tempfile::tempdir().unwrap();
    for id in ["", ".", "..", "../peer", "/root", "a/b", "a\\b"] {
        assert!(AgentWorkspace::open(dir.path(), id).is_err());
    }
    for name in [
        "memory/../SOUL.md",
        "../USER.md",
        "memory/2025-02-29.md",
        "memory/2024-1-01.md",
        "SKILL.md",
        "/MEMORY.md",
        "memory.md",
    ] {
        assert!(name.parse::<WorkspaceFile>().is_err(), "{name}");
    }
    let file = "memory/2024-02-29.md".parse::<WorkspaceFile>().unwrap();
    let files = AgentWorkspace::open(dir.path(), "main").unwrap();
    files.initialize(false).unwrap();
    assert!(files.read(file).unwrap().is_empty());
    files.save(file, "", "today").unwrap();
    let large = "印".repeat(file.limit() / 3 + 1);
    assert!(files.save(file, "today", &large).is_err());
    assert_eq!(files.read(file).unwrap(), "today");
    fs::write(files.path().join(file.name()), large).unwrap();
    assert!(files.read(file).is_err());
    assert!(files.save(Soul, "", "-----BEGIN PRIVATE KEY-----").is_err());
    fs::write(files.path().join(Soul.name()), [255]).unwrap();
    assert!(files.read(Soul).is_err());
}

#[cfg(unix)]
#[test]
fn files_and_parent_directories_cannot_be_links() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let files = AgentWorkspace::open(dir.path(), "main").unwrap();
    files.initialize(false).unwrap();
    let target = dir.path().join("secret");
    fs::write(&target, "secret").unwrap();
    let memory = files.path().join(Memory.name());
    fs::remove_file(&memory).unwrap();
    symlink(&target, &memory).unwrap();
    assert!(files.read(Memory).is_err());
    assert!(files.save(Memory, "secret", "overwrite").is_err());
    fs::remove_file(&memory).unwrap();
    fs::hard_link(&target, &memory).unwrap();
    assert!(files.read(Memory).is_err());
    assert_eq!(fs::read_to_string(target).unwrap(), "secret");
    fs::remove_dir(files.path().join("memory")).unwrap();
    symlink(dir.path(), files.path().join("memory")).unwrap();
    let daily = "memory/2026-11-30.md".parse().unwrap();
    assert!(files.save(daily, "", "outside").is_err());
    assert!(!dir.path().join("2026-11-30.md").exists());
    symlink(dir.path(), dir.path().join("agents/peer")).unwrap();
    assert!(AgentWorkspace::open(dir.path(), "peer").is_err());
}
