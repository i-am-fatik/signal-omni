use std::time::Duration;

use anyhow::Result;
use uuid::Uuid;

use super::Omni;
use crate::daemon::{Group, GroupId};

const CHECK_EVERY: Duration = Duration::from_hours(1);
const DAY: Duration = Duration::from_hours(24);
const WARN_AFTER: Duration = Duration::from_hours(6 * 24);
const CLOSE_AFTER_WARNING: Duration = DAY;
const CLOSING_NOTICE: &str = "This fork was quiet for 7 days and is closed.";

pub(super) fn check_due(last_check: u64, now: u64) -> bool {
    time_since(last_check, now) > CHECK_EVERY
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
            if others.is_empty() {
                self.leave(&fork);
            } else if self.settings.close_idle_forks {
                let quiet_for = time_since(last_activity, now);
                match self.record.warned_at(&fork) {
                    Some(warned_at) if time_since(warned_at, now) >= CLOSE_AFTER_WARNING => {
                        self.close(&fork, &others);
                    }
                    None if quiet_for >= WARN_AFTER => self.warn(&fork, quiet_for, now),
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn warn(&mut self, fork: &GroupId, quiet_for: Duration, now: u64) {
        match self.daemon.send_to_group(fork, &closing_warning(quiet_for)) {
            Ok(()) => self.record.mark_warned(fork, now),
            Err(error) => eprintln!("warning a quiet fork failed: {error:#}"),
        }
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

fn time_since(earlier: u64, now: u64) -> Duration {
    Duration::from_secs(now.saturating_sub(earlier))
}

fn closing_warning(quiet_for: Duration) -> String {
    let days = quiet_for.as_secs() / DAY.as_secs();
    format!(
        "This fork was quiet for {days} days and closes tomorrow. Write anything to keep it open."
    )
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
        failed, group_id, listed_group, methods, omni_with, sent, settings,
    };
    use crate::fork_record::ForkRecord;
    use crate::omni::Settings;

    const DAY: u64 = super::DAY.as_secs();

    fn record_with(recorded: &[(&str, u64)]) -> ForkRecord {
        let mut record = empty_record();
        for (fork, last_activity) in recorded {
            record.add(&group_id(fork), &group_id(ORIGIN_GROUP_ID), *last_activity);
        }
        record
    }

    fn record_warned_at(warned_at: u64) -> ForkRecord {
        let mut record = record_with(&[(FORKED_GROUP_ID, warned_at - 6 * DAY)]);
        record.mark_warned(&group_id(FORKED_GROUP_ID), warned_at);
        record
    }

    fn fork_with_a_member() -> Line {
        Line::Result(json!([listed_with_members(
            FORKED_GROUP_ID,
            true,
            &[OMNI, MEMBER]
        )]))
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
    fn the_check_runs_hourly() {
        assert!(!check_due(NOW, NOW + 59 * 60));
        assert!(check_due(NOW, NOW + 61 * 60));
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
    fn a_fork_quiet_for_a_day_after_the_warning_is_closed() {
        let (calls, record) = checked(
            record_warned_at(NOW - DAY),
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
    fn a_fork_quiet_for_less_than_six_days_is_left_alone() {
        let (calls, record) = checked(
            record_with(&[(FORKED_GROUP_ID, NOW - 6 * DAY + 1)]),
            vec![fork_with_a_member()],
        );
        assert_eq!(methods(&calls), ["listGroups"]);
        assert_eq!(record.warned_at(&group_id(FORKED_GROUP_ID)), None);
    }

    #[test]
    fn a_fork_quiet_for_six_days_or_more_is_warned_and_stays_open() {
        for days in [6, 30] {
            let last_activity = NOW - days * DAY;
            let (calls, record) = checked(
                record_with(&[(FORKED_GROUP_ID, last_activity)]),
                vec![fork_with_a_member(), sent()],
            );
            assert_eq!(
                calls,
                [
                    listing(),
                    (
                        "send".to_owned(),
                        json!({ "groupId": FORKED_GROUP_ID, "message": format!("This fork was quiet for {days} days and closes tomorrow. Write anything to keep it open.") })
                    )
                ]
            );
            let fork = group_id(FORKED_GROUP_ID);
            assert_eq!(record.warned_at(&fork), Some(NOW));
            assert_eq!(record.open_forks(), [(fork, last_activity)]);
        }
    }

    #[test]
    fn a_fork_is_warned_once_and_kept_for_the_day_after() {
        let (calls, record) = checked(record_warned_at(NOW - DAY + 1), vec![fork_with_a_member()]);
        assert_eq!(methods(&calls), ["listGroups"]);
        assert_eq!(record.open_forks().len(), 1);
    }

    #[test]
    fn a_message_after_the_warning_keeps_the_fork_open() {
        let mut record = record_warned_at(NOW - DAY);
        record.renew(&group_id(FORKED_GROUP_ID), NOW - 60);
        let (calls, record) = checked(record, vec![fork_with_a_member()]);
        assert_eq!(methods(&calls), ["listGroups"]);
        assert_eq!(record.open_forks(), [(group_id(FORKED_GROUP_ID), NOW - 60)]);
    }

    #[test]
    fn a_warning_that_cannot_be_sent_is_tried_again_at_the_next_check() {
        let (calls, record) = checked(
            record_with(&[(FORKED_GROUP_ID, NOW - 8 * DAY)]),
            vec![fork_with_a_member(), failed()],
        );
        assert_eq!(methods(&calls), ["listGroups", "send"]);
        assert_eq!(record.warned_at(&group_id(FORKED_GROUP_ID)), None);
        assert_eq!(record.open_forks().len(), 1);
    }

    #[test]
    fn a_refused_lock_out_still_leaves_and_forgets() {
        let (calls, record) = checked(
            record_warned_at(NOW - 2 * DAY),
            vec![
                fork_with_a_member(),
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
