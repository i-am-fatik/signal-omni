use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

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
}

impl ForkRecord {
    pub fn load(path: &Path) -> Result<Self> {
        let entries = match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("{} is not a fork record", path.display()))?,
            Err(error) if error.kind() == ErrorKind::NotFound => BTreeMap::new(),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()));
            }
        };
        Ok(Self {
            path: path.to_owned(),
            entries,
        })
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
        };
        self.entries.insert(fork.clone(), entry);
        self.save();
    }

    pub fn renew(&mut self, group_id: &GroupId, now: u64) {
        if let Some(entry) = self.entries.get_mut(group_id).filter(|entry| !entry.closed) {
            entry.last_activity = now;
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
}
