use anyhow::Result;

use crate::command::Request;
use crate::daemon::{Daemon, Group};
use crate::forks::Forks;

const GROUP_NAME_MAX_CHARS: usize = 32;
const NO_OPEN_FORKS: &str = "This group has no open forks.";

pub fn run(
    daemon: &mut Daemon,
    forks: &mut Forks,
    request: &Request,
    topic: &str,
    now: u64,
) -> Result<()> {
    let name = name(topic, &request.group_name);
    let announcement = match open_group(daemon, forks, &name, request, now) {
        Ok(link) => format!("Forked into {name}: {link}"),
        Err(error) => {
            eprintln!("fork into {name} failed: {error:#}");
            format!("The fork into {name} failed.")
        }
    };
    daemon.send_to_group(&request.group_id, &announcement)
}

pub fn list(daemon: &mut Daemon, forks: &Forks, origin_id: &str) -> Result<()> {
    let mut open_forks: Vec<Group> = daemon
        .groups()?
        .into_iter()
        .filter(|group| group.is_member && forks.is_open_fork_of(&group.id, origin_id))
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
    daemon.send_to_group(origin_id, &reply)
}

fn open_group(
    daemon: &mut Daemon,
    forks: &mut Forks,
    name: &str,
    request: &Request,
    now: u64,
) -> Result<String> {
    let origin_link = daemon.invite_link(&request.group_id).ok();
    let origin_avatar = daemon.group_avatar(&request.group_id).ok();
    let description = description(&request.group_name, origin_link.as_deref());
    let group_id = daemon.create_open_group(
        name,
        request.requester,
        &description,
        origin_avatar.as_deref(),
    )?;
    forks.record(&group_id, &request.group_id, now);
    daemon.invite_link(&group_id)
}

fn name(topic: &str, origin: &str) -> String {
    let topic = format!("({topic})");
    let room_for_origin = GROUP_NAME_MAX_CHARS.saturating_sub(topic.chars().count() + 1);
    let origin: String = origin.chars().take(room_for_origin).collect();
    format!("{topic} {origin}").trim_end().to_owned()
}

