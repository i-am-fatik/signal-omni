use std::time::Duration;

use anyhow::Result;
use uuid::Uuid;

use super::Omni;
use crate::daemon::{Group, GroupId};

const CHECK_EVERY: Duration = Duration::from_hours(1);
const IDLE_LIMIT: Duration = Duration::from_hours(7 * 24);
const CLOSING_NOTICE: &str = "This fork was quiet for 7 days and is closed.";

pub(super) fn check_due(last_check: Option<u64>, now: u64) -> bool {
    last_check.is_none_or(|last| Duration::from_secs(now.saturating_sub(last)) > CHECK_EVERY)
}

impl Omni {
    pub(super) fn close_finished_forks(&mut self, now: u64) -> Result<()> {
        let groups = self.daemon.groups()?;
        for (fork, last_activity) in self.record.open_forks() {
            let Some(group) = groups
                .iter()
                .find(|group| group.id == fork && group.is_member)
            else {
                self.record.mark_closed(&fork);
                continue;
            };
            let others = members_other_than(self.settings.account, group);
            let quiet_for = Duration::from_secs(now.saturating_sub(last_activity));
            if others.is_empty() {
                self.leave(&fork);
            } else if self.settings.close_idle_forks && quiet_for >= IDLE_LIMIT {
                self.close(&fork, &others);
            }
        }
        Ok(())
    }

    fn close(&mut self, fork: &GroupId, others: &[Uuid]) {
        log_if_failed(self.daemon.send_to_group(fork, CLOSING_NOTICE));
        log_if_failed(self.daemon.lock_out(fork, others));
        self.leave(fork);
    }

    fn leave(&mut self, fork: &GroupId) {
        log_if_failed(self.daemon.leave_and_delete(fork));
        self.record.mark_closed(fork);
    }
}

fn members_other_than(account: Uuid, group: &Group) -> Vec<Uuid> {
    group
        .members
        .iter()
        .filter_map(|member| member.uuid)
        .filter(|uuid| *uuid != account)
        .collect()
}

