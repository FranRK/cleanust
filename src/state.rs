use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// Per-target persisted execution metadata.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TargetState {
    pub last_cleaned_epoch: u64,
    pub last_freed_bytes: u64,
}

/// Persistent state tracking weekly schedules across restarts.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SentinelState {
    #[serde(default)]
    pub targets: BTreeMap<String, TargetState>,
}

impl SentinelState {
    /// Loads state from disk, or returns an empty state if the file does not exist yet.
    pub fn load(path: &Path) -> Result<Self, String> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("No se pudo leer estado {}: {}", path.display(), e))?;
        serde_json::from_str(&raw)
            .map_err(|e| format!("JSON de estado corrupto en {}: {}", path.display(), e))
    }

    /// Writes state atomically via a temporary sibling file and rename.
    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                format!(
                    "No se pudo crear directorio de estado {}: {}",
                    parent.display(),
                    e
                )
            })?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("Error serializando estado: {}", e))?;
        let tmp_path = path.with_extension("json.tmp");
        fs::write(&tmp_path, json)
            .map_err(|e| format!("Error escribiendo estado temporal {}: {}", tmp_path.display(), e))?;
        fs::rename(&tmp_path, path)
            .map_err(|e| format!("Error guardando estado {}: {}", path.display(), e))
    }

    /// Returns true if the target has never run or its interval has elapsed.
    pub fn is_due(&self, target_id: &str, now_epoch: u64, interval_secs: u64) -> bool {
        self.remaining_secs(target_id, now_epoch, interval_secs) == 0
    }

    /// Returns seconds remaining until the target becomes due again (0 if due now).
    pub fn remaining_secs(&self, target_id: &str, now_epoch: u64, interval_secs: u64) -> u64 {
        let Some(entry) = self.targets.get(target_id) else {
            return 0;
        };
        let elapsed = now_epoch.saturating_sub(entry.last_cleaned_epoch);
        interval_secs.saturating_sub(elapsed)
    }

    /// Records a completed cleanup run for `target_id`.
    pub fn mark_cleaned(&mut self, target_id: &str, now_epoch: u64, freed_bytes: u64) {
        self.targets.insert(
            target_id.to_string(),
            TargetState {
                last_cleaned_epoch: now_epoch,
                last_freed_bytes: freed_bytes,
            },
        );
    }
}

/// Returns current UNIX epoch time in seconds.
pub fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weekly_due_calculation_and_roundtrip() {
        let week = 7 * 86_400;
        let mut state = SentinelState::default();
        assert!(state.is_due("chrome_cache", 1_000_000, week));

        state.mark_cleaned("chrome_cache", 1_000_000, 4096);
        assert!(!state.is_due("chrome_cache", 1_000_000 + week - 1, week));
        assert_eq!(state.remaining_secs("chrome_cache", 1_000_000 + week - 10, week), 10);
        assert!(state.is_due("chrome_cache", 1_000_000 + week, week));

        let test_path = std::env::temp_dir()
            .join("cache_sentinel_state_test")
            .join("state.json");
        let _ = fs::remove_dir_all(test_path.parent().unwrap());
        state.save_atomic(&test_path).expect("save_atomic debe funcionar");
        let loaded = SentinelState::load(&test_path).expect("load debe funcionar");
        assert_eq!(loaded.targets["chrome_cache"].last_freed_bytes, 4096);
        let _ = fs::remove_dir_all(test_path.parent().unwrap());
    }
}