fn description(origin: &str, origin_link: Option<&str>) -> String {
    match origin_link {
        Some(link) => format!("Forked from {origin}: {link}"),
        None => format!("Forked from {origin}"),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::{Value, json};

    use super::*;
    use crate::command::Command;
    use crate::fixture::{
        FORKED_GROUP_ID, FORKED_INVITE_LINK, Line, MEMBER, ORIGIN_AVATAR_BASE64, ORIGIN_GROUP_ID,
        ORIGIN_INVITE_LINK, fake_daemon, forks_file, methods, request, sent,
    };

    const NOW: u64 = 1_700_000_000;

    fn fork_request() -> Request {
        request(Command::Fork {
            topic: "Bavaria trip".to_owned(),
        })
    }

    fn forked(script: Vec<Line>) -> (Vec<(String, Value)>, Forks) {
        let mut forks = Forks::load(forks_file()).unwrap();
        let (mut daemon, fake) = fake_daemon(script);
        run(
            &mut daemon,
            &mut forks,
            &fork_request(),
            "Bavaria trip",
            NOW,
        )
        .unwrap();
        (fake.calls(daemon), forks)
    }

    fn origin_without_link() -> Line {
        Line::Result(json!([{ "id": ORIGIN_GROUP_ID, "groupInviteLink": null }]))
    }

    fn origin_without_avatar() -> Line {
        Line::Error(json!({ "code": -1, "message": "Could not find avatar" }))
    }

    fn forked_group_created() -> Line {
        Line::Result(json!({ "groupId": FORKED_GROUP_ID, "timestamp": 1, "results": [] }))
    }

    fn forked_group_link() -> Line {
        Line::Result(json!([{ "id": FORKED_GROUP_ID, "groupInviteLink": FORKED_INVITE_LINK }]))
    }

    fn invented_failure() -> Line {
        Line::Error(json!({ "code": -32603, "message": "invented failure" }))
    }

    #[test]
    fn group_is_named_from_topic_and_origin() {
        assert_eq!(
            name("Bavaria trip", "Climbing crew"),
            "(Bavaria trip) Climbing crew"
        );
    }

    #[test]
    fn a_long_origin_is_shortened_and_the_topic_kept_whole() {
        let name = name("Bavaria trip", "The Saturday morning climbing crew");
        assert_eq!(name, "(Bavaria trip) The Saturday morn");
        assert_eq!(name.chars().count(), GROUP_NAME_MAX_CHARS);
    }

    #[test]
    fn a_topic_longer_than_the_limit_drops_the_origin() {
        let topic = "a topic far too long for any Signal group name";
        assert_eq!(name(topic, "Climbing crew"), format!("({topic})"));
    }

    #[test]
    fn fork_reads_the_origin_creates_an_open_group_then_posts_its_link_to_the_origin() {
        let (calls, forks) = forked(vec![
            Line::Result(json!([{ "id": ORIGIN_GROUP_ID, "groupInviteLink": ORIGIN_INVITE_LINK }])),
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
        assert_eq!(forks.open_forks(), [(FORKED_GROUP_ID.to_owned(), NOW)]);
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
        let created = &calls[2];
        assert_eq!(created.0, "updateGroup");
        assert_eq!(created.1["description"], "Forked from Climbing crew");
        assert!(created.1.get("avatar").is_none());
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
        assert_eq!(calls[2].1["description"], "Forked from Climbing crew");
        assert!(calls[2].1.get("avatar").is_none());
        assert_eq!(
            calls[4],
            (
                "send".to_owned(),
                json!({ "groupId": ORIGIN_GROUP_ID, "message": format!("Forked into (Bavaria trip) Climbing crew: {FORKED_INVITE_LINK}") })
            )
        );
    }

    #[test]
    fn a_refused_group_is_reported_without_a_link() {
        let (calls, forks) = forked(vec![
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
        assert!(forks.open_forks().is_empty());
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
        assert!(!calls[4].1["message"].as_str().unwrap().contains("https://"));
    }

    fn listed_group(id: &str, name: &str, link: Option<&str>, is_member: bool) -> Value {
        json!({ "id": id, "name": name, "groupInviteLink": link, "isMember": is_member, "members": [] })
    }

    fn listed(forks: &Forks, groups: Vec<Value>) -> Vec<(String, Value)> {
        let (mut daemon, fake) = fake_daemon(vec![Line::Result(Value::Array(groups)), sent()]);
        list(&mut daemon, forks, ORIGIN_GROUP_ID).unwrap();
        fake.calls(daemon)
    }

    #[test]
    fn list_names_only_the_open_forks_of_the_asking_group_by_name() {
        let path = forks_file();
        fs::write(&path, r#"{"invented-earlier-fork-id": 100}"#).unwrap();
        let mut forks = Forks::load(path).unwrap();
        for fork_id in [
            "invented-train-fork-id",
            FORKED_GROUP_ID,
            "invented-linkless-fork-id",
            "invented-closed-fork-id",
            "invented-left-fork-id",
        ] {
            forks.record(fork_id, ORIGIN_GROUP_ID, NOW);
        }
        forks.mark_closed("invented-closed-fork-id");
        forks.record("invented-running-fork-id", "invented-running-club-id", NOW);
        let train_link = "https://signal.group/#invented-train-invite-link";
        let calls = listed(
            &forks,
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
        let forks = Forks::load(forks_file()).unwrap();
        let calls = listed(
            &forks,
            vec![listed_group(ORIGIN_GROUP_ID, "Climbing crew", None, true)],
        );
        assert_eq!(
            calls[1],
            (
                "send".to_owned(),
                json!({ "groupId": ORIGIN_GROUP_ID, "message": NO_OPEN_FORKS })
            )
        );
    }
}
