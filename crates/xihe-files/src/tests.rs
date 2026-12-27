use super::*;

#[test]
fn mounts_cannot_cross_workspaces() {
    let mut cmd: FileCommand = serde_json::from_value(json!({"move":{
        "path":"agents/first/doc.txt","destination":"agents/second/doc.txt"
    }}))
    .unwrap();
    assert_eq!(
        cmd.resolve(false).unwrap_err().issue,
        Some(FileIssue::PermissionDenied)
    );
    assert!(cmd.resolve(true).is_err());
    let mut cmd: FileCommand =
        serde_json::from_value(json!({"read":{"path":"agents/first/doc.txt"}})).unwrap();
    assert_eq!(cmd.resolve(true).unwrap().as_deref(), Some("agents/first"));
    let (root, path) = cmd.location();
    assert_eq!(root.as_deref(), Some("agent:first"));
    assert_eq!(path, "doc.txt");
}

#[test]
fn bounded_edits_obey_roots_and_keep_the_original_on_error() {
    let dir = tempfile::tempdir().unwrap();
    let files = Files::workspace(dir.path()).unwrap();
    files
        .save("note.txt", Change::Create("abc abc".into()))
        .unwrap();
    assert!(
        files
            .save(
                "note.txt",
                Change::Edit {
                    old_text: "abc".into(),
                    content: "def".into()
                }
            )
            .is_err()
    );
    assert_eq!(files.read("note.txt").unwrap()["content"], "abc abc");
    assert!(files.read("../note.txt").is_err());
    assert!(files.read(".secret").is_err());
    assert!(
        files
            .save("large.txt", Change::Create("a".repeat(65537)))
            .is_err()
    );
}

#[test]
fn grant_slots_reject_duplicates_revocation_and_studio_paths() {
    let studio = tempfile::tempdir().unwrap();
    // Windows stores its temporary directory under AppData, which must stay ungrantable.
    #[cfg(windows)]
    let parent = std::env::current_dir().unwrap();
    #[cfg(not(windows))]
    let parent = std::env::temp_dir();
    let other = tempfile::Builder::new()
        .prefix("xihe-grant-")
        .tempdir_in(parent)
        .unwrap();
    let path = other.path().join("shared");
    std::fs::create_dir(&path).unwrap();
    let mut roots = vec![path.display().to_string()];
    validate_grants(studio.path(), &mut roots).unwrap();
    assert!(Files::external(studio.path(), &roots, "dir:1").is_ok());
    assert!(Files::external(studio.path(), &roots, "dir:0").is_err());
    assert!(Files::external(studio.path(), &[], "dir:1").is_err());
    roots.push(roots[0].clone());
    assert!(validate_grants(studio.path(), &mut roots).is_err());
    assert!(validate_grants(studio.path(), &mut [studio.path().display().to_string()]).is_err());
}
