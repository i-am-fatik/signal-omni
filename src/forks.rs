use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug)]
pub struct Forks {
    path: PathBuf,
    entries: BTreeMap<String, Entry>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    origin: Option<String>,
    last_activity: u64,
    closed: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StoredEntry {
    Full(Entry),
    BareLastActivity(u64),
}

impl From<StoredEntry> for Entry {
    fn from(stored: StoredEntry) -> Self {
        match stored {
            StoredEntry::Full(entry) => entry,
            StoredEntry::BareLastActivity(last_activity) => Self {
                origin: None,
                last_activity,
                closed: false,
            },
        }
    }
}

impl Forks {
    pub fn load(path: PathBuf) -> Result<Self> {
        let stored: BTreeMap<String, StoredEntry> = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("{} is not a fork record", path.display()))?,
            Err(error) if error.kind() == ErrorKind::NotFound => BTreeMap::new(),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()));
            }
        };
        let entries = stored
            .into_iter()
            .map(|(group_id, entry)| (group_id, entry.into()))
            .collect();
        Ok(Self { path, entries })
    }

    pub fn open_forks(&self) -> Vec<(String, u64)> {
        self.entries
            .iter()
            .filter(|(_, entry)| !entry.closed)
            .map(|(group_id, entry)| (group_id.clone(), entry.last_activity))
            .collect()
    }

    pub fn is_fork(&self, group_id: &str) -> bool {
        self.entries.contains_key(group_id)
    }

    pub fn is_open_fork_of(&self, group_id: &str, origin_id: &str) -> bool {
        self.entries
            .get(group_id)
            .is_some_and(|entry| !entry.closed && entry.origin.as_deref() == Some(origin_id))
    }

    pub fn record(&mut self, group_id: &str, origin_id: &str, now: u64) {
        let entry = Entry {
            origin: Some(origin_id.to_owned()),
            last_activity: now,
            closed: false,
        };
        self.entries.insert(group_id.to_owned(), entry);
        self.save();
    }

    pub fn renew(&mut self, group_id: &str, now: u64) {
        if let Some(entry) = self.entries.get_mut(group_id).filter(|entry| !entry.closed) {
            entry.last_activity = now;
            self.save();
        }
    }

    pub fn mark_closed(&mut self, group_id: &str) {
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
    use serde_json::Value;

    use super::*;
    use crate::fixture::{FORKED_GROUP_ID, ORIGIN_GROUP_ID, forks_file};

    #[test]
    fn a_saved_record_loads_back_the_same() {
        let path = forks_file();
        let mut forks = Forks::load(path.clone()).unwrap();
        forks.record(FORKED_GROUP_ID, ORIGIN_GROUP_ID, 100);
        forks.record("invented-second-fork-id", ORIGIN_GROUP_ID, 200);
        forks.mark_closed("invented-second-fork-id");
        let loaded = Forks::load(path).unwrap();
        assert_eq!(loaded.open_forks(), [(FORKED_GROUP_ID.to_owned(), 100)]);
        assert!(loaded.is_open_fork_of(FORKED_GROUP_ID, ORIGIN_GROUP_ID));
        assert!(loaded.is_fork("invented-second-fork-id"));
    }

    #[test]
    fn a_message_renews_only_an_open_recorded_fork() {
        let mut forks = Forks::load(forks_file()).unwrap();
        forks.record(FORKED_GROUP_ID, ORIGIN_GROUP_ID, 100);
        forks.record("invented-closed-fork-id", ORIGIN_GROUP_ID, 100);
        forks.mark_closed("invented-closed-fork-id");
        forks.renew(FORKED_GROUP_ID, 300);
        forks.renew("invented-closed-fork-id", 300);
        forks.renew(ORIGIN_GROUP_ID, 300);
        assert_eq!(forks.open_forks(), [(FORKED_GROUP_ID.to_owned(), 300)]);
        assert!(!forks.is_fork(ORIGIN_GROUP_ID));
    }

    #[test]
    fn a_record_in_the_earlier_shape_loads_without_origin_and_saves_in_the_new_one() {
        let path = forks_file();
        fs::write(&path, r#"{"invented-id": 100}"#).unwrap();
        let mut forks = Forks::load(path.clone()).unwrap();
        assert_eq!(forks.open_forks(), [("invented-id".to_owned(), 100)]);
        assert!(!forks.is_open_fork_of("invented-id", ORIGIN_GROUP_ID));
        forks.renew("invented-id", 100);
        let saved: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(
            saved,
            serde_json::json!({ "invented-id": { "origin": null, "lastActivity": 100, "closed": false } })
        );
    }
}
