use crate::config::{expand_env_vars, validate_safe_path, CleanupTarget, TargetType};
use regex_lite::Regex;
use std::fs;
use std::io::ErrorKind;
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use std::process::Command;

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
const ERROR_SHARING_VIOLATION: i32 = 32;
const ERROR_LOCK_VIOLATION: i32 = 33;

/// Summary of actions taken (or simulated in dry-run) for one target.
#[derive(Debug, Default)]
pub struct CleanReport {
    pub bytes_freed: u64,
    pub files_removed: u64,
    pub dirs_removed: u64,
    pub skipped_locked: u64,
    pub skipped_reparse: u64,
    pub cli_executed: Option<String>,
    pub warnings: Vec<String>,
}

/// Executes cleanup for a validated target according to its `TargetType`.
pub fn execute_target(
    target: &CleanupTarget,
    dry_run: bool,
    include_optional: bool,
) -> Result<CleanReport, String> {
    let mut report = CleanReport::default();

    match target.target_type {
        TargetType::DirectoryContents => {
            clean_target_paths(target, dry_run, include_optional, &mut report)?;
        }
        TargetType::GlobDirectories => {
            let raw_base = target
                .base_path
                .as_deref()
                .ok_or_else(|| format!("Target '{}' sin base_path", target.id))?;
            let raw_pattern = target
                .pattern
                .as_deref()
                .ok_or_else(|| format!("Target '{}' sin pattern", target.id))?;
            let base = expand_env_vars(raw_base)?;
            validate_safe_path(&base)?;
            clean_glob_directories(
                &base,
                raw_pattern,
                dry_run,
                target.ignore_locked_files,
                &mut report,
            )?;
        }
        TargetType::Mixed => {
            clean_target_paths(target, dry_run, include_optional, &mut report)?;
            if let Some(cmd) = &target.cli_command {
                run_cli_step(cmd, dry_run, &mut report);
            }
        }
    }

    Ok(report)
}

fn clean_target_paths(
    target: &CleanupTarget,
    dry_run: bool,
    include_optional: bool,
    report: &mut CleanReport,
) -> Result<(), String> {
    let mut raw_paths: Vec<&str> = target.paths.iter().map(String::as_str).collect();
    if include_optional {
        raw_paths.extend(target.optional_paths.iter().map(String::as_str));
    }

    for raw in raw_paths {
        let path = expand_env_vars(raw)?;
        validate_safe_path(&path)?;
        if let Err(e) = clean_path_entry(&path, dry_run, target.ignore_locked_files, report) {
            report.warnings.push(e);
        }
    }

    Ok(())
}

fn clean_path_entry(
    path: &Path,
    dry_run: bool,
    ignore_locked: bool,
    report: &mut CleanReport,
) -> Result<(), String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            return Err(format!("Error accediendo a {}: {}", path.display(), e));
        }
    };

    if is_reparse_or_symlink(&meta) {
        report.skipped_reparse += 1;
        report
            .warnings
            .push(format!("Omitido symlink/junction: {}", path.display()));
        return Ok(());
    }

    if meta.is_file() {
        remove_single_file(path, meta.len(), dry_run, ignore_locked, report);
        return Ok(());
    }

    if meta.is_dir() {
        clean_directory_tree(path, false, dry_run, ignore_locked, report)?;
    }

    Ok(())
}

