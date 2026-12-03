use anyhow::Result;

use super::Omni;
use crate::command::Request;
use crate::daemon::{Group, GroupId, NewGroup};

const GROUP_NAME_MAX_CHARS: usize = 32;
const NO_OPEN_FORKS: &str = "This group has no open forks.";

impl Omni {
    pub fn fork(&mut self, request: &Request, topic: &str, now: u64) -> Result<()> {
        let name = fork_name(topic, &request.group_name);
        let announcement = match self.open_fork(&name, request, now) {
            Ok(link) => format!("Forked into {name}: {link}"),
            Err(error) => {
                eprintln!("fork into {name} failed: {error:#}");
                format!("The fork into {name} failed.")
            }
        };
        self.daemon.send_to_group(&request.group_id, &announcement)
    }

    pub fn list(&mut self, origin: &GroupId) -> Result<()> {
        let mut open_forks: Vec<Group> = self
            .daemon
            .groups()?
            .into_iter()
            .filter(|group| group.is_member && self.record.is_open_fork_of(&group.id, origin))
            .collect();
        open_forks.sort_by(|first, second| first.name.cmp(&second.name));
        let lines: Vec<String> = open_forks
            .into_iter()
            .map(|fork| {
                let name = fork.name.unwrap_or_default();
                match fork.invite_link {
                    Some(link) => format!("{name}: {link}"),
                    None => name,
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

    fn open_fork(&mut self, name: &str, request: &Request, now: u64) -> Result<String> {
        let origin = &request.group_id;
        let origin_link = self.daemon.invite_link(origin).ok();
        let origin_avatar = self.daemon.group_avatar(origin).ok();
        let fork = self.daemon.create_open_group(&NewGroup {
            name,
            description: &description(&request.group_name, origin_link.as_deref()),
            avatar: origin_avatar.as_deref(),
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

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::{Value, json};

    use super::*;
    use crate::command::Command;
    use crate::fixture::{
        FORKED_GROUP_ID, FORKED_INVITE_LINK, Line, MEMBER, NOW, ORIGIN_AVATAR_BASE64,
        ORIGIN_GROUP_ID, ORIGIN_INVITE_LINK, empty_record, fork_record_file, forked_group_created,
        forked_group_link, group_id, listed_group, methods, omni_with, params_of, request, sent,
        settings,
    };
    use crate::fork_record::ForkRecord;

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

    fn invented_failure() -> Line {
        Line::Error(json!({ "code": -32603, "message": "invented failure" }))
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
            invented_failure(),
            invented_failure(),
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
            invented_failure(),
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
            invented_failure(),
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
        omni.list(&group_id(ORIGIN_GROUP_ID)).unwrap();
        fake.calls(omni.daemon)
    }

    #[test]
    fn list_names_only_the_open_forks_of_the_asking_group_by_name() {
        let path = fork_record_file();
        fs::write(&path, r#"{"invented-earlier-fork-id": 100}"#).unwrap();
        let mut record = ForkRecord::load(&path).unwrap();
        for fork in [
            "invented-train-fork-id",
            FORKED_GROUP_ID,
            "invented-linkless-fork-id",
            "invented-closed-fork-id",
            "invented-left-fork-id",
        ] {
            record.add(&group_id(fork), &group_id(ORIGIN_GROUP_ID), NOW);
        }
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
                    "invented-earlier-fork-id",
                    "(Earlier) Climbing crew",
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
                        "(Bavaria trip) Climbing crew: {FORKED_INVITE_LINK}\n(Gear list) Climbing crew\n(Train tickets) Climbing crew: {train_link}"
                    ) })
                ),
            ]
        );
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
