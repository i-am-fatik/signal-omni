mod closing;
mod command;
mod daemon;
#[cfg(test)]
mod fixture;
mod fork;
mod forks;

use std::env::{self, VarError};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use uuid::Uuid;

use crate::command::{Command, Envelope, Request};
use crate::daemon::Daemon;
use crate::forks::Forks;

const MESSAGE_WAIT: Duration = Duration::from_secs(60);

const PROFILE_NAME: &str = "OMNI";
const PROFILE_PICTURE: &[u8] = include_bytes!("../assets/omni-avatar.png");

const NESTED_FORK_REFUSAL: &str =
    "This group is already a fork. Fork from the original group instead.";

const HELP: &str = "OMNI commands:\n\
    @OMNI help - list these commands\n\
    @OMNI fork [topic] - open a new group about the topic, named (topic) and this group's name\n\
    @OMNI list - list the open forks of this group with their links";

#[derive(Debug)]
struct Service {
    daemon: Daemon,
    forks: Forks,
    account: Uuid,
    allow_nested_forks: bool,
}

fn main() -> Result<()> {
    let account: Uuid = env::var("OMNI_ACCOUNT")
        .context("set OMNI_ACCOUNT to the service account's Account Key")?
        .parse()
        .context("OMNI_ACCOUNT is not an Account Key")?;
    let allow_nested_forks =
        switched_on(env::var("OMNI_ALLOW_NESTED_FORKS")).context("OMNI_ALLOW_NESTED_FORKS")?;
    let close_idle_forks =
        switched_on(env::var("OMNI_CLOSE_IDLE_FORKS")).context("OMNI_CLOSE_IDLE_FORKS")?;
    let socket = env::var_os("OMNI_SOCKET").map_or_else(default_socket, PathBuf::from);
    let forks = env::var_os("OMNI_FORKS")
        .map(PathBuf::from)
        .context("set OMNI_FORKS to the file that records the forks")
        .and_then(Forks::load)?;
    let connection = UnixStream::connect(&socket)
        .with_context(|| format!("no signal-cli daemon listening at {}", socket.display()))?;
    let mut service = Service {
        daemon: Daemon::new(connection)?,
        forks,
        account,
        allow_nested_forks,
    };
    if let Err(error) = service.daemon.update_profile(PROFILE_NAME, PROFILE_PICTURE) {
        eprintln!("setting the profile failed: {error:#}");
    }
    let mut last_check = None;
    loop {
        let now = unix_now();
        if closing::check_due(last_check, now) {
            last_check = Some(now);
            if let Err(error) = closing::close_finished_forks(
                &mut service.daemon,
                &mut service.forks,
                account,
                now,
                close_idle_forks,
            ) {
                eprintln!("checking the forks failed: {error:#}");
            }
        }
        if let Some(envelope) = service.daemon.next_envelope_within(MESSAGE_WAIT)? {
            service.receive(envelope);
        }
    }
}

fn switched_on(setting: Result<String, VarError>) -> Result<bool> {
    match setting {
        Ok(value) if value == "1" => Ok(true),
        Err(VarError::NotPresent) => Ok(false),
        _ => bail!("set it to 1 to turn it on, or leave it unset"),
    }
}

impl Service {
    fn receive(&mut self, envelope: Envelope) {
        let now = unix_now();
        if let Some(group_id) = envelope.group_id() {
            self.forks.renew(group_id, now);
        }
        if let Some(request) = Request::addressed_to(self.account, envelope)
            && let Err(error) = self.answer(&request, now)
        {
            eprintln!("answering a command failed: {error:#}");
        }
    }

    fn answer(&mut self, request: &Request, now: u64) -> Result<()> {
        let daemon = &mut self.daemon;
        let forks = &mut self.forks;
        let group = &request.group_id;
        match &request.command {
            Command::Help => daemon.send_to_group(group, HELP),
            Command::Unknown { word } => {
                daemon.send_to_group(group, &format!("{word} is not a command.\n\n{HELP}"))
            }
            Command::ForkWithoutTopic => {
                daemon.send_to_group(group, "A fork needs a topic: @OMNI fork [topic]")
            }
            Command::Fork { .. } if forks.is_fork(group) && !self.allow_nested_forks => {
                daemon.send_to_group(group, NESTED_FORK_REFUSAL)
            }
            Command::Fork { topic } => fork::run(daemon, forks, request, topic, now),
            Command::List => fork::list(daemon, forks, group),
        }
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since_epoch| since_epoch.as_secs())
}

