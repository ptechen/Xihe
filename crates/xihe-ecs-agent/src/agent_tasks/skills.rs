//! 只读导入宿主选择的 Agent Skills。禁止从说明文件获得额外的工具权限。
use super::*;
use crate::ToolRegistry;
use cap_std::fs::Dir;
use std::{
    io::Read,
    path::{Component, Path},
};

#[derive(Deserialize)]
struct Header {
    name: String,
    description: String,
    #[serde(rename = "allowed-tools")]
    tools: Option<String>,
    compatibility: Option<String>,
}

/// 索引时记录来源、版本和说明。正文从同一目录句柄按需读取。
pub struct SkillDirectory {
    root: Dir,
    header: Header,
    version: String,
    enabled: bool,
}

/// 仅限当前授权的提示上下文，调用方应将权限用于本次 ReAct 任务。
pub struct SkillInstructions {
    /// 不受信任的外部说明。
    pub body: String,
    /// 原执行预算与收窄后的工具授权。
    pub limits: Guardrails,
}

impl SkillDirectory {
    fn read(dir: &Dir, path: &Path) -> io::Result<String> {
        if path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err(invalid("invalid skill path"));
        }
        let mut current = std::path::PathBuf::new();
        for part in path.components() {
            current.push(part);
            if dir.symlink_metadata(&current)?.file_type().is_symlink() {
                return Err(invalid("linked skill resource"));
            }
        }
        if !dir.metadata(path)?.is_file() {
            return Err(invalid("not a regular resource"));
        }
        let mut buf = String::new();
        dir.open(path)?.take(65537).read_to_string(&mut buf)?;
        if buf.len() > 65536 {
            return Err(invalid("skill resource exceeds 64 KiB"));
        }
        Ok(buf.replace("\r\n", "\n"))
    }
    fn parts(text: &str) -> io::Result<(&str, &str)> {
        text.strip_prefix("---\n")
            .and_then(|s| s.split_once("\n---\n"))
            .filter(|(_, body)| !body.trim().is_empty())
            .ok_or_else(|| invalid("missing skill front matter or body"))
    }
    /// 从宿主指定的单个技能目录读取元数据。新技能默认禁用。
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        let root = Dir::open_ambient_dir(path, cap_std::ambient_authority())?;
        let text = Self::read(&root, Path::new("SKILL.md"))?;
        let (yaml, _) = Self::parts(&text)?;
        let header: Header =
            yaml_serde::from_str(yaml).map_err(|_| invalid("invalid skill YAML"))?;
        let name = &header.name;
        if path.file_name().and_then(|s| s.to_str()) != Some(name)
            || name.is_empty()
            || name.len() > 64
            || !name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            || name.starts_with('-')
            || name.ends_with('-')
            || name.contains("--")
            || header.description.trim().is_empty()
            || header.description.chars().count() > 1024
        {
            return Err(invalid("invalid skill metadata"));
        }
        Ok(Self {
            root,
            header,
            version: format!("{:x}", Sha256::digest(text.as_bytes())),
            enabled: false,
        })
    }
    /// 在显式批准的父目录中发现技能。不跟随目录链接。
    pub fn discover(parent: impl AsRef<Path>) -> io::Result<Vec<Self>> {
        let mut skills = Vec::new();
        for entry in std::fs::read_dir(parent)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() && entry.path().join("SKILL.md").try_exists()? {
                skills.push(Self::open(entry.path())?);
            }
        }
        skills.sort_by(|a, b| a.name().cmp(b.name()));
        Ok(skills)
    }
    /// 稳定的目录标识。
    pub fn name(&self) -> &str {
        &self.header.name
    }
    /// 用于匹配任务的说明。
    pub fn description(&self) -> &str {
        &self.header.description
    }
    /// 对宿主环境的要求，须由宿主判断。
    pub fn compatibility(&self) -> Option<&str> {
        self.header.compatibility.as_deref()
    }
    /// SKILL.md 内容指纹。
    pub fn version(&self) -> &str {
        &self.version
    }
    /// 宿主授权或撤销一个确定版本。
    pub fn enable(&mut self, approved: Option<&str>) {
        self.enabled = approved == Some(&self.version);
    }
    fn checked(&self) -> io::Result<String> {
        if !self.enabled {
            return Err(invalid("skill not approved"));
        }
        let text = Self::read(&self.root, Path::new("SKILL.md"))?;
        if format!("{:x}", Sha256::digest(text.as_bytes())) != self.version {
            return Err(invalid("skill changed"));
        }
        Ok(text)
    }
    /// 只读加载引用和模板，不提供脚本执行入口。引用内容视为不受信数据。
    pub fn resource(&self, path: impl AsRef<Path>) -> io::Result<String> {
        self.checked()?;
        let path = path.as_ref();
        if !path.starts_with("references") && !path.starts_with("assets") {
            return Err(invalid("unsupported resource"));
        }
        Self::read(&self.root, path)
    }
    // 仅供宿主显式注册的沙箱工具读取，模型没有此读取接口。
    pub(super) fn script(&self, relative: &Path, pin: &str) -> io::Result<String> {
        self.checked()?;
        if !relative.starts_with("scripts") || relative.extension().is_none_or(|x| x != "sh") {
            return Err(invalid("expected scripts/*.sh"));
        }
        let text = Self::read(&self.root, relative)?;
        if format!("{:x}", Sha256::digest(text.as_bytes())) != pin {
            return Err(invalid("skill script changed"));
        }
        Ok(text)
    }

    /// 仅接受已绑定且可见的依赖。缺少声明时不自动授予任何工具。
    pub fn activate(
        &self,
        limits: &Guardrails,
        registry: &ToolRegistry,
        compatible: impl FnOnce(&str) -> bool,
    ) -> io::Result<SkillInstructions> {
        let text = self.checked()?;
        if self.compatibility().is_some_and(|c| !compatible(c)) {
            return Err(invalid("unmet environment requirements"));
        }
        let names: Vec<_> = self
            .header
            .tools
            .as_deref()
            .unwrap_or("")
            .split_whitespace()
            .collect();
        if names
            .iter()
            .any(|n| !registry.contains(n) || limits.check_tool(n).is_err())
        {
            return Err(invalid("missing or denied skill dependency"));
        }
        Ok(SkillInstructions {
            body: Self::parts(&text)?.1.to_owned(),
            limits: limits.clone().allow_tools(names),
        })
    }
}
