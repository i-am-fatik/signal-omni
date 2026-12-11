use std::time::Duration;

use anyhow::Result;

use super::Omni;
use crate::command::Request;
use crate::daemon::{Group, GroupId, NewGroup};

const GROUP_NAME_MAX_CHARS: usize = 32;
const GROUP_PICTURE_MAX_BYTES: u64 = 10 * 1024 * 1024;
const SECONDS_PER_HOUR: u64 = 60 * 60;
const HOURS_PER_DAY: u64 = 24;
const NO_OPEN_FORKS: &str = "This group has no open forks.";

impl Omni {
    pub(super) fn fork(&mut self, request: &Request, topic: &str, now: u64) -> Result<()> {
        let name = fork_name(topic, &request.group_name);
        let announcement = match self.create_fork(&name, request, now) {
            Ok(link) => format!("Forked into {name}: {link}"),
            Err(error) => {
                eprintln!("fork into {name} failed: {error:#}");
                format!("The fork into {name} failed.")
            }
        };
        self.daemon.send_to_group(&request.group_id, &announcement)
    }

    pub(super) fn list(&mut self, origin: &GroupId, now: u64) -> Result<()> {
        let mut open_forks: Vec<(Group, u64)> = self
            .daemon
            .groups()?
            .into_iter()
            .filter(|group| group.is_member)
            .filter_map(|group| {
                let last_activity = self
                    .record
                    .last_activity_in_open_fork_of(origin, &group.id)?;
                Some((group, last_activity))
            })
            .collect();
        open_forks.sort_by(|(first, _), (second, _)| first.name.cmp(&second.name));
        let lines: Vec<String> = open_forks
            .into_iter()
            .map(|(fork, last_activity)| {
                let name = fork.name.unwrap_or_default();
                let quiet_for = Duration::from_secs(now.saturating_sub(last_activity));
                let last_active = last_active(quiet_for);
                match fork.invite_link {
                    Some(link) => format!("{name}, {last_active}: {link}"),
                    None => format!("{name}, {last_active}"),
                }
            })
            .collect();
        let reply = if lines.is_empty() {
            NO_OPEN_FORKS.to_owned()
        } else {
            lines.join("\n")
        };
        self.daemon.send_to_group(origin, &reply)
    }

    fn create_fork(&mut self, name: &str, request: &Request, now: u64) -> Result<String> {
        let origin = &request.group_id;
        let origin_link = self.daemon.invite_link(origin).ok();
        let picture = request
            .picture
            .as_ref()
            .filter(|_| self.settings.fork_pictures)
            .filter(|picture| matches!(picture.size, Some(1..=GROUP_PICTURE_MAX_BYTES)));
        let avatar = match picture {
            Some(picture) => self
                .daemon
                .picture(origin, picture)
                .or_else(|_| self.daemon.group_avatar(origin)),
            None => self.daemon.group_avatar(origin),
        }
        .ok();
        let fork = self.daemon.create_open_group(&NewGroup {
            name,
            description: &description(&request.group_name, origin_link.as_deref()),
            avatar: avatar.as_deref(),
            owner: request.requester,
        })?;
        self.record.add(&fork, origin, now);
        self.daemon.invite_link(&fork)
    }
}

fn fork_name(topic: &str, origin_name: &str) -> String {
    let topic = format!("({topic})");
    let room_for_origin = GROUP_NAME_MAX_CHARS.saturating_sub(topic.chars().count() + 1);
    let origin_name: String = origin_name.chars().take(room_for_origin).collect();
    format!("{topic} {origin_name}").trim_end().to_owned()
}

fn description(origin_name: &str, origin_link: Option<&str>) -> String {
    match origin_link {
        Some(link) => format!("Forked from {origin_name}: {link}"),
        None => format!("Forked from {origin_name}"),
    }
}

