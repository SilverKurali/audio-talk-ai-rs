use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Datelike, Utc};
use serde::{Deserialize, Serialize};
use tracing::warn;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local_only: bool,
    pub id: u64,
    pub text: String,
    pub provider: String,
    pub duration_sec: f64,
    pub chars: usize,
    pub created_at: DateTime<Utc>,
}

struct HistoryInner {
    items: Vec<HistoryEntry>,
    next_id: u64,
}

pub struct HistoryStore {
    path: PathBuf,
    inner: Mutex<HistoryInner>,
}

impl HistoryStore {
    pub fn new(state_dir: &Path) -> Self {
        let path = state_dir.join("history.json");
        let (items, next_id) = load_from_disk(&path);
        Self {
            path,
            inner: Mutex::new(HistoryInner { items, next_id }),
        }
    }

    pub fn add(
        &self,
        text: String,
        provider: String,
        duration_sec: f64,
        created_at: Option<DateTime<Utc>>,
    ) -> HistoryEntry {
        self.add_scoped(text, provider, duration_sec, created_at, false)
    }

    pub fn add_scoped(
        &self,
        text: String,
        provider: String,
        duration_sec: f64,
        created_at: Option<DateTime<Utc>>,
        local_only: bool,
    ) -> HistoryEntry {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let id = guard.next_id;
        guard.next_id = guard.next_id.saturating_add(1);
        let chars = text.chars().count();
        let entry = HistoryEntry {
            local_only,
            id,
            text,
            provider,
            duration_sec,
            chars,
            created_at: created_at.unwrap_or_else(Utc::now),
        };
        guard.items.push(entry.clone());
        save_to_disk(&self.path, &guard.items);
        entry
    }

    pub fn list(&self, offset: usize, limit: usize) -> (Vec<HistoryEntry>, usize) {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let total = guard.items.len();
        if offset >= total || limit == 0 {
            return (Vec::new(), total);
        }
        let mut sorted = guard.items.clone();
        sorted.sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| b.id.cmp(&a.id)));
        let end = offset.saturating_add(limit).min(total);
        (sorted[offset..end].to_vec(), total)
    }

    pub fn stats(&self) -> (usize, usize, f64) {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut chars = 0usize;
        let mut duration = 0.0f64;
        for entry in &guard.items {
            chars = chars.saturating_add(entry.chars);
            duration += entry.duration_sec;
        }
        (guard.items.len(), chars, duration)
    }

    pub fn delete_by_ids(&self, ids: &[u64]) -> usize {
        if ids.is_empty() {
            return 0;
        }
        let id_set: HashSet<u64> = ids.iter().copied().collect();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let before = guard.items.len();
        guard.items.retain(|item| !id_set.contains(&item.id));
        let deleted = before - guard.items.len();
        if deleted > 0 {
            save_to_disk(&self.path, &guard.items);
        }
        deleted
    }

    pub fn delete_by_date_range(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> usize {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let before = guard.items.len();
        guard
            .items
            .retain(|item| item.created_at < from || item.created_at > to);
        let deleted = before - guard.items.len();
        if deleted > 0 {
            save_to_disk(&self.path, &guard.items);
        }
        deleted
    }

    pub fn for_context(&self, limit: usize) -> Vec<String> {
        self.export_all()
            .into_iter()
            .filter(|item| !item.local_only)
            .take(limit)
            .map(|item| item.text)
            .collect()
    }

    pub fn export_all(&self) -> Vec<HistoryEntry> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut sorted = guard.items.clone();
        sorted.sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| b.id.cmp(&a.id)));
        sorted
    }

    pub fn date_stats(&self) -> BTreeMap<String, BTreeMap<String, Vec<u32>>> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut grouped: BTreeMap<String, BTreeMap<String, BTreeSet<u32>>> = BTreeMap::new();
        for entry in &guard.items {
            let y = format!("{:04}", entry.created_at.year());
            let m = format!("{:02}", entry.created_at.month());
            let d = entry.created_at.day();
            grouped
                .entry(y)
                .or_default()
                .entry(m)
                .or_default()
                .insert(d);
        }
        grouped
            .into_iter()
            .map(|(y, months)| {
                let m_map = months
                    .into_iter()
                    .map(|(m, days)| (m, days.into_iter().collect()))
                    .collect();
                (y, m_map)
            })
            .collect()
    }

    pub fn trim_if_exceeds(&self, max: usize) -> usize {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.items.len() <= max {
            return 0;
        }
        let excess = guard.items.len() - max;
        guard.items.drain(..excess);
        save_to_disk(&self.path, &guard.items);
        excess
    }
}