/// Removes subdirectories of `base_path` whose names match `pattern` regex.
pub fn clean_glob_directories(
    base_path: &Path,
    pattern: &str,
    dry_run: bool,
    ignore_locked: bool,
    report: &mut CleanReport,
) -> Result<(), String> {
    if !base_path.exists() {
        return Ok(());
    }
    let base_meta = fs::symlink_metadata(base_path)
        .map_err(|e| format!("Error leyendo {}: {}", base_path.display(), e))?;
    if is_reparse_or_symlink(&base_meta) {
        report.skipped_reparse += 1;
        report.warnings.push(format!(
            "Omitido base_path symlink/junction: {}",
            base_path.display()
        ));
        return Ok(());
    }

    let regex = Regex::new(pattern)
        .map_err(|e| format!("Regex invalida '{}': {}", pattern, e))?;

    let entries = fs::read_dir(base_path)
        .map_err(|e| format!("Error listando {}: {}", base_path.display(), e))?;

    for entry_res in entries {
        let entry = match entry_res {
            Ok(e) => e,
            Err(e) => {
                report.warnings.push(format!("Entrada ilegible: {}", e));
                continue;
            }
        };
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if is_reparse_or_symlink(&meta) {
            report.skipped_reparse += 1;
            continue;
        }
        if !meta.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if regex.is_match(&name_str) {
            clean_directory_tree(&path, true, dry_run, ignore_locked, report)?;
        }
    }

    Ok(())
}

/// Recursively deletes files and child directories inside `dir` without following reparse points.
fn clean_directory_tree(
    dir: &Path,
    remove_self: bool,
    dry_run: bool,
    ignore_locked: bool,
    report: &mut CleanReport,
) -> Result<(), String> {
    let entries = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if is_locked_error(&e) => {
            record_lock(dir, ignore_locked, &e, report);
            return Ok(());
        }
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            return Err(format!("Error leyendo directorio {}: {}", dir.display(), e));
        }
    };

    for entry_res in entries {
        let entry = match entry_res {
            Ok(e) => e,
            Err(e) => {
                report.warnings.push(format!("Entrada ilegible en {}: {}", dir.display(), e));
                continue;
            }
        };
        let child = entry.path();
        let meta = match fs::symlink_metadata(&child) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => {
                report
                    .warnings
                    .push(format!("No se pudo leer metadata {}: {}", child.display(), e));
                continue;
            }
        };

        if is_reparse_or_symlink(&meta) {
            report.skipped_reparse += 1;
            continue;
        }

        if meta.is_dir() {
            clean_directory_tree(&child, true, dry_run, ignore_locked, report)?;
        } else if meta.is_file() {
            remove_single_file(&child, meta.len(), dry_run, ignore_locked, report);
        }
    }

    if remove_self {
        if dry_run {
            report.dirs_removed += 1;
        } else if let Err(e) = fs::remove_dir(dir) {
            if is_locked_error(&e) {
                record_lock(dir, ignore_locked, &e, report);
            } else if e.kind() != ErrorKind::NotFound {
                report
                    .warnings
                    .push(format!("No se pudo borrar carpeta {}: {}", dir.display(), e));
            }
        } else {
            report.dirs_removed += 1;
        }
    }

    Ok(())
}

fn remove_single_file(
    path: &Path,
    size_bytes: u64,
    dry_run: bool,
    ignore_locked: bool,
    report: &mut CleanReport,
) {
    if dry_run {
        report.bytes_freed += size_bytes;
        report.files_removed += 1;
        return;
    }

    match fs::remove_file(path) {
        Ok(()) => {
            report.bytes_freed += size_bytes;
            report.files_removed += 1;
        }
        Err(e) if is_locked_error(&e) => {
            record_lock(path, ignore_locked, &e, report);
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => {
            report
                .warnings
                .push(format!("Error borrando {}: {}", path.display(), e));
        }
    }
}

fn run_cli_step(cmd_str: &str, dry_run: bool, report: &mut CleanReport) {
    if dry_run {
        report.cli_executed = Some(format!("[DRY-RUN] {}", cmd_str));
        return;
    }

    match Command::new("cmd").args(["/C", cmd_str]).output() {
        Ok(output) if output.status.success() => {
            report.cli_executed = Some(cmd_str.to_string());
        }
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            report.warnings.push(format!(
                "CLI '{}' termino con {}: {}",
                cmd_str,
                output.status,
                stderr.trim()
            ));
        }
        Err(e) => {
            report
                .warnings
                .push(format!("No se pudo ejecutar '{}': {}", cmd_str, e));
        }
    }
}

