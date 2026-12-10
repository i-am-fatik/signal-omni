use std::collections::VecDeque;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::mem;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::de::{DeserializeOwned, IgnoredAny};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::command::{Attachment, Envelope};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GroupId(String);

#[derive(Debug)]
pub struct Daemon {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    partial_line: Vec<u8>,
    last_request_id: u64,
    received: VecDeque<Envelope>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    pub id: GroupId,
    pub name: Option<String>,
    #[serde(rename = "groupInviteLink")]
    pub invite_link: Option<String>,
    pub is_member: bool,
    pub members: Vec<Member>,
}

#[derive(Debug, Deserialize)]
pub struct Member {
    pub uuid: Option<Uuid>,
}

#[derive(Debug)]
pub struct NewGroup<'a> {
    pub name: &'a str,
    pub description: &'a str,
    pub avatar: Option<&'a str>,
    pub owner: Uuid,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreatedGroup {
    group_id: GroupId,
}

#[derive(Deserialize)]
struct FileData {
    data: String,
}

#[derive(Deserialize)]
struct ReceiveParams {
    envelope: Envelope,
}

impl FileData {
    fn into_data_uri(self) -> String {
        format!("data:application/octet-stream;base64,{}", self.data)
    }
}

impl Daemon {
    pub fn connect(socket: &Path) -> Result<Self> {
        let stream = UnixStream::connect(socket)
            .with_context(|| format!("no signal-cli daemon listening at {}", socket.display()))?;
        Self::new(stream)
    }

    pub fn new(stream: UnixStream) -> Result<Self> {
        Ok(Self {
            reader: BufReader::new(stream.try_clone()?),
            writer: stream,
            partial_line: Vec::new(),
            last_request_id: 0,
            received: VecDeque::new(),
        })
    }

    pub fn next_envelope_within(&mut self, wait: Duration) -> Result<Option<Envelope>> {
        if self.received.is_empty() {
            self.reader.get_ref().set_read_timeout(Some(wait))?;
            let message = self.read_message();
            self.reader.get_ref().set_read_timeout(None)?;
            if let Some(message) = message? {
                self.keep_if_received(message);
            }
        }
        Ok(self.received.pop_front())
    }

    pub fn update_profile(&mut self, name: &str, avatar_png: &[u8]) -> Result<()> {
        let avatar = format!("data:image/png;base64,{}", STANDARD.encode(avatar_png));
        self.call(
            "updateProfile",
            &json!({ "givenName": name, "avatar": avatar }),
        )
    }

    pub fn send_to_group(&mut self, group_id: &GroupId, text: &str) -> Result<()> {
        self.call("send", &json!({ "groupId": group_id, "message": text }))
    }

    pub fn create_open_group(&mut self, new_group: &NewGroup) -> Result<GroupId> {
        let owner = [new_group.owner];
        let mut params = json!({
            "name": new_group.name,
            "description": new_group.description,
            "members": owner,
            "admin": owner,
            "link": "enabled"
        });
        if let Some(avatar) = new_group.avatar {
            params["avatar"] = avatar.into();
        }
        let created: CreatedGroup = self.ask("updateGroup", &params)?;
        Ok(created.group_id)
    }

    pub fn invite_link(&mut self, group_id: &GroupId) -> Result<String> {
        let listed: Vec<Group> = self.ask("listGroups", &json!({ "groupId": [group_id] }))?;
        listed
            .into_iter()
            .next()
            .and_then(|group| group.invite_link)
            .context("the group has no invite link")
    }

    pub fn group_avatar(&mut self, group_id: &GroupId) -> Result<String> {
        let avatar: FileData = self.ask("getAvatar", &json!({ "groupId": group_id }))?;
        Ok(avatar.into_data_uri())
    }

    pub fn picture(&mut self, group_id: &GroupId, picture: &Attachment) -> Result<String> {
        let file: FileData = self.ask(
            "getAttachment",
            &json!({ "id": picture.id, "groupId": group_id }),
        )?;
        Ok(file.into_data_uri())
    }

    pub fn groups(&mut self) -> Result<Vec<Group>> {
        self.ask("listGroups", &json!({}))
    }

    pub fn lock_out(&mut self, group_id: &GroupId, members: &[Uuid]) -> Result<()> {
        self.call(
            "updateGroup",
            &json!({ "groupId": group_id, "removeMember": members, "link": "disabled" }),
        )
    }

    pub fn leave_and_delete(&mut self, group_id: &GroupId) -> Result<()> {
        self.call("quitGroup", &json!({ "groupId": group_id, "delete": true }))
    }

