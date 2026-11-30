mod cleaner;
mod config;
mod process_guard;
mod state;

use cleaner::execute_target;
use config::AppConfig;
use process_guard::{find_blocking_processes, list_running_process_names};
use state::{now_epoch_secs, SentinelState};
use std::env;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

struct CliOptions {
    once: bool,
    force: bool,
    dry_run_override: Option<bool>,
    config_path: PathBuf,
    state_path: PathBuf,
}

fn main() {
    let opts = match parse_args() {
        Ok(Some(o)) => o,
        Ok(None) => return,
        Err(e) => {
            eprintln!("[ERROR] {}", e);
            std::process::exit(2);
        }
    };

    let cfg = match AppConfig::load_from_file(&opts.config_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[ERROR] {}", e);
            std::process::exit(1);
        }
    };

    let mut state = match SentinelState::load(&opts.state_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[WARN] {} — iniciando estado vacio", e);
            SentinelState::default()
        }
    };

    let dry_run = opts.dry_run_override.unwrap_or(cfg.settings.dry_run);
    let interval_secs = cfg.settings.interval_days * 86_400;
    let tick = Duration::from_secs(cfg.settings.check_tick_secs);

    print_banner(&opts, &cfg, dry_run);

    loop {
        let now = now_epoch_secs();
        run_cycle(&cfg, &mut state, &opts.state_path, now, interval_secs, opts.force, dry_run);

        if opts.once {
            break;
        }
        thread::sleep(tick);
    }
}

fn run_cycle(
    cfg: &AppConfig,
    state: &mut SentinelState,
    state_path: &PathBuf,
    now: u64,
    interval_secs: u64,
    force: bool,
    dry_run: bool,
) {
    let any_due = cfg
        .cleanup_targets
        .iter()
        .any(|t| t.enabled && (force || state.is_due(&t.id, now, interval_secs)));

    if !any_due {
        return;
    }

    let running = match list_running_process_names() {
        Ok(list) => list,
        Err(e) => {
            eprintln!("[{}] [ERROR] {}", format_utc(now), e);
            return;
        }
    };

    let mut state_dirty = false;
    let mut cycle_bytes = 0u64;
    let mut cycle_cleaned = 0u32;

    for target in &cfg.cleanup_targets {
        if !target.enabled {
            continue;
        }
        if !force && !state.is_due(&target.id, now, interval_secs) {
            continue;
        }

        let blockers = find_blocking_processes(&target.requires_process_closed, &running);
        if !blockers.is_empty() {
            println!(
                "[{}] [WAIT] {}: esperando cierre de {}",
                format_utc(now),
                target.id,
                blockers.join(", ")
            );
            continue;
        }

        match execute_target(target, dry_run, cfg.settings.include_optional_paths) {
            Ok(report) => {
                let tag = if dry_run { "DRY-RUN" } else { "CLEAN" };
                let mb = report.bytes_freed as f64 / (1024.0 * 1024.0);
                let cli_note = report
                    .cli_executed
                    .as_deref()
                    .map(|c| format!(", cli='{}'", c))
                    .unwrap_or_default();
                let cat = if target.category.is_empty() {
                    "general"
                } else {
                    target.category.as_str()
                };
                println!(
                    "[{}] [{}] [{}] {}: {:.2} MB ({} archivos, {} carpetas, {} bloqueados{})",
                    format_utc(now),
                    tag,
                    cat,
                    target.id,
                    mb,
                    report.files_removed,
                    report.dirs_removed,
                    report.skipped_locked,
                    cli_note
                );
                if let Some(effect) = &target.side_effect {
                    println!("[{}] [NOTE] {}: {}", format_utc(now), target.id, effect);
                }
                for warn in &report.warnings {
                    println!("[{}] [WARN] {}: {}", format_utc(now), target.id, warn);
                }
                cycle_bytes += report.bytes_freed;
                cycle_cleaned += 1;

                if !dry_run {
                    state.mark_cleaned(&target.id, now, report.bytes_freed);
                    state_dirty = true;
                }
            }
            Err(e) => {
                eprintln!("[{}] [ERROR] {}: {}", format_utc(now), target.id, e);
            }
        }
    }

    if state_dirty {
        if let Err(e) = state.save_atomic(state_path) {
            eprintln!("[{}] [ERROR] {}", format_utc(now), e);
        }
    }

    if cycle_cleaned > 0 {
        let total_mb = cycle_bytes as f64 / (1024.0 * 1024.0);
        println!(
            "[{}] [SUMMARY] {} objetivos procesados, total {:.2} MB",
            format_utc(now),
            cycle_cleaned,
            total_mb
        );
    }
}

