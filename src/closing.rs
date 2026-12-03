use anyhow::Result;
use uuid::Uuid;

use crate::daemon::{Daemon, Group};
use crate::forks::Forks;

const CHECK_EVERY_SECS: u64 = 60 * 60;
const IDLE_LIMIT_SECS: u64 = 7 * 24 * 60 * 60;
const CLOSING_NOTICE: &str = "This fork was quiet for 7 days and is closed.";

pub fn check_due(last_check: Option<u64>, now: u64) -> bool {
    last_check.is_none_or(|last| now.saturating_sub(last) > CHECK_EVERY_SECS)
}

pub fn close_finished_forks(
    daemon: &mut Daemon,
    forks: &mut Forks,
    account: Uuid,
    now: u64,
    close_idle_forks: bool,
) -> Result<()> {
    let groups = daemon.groups()?;
    for (group_id, last_activity) in forks.open_forks() {
        let Some(group) = groups
            .iter()
            .find(|group| group.id == group_id && group.is_member)
        else {
            forks.mark_closed(&group_id);
            continue;
        };
        let others = members_other_than(account, group);
        if others.is_empty() {
            leave(daemon, forks, &group_id);
        } else if close_idle_forks && now.saturating_sub(last_activity) >= IDLE_LIMIT_SECS {
            close(daemon, forks, &group_id, &others);
        }
    }
    Ok(())
}

fn members_other_than(account: Uuid, group: &Group) -> Vec<Uuid> {
    group
        .members
        .iter()
        .filter_map(|member| member.uuid)
        .filter(|uuid| *uuid != account)
        .collect()
}

fn close(daemon: &mut Daemon, forks: &mut Forks, group_id: &str, others: &[Uuid]) {
    log_if_failed(daemon.send_to_group(group_id, CLOSING_NOTICE));
    log_if_failed(daemon.lock_out(group_id, others));
    leave(daemon, forks, group_id);
}

