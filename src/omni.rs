mod closing;
mod fork;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use uuid::Uuid;

use crate::command::{Command, Envelope, Request};
use crate::daemon::Daemon;
use crate::fork_record::ForkRecord;

const MESSAGE_WAIT: Duration = Duration::from_secs(60);

const PROFILE_NAME: &str = "OMNI";
const PROFILE_PICTURE: &[u8] = include_bytes!("../assets/omni-avatar.png");

const HELP: &str = "OMNI commands:\n\
    @OMNI help - list these commands\n\
    @OMNI fork [topic] - open a new group about the topic, named (topic) and this group's name\n\
    @OMNI fork [topic] description \"[text]\" - the same, with the text as the new group's description (popisek works too)\n\
    @OMNI list - list the open forks of this group with their links";

const FORK_NEEDS_TOPIC: &str = "A fork needs a topic: @OMNI fork [topic]";

const NESTED_FORK_REFUSAL: &str =
    "This group is already a fork. Fork from the original group instead.";

#[derive(Debug)]
pub struct Settings {
    pub account: Uuid,
    pub allow_nested_forks: bool,
    pub close_idle_forks: bool,
    pub fork_pictures: bool,
}

#[derive(Debug)]
pub struct Omni {
    daemon: Daemon,
    record: ForkRecord,
    settings: Settings,
}

impl Omni {
    pub fn new(daemon: Daemon, record: ForkRecord, settings: Settings) -> Self {
        Self {
            daemon,
            record,
            settings,
        }
    }

    pub fn run(mut self) -> Result<()> {
        if let Err(error) = self.daemon.update_profile(PROFILE_NAME, PROFILE_PICTURE) {
            eprintln!("setting the profile failed: {error:#}");
        }
        let mut last_check = None;
        loop {
            let now = unix_now();
            if closing::check_due(last_check, now) {
                last_check = Some(now);
                if let Err(error) = self.close_finished_forks(now) {
                    eprintln!("checking the forks failed: {error:#}");
                }
            }
            if let Some(envelope) = self.daemon.next_envelope_within(MESSAGE_WAIT)? {
                self.receive(envelope);
            }
        }
    }

    fn receive(&mut self, envelope: Envelope) {
        let now = unix_now();
        if let Some(group_id) = envelope.group_id() {
            self.record.renew(group_id, now);
        }
        if let Some(request) = Request::addressed_to(self.settings.account, envelope)
            && let Err(error) = self.answer(&request, now)
        {
            eprintln!("answering a command failed: {error:#}");
        }
    }

    fn answer(&mut self, request: &Request, now: u64) -> Result<()> {
        let group_id = &request.group_id;
        match &request.command {
            Command::Help => self.daemon.send_to_group(group_id, HELP),
            Command::Unknown { word } => self
                .daemon
                .send_to_group(group_id, &format!("{word} is not a command.\n\n{HELP}")),
            Command::ForkWithoutTopic => self.daemon.send_to_group(group_id, FORK_NEEDS_TOPIC),
            Command::Fork(_)
                if self.record.is_fork(group_id) && !self.settings.allow_nested_forks =>
            {
                self.daemon.send_to_group(group_id, NESTED_FORK_REFUSAL)
            }
            Command::Fork(wanted) => self.fork(request, wanted, now),
            Command::List => self.list(group_id),
        }
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since_epoch| since_epoch.as_secs())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::command::WantedFork;
    use crate::fixture::{
        Line, MEMBER, NOW, ORIGIN_GROUP_ID, empty_record, envelope, failed, fork_record_file,
        forked_group_created, forked_group_link, group_id, group_message, methods, omni_with,
        request, sent, settings,
    };

    const GRANDPARENT_GROUP_ID: &str = "invented-grandparent-group-id";

    fn answered_in(
        record: ForkRecord,
        settings: Settings,
        command: Command,
        script: Vec<Line>,
    ) -> (Vec<(String, Value)>, ForkRecord) {
        let (mut omni, fake) = omni_with(record, settings, script);
        omni.answer(&request(command), NOW).unwrap();
        (fake.calls(omni.daemon), omni.record)
    }

    fn answered(command: Command) -> Vec<(String, Value)> {
        answered_in(empty_record(), settings(), command, vec![sent()]).0
    }