fn is_reparse_or_symlink(meta: &fs::Metadata) -> bool {
    should_skip_reparse(meta.file_type().is_symlink(), meta.file_attributes())
}

fn should_skip_reparse(is_symlink: bool, file_attributes: u32) -> bool {
    is_symlink || (file_attributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

fn is_locked_error(err: &std::io::Error) -> bool {
    err.kind() == ErrorKind::PermissionDenied
        || matches!(
            err.raw_os_error(),
            Some(ERROR_SHARING_VIOLATION) | Some(ERROR_LOCK_VIOLATION)
        )
}

fn record_lock(path: &Path, ignore_locked: bool, err: &std::io::Error, report: &mut CleanReport) {
    report.skipped_locked += 1;
    if !ignore_locked {
        report.warnings.push(format!(
            "Archivo/carpeta bloqueado omitido ({}): {}",
            err,
            path.display()
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn fresh_temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cache_sentinel_test_{}", name));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn dry_run_counts_bytes_without_deleting() {
        let root = fresh_temp_dir("dry_run");
        let file = root.join("sample.bin");
        fs::write(&file, vec![1u8; 2048]).unwrap();

        let mut report = CleanReport::default();
        clean_directory_tree(&root, false, true, false, &mut report).unwrap();

        assert_eq!(report.bytes_freed, 2048);
        assert_eq!(report.files_removed, 1);
        assert!(file.exists(), "dry_run no debe borrar archivos");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn real_clean_removes_contents_but_keeps_root_dir() {
        let root = fresh_temp_dir("real_clean");
        let sub = root.join("nested");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("a.tmp"), vec![7u8; 512]).unwrap();

        let mut report = CleanReport::default();
        clean_directory_tree(&root, false, false, false, &mut report).unwrap();

        assert!(root.exists(), "la carpeta raiz del cache debe conservarse");
        assert!(!sub.exists(), "las subcarpetas internas deben eliminarse");
        assert_eq!(report.bytes_freed, 512);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn glob_directories_matches_only_vscode_uuid_staging() {
        let root = fresh_temp_dir("glob_uuid");
        let staging = root.join(".12345678-1234-1234-1234-1234567890ab");
        let real_ext = root.join("rust-lang.rust-analyzer-0.4.0");
        fs::create_dir_all(&staging).unwrap();
        fs::create_dir_all(&real_ext).unwrap();
        fs::write(staging.join("blob.bin"), vec![9u8; 1024]).unwrap();
        fs::write(real_ext.join("package.json"), b"{}").unwrap();

        let mut report = CleanReport::default();
        clean_glob_directories(
            &root,
            r"^\.[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$",
            false,
            false,
            &mut report,
        )
        .unwrap();

        assert!(!staging.exists(), "carpeta staging UUID debe borrarse");
        assert!(real_ext.exists(), "extension instalada debe preservarse");
        assert_eq!(report.bytes_freed, 1024);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reparse_and_lock_guards_detect_protected_entries() {
        assert!(should_skip_reparse(true, 0));
        assert!(should_skip_reparse(false, FILE_ATTRIBUTE_REPARSE_POINT));
        assert!(!should_skip_reparse(false, 0x20));

        let sharing_err = std::io::Error::from_raw_os_error(ERROR_SHARING_VIOLATION);
        let lock_err = std::io::Error::from_raw_os_error(ERROR_LOCK_VIOLATION);
        let perm_err = std::io::Error::new(ErrorKind::PermissionDenied, "denied");
        let not_found = std::io::Error::new(ErrorKind::NotFound, "missing");

        assert!(is_locked_error(&sharing_err));
        assert!(is_locked_error(&lock_err));
        assert!(is_locked_error(&perm_err));
        assert!(!is_locked_error(&not_found));
    }
}
