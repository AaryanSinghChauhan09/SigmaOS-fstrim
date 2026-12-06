//! SigmaOS fstrim — TRIM/discard management for solid-state drives.
//!
//! Tracks mounted filesystems eligible for TRIM, schedules discard
//! operations, and records trim history and reclaimed space.

#![forbid(unsafe_code)]

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use thiserror::Error;

/// Errors that can occur in fstrim operations.
#[derive(Debug, Error)]
pub enum FstrimError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("Mount not found: {0}")]
    MountNotFound(String),
    #[error("Invalid mount: {0}")]
    InvalidMount(String),
}

/// Whether a filesystem supports TRIM.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum TrimSupport {
    /// TRIM is supported and enabled.
    Supported,
    /// TRIM is supported but disabled.
    Disabled,
    /// Filesystem does not support TRIM.
    Unsupported,
    /// Support status unknown.
    Unknown,
}

/// A mounted filesystem eligible for TRIM.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrimTarget {
    /// Mount point path.
    pub mount_point: String,
    /// Device backing the mount.
    pub device: String,
    /// Filesystem type.
    pub filesystem: String,
    /// TRIM support status.
    pub support: TrimSupport,
    /// Whether the target is enabled for periodic trim.
    pub enabled: bool,
    /// Trim interval in hours (0 = manual only).
    pub interval_hours: u32,
    /// Last trim time.
    pub last_trim: Option<DateTime<Utc>>,
    /// Total bytes trimmed across all operations.
    pub total_trimmed_bytes: u64,
    /// Number of trim operations performed.
    pub trim_count: u64,
}

impl TrimTarget {
    /// Creates a new trim target.
    pub fn new(
        mount_point: String,
        device: String,
        filesystem: String,
    ) -> Result<Self, FstrimError> {
        if mount_point.is_empty() || device.is_empty() {
            return Err(FstrimError::InvalidMount(
                "mount point and device required".into(),
            ));
        }
        Ok(Self {
            mount_point,
            device,
            filesystem,
            support: TrimSupport::Unknown,
            enabled: true,
            interval_hours: 24,
            last_trim: None,
            total_trimmed_bytes: 0,
            trim_count: 0,
        })
    }

    /// Returns true if the target is due for a trim.
    pub fn is_due(&self) -> bool {
        if !self.enabled || self.interval_hours == 0 {
            return false;
        }
        match self.last_trim {
            None => true,
            Some(last) => {
                let elapsed = Utc::now().signed_duration_since(last).num_hours() as u32;
                elapsed >= self.interval_hours
            }
        }
    }

    /// Records a completed trim operation.
    pub fn record_trim(&mut self, bytes_trimmed: u64) {
        self.last_trim = Some(Utc::now());
        self.total_trimmed_bytes += bytes_trimmed;
        self.trim_count += 1;
    }
}

/// A recorded trim operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrimRecord {
    /// Mount point trimmed.
    pub mount_point: String,
    /// When the trim ran.
    pub at: DateTime<Utc>,
    /// Bytes trimmed.
    pub bytes_trimmed: u64,
    /// Whether the operation succeeded.
    pub success: bool,
    /// Duration in milliseconds.
    pub duration_ms: u64,
}

/// Fstrim manager state.
pub struct FstrimManager {
    /// Trim targets keyed by mount point.
    pub targets: HashMap<String, TrimTarget>,
    /// Trim history (bounded).
    pub history: Vec<TrimRecord>,
    /// Whether periodic trim is enabled globally.
    pub periodic_enabled: bool,
    /// State file path.
    pub state_path: PathBuf,
}

const MAX_HISTORY: usize = 256;

impl FstrimManager {
    /// Creates a new manager, loading state if present.
    pub fn new(state_path: PathBuf) -> Result<Self, FstrimError> {
        let mut targets = HashMap::new();
        let mut history = Vec::new();
        let mut periodic_enabled = true;

        if state_path.exists() {
            #[derive(Deserialize)]
            struct Persist {
                targets: Vec<TrimTarget>,
                history: Vec<TrimRecord>,
                periodic_enabled: bool,
            }
            let content = fs::read_to_string(&state_path)?;
            if let Ok(p) = serde_json::from_str::<Persist>(&content) {
                for t in p.targets {
                    targets.insert(t.mount_point.clone(), t);
                }
                history = p.history;
                periodic_enabled = p.periodic_enabled;
            }
        }

        Ok(Self {
            targets,
            history,
            periodic_enabled,
            state_path,
        })
    }

