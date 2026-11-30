use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};

struct SnapshotGuard(HANDLE);

impl Drop for SnapshotGuard {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: Handle was returned by CreateToolhelp32Snapshot and is closed once here.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// Returns lowercased executable names of all currently running Windows processes.
pub fn list_running_process_names() -> Result<Vec<String>, String> {
    // SAFETY: Standard Win32 snapshot API with valid flags and stack-allocated PROCESSENTRY32W.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot.is_null() || snapshot == INVALID_HANDLE_VALUE {
            return Err("CreateToolhelp32Snapshot fallo al listar procesos".to_string());
        }
        let _guard = SnapshotGuard(snapshot);

        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

        let mut names = Vec::with_capacity(128);
        if Process32FirstW(snapshot, &mut entry) == 0 {
            return Ok(names);
        }

        loop {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]).to_ascii_lowercase();
            if !name.is_empty() {
                names.push(name);
            }
            if Process32NextW(snapshot, &mut entry) == 0 {
                break;
            }
        }

        Ok(names)
    }
}

/// Filters `required_closed` down to process names currently present in `running_lower`.
pub fn find_blocking_processes(required_closed: &[String], running_lower: &[String]) -> Vec<String> {
    required_closed
        .iter()
        .filter(|req| {
            let needle = req.to_ascii_lowercase();
            running_lower.iter().any(|p| p == &needle)
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_blocking_processes_case_insensitively() {
        let running = vec!["code.exe".to_string(), "explorer.exe".to_string()];
        let required = vec!["Code.exe".to_string(), "chrome.exe".to_string()];
        let blockers = find_blocking_processes(&required, &running);
        assert_eq!(blockers, vec!["Code.exe".to_string()]);
    }

    #[test]
    fn snapshot_lists_running_processes() {
        let procs = list_running_process_names().expect("snapshot Win32 debe listar procesos");
        assert!(!procs.is_empty());
    }
}