fn leave(daemon: &mut Daemon, forks: &mut Forks, group_id: &str) {
    log_if_failed(daemon.leave_and_delete(group_id));
    forks.mark_closed(group_id);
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
        FORKED_GROUP_ID, Line, MEMBER, OMNI, ORIGIN_GROUP_ID, OTHER_MEMBER, fake_daemon,
        forks_file, methods,
    };

    const NOW: u64 = 1_700_000_000;
    const DAY: u64 = 24 * 60 * 60;

    fn forks_with(recorded: &[(&str, u64)]) -> Forks {
        let mut forks = Forks::load(forks_file()).unwrap();
        for (group_id, last_activity) in recorded {
            forks.record(group_id, ORIGIN_GROUP_ID, *last_activity);
        }
        forks
    }

    fn listed(group_id: &str, is_member: bool, members: &[Uuid]) -> Value {
        let members: Vec<Value> = members
            .iter()
            .map(|uuid| json!({ "number": null, "uuid": uuid, "isAdmin": true }))
            .collect();
        json!({ "id": group_id, "isMember": is_member, "members": members })
    }

    fn checked(forks: &mut Forks, script: Vec<Line>) -> Vec<(String, Value)> {
        let (mut daemon, fake) = fake_daemon(script);
        close_finished_forks(&mut daemon, forks, OMNI, NOW, true).unwrap();
        fake.calls(daemon)
    }

    #[test]
    fn the_check_runs_at_start_and_then_hourly() {
        assert!(check_due(None, NOW));
        assert!(!check_due(Some(NOW), NOW + 59 * 60));
        assert!(check_due(Some(NOW), NOW + 61 * 60));
    }

    #[test]
    fn a_fork_the_service_is_no_longer_in_is_closed_without_a_call() {
        let mut forks = forks_with(&[(FORKED_GROUP_ID, NOW), ("invented-vanished-fork-id", NOW)]);
        let calls = checked(
            &mut forks,
            vec![Line::Result(json!([listed(
                FORKED_GROUP_ID,
                false,
                &[MEMBER]
            )]))],
        );
        assert_eq!(methods(&calls), ["listGroups"]);
        assert!(forks.open_forks().is_empty());
        assert!(forks.is_fork(FORKED_GROUP_ID));
    }

    #[test]
    fn an_empty_fork_is_left_and_deleted() {
        let mut forks = forks_with(&[(FORKED_GROUP_ID, NOW)]);
        let calls = checked(
            &mut forks,
            vec![
                Line::Result(json!([listed(FORKED_GROUP_ID, true, &[OMNI])])),
                Line::Result(json!({ "timestamp": 1 })),
            ],
        );
        assert_eq!(
            calls[1..],
            [(
                "quitGroup".to_owned(),
                json!({ "groupId": FORKED_GROUP_ID, "delete": true })
            )]
        );
        assert!(forks.open_forks().is_empty());
        assert!(forks.is_fork(FORKED_GROUP_ID));
    }

    #[test]
    fn a_fork_quiet_for_seven_days_is_closed() {
        let mut forks = forks_with(&[(FORKED_GROUP_ID, NOW - 7 * DAY)]);
        let calls = checked(
            &mut forks,
            vec![
                Line::Result(json!([listed(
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
            calls[1..],
            [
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
        assert!(forks.open_forks().is_empty());
        assert!(forks.is_fork(FORKED_GROUP_ID));
    }

    #[test]
    fn with_idle_closing_off_a_quiet_fork_is_kept_and_an_empty_one_still_left() {
        let empty_fork_id = "invented-empty-fork-id";
        let mut forks = forks_with(&[(FORKED_GROUP_ID, NOW - 30 * DAY), (empty_fork_id, NOW)]);
        let (mut daemon, fake) = fake_daemon(vec![
            Line::Result(json!([
                listed(FORKED_GROUP_ID, true, &[OMNI, MEMBER]),
                listed(empty_fork_id, true, &[OMNI])
            ])),
            Line::Result(json!({ "timestamp": 1 })),
        ]);
        close_finished_forks(&mut daemon, &mut forks, OMNI, NOW, false).unwrap();
        assert_eq!(
            fake.calls(daemon)[1..],
            [(
                "quitGroup".to_owned(),
                json!({ "groupId": empty_fork_id, "delete": true })
            )]
        );
        assert_eq!(
            forks.open_forks(),
            [(FORKED_GROUP_ID.to_owned(), NOW - 30 * DAY)]
        );
    }

    #[test]
    fn a_fork_quiet_for_six_days_is_kept() {
        let mut forks = forks_with(&[(FORKED_GROUP_ID, NOW - 6 * DAY)]);
        let calls = checked(
            &mut forks,
            vec![Line::Result(json!([listed(
                FORKED_GROUP_ID,
                true,
                &[OMNI, MEMBER]
            )]))],
        );
        assert_eq!(methods(&calls), ["listGroups"]);
        assert_eq!(
            forks.open_forks(),
            [(FORKED_GROUP_ID.to_owned(), NOW - 6 * DAY)]
        );
    }

    #[test]
    fn a_refused_lock_out_still_leaves_and_forgets() {
        let mut forks = forks_with(&[(FORKED_GROUP_ID, NOW - 8 * DAY)]);
        let calls = checked(
            &mut forks,
            vec![
                Line::Result(json!([listed(FORKED_GROUP_ID, true, &[OMNI, MEMBER])])),
                Line::Result(json!({ "timestamp": 1 })),
                Line::Error(json!({ "code": -1, "message": "invented refusal" })),
                Line::Result(json!({ "timestamp": 3 })),
            ],
        );
        assert_eq!(
            methods(&calls),
            ["listGroups", "send", "updateGroup", "quitGroup"]
        );
        assert!(forks.open_forks().is_empty());
        assert!(forks.is_fork(FORKED_GROUP_ID));
    }

    #[test]
    fn an_unrecorded_group_is_never_touched() {
        let mut forks = forks_with(&[]);
        let calls = checked(
            &mut forks,
            vec![Line::Result(json!([listed(
                ORIGIN_GROUP_ID,
                true,
                &[OMNI]
            )]))],
        );
        assert_eq!(methods(&calls), ["listGroups"]);
    }
}
