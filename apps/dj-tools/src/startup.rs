//! Read-only startup contract shared by the native UI and package preflight.
use super::*;
use huaidj_audio_prepare::ReadOnlyFile;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    schema: String,
    backend_sha256: String,
    data_directory: Option<PathBuf>,
    library_registry_root: Option<PathBuf>,
    #[serde(rename = "note")]
    _note: Option<String>,
}

pub(super) struct Runtime {
    pub backend: PathBuf,
    pub data_root: PathBuf,
    pub registry: PathBuf,
    config: ReadOnlyFile,
    backend_pin: ReadOnlyFile,
}

fn resolve(root: &Path, path: &Path) -> Result<PathBuf> {
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        if path.as_os_str().is_empty()
            || !path
                .components()
                .all(|p| matches!(p, std::path::Component::Normal(_)))
        {
            return Err("运行数据位置必须在本地目录内，不能包含上级路径。".into());
        }
        root.join(path)
    };
    huaidj_conversion_outcome::validate_local_path(&resolved)?;
    huaidj_identity_cover::source_index::no_links(&resolved)?;
    Ok(resolved)
}

fn fixed_data_directory(path: &Path) -> Result<()> {
    data_directory(path)?;
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetDriveTypeW(root: *const u16) -> u32;
        }
        let mut root = PathBuf::new();
        for component in path.components() {
            root.push(component.as_os_str());
            if matches!(component, std::path::Component::RootDir) {
                break;
            }
        }
        let name = root
            .to_string_lossy()
            .encode_utf16()
            .chain(Some(0))
            .collect::<Vec<_>>();
        if unsafe { GetDriveTypeW(name.as_ptr()) } != 3 {
            return Err(
                "请将 坏DJ工具箱 解压到本地数据盘后启动，运行数据不能放在移动设备或网络盘。".into(),
            );
        }
    }
    if path.exists() && !path.is_dir() {
        return Err("运行数据位置不是文件夹。".into());
    }
    Ok(())
}

impl Runtime {
    pub fn load(root: &Path) -> Result<Self> {
        huaidj_conversion_outcome::validate_local_path(root)?;
        huaidj_identity_cover::source_index::no_links(root)?;
        let config_path = root.join("frontend-runtime.json");
        if !config_path.is_file() {
            return Err("工具包缺少运行配置，请完整解压整套 坏DJ工具箱 后启动。".into());
        }
        let config = ReadOnlyFile::open(&config_path)?;
        let cfg: Config = serde_json::from_slice(&config.raw_limit(64 * 1024)?)
            .map_err(|_| "运行配置待核对，请完整更新整套工具。")?;
        if cfg.schema != "mixtape.frontend-runtime.v1" {
            return Err("运行配置待核对，请完整更新整套工具。".into());
        }
        let backend = root.join("HuaiDJPrepare.exe");
        let backend_pin = ReadOnlyFile::open(&backend)?;
        if backend_pin.fact()["sha256"] != cfg.backend_sha256 {
            return Err("后台版本已变化，请更新整套工具后启动。".into());
        }
        let data_root = resolve(
            root,
            cfg.data_directory
                .as_deref()
                .unwrap_or(Path::new("HuaiDJ-Work")),
        )?;
        fixed_data_directory(&data_root)?;
        let registry = match cfg.library_registry_root {
            None => data_root.clone(),
            Some(path) => {
                let path = resolve(root, &path)?;
                if !path.is_dir() {
                    return Err(
                        "已有检查记录所在位置不可读；请恢复后重试，现有排除项不会重置。".into(),
                    );
                }
                path
            }
        };
        let result = Self {
            backend,
            data_root,
            registry,
            config,
            backend_pin,
        };
        result.check()?;
        Ok(result)
    }

    pub fn check(&self) -> Result<()> {
        self.config.check()?;
        self.backend_pin.check()?;
        fixed_data_directory(&self.data_root)?;
        huaidj_identity_cover::source_index::no_links(&self.registry)
    }