fn default_socket() -> PathBuf {
    env::var_os("XDG_RUNTIME_DIR")
        .map_or_else(env::temp_dir, PathBuf::from)
        .join("signal-cli")
        .join("socket")
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::fixture::{
        FORKED_GROUP_ID, FORKED_INVITE_LINK, FakeDaemon, Line, MEMBER, OMNI, ORIGIN_GROUP_ID,
        envelope, fake_daemon, forks_file, group_message, methods, request, sent,
    };

    const NOW: u64 = 1_700_000_000;
    const GRANDPARENT_GROUP_ID: &str = "invented-grandparent-group-id";

    fn service(forks: Forks, allow_nested_forks: bool, script: Vec<Line>) -> (Service, FakeDaemon) {
        let (daemon, fake) = fake_daemon(script);
        let service = Service {
            daemon,
            forks,
            account: OMNI,
            allow_nested_forks,
        };
        (service, fake)
    }

    fn answered_in(
        forks: Forks,
        allow_nested_forks: bool,
        command: Command,
        script: Vec<Line>,
    ) -> (Vec<(String, Value)>, Forks) {
        let (mut service, fake) = service(forks, allow_nested_forks, script);
        service.answer(&request(command), NOW).unwrap();
        (fake.calls(service.daemon), service.forks)
    }

    fn answered(command: Command) -> Vec<(String, Value)> {
        answered_in(no_forks(), false, command, vec![sent()]).0
    }

    fn no_forks() -> Forks {
        Forks::load(forks_file()).unwrap()
    }

    fn train_tickets() -> Command {
        Command::Fork {
            topic: "Train tickets".to_owned(),
        }
    }

    fn forks_where_this_group_is_a_fork() -> Forks {
        let mut forks = no_forks();
        forks.record(ORIGIN_GROUP_ID, GRANDPARENT_GROUP_ID, NOW);
        forks
    }

    fn refused() -> Vec<(String, Value)> {
        vec![(
            "send".to_owned(),
            json!({ "groupId": ORIGIN_GROUP_ID, "message": NESTED_FORK_REFUSAL }),
        )]
    }

    fn fork_created() -> Vec<Line> {
        let unreadable = || Line::Error(json!({ "code": -1, "message": "invented failure" }));
        vec![
            unreadable(),
            unreadable(),
            Line::Result(json!({ "groupId": FORKED_GROUP_ID, "timestamp": 1, "results": [] })),
            Line::Result(json!([{ "id": FORKED_GROUP_ID, "groupInviteLink": FORKED_INVITE_LINK }])),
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
        let forks = forks_where_this_group_is_a_fork();
        let (calls, forks) = answered_in(forks, false, train_tickets(), vec![sent()]);
        assert_eq!(calls, refused());
        assert_eq!(forks.open_forks(), [(ORIGIN_GROUP_ID.to_owned(), NOW)]);
    }

    #[test]
    fn a_closed_fork_is_still_refused_after_a_restart() {
        let path = forks_file();
        let mut forks = Forks::load(path.clone()).unwrap();
        forks.record(ORIGIN_GROUP_ID, GRANDPARENT_GROUP_ID, NOW);
        forks.mark_closed(ORIGIN_GROUP_ID);
        let restarted = Forks::load(path).unwrap();
        let (calls, _) = answered_in(restarted, false, train_tickets(), vec![sent()]);
        assert_eq!(calls, refused());
    }

    #[test]
    fn a_fork_is_forked_when_allowed_and_an_unrecorded_group_always() {
        for (forks, allowed) in [
            (forks_where_this_group_is_a_fork(), true),
            (no_forks(), false),
        ] {
            let (calls, _) = answered_in(forks, allowed, train_tickets(), fork_created());
            assert_eq!(calls[2].0, "updateGroup");
        }
    }

    #[test]
    fn list_is_answered_from_one_group_listing() {
        let script = vec![Line::Result(json!([])), sent()];
        let (calls, _) = answered_in(no_forks(), false, Command::List, script);
        assert_eq!(methods(&calls), ["listGroups", "send"]);
    }

    #[test]
    fn a_switch_is_on_at_1_and_off_when_unset() {
        assert!(switched_on(Ok("1".to_owned())).unwrap());
        assert!(!switched_on(Err(VarError::NotPresent)).unwrap());
        assert!(switched_on(Ok("yes".to_owned())).is_err());
    }

    #[test]
    fn a_message_in_a_recorded_fork_renews_it() {
        let (mut service, _fake) = service(forks_where_this_group_is_a_fork(), false, vec![]);
        service.receive(envelope(&group_message(MEMBER, "see you there", &[])));
        assert!(service.forks.open_forks()[0].1 > NOW);
    }
}