fn last_active(quiet_for: Duration) -> String {
    let hours = quiet_for.as_secs() / SECONDS_PER_HOUR;
    let (count, unit) = match hours {
        0 => return "active in the last hour".to_owned(),
        1..HOURS_PER_DAY => (hours, "hour"),
        _ => (hours / HOURS_PER_DAY, "day"),
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("last active {count} {unit}{plural} ago")
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::command::{Attachment, Command};
    use crate::fixture::{
        ATTACHED_PICTURE_BASE64, ATTACHMENT_ID, FORKED_GROUP_ID, FORKED_INVITE_LINK, Line, MEMBER,
        NOW, OMNI, ORIGIN_AVATAR_BASE64, ORIGIN_GROUP_ID, ORIGIN_INVITE_LINK, empty_record,
        envelope, failed, forked_group_created, forked_group_link, group_id, group_message,
        listed_group, methods, omni_with, params_of, request, sent, settings, with_picture,
    };
    use crate::fork_record::ForkRecord;
    use crate::omni::Settings;

    fn fork_request() -> Request {
        request(Command::Fork {
            topic: "Bavaria trip".to_owned(),
        })
    }

    fn forked(script: Vec<Line>) -> (Vec<(String, Value)>, ForkRecord) {
        let (mut omni, fake) = omni_with(empty_record(), settings(), script);
        omni.fork(&fork_request(), "Bavaria trip", NOW).unwrap();
        (fake.calls(omni.daemon), omni.record)
    }

    fn origin_with_link() -> Line {
        Line::Result(json!([listed_group(
            ORIGIN_GROUP_ID,
            "Climbing crew",
            Some(ORIGIN_INVITE_LINK),
            true
        )]))
    }

    fn origin_without_link() -> Line {
        Line::Result(json!([listed_group(
            ORIGIN_GROUP_ID,
            "Climbing crew",
            None,
            true
        )]))
    }

    fn origin_without_avatar() -> Line {
        Line::Error(json!({ "code": -1, "message": "Could not find avatar" }))
    }

    #[test]
    fn group_is_named_from_topic_and_origin() {
        assert_eq!(
            fork_name("Bavaria trip", "Climbing crew"),
            "(Bavaria trip) Climbing crew"
        );
    }

    #[test]
    fn a_long_origin_is_shortened_and_the_topic_kept_whole() {
        let name = fork_name("Bavaria trip", "The Saturday morning climbing crew");
        assert_eq!(name, "(Bavaria trip) The Saturday morn");
        assert_eq!(name.chars().count(), GROUP_NAME_MAX_CHARS);
    }

    #[test]
    fn a_topic_longer_than_the_limit_drops_the_origin() {
        let topic = "a topic far too long for any Signal group name";
        assert_eq!(fork_name(topic, "Climbing crew"), format!("({topic})"));
    }

    #[test]
    fn fork_reads_the_origin_creates_an_open_group_then_posts_its_link_to_the_origin() {
        let (calls, record) = forked(vec![
            origin_with_link(),
            Line::Result(json!({ "data": ORIGIN_AVATAR_BASE64 })),
            forked_group_created(),
            forked_group_link(),
            sent(),
        ]);
        let owner = MEMBER.to_string();
        assert_eq!(
            calls,
            vec![
                (
                    "listGroups".to_owned(),
                    json!({ "groupId": [ORIGIN_GROUP_ID] })
                ),
                (
                    "getAvatar".to_owned(),
                    json!({ "groupId": ORIGIN_GROUP_ID })
                ),
                (
                    "updateGroup".to_owned(),
                    json!({
                        "name": "(Bavaria trip) Climbing crew",
                        "description": format!("Forked from Climbing crew: {ORIGIN_INVITE_LINK}"),
                        "avatar": format!("data:application/octet-stream;base64,{ORIGIN_AVATAR_BASE64}"),
                        "members": [owner],
                        "admin": [owner],
                        "link": "enabled"
                    })
                ),
                (
                    "listGroups".to_owned(),
                    json!({ "groupId": [FORKED_GROUP_ID] })
                ),
                (
                    "send".to_owned(),
                    json!({ "groupId": ORIGIN_GROUP_ID, "message": format!("Forked into (Bavaria trip) Climbing crew: {FORKED_INVITE_LINK}") })
                ),
            ]
        );
        assert_eq!(record.open_forks(), [(group_id(FORKED_GROUP_ID), NOW)]);
    }

    fn forked_with_picture(fork_pictures: bool, script: Vec<Line>) -> Vec<(String, Value)> {
        let settings = Settings {
            fork_pictures,
            ..settings()
        };
        let (mut omni, fake) = omni_with(empty_record(), settings, script);
        omni.receive(envelope(&with_picture(group_message(
            MEMBER,
            "\u{fffc} fork Bavaria trip",
            &[(OMNI, 0)],
        ))));
        fake.calls(omni.daemon)
    }

    #[test]
    fn a_picture_sent_with_the_fork_becomes_the_picture_of_the_fork() {
        let calls = forked_with_picture(
            true,
            vec![
                origin_with_link(),
                Line::Result(json!({ "data": ATTACHED_PICTURE_BASE64 })),
                forked_group_created(),
                forked_group_link(),
                sent(),
            ],
        );
        assert_eq!(
            methods(&calls),
            [
                "listGroups",
                "getAttachment",
                "updateGroup",
                "listGroups",
                "send"
            ]
        );
        assert_eq!(
            params_of(&calls, "getAttachment"),
            &json!({ "id": ATTACHMENT_ID, "groupId": ORIGIN_GROUP_ID })
        );
        assert_eq!(
            params_of(&calls, "updateGroup")["avatar"],
            format!("data:application/octet-stream;base64,{ATTACHED_PICTURE_BASE64}")
        );
    }

    fn attachment(content_type: &str, size: Option<u64>) -> Attachment {
        Attachment {
            id: ATTACHMENT_ID.to_owned(),
            content_type: content_type.to_owned(),
            size,
        }
    }

    fn forked_with_attachment(attachment: Attachment, script: Vec<Line>) -> Vec<(String, Value)> {
        let settings = Settings {
            fork_pictures: true,
            ..settings()
        };
        let (mut omni, fake) = omni_with(empty_record(), settings, script);
        let request = Request {
            picture: Some(attachment),
            ..fork_request()
        };
        omni.fork(&request, "Bavaria trip", NOW).unwrap();
        fake.calls(omni.daemon)
    }

    #[test]
    fn a_picture_reaches_signal_cli_without_its_stated_type() {
        let calls = forked_with_attachment(
            attachment("image/png,invented", Some(25)),
            vec![
                origin_with_link(),
                Line::Result(json!({ "data": ATTACHED_PICTURE_BASE64 })),
                forked_group_created(),
                forked_group_link(),
                sent(),
            ],
        );
        assert_eq!(
            params_of(&calls, "updateGroup")["avatar"],
            format!("data:application/octet-stream;base64,{ATTACHED_PICTURE_BASE64}")
        );
    }

    #[test]
    fn a_picture_that_cannot_be_read_falls_back_to_the_origin_picture() {
        let calls = forked_with_picture(
            true,
            vec![
                origin_with_link(),
                failed(),
                Line::Result(json!({ "data": ORIGIN_AVATAR_BASE64 })),
                forked_group_created(),
                forked_group_link(),
                sent(),
            ],
        );
        assert_eq!(
            methods(&calls),
            [
                "listGroups",
                "getAttachment",
                "getAvatar",
                "updateGroup",
                "listGroups",
                "send"
            ]
        );
        assert_eq!(
            params_of(&calls, "updateGroup")["avatar"],
            format!("data:application/octet-stream;base64,{ORIGIN_AVATAR_BASE64}")
        );
    }

    #[test]
    fn a_picture_is_ignored_unless_fork_pictures_are_on() {
        let calls = forked_with_picture(
            false,
            vec![
                origin_with_link(),
                Line::Result(json!({ "data": ORIGIN_AVATAR_BASE64 })),
                forked_group_created(),
                forked_group_link(),
                sent(),
            ],
        );
        assert!(!methods(&calls).contains(&"getAttachment"));
        assert_eq!(
            params_of(&calls, "updateGroup")["avatar"],
            format!("data:application/octet-stream;base64,{ORIGIN_AVATAR_BASE64}")
        );
    }

    fn forked_with_a_picture_stated_at(size: Option<u64>) -> Vec<(String, Value)> {
        forked_with_attachment(
            attachment("image/jpeg", size),
            vec![
                origin_with_link(),
                Line::Result(json!({ "data": ORIGIN_AVATAR_BASE64 })),
                forked_group_created(),
                forked_group_link(),
                sent(),
            ],
        )
    }

    #[test]
    fn a_picture_stated_over_ten_mib_is_not_read() {
        let calls = forked_with_a_picture_stated_at(Some(GROUP_PICTURE_MAX_BYTES + 1));
        assert!(!methods(&calls).contains(&"getAttachment"));
        assert_eq!(
            params_of(&calls, "updateGroup")["avatar"],
            format!("data:application/octet-stream;base64,{ORIGIN_AVATAR_BASE64}")
        );
    }

    #[test]
    fn a_picture_of_exactly_ten_mib_becomes_the_picture_of_the_fork() {
        let calls = forked_with_attachment(
            attachment("image/jpeg", Some(GROUP_PICTURE_MAX_BYTES)),
            vec![
                origin_with_link(),
                Line::Result(json!({ "data": ATTACHED_PICTURE_BASE64 })),
                forked_group_created(),
                forked_group_link(),
                sent(),
            ],
        );
        assert_eq!(
            params_of(&calls, "updateGroup")["avatar"],
            format!("data:application/octet-stream;base64,{ATTACHED_PICTURE_BASE64}")
        );
    }

    #[test]
    fn a_picture_stated_at_zero_bytes_is_not_read() {
        let calls = forked_with_a_picture_stated_at(Some(0));
        assert!(!methods(&calls).contains(&"getAttachment"));
    }

    #[test]
    fn a_picture_without_a_stated_size_is_not_read() {
        let calls = forked_with_a_picture_stated_at(None);
        assert!(!methods(&calls).contains(&"getAttachment"));
        assert_eq!(
            params_of(&calls, "updateGroup")["avatar"],
            format!("data:application/octet-stream;base64,{ORIGIN_AVATAR_BASE64}")
        );
    }

    #[test]
    fn an_origin_without_picture_or_link_gives_a_bare_pointer_back() {
        let (calls, _) = forked(vec![
            origin_without_link(),
            origin_without_avatar(),
            forked_group_created(),
            forked_group_link(),
            sent(),
        ]);
        let created = params_of(&calls, "updateGroup");
        assert_eq!(created["description"], "Forked from Climbing crew");
        assert!(created.get("avatar").is_none());
    }

    #[test]
    fn an_origin_that_cannot_be_read_still_gets_its_fork() {
        let (calls, _) = forked(vec![
            failed(),
            failed(),
            forked_group_created(),
            forked_group_link(),
            sent(),
        ]);
        let created = params_of(&calls, "updateGroup");
        assert_eq!(created["description"], "Forked from Climbing crew");
        assert!(created.get("avatar").is_none());
        assert_eq!(
            params_of(&calls, "send"),
            &json!({ "groupId": ORIGIN_GROUP_ID, "message": format!("Forked into (Bavaria trip) Climbing crew: {FORKED_INVITE_LINK}") })
        );
    }

    #[test]
    fn a_refused_group_is_reported_without_a_link() {
        let (calls, record) = forked(vec![
            origin_without_link(),
            origin_without_avatar(),
            failed(),
            sent(),
        ]);
        assert_eq!(
            calls.last().unwrap(),
            &(
                "send".to_owned(),
                json!({ "groupId": ORIGIN_GROUP_ID, "message": "The fork into (Bavaria trip) Climbing crew failed." })
            )
        );
        assert!(record.open_forks().is_empty());
    }

    #[test]
    fn a_link_that_cannot_be_read_is_reported_without_a_link() {
        let (calls, _) = forked(vec![
            origin_without_link(),
            origin_without_avatar(),
            forked_group_created(),
            failed(),
            sent(),
        ]);
        assert_eq!(
            methods(&calls),
            [
                "listGroups",
                "getAvatar",
                "updateGroup",
                "listGroups",
                "send"
            ]
        );
        assert!(
            !params_of(&calls, "send")["message"]
                .as_str()
                .unwrap()
                .contains("https://")
        );
    }

    fn listed(record: ForkRecord, groups: Vec<Value>) -> Vec<(String, Value)> {
        let script = vec![Line::Result(Value::Array(groups)), sent()];
        let (mut omni, fake) = omni_with(record, settings(), script);
        omni.list(&group_id(ORIGIN_GROUP_ID), NOW).unwrap();
        fake.calls(omni.daemon)
    }

    #[test]
    fn list_names_only_the_open_forks_of_the_asking_group_by_name() {
        let mut record = empty_record();
        for fork in [
            "invented-train-fork-id",
            FORKED_GROUP_ID,
            "invented-linkless-fork-id",
            "invented-closed-fork-id",
            "invented-left-fork-id",
        ] {
            record.add(&group_id(fork), &group_id(ORIGIN_GROUP_ID), NOW);
        }
        record.renew(
            &group_id(FORKED_GROUP_ID),
            NOW - 3 * HOURS_PER_DAY * SECONDS_PER_HOUR,
        );
        record.renew(
            &group_id("invented-linkless-fork-id"),
            NOW - 5 * SECONDS_PER_HOUR,
        );
        record.mark_closed(&group_id("invented-closed-fork-id"));
        record.add(
            &group_id("invented-running-fork-id"),
            &group_id("invented-running-club-id"),
            NOW,
        );
        let train_link = "https://signal.group/#invented-train-invite-link";
        let calls = listed(
            record,
            vec![
                listed_group(
                    "invented-train-fork-id",
                    "(Train tickets) Climbing crew",
                    Some(train_link),
                    true,
                ),
                listed_group(
                    FORKED_GROUP_ID,
                    "(Bavaria trip) Climbing crew",
                    Some(FORKED_INVITE_LINK),
                    true,
                ),
                listed_group(
                    "invented-linkless-fork-id",
                    "(Gear list) Climbing crew",
                    None,
                    true,
                ),
                listed_group(
                    "invented-closed-fork-id",
                    "(Closed) Climbing crew",
                    None,
                    true,
                ),
                listed_group("invented-left-fork-id", "(Left) Climbing crew", None, false),
                listed_group(
                    "invented-running-fork-id",
                    "(Race) Running club",
                    None,
                    true,
                ),
                listed_group(
                    ORIGIN_GROUP_ID,
                    "Climbing crew",
                    Some(ORIGIN_INVITE_LINK),
                    true,
                ),
            ],
        );
        assert_eq!(
            calls,
            [
                ("listGroups".to_owned(), json!({})),
                (
                    "send".to_owned(),
                    json!({ "groupId": ORIGIN_GROUP_ID, "message": format!(
                        "(Bavaria trip) Climbing crew, last active 3 days ago: {FORKED_INVITE_LINK}\n(Gear list) Climbing crew, last active 5 hours ago\n(Train tickets) Climbing crew, active in the last hour: {train_link}"
                    ) })
                ),
            ]
        );
    }

    #[test]
    fn the_last_activity_is_told_in_whole_hours_then_whole_days() {
        let minute = 60;
        let hour = SECONDS_PER_HOUR;
        let day = HOURS_PER_DAY * hour;
        for (quiet_for, told) in [
            (0, "active in the last hour"),
            (59 * minute, "active in the last hour"),
            (hour, "last active 1 hour ago"),
            (2 * hour, "last active 2 hours ago"),
            (day - minute, "last active 23 hours ago"),
            (day, "last active 1 day ago"),
            (2 * day - minute, "last active 1 day ago"),
            (12 * day, "last active 12 days ago"),
        ] {
            assert_eq!(last_active(Duration::from_secs(quiet_for)), told);
        }
    }

    #[test]
    fn list_without_open_forks_says_so() {
        let calls = listed(
            empty_record(),
            vec![listed_group(ORIGIN_GROUP_ID, "Climbing crew", None, true)],
        );
        assert_eq!(
            params_of(&calls, "send"),
            &json!({ "groupId": ORIGIN_GROUP_ID, "message": NO_OPEN_FORKS })
        );
    }
}