fn print_banner(opts: &CliOptions, cfg: &AppConfig, dry_run: bool) {
    let active_count = cfg.cleanup_targets.iter().filter(|t| t.enabled).count();
    println!("============================================================");
    println!(" cache-sentinel v{}", env!("CARGO_PKG_VERSION"));
    println!(" Modo       : {}", if opts.once { "Ejecucion unica (--once)" } else { "24/7 Consola" });
    println!(" Dry-Run    : {}", if dry_run { "SI (simulacion, no borra nada)" } else { "NO (borrado real activo)" });
    println!(" Frecuencia : cada {} dias (tick cada {}s)", cfg.settings.interval_days, cfg.settings.check_tick_secs);
    println!(" Objetivos  : {} activos", active_count);
    println!(" Config     : {}", opts.config_path.display());
    println!(" Estado     : {}", opts.state_path.display());
    println!("============================================================");
    if dry_run {
        println!("[INFO] Modo simulacion activo. Para activar borrado real, cambia \"dry_run\": false en cleanup_targets.json.");
    }
}

fn parse_args() -> Result<Option<CliOptions>, String> {
    let mut once = false;
    let mut force = false;
    let mut dry_run_override = None;
    let mut config_path = None;
    let mut state_path = None;

    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--once" => once = true,
            "--force" => force = true,
            "--dry-run" => dry_run_override = Some(true),
            "--live" => dry_run_override = Some(false),
            "--config" => {
                let p = args.next().ok_or("--config requiere una ruta")?;
                config_path = Some(PathBuf::from(p));
            }
            "--state" => {
                let p = args.next().ok_or("--state requiere una ruta")?;
                state_path = Some(PathBuf::from(p));
            }
            "-h" | "--help" => {
                println!(
                    "Uso: cache-sentinel [--once] [--force] [--dry-run|--live] [--config <ruta>] [--state <ruta>]"
                );
                return Ok(None);
            }
            other => return Err(format!("Argumento desconocido: {}", other)),
        }
    }

    Ok(Some(CliOptions {
        once,
        force,
        dry_run_override,
        config_path: config_path.unwrap_or_else(default_config_path),
        state_path: state_path.unwrap_or_else(default_state_path),
    }))
}

fn default_config_path() -> PathBuf {
    let cwd_cfg = PathBuf::from("config").join("cleanup_targets.json");
    if cwd_cfg.exists() {
        return cwd_cfg;
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("cleanup_targets.json");
            if sibling.exists() {
                return sibling;
            }
            let nested = dir.join("config").join("cleanup_targets.json");
            if nested.exists() {
                return nested;
            }
        }
    }
    cwd_cfg
}

fn default_state_path() -> PathBuf {
    if let Ok(local) = env::var("LOCALAPPDATA") {
        return PathBuf::from(local).join("cache-sentinel").join("state.json");
    }
    PathBuf::from("state.json")
}

/// Formats UNIX seconds as `YYYY-MM-DD HH:MM:SS UTC` using Howard Hinnant's civil-from-days algorithm.
fn format_utc(epoch_secs: u64) -> String {
    let days = (epoch_secs / 86_400) as i64;
    let rem = epoch_secs % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if m <= 2 { 1 } else { 0 };

    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC", year, m, d, hour, min, sec)
}
