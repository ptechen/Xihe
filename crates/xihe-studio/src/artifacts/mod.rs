//! Immutable, local output files. Only the host creates references. The model
//! never chooses a storage path and an artifact ID is not a network capability.
mod serve;
pub(crate) use serve::Streams;

use crate::{Result, shared::Artifact};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::PathBuf,
};
use uuid::Uuid;

#[derive(Clone)]
pub(crate) struct Store(PathBuf);

pub(crate) trait ArtifactStorage {
    fn put(&self, name: &str, input: impl Read) -> Result<Artifact>;
    fn open(&self, id: &str) -> Result<(Artifact, File)>;
    fn text(&self, id: &str, offset: u64) -> Result<serde_json::Value>;
}

impl Store {
    pub(crate) fn new(root: &std::path::Path, room: &str) -> Self {
        // Imported room IDs need not be UUIDs and are never path components.
        use sha2::{Digest, Sha256};
        Self(
            root.join("artifacts")
                .join(format!("{:x}", Sha256::digest(room))),
        )
    }

    pub(crate) fn remove_room(&self) -> io::Result<()> {
        let base = self.0.parent().unwrap();
        if !base.try_exists()? || !self.0.try_exists()? {
            return Ok(());
        }
        self.check_directory()?;
        fs::remove_dir_all(&self.0)
    }

    fn check_directory(&self) -> io::Result<()> {
        if !self.0.parent().unwrap().symlink_metadata()?.is_dir()
            || !self.0.symlink_metadata()?.is_dir()
        {
            return Err(io::Error::other("产物目录无效"));
        }
        Ok(())
    }

    fn create(path: &std::path::Path) -> io::Result<()> {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(path) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
        if !path.symlink_metadata()?.is_dir() {
            return Err(io::Error::other("产物目录无效"));
        }
        Ok(())
    }

    fn write(&self, name: &str, mut input: impl Read) -> io::Result<Artifact> {
        Self::create(self.0.parent().unwrap())?;
        Self::create(&self.0)?;
        let tmp = tempfile::Builder::new()
            .prefix(".incoming-")
            .tempdir_in(&self.0)?;
        let mut data = File::create_new(tmp.path().join("content"))?;
        let size = io::copy(&mut input, &mut data)?;
        data.sync_all()?;
        drop(data);
        let id = Uuid::new_v4().to_string();
        let item = Artifact {
            uri: format!("xihe://artifacts/{id}"),
            id,
            name: name.to_owned(),
            size,
            mime: Self::mime(name).into(),
        };
        let mut meta = File::create_new(tmp.path().join("metadata.json"))?;
        meta.write_all(&serde_json::to_vec(&item)?)?;
        meta.sync_all()?;
        drop(meta);
        fs::rename(tmp.path(), self.0.join(&item.id))?;
        Ok(item)
    }

    fn read(&self, id: &str) -> io::Result<(Artifact, File)> {
        if !Uuid::try_parse(id).is_ok_and(|uuid| uuid.to_string() == id) {
            return Err(io::Error::other("无效的产物 ID"));
        }
        let path = self.0.join(id);
        self.check_directory()?;
        if !path.symlink_metadata()?.is_dir() {
            return Err(io::Error::other("产物目录无效"));
        }
        let file = |name| {
            let path = path.join(name);
            let meta = path.symlink_metadata()?;
            if !meta.is_file() {
                return Err(io::Error::other("无效的产物文件"));
            }
            #[cfg(unix)]
            if std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
                return Err(io::Error::other("产物文件不能是硬链接"));
            }
            File::open(path)
        };
        let item: Artifact = serde_json::from_reader(file("metadata.json")?.take(8192))?;
        let data = file("content")?;
        if item.id != id
            || data.metadata()?.len() != item.size
            || item.mime != Self::mime(&item.name)
        {
            return Err(io::Error::other("产物已变化"));
        }
        Ok((item, data))
    }

    /// Only passive content types can be previewed in the webview.
    pub(crate) fn mime(name: &str) -> &'static str {
        match name
            .rsplit('.')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str()
        {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "avif" => "image/avif",
            "wav" => "audio/wav",
            "mp3" => "audio/mpeg",
            "ogg" => "audio/ogg",
            "flac" => "audio/flac",
            "aac" => "audio/aac",
            "m4a" => "audio/mp4",
            "weba" => "audio/webm",
            "mp4" | "m4v" => "video/mp4",
            "mov" => "video/quicktime",
            "webm" => "video/webm",
            "ogv" => "video/ogg",
            "mkv" => "video/x-matroska",
            "json" => "application/json",
            "txt" | "md" | "csv" | "tsv" | "log" => "text/plain",
            _ => "application/octet-stream",
        }
    }

    pub(crate) fn media_extension(mime: &str) -> Option<&'static str> {
        [
            "png", "jpg", "gif", "webp", "avif", "wav", "mp3", "ogg", "flac", "aac", "m4a", "weba",
            "mp4", "mov", "webm", "ogv", "mkv",
        ]
        .into_iter()
        .find(|ext| Self::mime(ext) == mime)
    }
}

impl ArtifactStorage for Store {
    fn put(&self, name: &str, input: impl Read) -> Result<Artifact> {
        if name.is_empty()
            || name.len() > 255
            || name.starts_with('.')
            || name.contains(['/', '\\'])
            || name.chars().any(char::is_control)
        {
            return Err("无效的产物名称".into());
        }
        self.write(name, input)
            .map_err(|e| format!("无法保存产物，{e}"))
    }

    fn open(&self, id: &str) -> Result<(Artifact, File)> {
        self.read(id).map_err(|_| "产物不存在或已变化".into())
    }

    fn text(&self, id: &str, offset: u64) -> Result<serde_json::Value> {
        let (item, mut data) = self.open(id)?;
        if !matches!(item.mime.as_str(), "text/plain" | "application/json") || offset > item.size {
            return Err("只能分页读取文本或 JSON 产物，请使用 save 交接二进制文件".into());
        }
        data.seek(io::SeekFrom::Start(offset))
            .map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        data.take(12 * 1024)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        let text = match std::str::from_utf8(&bytes) {
            Ok(text) => text,
            Err(e)
                if e.error_len().is_none()
                    && e.valid_up_to() > 0
                    && offset + (bytes.len() as u64) < item.size =>
            {
                std::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap()
            }
            Err(_) => return Err("请从有效的 UTF-8 字节边界读取".into()),
        };
        let end = offset + text.len() as u64;
        Ok(serde_json::json!({"id":id,"text":text,"next_offset":(end < item.size).then_some(end)}))
    }
}
