use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Step {
    #[serde(default)]
    pub name: String,
    pub command: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProjectType {
    #[default]
    Command,
    Script,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub working_dir: String,
    #[serde(default, rename = "type")]
    pub kind: ProjectType,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<Step>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub script: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}
impl Project {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.id.trim().is_empty() && !self.name.trim().is_empty(),
            "项目 id 和名称不能为空"
        );
        match self.kind {
            ProjectType::Script => ensure!(
                !self.script.trim().is_empty(),
                "脚本不能为空：{}",
                self.name
            ),
            ProjectType::Command => {
                ensure!(
                    !self.commands.is_empty(),
                    "项目至少需要一条命令：{}",
                    self.name
                );
                ensure!(
                    self.commands.iter().all(|s| !s.command.trim().is_empty()),
                    "命令不能为空：{}",
                    self.name
                );
            }
        }
        Ok(())
    }
    pub fn validate_directory(&self) -> Result<()> {
        ensure!(
            self.working_dir.is_empty() || Path::new(&self.working_dir).is_dir(),
            "工作目录不存在：{}",
            self.working_dir
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub projects: Vec<Project>,
    #[serde(default)]
    pub startup_ports: Vec<u16>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}
impl Config {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
        let mut root: Value = serde_json::from_slice(bytes).context("JSON 解析失败")?;
        // Qt also accepts JSON numbers such as 3000.0 for integer ports.
        if let Some(ports) = root.get_mut("startupPorts").and_then(Value::as_array_mut) {
            for port in ports {
                if let Some(n) = port.as_f64()
                    && n.fract() == 0.0
                    && (1.0..=65535.0).contains(&n)
                {
                    *port = json!(n as u16);
                }
            }
        }
        let projects = root
            .get_mut("projects")
            .and_then(Value::as_array_mut)
            .context("projects 必须是数组")?;
        for p in projects {
            let obj = p.as_object_mut().context("项目必须是对象")?;
            if obj.get("workingDir").is_some_and(Value::is_null) {
                obj.remove("workingDir");
            }
            if obj.get("type").and_then(Value::as_str) == Some("script") {
                obj.remove("commands");
            } else {
                if obj.get("commands").is_none_or(Value::is_null) {
                    obj.remove("commands");
                    if let Some(command) = obj.get("command").and_then(Value::as_str) {
                        obj.insert(
                            "commands".into(),
                            json!([{"name":"主命令", "command":command}]),
                        );
                    }
                }
                if let Some(steps) = obj.get_mut("commands").and_then(Value::as_array_mut) {
                    for step in steps {
                        if step.get("name").is_some_and(Value::is_null) {
                            step.as_object_mut()
                                .context("命令必须是对象")?
                                .remove("name");
                        }
                    }
                }
                obj.remove("script");
            }
            obj.remove("command");
        }
        let mut config: Self = serde_json::from_value(root).context("配置字段类型不正确")?;
        let mut ports = HashSet::new();
        config.startup_ports.retain(|p| ports.insert(*p));
        config.validate()?;
        Ok(config)
    }
    pub fn validate(&self) -> Result<()> {
        let mut ids = HashSet::new();
        for p in &self.projects {
            p.validate()?;
            ensure!(ids.insert(&p.id), "项目 id 重复：{}", p.id);
        }
        ensure!(!self.startup_ports.contains(&0), "端口必须在 1–65535 之间");
        Ok(())
    }
    pub fn json(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut bytes = serde_json::to_vec_pretty(self)?;
        bytes.push(b'\n');
        Ok(bytes)
    }
}

fn config_base() -> PathBuf {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .unwrap_or_default();
    if cfg!(windows) {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData/Roaming"))
    } else if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".config"))
    }
}
pub fn default_path() -> PathBuf {
    config_base().join("ProjectLauncher/config.json")
}
pub fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)
        .map_err(|e| e.error)
        .with_context(|| format!("无法保存 {}", path.display()))?;
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}

/// The advisory lock file stays on disk: deleting it would allow a second lock inode.
pub struct ConfigStore {
    pub path: PathBuf,
    _lock: File,
}
impl Drop for ConfigStore {
    fn drop(&mut self) {
        // A concurrent fork may briefly inherit the descriptor before exec.
        // Explicit unlock releases it immediately even while that copy exists.
        let _ = fs2::FileExt::unlock(&self._lock);
    }
}
impl ConfigStore {
    pub fn open_default() -> Result<Self> {
        let store = Self::open(default_path())?;
        // Historical identifier is used only to locate existing user data.
        store.migrate_legacy(&config_base().join("com.dreamreflex.lighter/config.json"))?;
        Ok(store)
    }
    /// Copy the original bytes under both instance locks. Existing new data wins;
    /// a damaged legacy file remains repairable in the JSON editor after migration.
    pub fn migrate_legacy(&self, legacy_path: &Path) -> Result<bool> {
        if self.path.try_exists()? || !legacy_path.try_exists()? {
            return Ok(false);
        }
        let legacy =
            Self::open(legacy_path.to_path_buf()).context("请先关闭旧版项目启动器，再迁移配置")?;
        let bytes = fs::read(&legacy.path).context("无法读取旧版配置")?;
        atomic_write(&self.path, &bytes).context("无法迁移旧版配置，原文件已保留")?;
        Ok(true)
    }
    pub fn open(path: PathBuf) -> Result<Self> {
        let path = std::path::absolute(path)?;
        fs::create_dir_all(path.parent().context("配置路径无父目录")?)?;
        let path = if path.exists() {
            path.canonicalize()?
        } else {
            path.parent()
                .context("配置路径无父目录")?
                .canonicalize()?
                .join(path.file_name().context("配置路径不是文件")?)
        };
        ensure!(
            !sidecar(&path, ".lock").exists(),
            "发现 Qt 配置锁，请先关闭 Qt 版本并清理失效的 .lock 文件"
        );
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(sidecar(&path, ".cpui.lock"))?;
        fs2::FileExt::try_lock_exclusive(&lock)
            .context("配置文件已由另一个 ProjectLauncher 实例打开")?;
        Ok(Self { path, _lock: lock })
    }
    pub fn load(&self) -> Result<Config> {
        match fs::read(&self.path) {
            Ok(bytes) => Config::parse(&bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e.into()),
        }
    }
    pub fn save(&self, config: &Config) -> Result<()> {
        let bytes = config.json()?;
        Config::parse(&bytes)?;
        let backup = sidecar(&self.path, ".pre-cpui.bak");
        if self.path.exists() && !backup.exists() {
            let data = fs::read(&self.path)?;
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&backup)
                .context("无法备份，未覆盖配置")?;
            if let Err(error) = file.write_all(&data).and_then(|_| file.sync_all()) {
                drop(file);
                let _ = fs::remove_file(&backup);
                bail!(error);
            }
        }
        atomic_write(&self.path, &bytes)
    }
}