    fn train_tickets() -> Command {
        Command::Fork(WantedFork {
            topic: "Train tickets".to_owned(),
            description: None,
        })
    }

    fn record_where_this_group_is_a_fork() -> ForkRecord {
        let mut record = empty_record();
        record.add(
            &group_id(ORIGIN_GROUP_ID),
            &group_id(GRANDPARENT_GROUP_ID),
            NOW,
        );
        record
    }

    fn refused() -> Vec<(String, Value)> {
        vec![(
            "send".to_owned(),
            json!({ "groupId": ORIGIN_GROUP_ID, "message": NESTED_FORK_REFUSAL }),
        )]
    }

    fn fork_created() -> Vec<Line> {
        vec![
            failed(),
            failed(),
            forked_group_created(),
            forked_group_link(),
            sent(),
        ]
    }

    #[test]
    fn help_is_answered_in_the_same_group() {
        assert_eq!(
            answered(Command::Help),
            [(
                "send".to_owned(),
                json!({ "groupId": ORIGIN_GROUP_ID, "message": HELP })
            )]
        );
    }

    #[test]
    fn help_lists_every_command() {
        assert!(HELP.contains("@OMNI help - "));
        assert!(HELP.contains("@OMNI fork [topic] - "));
        assert!(HELP.contains("@OMNI fork [topic] description \"[text]\" - "));
        assert!(HELP.contains("popisek"));
        assert!(HELP.contains("@OMNI list - "));
    }

    #[test]
    fn an_unknown_command_is_named_before_the_help() {
        let calls = answered(Command::Unknown {
            word: "dance".to_owned(),
        });
        assert_eq!(
            calls,
            [(
                "send".to_owned(),
                json!({ "groupId": ORIGIN_GROUP_ID, "message": format!("dance is not a command.\n\n{HELP}") })
            )]
        );
    }

    #[test]
    fn fork_without_a_topic_creates_no_group() {
        assert_eq!(
            answered(Command::ForkWithoutTopic),
            [(
                "send".to_owned(),
                json!({ "groupId": ORIGIN_GROUP_ID, "message": "A fork needs a topic: @OMNI fork [topic]" })
            )]
        );
    }

    #[test]
    fn forking_a_fork_is_refused_with_no_other_call() {
        let (calls, record) = answered_in(
            record_where_this_group_is_a_fork(),
            settings(),
            train_tickets(),
            vec![sent()],
        );
        assert_eq!(calls, refused());
        assert_eq!(record.open_forks(), [(group_id(ORIGIN_GROUP_ID), NOW)]);
    }

    #[test]
    fn a_closed_fork_is_still_refused_after_a_restart() {
        let path = fork_record_file();
        let mut record = ForkRecord::load(&path).unwrap();
        record.add(
            &group_id(ORIGIN_GROUP_ID),
            &group_id(GRANDPARENT_GROUP_ID),
            NOW,
        );
        record.mark_closed(&group_id(ORIGIN_GROUP_ID));
        let restarted = ForkRecord::load(&path).unwrap();
        let (calls, _) = answered_in(restarted, settings(), train_tickets(), vec![sent()]);
        assert_eq!(calls, refused());
    }

    #[test]
    fn a_fork_is_forked_when_allowed_and_an_unrecorded_group_always() {
        let nested_allowed = Settings {
            allow_nested_forks: true,
            ..settings()
        };
        for (record, settings) in [
            (record_where_this_group_is_a_fork(), nested_allowed),
            (empty_record(), settings()),
        ] {
            let (calls, _) = answered_in(record, settings, train_tickets(), fork_created());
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
        }
    }

    #[test]
    fn list_is_answered_from_one_group_listing() {
        let script = vec![Line::Result(json!([])), sent()];
        let (calls, _) = answered_in(empty_record(), settings(), Command::List, script);
        assert_eq!(methods(&calls), ["listGroups", "send"]);
    }

    #[test]
    fn a_message_in_a_recorded_fork_renews_it() {
        let (mut omni, _fake) = omni_with(record_where_this_group_is_a_fork(), settings(), vec![]);
        omni.receive(envelope(&group_message(MEMBER, "see you there", &[])));
        assert!(omni.record.open_forks()[0].1 > NOW);
    }
}