    /// Persists state to disk.
    pub fn save(&self) -> Result<(), FstrimError> {
        #[derive(Serialize)]
        struct Persist<'a> {
            targets: Vec<&'a TrimTarget>,
            history: &'a [TrimRecord],
            periodic_enabled: bool,
        }
        if let Some(parent) = self.state_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let p = Persist {
            targets: self.targets.values().collect(),
            history: &self.history,
            periodic_enabled: self.periodic_enabled,
        };
        fs::write(&self.state_path, serde_json::to_string_pretty(&p)?)?;
        Ok(())
    }

    /// Adds a trim target.
    pub fn add_target(&mut self, target: TrimTarget) -> Result<(), FstrimError> {
        self.targets.insert(target.mount_point.clone(), target);
        Ok(())
    }

    /// Removes a target.
    pub fn remove_target(&mut self, mount_point: &str) -> bool {
        self.targets.remove(mount_point).is_some()
    }

    /// Gets a target.
    pub fn get_target(&self, mount_point: &str) -> Option<&TrimTarget> {
        self.targets.get(mount_point)
    }

    /// Lists all targets.
    pub fn list_targets(&self) -> Vec<&TrimTarget> {
        self.targets.values().collect()
    }

    /// Lists targets due for trimming.
    pub fn due_targets(&self) -> Vec<&TrimTarget> {
        if !self.periodic_enabled {
            return Vec::new();
        }
        self.targets.values().filter(|t| t.is_due()).collect()
    }

    /// Records a trim operation on a target.
    pub fn record_trim(
        &mut self,
        mount_point: &str,
        bytes_trimmed: u64,
        duration_ms: u64,
        success: bool,
    ) {
        self.history.push(TrimRecord {
            mount_point: mount_point.to_string(),
            at: Utc::now(),
            bytes_trimmed,
            success,
            duration_ms,
        });
        if self.history.len() > MAX_HISTORY {
            let drop = self.history.len() - MAX_HISTORY;
            self.history.drain(0..drop);
        }
        if success {
            if let Some(t) = self.targets.get_mut(mount_point) {
                t.record_trim(bytes_trimmed);
            }
        }
    }

    /// Total bytes trimmed across all targets.
    pub fn total_trimmed_bytes(&self) -> u64 {
        self.targets.values().map(|t| t.total_trimmed_bytes).sum()
    }

    /// Total trim operations across all targets.
    pub fn total_trim_count(&self) -> u64 {
        self.targets.values().map(|t| t.trim_count).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn target(mp: &str) -> TrimTarget {
        TrimTarget::new(
            mp.to_string(),
            "/dev/nvme0n1".to_string(),
            "ext4".to_string(),
        )
        .unwrap()
    }

    #[test]
    fn test_target_creation() {
        let t = target("/");
        assert_eq!(t.mount_point, "/");
        assert_eq!(t.support, TrimSupport::Unknown);
        assert!(t.enabled);
        assert_eq!(t.interval_hours, 24);
    }

    #[test]
    fn test_target_validation() {
        assert!(
            TrimTarget::new("".to_string(), "/dev/sda".to_string(), "ext4".to_string()).is_err()
        );
        assert!(TrimTarget::new("/".to_string(), "".to_string(), "ext4".to_string()).is_err());
    }

    #[test]
    fn test_is_due_never_trimmed() {
        let t = target("/");
        assert!(t.is_due()); // never trimmed, interval 24h
    }

    #[test]
    fn test_is_due_after_trim() {
        let mut t = target("/");
        t.record_trim(1024);
        assert!(!t.is_due()); // just trimmed
    }

    #[test]
    fn test_is_due_disabled() {
        let mut t = target("/");
        t.enabled = false;
        assert!(!t.is_due());
    }

    #[test]
    fn test_is_due_manual_only() {
        let mut t = target("/");
        t.interval_hours = 0;
        assert!(!t.is_due());
    }

    #[test]
    fn test_add_list_targets() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().join("fstrim.json");
        let mut mgr = FstrimManager::new(path).unwrap();
        mgr.add_target(target("/")).unwrap();
        mgr.add_target(target("/home")).unwrap();
        assert_eq!(mgr.list_targets().len(), 2);
    }

    #[test]
    fn test_due_targets() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().join("fstrim.json");
        let mut mgr = FstrimManager::new(path).unwrap();
        let mut t1 = target("/");
        t1.record_trim(100); // just trimmed
        mgr.add_target(t1).unwrap();
        mgr.add_target(target("/home")).unwrap(); // never trimmed

        let due = mgr.due_targets();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].mount_point, "/home");
    }

    #[test]
    fn test_record_trim() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().join("fstrim.json");
        let mut mgr = FstrimManager::new(path).unwrap();
        mgr.add_target(target("/")).unwrap();

        mgr.record_trim("/", 5000, 10, true);
        let t = mgr.get_target("/").unwrap();
        assert_eq!(t.total_trimmed_bytes, 5000);
        assert_eq!(t.trim_count, 1);
        assert_eq!(mgr.history.len(), 1);
        assert_eq!(mgr.total_trimmed_bytes(), 5000);
    }

    #[test]
    fn test_failed_trim_not_counted() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().join("fstrim.json");
        let mut mgr = FstrimManager::new(path).unwrap();
        mgr.add_target(target("/")).unwrap();

        mgr.record_trim("/", 0, 5, false);
        let t = mgr.get_target("/").unwrap();
        assert_eq!(t.trim_count, 0);
        assert_eq!(t.total_trimmed_bytes, 0);
        assert_eq!(mgr.history.len(), 1); // history still records attempt
    }

    #[test]
    fn test_periodic_disabled() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().join("fstrim.json");
        let mut mgr = FstrimManager::new(path).unwrap();
        mgr.add_target(target("/")).unwrap();
        mgr.periodic_enabled = false;
        assert!(mgr.due_targets().is_empty());
    }

    #[test]
    fn test_persistence() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().join("fstrim.json");
        let mut mgr = FstrimManager::new(path.clone()).unwrap();
        mgr.add_target(target("/")).unwrap();
        mgr.record_trim("/", 1000, 5, true);
        mgr.save().unwrap();

        let loaded = FstrimManager::new(path).unwrap();
        assert_eq!(loaded.targets.len(), 1);
        assert_eq!(loaded.history.len(), 1);
    }

    #[test]
    fn test_history_bounded() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().join("fstrim.json");
        let mut mgr = FstrimManager::new(path).unwrap();
        mgr.add_target(target("/")).unwrap();
        for _ in 0..300 {
            mgr.record_trim("/", 1, 1, true);
        }
        assert!(mgr.history.len() <= MAX_HISTORY);
    }
}