fn log_if_failed(result: Result<()>) {
    if let Err(error) = result {
        eprintln!("closing a fork: {error:#}");
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::fixture::{
        FORKED_GROUP_ID, Line, MEMBER, NOW, OMNI, ORIGIN_GROUP_ID, OTHER_MEMBER, empty_record,
        failed, group_id, listed_group, methods, omni_with, settings,
    };
    use crate::fork_record::ForkRecord;
    use crate::omni::Settings;

    const DAY: u64 = 24 * 60 * 60;

    fn record_with(recorded: &[(&str, u64)]) -> ForkRecord {
        let mut record = empty_record();
        for (fork, last_activity) in recorded {
            record.add(&group_id(fork), &group_id(ORIGIN_GROUP_ID), *last_activity);
        }
        record
    }

    fn listed_with_members(group_id: &str, is_member: bool, members: &[Uuid]) -> Value {
        let mut group = listed_group(group_id, "(Bavaria trip) Climbing crew", None, is_member);
        group["members"] = members
            .iter()
            .map(|uuid| json!({ "number": null, "uuid": uuid, "isAdmin": true }))
            .collect();
        group
    }

    fn checked_with(
        record: ForkRecord,
        settings: Settings,
        script: Vec<Line>,
    ) -> (Vec<(String, Value)>, ForkRecord) {
        let (mut omni, fake) = omni_with(record, settings, script);
        omni.close_finished_forks(NOW).unwrap();
        (fake.calls(omni.daemon), omni.record)
    }

    fn checked(record: ForkRecord, script: Vec<Line>) -> (Vec<(String, Value)>, ForkRecord) {
        let idle_closing_on = Settings {
            close_idle_forks: true,
            ..settings()
        };
        checked_with(record, idle_closing_on, script)
    }

    fn listing() -> (String, Value) {
        ("listGroups".to_owned(), json!({}))
    }

    #[test]
    fn the_check_runs_at_start_and_then_hourly() {
        assert!(check_due(None, NOW));
        assert!(!check_due(Some(NOW), NOW + 59 * 60));
        assert!(check_due(Some(NOW), NOW + 61 * 60));
    }

    #[test]
    fn a_fork_the_service_is_no_longer_in_is_closed_without_a_call() {
        let (calls, record) = checked(
            record_with(&[(FORKED_GROUP_ID, NOW), ("invented-vanished-fork-id", NOW)]),
            vec![Line::Result(json!([listed_with_members(
                FORKED_GROUP_ID,
                false,
                &[MEMBER]
            )]))],
        );
        assert_eq!(methods(&calls), ["listGroups"]);
        assert!(record.open_forks().is_empty());
        assert!(record.is_fork(&group_id(FORKED_GROUP_ID)));
    }

    #[test]
    fn an_empty_fork_is_left_and_deleted() {
        let (calls, record) = checked(
            record_with(&[(FORKED_GROUP_ID, NOW)]),
            vec![
                Line::Result(json!([listed_with_members(FORKED_GROUP_ID, true, &[OMNI])])),
                Line::Result(json!({ "timestamp": 1 })),
            ],
        );
        assert_eq!(
            calls,
            [
                listing(),
                (
                    "quitGroup".to_owned(),
                    json!({ "groupId": FORKED_GROUP_ID, "delete": true })
                )
            ]
        );
        assert!(record.open_forks().is_empty());
        assert!(record.is_fork(&group_id(FORKED_GROUP_ID)));
    }

    #[test]
    fn a_fork_quiet_for_seven_days_is_closed() {
        let (calls, record) = checked(
            record_with(&[(FORKED_GROUP_ID, NOW - 7 * DAY)]),
            vec![
                Line::Result(json!([listed_with_members(
                    FORKED_GROUP_ID,
                    true,
                    &[OMNI, MEMBER, OTHER_MEMBER]
                )])),
                Line::Result(json!({ "timestamp": 1 })),
                Line::Result(json!({ "timestamp": 2 })),
                Line::Result(json!({ "timestamp": 3 })),
            ],
        );
        assert_eq!(
            calls,
            [
                listing(),
                (
                    "send".to_owned(),
                    json!({ "groupId": FORKED_GROUP_ID, "message": CLOSING_NOTICE })
                ),
                (
                    "updateGroup".to_owned(),
                    json!({ "groupId": FORKED_GROUP_ID, "removeMember": [MEMBER, OTHER_MEMBER], "link": "disabled" })
                ),
                (
                    "quitGroup".to_owned(),
                    json!({ "groupId": FORKED_GROUP_ID, "delete": true })
                ),
            ]
        );
        assert!(record.open_forks().is_empty());
        assert!(record.is_fork(&group_id(FORKED_GROUP_ID)));
    }

    #[test]
    fn with_idle_closing_off_a_quiet_fork_is_kept_and_an_empty_one_still_left() {
        let empty_fork_id = "invented-empty-fork-id";
        let (calls, record) = checked_with(
            record_with(&[(FORKED_GROUP_ID, NOW - 30 * DAY), (empty_fork_id, NOW)]),
            settings(),
            vec![
                Line::Result(json!([
                    listed_with_members(FORKED_GROUP_ID, true, &[OMNI, MEMBER]),
                    listed_with_members(empty_fork_id, true, &[OMNI])
                ])),
                Line::Result(json!({ "timestamp": 1 })),
            ],
        );
        assert_eq!(
            calls,
            [
                listing(),
                (
                    "quitGroup".to_owned(),
                    json!({ "groupId": empty_fork_id, "delete": true })
                )
            ]
        );
        assert_eq!(
            record.open_forks(),
            [(group_id(FORKED_GROUP_ID), NOW - 30 * DAY)]
        );
    }

    #[test]
    fn a_fork_quiet_for_six_days_is_kept() {
        let (calls, record) = checked(
            record_with(&[(FORKED_GROUP_ID, NOW - 6 * DAY)]),
            vec![Line::Result(json!([listed_with_members(
                FORKED_GROUP_ID,
                true,
                &[OMNI, MEMBER]
            )]))],
        );
        assert_eq!(methods(&calls), ["listGroups"]);
        assert_eq!(
            record.open_forks(),
            [(group_id(FORKED_GROUP_ID), NOW - 6 * DAY)]
        );
    }

    #[test]
    fn a_refused_lock_out_still_leaves_and_forgets() {
        let (calls, record) = checked(
            record_with(&[(FORKED_GROUP_ID, NOW - 8 * DAY)]),
            vec![
                Line::Result(json!([listed_with_members(
                    FORKED_GROUP_ID,
                    true,
                    &[OMNI, MEMBER]
                )])),
                Line::Result(json!({ "timestamp": 1 })),
                failed(),
                Line::Result(json!({ "timestamp": 3 })),
            ],
        );
        assert_eq!(
            methods(&calls),
            ["listGroups", "send", "updateGroup", "quitGroup"]
        );
        assert!(record.open_forks().is_empty());
        assert!(record.is_fork(&group_id(FORKED_GROUP_ID)));
    }

    #[test]
    fn an_unrecorded_group_is_never_touched() {
        let (calls, _) = checked(
            empty_record(),
            vec![Line::Result(json!([listed_with_members(
                ORIGIN_GROUP_ID,
                true,
                &[OMNI]
            )]))],
        );
        assert_eq!(methods(&calls), ["listGroups"]);
    }
}