fn load_from_disk(path: &Path) -> (Vec<HistoryEntry>, u64) {
    let data = match fs::read(path) {
        Ok(b) => b,
        Err(_) => return (Vec::new(), 1),
    };
    let items: Vec<HistoryEntry> = match serde_json::from_slice(&data) {
        Ok(v) => v,
        Err(err) => {
            warn!(path = %path.display(), error = %err, "failed to parse history.json");
            return (Vec::new(), 1);
        }
    };
    let max_id = items.iter().map(|i| i.id).max().unwrap_or(0);
    (items, max_id.saturating_add(1))
}

fn save_to_disk(path: &Path, items: &[HistoryEntry]) {
    let Ok(encoded) = serde_json::to_vec_pretty(items) else {
        return;
    };
    // Project dictations can contain private terminology. Create a fresh,
    // owner-only file for each write, as for project-memory.json.
    if let Err(err) = crate::state::write_file_atomic(path, &encoded) {
        warn!(path = %path.display(), error = %err, "failed to persist history.json");
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn private_history_refresh_does_not_reuse_an_old_temporary_file() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempdir().unwrap();
        let existing = dir.path().join("unrelated");
        fs::write(&existing, "untouched").unwrap();
        let old_tmp = dir
            .path()
            .join(format!(".history.json.tmp.{}", std::process::id()));
        symlink(&existing, &old_tmp).unwrap();
        let path = dir.path().join("history.json");
        let history = HistoryStore::new(dir.path());
        let incoming = history.add_scoped("项目记录".into(), "mock".into(), 1.0, None, true);
        assert_eq!(fs::read_to_string(existing).unwrap(), "untouched");
        assert!(old_tmp.is_symlink());
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let id = incoming.id;
        assert_eq!(HistoryStore::new(dir.path()).export_all(), [incoming]);
        history.delete_by_ids(&[id]);
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(HistoryStore::new(dir.path()).export_all().is_empty());
    }

    #[test]
    fn project_and_personal_corrections_stay_out_of_future_prompts_even_after_restart() {
        let dir = tempdir().unwrap();
        let history = HistoryStore::new(dir.path());
        history.add("普通听写".into(), "mock".into(), 1.0, None);
        history.add_scoped("项目私有".into(), "mock".into(), 1.0, None, true);
        let restored = HistoryStore::new(dir.path());
        assert_eq!(restored.list(0, 3).1, 2);
        assert_eq!(restored.for_context(1), ["普通听写"]);
    }

    #[test]
    fn history_store_crud_date_stats_and_json_compat() {
        let dir = tempdir().unwrap();
        let legacy_json = r#"[
  {
    "id": 10,
    "text": "旧记录",
    "provider": "doubao",
    "duration_sec": 1.5,
    "chars": 3,
    "created_at": "2026-01-15T08:00:00Z"
  }
]"#;
        std::fs::write(dir.path().join("history.json"), legacy_json).unwrap();

        let store = HistoryStore::new(dir.path());
        let e1 = store.add(
            "第一条".to_string(),
            "openai-whisper".to_string(),
            2.0,
            Some(Utc.with_ymd_and_hms(2026, 2, 10, 9, 0, 0).unwrap()),
        );
        let e2 = store.add(
            "第二条测试".to_string(),
            "doubao".to_string(),
            3.0,
            Some(Utc.with_ymd_and_hms(2026, 2, 20, 12, 0, 0).unwrap()),
        );
        assert_eq!(e1.id, 11);
        assert_eq!(e2.id, 12);
        assert_eq!(e2.chars, 5);

        // Newest-first ordering
        let (items, total) = store.list(0, 10);
        assert_eq!(total, 3);
        assert_eq!(items[0].id, 12);
        assert_eq!(items[1].id, 11);
        assert_eq!(items[2].id, 10);

        // Date stats YYYY -> MM -> [days]
        let dates = store.date_stats();
        assert_eq!(dates["2026"]["01"], vec![15]);
        assert_eq!(dates["2026"]["02"], vec![10, 20]);

        // Delete by IDs
        assert_eq!(store.delete_by_ids(&[11]), 1);
        assert_eq!(store.list(0, 10).1, 2);

        // Delete by date range
        let from = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let to = Utc.with_ymd_and_hms(2026, 1, 31, 23, 59, 59).unwrap();
        assert_eq!(store.delete_by_date_range(from, to), 1);

        // Reload persists remaining item
        let reloaded = HistoryStore::new(dir.path());
        let (items2, total2) = reloaded.list(0, 10);
        assert_eq!(total2, 1);
        assert_eq!(items2[0].id, 12);
    }
}
