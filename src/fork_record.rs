use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::daemon::GroupId;

#[derive(Debug)]
pub struct ForkRecord {
    path: PathBuf,
    entries: BTreeMap<GroupId, Entry>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    origin: GroupId,
    last_activity: u64,
    closed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    warned_at: Option<u64>,
}

fn names_no_origin(stored: &Value) -> bool {
    stored.is_u64() || stored.get("origin").is_some_and(Value::is_null)
}

impl ForkRecord {
    pub fn load(path: &Path) -> Result<Self> {
        let not_a_fork_record = || format!("{} is not a fork record", path.display());
        let stored: BTreeMap<GroupId, Value> = match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).with_context(not_a_fork_record)?,
            Err(error) if error.kind() == ErrorKind::NotFound => BTreeMap::new(),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()));
            }
        };
        let stored_count = stored.len();
        let entries = stored
            .into_iter()
            .filter(|(_, stored)| !names_no_origin(stored))
            .map(|(group_id, stored)| Ok((group_id, serde_json::from_value(stored)?)))
            .collect::<Result<BTreeMap<GroupId, Entry>>>()
            .with_context(not_a_fork_record)?;
        let record = Self {
            path: path.to_owned(),
            entries,
        };
        let without_origin = stored_count - record.entries.len();
        if without_origin > 0 {
            record.drop_forks_without_origin(without_origin)?;
        }
        Ok(record)
    }

    fn drop_forks_without_origin(&self, count: usize) -> Result<()> {
        let before_migration = self.path.with_extension("json.before-migration");
        fs::copy(&self.path, &before_migration)
            .with_context(|| format!("cannot keep {}", before_migration.display()))?;
        self.write()
            .with_context(|| format!("cannot save {}", self.path.display()))?;
        eprintln!(
            "dropped {count} forks recorded without their original group, the record before is kept in {}",
            before_migration.display()
        );
        Ok(())
    }

    pub fn open_forks(&self) -> Vec<(GroupId, u64)> {
        self.entries
            .iter()
            .filter(|(_, entry)| !entry.closed)
            .map(|(group_id, entry)| (group_id.clone(), entry.last_activity))
            .collect()
    }

    pub fn is_fork(&self, group_id: &GroupId) -> bool {
        self.entries.contains_key(group_id)
    }

    pub fn is_open_fork_of(&self, group_id: &GroupId, origin: &GroupId) -> bool {
        self.entries
            .get(group_id)
            .is_some_and(|entry| !entry.closed && entry.origin == *origin)
    }

    pub fn add(&mut self, fork: &GroupId, origin: &GroupId, now: u64) {
        let entry = Entry {
            origin: origin.clone(),
            last_activity: now,
            closed: false,
            warned_at: None,
        };
        self.entries.insert(fork.clone(), entry);
        self.save();
    }

    pub fn renew(&mut self, group_id: &GroupId, now: u64) {
        if let Some(entry) = self.entries.get_mut(group_id).filter(|entry| !entry.closed) {
            entry.last_activity = now;
            entry.warned_at = None;
            self.save();
        }
    }

    pub fn warned_at(&self, group_id: &GroupId) -> Option<u64> {
        self.entries.get(group_id)?.warned_at
    }

    pub fn mark_warned(&mut self, group_id: &GroupId, now: u64) {
        if let Some(entry) = self.entries.get_mut(group_id) {
            entry.warned_at = Some(now);
            self.save();
        }
    }

    pub fn mark_closed(&mut self, group_id: &GroupId) {
        if let Some(entry) = self.entries.get_mut(group_id) {
            entry.closed = true;
            self.save();
        }
    }

    fn save(&self) {
        if let Err(error) = self.write() {
            eprintln!(
                "could not save the fork record to {}: {error:#}",
                self.path.display()
            );
        }
    }

    fn write(&self) -> Result<()> {
        let temporary = self.path.with_extension("json.new");
        fs::write(&temporary, serde_json::to_vec(&self.entries)?)?;
        fs::rename(&temporary, &self.path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::fixture::{
        FORKED_GROUP_ID, ORIGIN_GROUP_ID, empty_record, fork_record_file, group_id,
    };

    #[test]
    fn a_saved_record_loads_back_the_same() {
        let path = fork_record_file();
        let mut record = ForkRecord::load(&path).unwrap();
        record.add(&group_id(FORKED_GROUP_ID), &group_id(ORIGIN_GROUP_ID), 100);
        record.add(
            &group_id("invented-second-fork-id"),
            &group_id(ORIGIN_GROUP_ID),
            200,
        );
        record.mark_closed(&group_id("invented-second-fork-id"));
        let loaded = ForkRecord::load(&path).unwrap();
        assert_eq!(loaded.open_forks(), [(group_id(FORKED_GROUP_ID), 100)]);
        assert!(loaded.is_open_fork_of(&group_id(FORKED_GROUP_ID), &group_id(ORIGIN_GROUP_ID)));
        assert!(loaded.is_fork(&group_id("invented-second-fork-id")));
    }

    #[test]
    fn a_message_renews_only_an_open_recorded_fork() {
        let mut record = empty_record();
        record.add(&group_id(FORKED_GROUP_ID), &group_id(ORIGIN_GROUP_ID), 100);
        record.add(
            &group_id("invented-closed-fork-id"),
            &group_id(ORIGIN_GROUP_ID),
            100,
        );
        record.mark_closed(&group_id("invented-closed-fork-id"));
        record.renew(&group_id(FORKED_GROUP_ID), 300);
        record.renew(&group_id("invented-closed-fork-id"), 300);
        record.renew(&group_id(ORIGIN_GROUP_ID), 300);
        assert_eq!(record.open_forks(), [(group_id(FORKED_GROUP_ID), 300)]);
        assert!(!record.is_fork(&group_id(ORIGIN_GROUP_ID)));
    }

    #[test]
    fn a_warning_is_remembered_after_a_restart_until_the_next_message() {
        let path = fork_record_file();
        let fork = group_id(FORKED_GROUP_ID);
        let mut record = ForkRecord::load(&path).unwrap();
        record.add(&fork, &group_id(ORIGIN_GROUP_ID), 100);
        assert_eq!(record.warned_at(&fork), None);
        record.mark_warned(&fork, 200);
        let mut restarted = ForkRecord::load(&path).unwrap();
        assert_eq!(restarted.warned_at(&fork), Some(200));
        assert_eq!(restarted.open_forks(), [(fork.clone(), 100)]);
        restarted.renew(&fork, 300);
        assert_eq!(restarted.warned_at(&fork), None);
    }

    #[test]
    fn a_fork_recorded_without_its_original_group_is_dropped_and_the_record_before_is_kept() {
        let path = fork_record_file();
        let before = json!({
            "invented-bare-fork-id": 100,
            "invented-null-origin-fork-id": { "origin": null, "lastActivity": 100, "closed": false },
            FORKED_GROUP_ID: { "origin": ORIGIN_GROUP_ID, "lastActivity": 200, "closed": false },
        })
        .to_string();
        fs::write(&path, &before).unwrap();
        let record = ForkRecord::load(&path).unwrap();
        assert_eq!(record.open_forks(), [(group_id(FORKED_GROUP_ID), 200)]);
        assert!(!record.is_fork(&group_id("invented-bare-fork-id")));
        assert!(!record.is_fork(&group_id("invented-null-origin-fork-id")));
        let kept = fs::read_to_string(path.with_extension("json.before-migration")).unwrap();
        assert_eq!(kept, before);
        let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            saved,
            json!({ FORKED_GROUP_ID: { "origin": ORIGIN_GROUP_ID, "lastActivity": 200, "closed": false } })
        );
    }

    #[test]
    fn a_record_in_any_other_shape_stops_the_start_and_stays_as_it_was() {
        let path = fork_record_file();
        let before =
            json!({ FORKED_GROUP_ID: { "lastActivity": 200, "closed": false } }).to_string();
        fs::write(&path, &before).unwrap();
        assert!(ForkRecord::load(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
        assert!(!path.with_extension("json.before-migration").exists());
    }
}
