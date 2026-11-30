use serde::Deserialize;
use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Global scheduler and safety settings loaded from `cleanup_targets.json`.
#[derive(Debug, Clone, Deserialize)]
pub struct Settings {
    #[serde(default = "default_interval_days")]
    pub interval_days: u64,
    #[serde(default = "default_check_tick_secs")]
    pub check_tick_secs: u64,
    #[serde(default = "default_true")]
    pub dry_run: bool,
    #[serde(default)]
    pub include_optional_paths: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            interval_days: default_interval_days(),
            check_tick_secs: default_check_tick_secs(),
            dry_run: true,
            include_optional_paths: false,
        }
    }
}

/// Supported cleanup strategies for a target entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetType {
    DirectoryContents,
    GlobDirectories,
    Mixed,
}

/// Declarative definition of one cache cleanup target.
#[derive(Debug, Clone, Deserialize)]
pub struct CleanupTarget {
    pub id: String,
    #[serde(default)]
    pub category: String,
    #[serde(rename = "type")]
    pub target_type: TargetType,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub requires_process_closed: Vec<String>,
    #[serde(default)]
    pub ignore_locked_files: bool,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub optional_paths: Vec<String>,
    pub base_path: Option<String>,
    pub pattern: Option<String>,
    pub cli_command: Option<String>,
    pub side_effect: Option<String>,
}

/// Root configuration document.
#[derive(Debug, Clone, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub settings: Settings,
    pub cleanup_targets: Vec<CleanupTarget>,
}

fn default_interval_days() -> u64 {
    7
}

fn default_check_tick_secs() -> u64 {
    300
}

fn default_true() -> bool {
    true
}

impl AppConfig {
    /// Reads, parses, and validates a JSON configuration file.
    pub fn load_from_file(path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("No se pudo leer config {}: {}", path.display(), e))?;
        let cfg: Self = serde_json::from_str(&raw)
            .map_err(|e| format!("JSON invalido en {}: {}", path.display(), e))?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Validates settings and ensures all configured paths are safe before any run.
    pub fn validate(&self) -> Result<(), String> {
        if self.settings.interval_days == 0 {
            return Err("settings.interval_days debe ser >= 1".to_string());
        }
        if self.settings.check_tick_secs == 0 {
            return Err("settings.check_tick_secs debe ser >= 1".to_string());
        }

        for target in &self.cleanup_targets {
            if target.id.trim().is_empty() {
                return Err("Cada cleanup_target debe tener un 'id' no vacio".to_string());
            }
            for p in target.paths.iter().chain(target.optional_paths.iter()) {
                let expanded = expand_env_vars(p)?;
                validate_safe_path(&expanded)?;
            }
            if let Some(base) = &target.base_path {
                let expanded = expand_env_vars(base)?;
                validate_safe_path(&expanded)?;
            }
            if target.target_type == TargetType::GlobDirectories
                && (target.base_path.is_none() || target.pattern.is_none())
            {
                return Err(format!(
                    "Target '{}' es glob_directories pero falta base_path o pattern",
                    target.id
                ));
            }
        }
        Ok(())
    }
}

/// Expands Windows `%VAR%` environment placeholders into a `PathBuf`.
pub fn expand_env_vars(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Ruta vacia en configuracion".to_string());
    }

    let mut out = String::with_capacity(trimmed.len() + 32);
    let mut rest = trimmed;

    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after_start = &rest[start + 1..];
        let Some(end) = after_start.find('%') else {
            return Err(format!("Variable de entorno sin cerrar en '{}'", raw));
        };
        let var_name = &after_start[..end];
        if var_name.is_empty() {
            return Err(format!("Placeholder '%%' vacio en '{}'", raw));
        }
        let val = env::var(var_name).map_err(|_| {
            format!(
                "Variable de entorno '%{}%' no definida para ruta '{}'",
                var_name, raw
            )
        })?;
        out.push_str(&val);
        rest = &after_start[end + 1..];
    }
    out.push_str(rest);

    Ok(PathBuf::from(out))
}

/// Rejects drive roots, system/profile roots, and sensitive virtual-disk locations.
pub fn validate_safe_path(path: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err(format!("La ruta debe ser absoluta: {}", path.display()));
    }

    let normalized = normalize_for_compare(path);
    if normalized.contains("docker\\wsl") || normalized.contains("docker_data.vhdx") {
        return Err(format!(
            "Ruta protegida (Docker VHDX nunca debe tocarse): {}",
            path.display()
        ));
    }

    let normal_count = path
        .components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .count();
    if normal_count < 3 {
        return Err(format!(
            "Ruta demasiado superficial/peligrosa (minimo 3 niveles): {}",
            path.display()
        ));
    }

    for env_key in [
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "WINDIR",
        "SystemRoot",
        "ProgramFiles",
        "ProgramFiles(x86)",
    ] {
        if let Ok(val) = env::var(env_key) {
            let root = normalize_for_compare(Path::new(&val));
            if normalized == root {
                return Err(format!(
                    "Prohibido apuntar directamente a %{env_key}%: {}",
                    path.display()
                ));
            }
        }
    }

    Ok(())
}

fn normalize_for_compare(path: &Path) -> String {
    path.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_project_cleanup_targets_json() {
        let cfg_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("config")
            .join("cleanup_targets.json");
        let cfg = AppConfig::load_from_file(&cfg_path).expect("cleanup_targets.json debe ser valido");
        assert_eq!(cfg.settings.interval_days, 7);
        assert!(cfg.cleanup_targets.iter().any(|t| t.id == "spotify_cache" && t.enabled));
        assert!(cfg.cleanup_targets.iter().any(|t| t.id == "chrome_cache"));
        assert!(cfg.cleanup_targets.iter().any(|t| t.id == "brave_cache"));
        assert!(!cfg.cleanup_targets.iter().any(|t| t.id.contains("docker")));
    }

    #[test]
    fn rejects_dangerous_paths() {
        assert!(validate_safe_path(Path::new("C:\\")).is_err());
        assert!(validate_safe_path(Path::new("C:\\Windows\\System32")).is_err());
        if let Ok(profile) = env::var("USERPROFILE") {
            assert!(validate_safe_path(Path::new(&profile)).is_err());
        }
        assert!(validate_safe_path(Path::new(
            "C:\\Users\\Fran\\AppData\\Local\\Docker\\wsl\\disk\\docker_data.vhdx"
        ))
        .is_err());
    }

    #[test]
    fn expands_windows_env_vars() {
        let p = expand_env_vars("%LOCALAPPDATA%\\npm-cache").expect("LOCALAPPDATA debe existir");
        assert!(p.is_absolute());
        assert!(p.ends_with("npm-cache"));
    }
}
