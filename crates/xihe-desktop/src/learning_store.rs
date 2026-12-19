//! 桌面端显式快照，仅序列化学习组件。
use super::{Learning, ModelConfig, UiCommand};
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};

fn path(home: &Path, project: &Path, config: &ModelConfig) -> io::Result<PathBuf> {
    let identity = serde_json::to_vec(&(
        project,
        config.resolved_mode(),
        &config.base_url,
        &config.model,
    ))?;
    let digest = ring::digest::digest(&ring::digest::SHA256, &identity);
    let suffix: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    Ok(home.join(format!(".xihe-learning-{suffix}.json")))
}

pub(super) fn apply(
    config: &ModelConfig,
    state: &mut Learning,
    action: &UiCommand,
) -> io::Result<String> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("HOME is not set"))?;
    let file = path(&home, &std::env::current_dir()?.canonicalize()?, config)?;
    update(&file, state, action)
}
fn update(file: &Path, state: &mut Learning, action: &UiCommand) -> io::Result<String> {
    match action {
        UiCommand::SaveLearning => {
            let mut tmp = tempfile::NamedTempFile::new_in(
                file.parent()
                    .ok_or_else(|| io::Error::other("missing parent"))?,
            )?;
            serde_json::to_writer(&mut tmp, state)?;
            tmp.flush()?;
            tmp.as_file().sync_all()?;
            tmp.persist(file)?;
            Ok("Learning snapshot saved".into())
        }
        UiCommand::LoadLearning => {
            let info = file.symlink_metadata()?;
            if !info.is_file() || info.len() > 4 * 1024 * 1024 {
                return Err(io::Error::other("invalid snapshot"));
            }
            *state = serde_json::from_reader(std::fs::File::open(file)?)?;
            Ok("Learning snapshot restored".into())
        }
        UiCommand::ForgetLearning => {
            std::fs::remove_file(file)?;
            Ok("Learning snapshot deleted".into())
        }
        _ => Err(io::Error::other("invalid operation")),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshots_are_local_opt_in_and_scope_bound() {
        let tmp = tempfile::tempdir().unwrap();
        let c = ModelConfig {
            api_key: "secret".into(),
            ..Default::default()
        };
        let file = path(tmp.path(), Path::new("a"), &c).unwrap();
        assert_ne!(file, path(tmp.path(), Path::new("b"), &c).unwrap());
        assert_ne!(
            file,
            path(
                tmp.path(),
                Path::new("a"),
                &ModelConfig {
                    model: "different".into(),
                    ..c.clone()
                }
            )
            .unwrap()
        );
        let mut state = Learning::new();
        state.propose(xihe::Skill::sequence(["echo"]).unwrap());
        update(&file, &mut state, &UiCommand::SaveLearning).unwrap();
        assert!(!std::fs::read_to_string(&file).unwrap().contains("secret"));
        let mut restored = Learning::new();
        update(&file, &mut restored, &UiCommand::LoadLearning).unwrap();
        assert!(restored.evolution().candidate().is_some());
        update(&file, &mut state, &UiCommand::ForgetLearning).unwrap();
        assert!(!file.exists());
    }
}