    pub fn readback(&self, tool: Tool) -> Result<Value> {
        self.check()?;
        let mut report = json!({
            "schema":"mixtape.dj-runtime-check.v1", "status":"CONFIGURATION_VERIFIED",
            "version":env!("CARGO_PKG_VERSION"), "tool":tool,
            "backend":self.backend_pin.fact(), "configuration":self.config.fact(),
            "data_directory":self.data_root, "library_registry_root":self.registry,
            "data_created":false, "native_window_created":false, "media_read":false,
            "write_access":"NOT_RUN", "media_tools":"NOT_RUN", "native_WebView2_UAT":"NOT_RUN",
            "production_accepted":false
        });
        if matches!(tool,Tool::Organize|Tool::Toolbox) {
            report["organization_component"] = match curation::check(&self.backend) {
                Ok(v) => v,
                Err(message) => json!({"status":"UNAVAILABLE","message":message,"native_window_created":false}),
            };
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "huaidj-startup-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fixed_data_directory(&root).unwrap();
        fs::create_dir(&root).unwrap();
        fs::write(root.join("HuaiDJPrepare.exe"), b"controlled-test-backend").unwrap();
        root
    }
    fn config(root: &Path, data: Option<&str>, registry: Option<&Path>) {
        fs::write(root.join("frontend-runtime.json"), serde_json::to_vec(&json!({
            "schema":"mixtape.frontend-runtime.v1", "backend_sha256":huaidj_batch_workflow::hash(b"controlled-test-backend"),
            "data_directory":data, "library_registry_root":registry
        })).unwrap()).unwrap();
    }
    #[test]
    fn relocated_package_uses_its_own_relative_root_without_creating_data() {
        let root = sample("relocation");
        config(&root, None, None);
        {
            let runtime = Runtime::load(&root).unwrap();
            assert_eq!(runtime.data_root, root.join("HuaiDJ-Work"));
            assert_eq!(runtime.registry, runtime.data_root);
            assert_eq!(
                runtime.readback(Tool::Prepare).unwrap()["data_created"],
                false
            );
            assert!(!runtime.data_root.exists());
        }
        let moved = root.with_extension("moved");
        fs::rename(&root, &moved).unwrap();
        {
            let runtime = Runtime::load(&moved).unwrap();
            assert_eq!(runtime.data_root, moved.join("HuaiDJ-Work"));
            assert!(!runtime.data_root.exists());
        }
        fs::remove_dir_all(moved).unwrap();
    }
    #[test]
    fn invalid_package_refuses_before_state_creation() {
        let root = sample("invalid");
        assert!(Runtime::load(&root).is_err());
        config(&root, Some("work"), None);
        fs::write(root.join("HuaiDJPrepare.exe"), b"wrong-backend").unwrap();
        assert!(Runtime::load(&root).is_err());
        assert!(!root.join("work").exists());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn old_registry_is_preserved_and_missing_registry_never_resets() {
        let root = sample("registry");
        let registry = root.join("history");
        fs::create_dir(&registry).unwrap();
        fs::write(registry.join("review.json"), b"preserve-current-reviews").unwrap();
        config(&root, Some("run-data"), Some(&registry));
        {
            let runtime = Runtime::load(&root).unwrap();
            assert_eq!(runtime.registry, registry);
            assert!(!runtime.data_root.exists());
            assert_eq!(
                fs::read(registry.join("review.json")).unwrap(),
                b"preserve-current-reviews"
            );
        }
        let missing = root.join("missing-history");
        config(&root, None, Some(&missing));
        assert!(Runtime::load(&root).is_err());
        assert!(!missing.exists());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn relative_escape_system_volume_and_invalid_config_are_refused() {
        let root = sample("paths");
        for data in [
            "../outside",
            "",
            "C:\\forbidden-huaidj-data",
            "\\\\server\\share\\data",
            "run-data:stream",
        ] {
            config(&root, Some(data), None);
            assert!(Runtime::load(&root).is_err(), "{data}");
        }
        config(&root, Some("run-data"), None);
        let mut cfg: Value =
            serde_json::from_slice(&fs::read(root.join("frontend-runtime.json")).unwrap()).unwrap();
        cfg["schema"] = json!("unknown");
        fs::write(root.join("frontend-runtime.json"), cfg.to_string()).unwrap();
        assert!(Runtime::load(&root).is_err());
        assert!(!root.join("run-data").exists());
        fs::remove_dir_all(root).unwrap();
    }
}