    fn call(&mut self, method: &str, params: &Value) -> Result<()> {
        self.ask::<IgnoredAny>(method, params)?;
        Ok(())
    }

    fn ask<T: DeserializeOwned>(&mut self, method: &str, params: &Value) -> Result<T> {
        self.last_request_id += 1;
        let id = self.last_request_id;
        let request = json!({ "jsonrpc": "2.0", "method": method, "params": params, "id": id });
        self.writer.write_all(format!("{request}\n").as_bytes())?;
        loop {
            let Some(mut message) = self.read_message()? else {
                continue;
            };
            if message["id"] != id {
                self.keep_if_received(message);
                continue;
            }
            if let Some(error) = message.get("error") {
                bail!("{method} failed: {error}");
            }
            return serde_json::from_value(message["result"].take())
                .with_context(|| format!("{method} answered in an unknown shape"));
        }
    }

    fn read_message(&mut self) -> Result<Option<Value>> {
        match self.reader.read_until(b'\n', &mut self.partial_line) {
            Ok(0) => bail!("signal-cli closed the socket"),
            Ok(_) => {}
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        }
        let line = mem::take(&mut self.partial_line);
        Ok(Some(
            serde_json::from_slice(&line).context("signal-cli sent a line that is not JSON")?,
        ))
    }

    fn keep_if_received(&mut self, mut message: Value) {
        if message["method"] != "receive" {
            return;
        }
        match serde_json::from_value::<ReceiveParams>(message["params"].take()) {
            Ok(params) => self.received.push_back(params.envelope),
            Err(error) => eprintln!(
                "skipping a received message signal-cli sent in an unknown shape: {error}"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    use serde_json::json;

    use super::Daemon;
    use crate::command::{Command, Request, WantedFork};
    use crate::fixture::{Line, MEMBER, OMNI, failed, fake_daemon, group_id, group_message, sent};

    const SHORT_WAIT: Duration = Duration::from_millis(50);

    #[test]
    fn a_message_received_while_a_call_waits_is_kept_for_later() {
        let (mut daemon, _fake) = fake_daemon(vec![
            Line::Notification(group_message(
                MEMBER,
                "\u{fffc} fork Bavaria trip",
                &[(OMNI, 0)],
            )),
            sent(),
        ]);
        daemon
            .send_to_group(&group_id("invented-group-id"), "hello")
            .unwrap();
        let envelope = daemon.next_envelope_within(SHORT_WAIT).unwrap().unwrap();
        let request = Request::addressed_to(OMNI, envelope).unwrap();
        assert_eq!(
            request.command,
            Command::Fork(WantedFork {
                topic: "Bavaria trip".to_owned(),
                description: None
            })
        );
    }

    #[test]
    fn the_profile_picture_is_sent_as_a_png_data_uri() {
        let (mut daemon, fake) = fake_daemon(vec![Line::Result(json!({}))]);
        daemon.update_profile("OMNI", b"invented picture").unwrap();
        assert_eq!(
            fake.calls(daemon),
            [(
                "updateProfile".to_owned(),
                json!({ "givenName": "OMNI", "avatar": "data:image/png;base64,aW52ZW50ZWQgcGljdHVyZQ==" })
            )]
        );
    }

    #[test]
    fn a_refused_call_is_an_error() {
        let (mut daemon, _fake) = fake_daemon(vec![failed()]);
        assert!(
            daemon
                .send_to_group(&group_id("invented-group-id"), "hello")
                .is_err()
        );
    }

    #[test]
    fn a_silent_wait_returns_no_message() {
        let (client, _peer) = UnixStream::pair().unwrap();
        let mut daemon = Daemon::new(client).unwrap();
        assert!(daemon.next_envelope_within(SHORT_WAIT).unwrap().is_none());
    }

    #[test]
    fn a_line_split_by_the_wait_arrives_whole() {
        let (client, mut peer) = UnixStream::pair().unwrap();
        let mut daemon = Daemon::new(client).unwrap();
        let line = format!("{}\n", group_message(MEMBER, "\u{fffc} help", &[(OMNI, 0)]));
        let (first_half, second_half) = line.as_bytes().split_at(line.len() / 2);
        peer.write_all(first_half).unwrap();
        assert!(daemon.next_envelope_within(SHORT_WAIT).unwrap().is_none());
        peer.write_all(second_half).unwrap();
        let envelope = daemon.next_envelope_within(SHORT_WAIT).unwrap().unwrap();
        assert_eq!(
            Request::addressed_to(OMNI, envelope).unwrap().command,
            Command::Help
        );
    }
}
