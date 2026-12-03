use std::collections::VecDeque;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::mem;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::command::Envelope;

#[derive(Debug)]
pub struct Daemon {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    partial_line: Vec<u8>,
    last_request_id: u64,
    received: VecDeque<Envelope>,
}

#[derive(Deserialize)]
struct ReceiveParams {
    envelope: Envelope,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    pub id: String,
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

impl Daemon {
    pub fn new(socket: UnixStream) -> Result<Self> {
        Ok(Self {
            reader: BufReader::new(socket.try_clone()?),
            writer: socket,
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
        )?;
        Ok(())
    }

    pub fn send_to_group(&mut self, group_id: &str, text: &str) -> Result<()> {
        self.call("send", &json!({ "groupId": group_id, "message": text }))?;
        Ok(())
    }

    pub fn create_open_group(
        &mut self,
        name: &str,
        owner: Uuid,
        description: &str,
        avatar: Option<&str>,
    ) -> Result<String> {
        let owner = owner.to_string();
        let mut params = json!({ "name": name, "description": description, "members": [owner], "admin": [owner], "link": "enabled" });
        if let Some(avatar) = avatar {
            params["avatar"] = json!(avatar);
        }
        let created = self.call("updateGroup", &params)?;
        created["groupId"]
            .as_str()
            .map(str::to_owned)
            .context("updateGroup returned no groupId")
    }

    pub fn invite_link(&mut self, group_id: &str) -> Result<String> {
        let groups = self.call("listGroups", &json!({ "groupId": [group_id] }))?;
        groups[0]["groupInviteLink"]
            .as_str()
            .map(str::to_owned)
            .context("the group has no invite link")
    }

    pub fn group_avatar(&mut self, group_id: &str) -> Result<String> {
        let avatar = self.call("getAvatar", &json!({ "groupId": group_id }))?;
        avatar["data"]
            .as_str()
            .map(|base64| format!("data:application/octet-stream;base64,{base64}"))
            .context("getAvatar returned no data")
    }

    pub fn groups(&mut self) -> Result<Vec<Group>> {
        let groups = self.call("listGroups", &json!({}))?;
        serde_json::from_value(groups).context("listGroups returned groups in an unknown shape")
    }

    pub fn lock_out(&mut self, group_id: &str, members: &[Uuid]) -> Result<()> {
        self.call(
            "updateGroup",
            &json!({ "groupId": group_id, "removeMember": members, "link": "disabled" }),
        )?;
        Ok(())
    }

    pub fn leave_and_delete(&mut self, group_id: &str) -> Result<()> {
        self.call("quitGroup", &json!({ "groupId": group_id, "delete": true }))?;
        Ok(())
    }

    fn call(&mut self, method: &str, params: &Value) -> Result<Value> {
        self.last_request_id += 1;
        let id = self.last_request_id;
        let request = json!({ "jsonrpc": "2.0", "method": method, "params": params, "id": id });
        writeln!(self.writer, "{request}")?;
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
            return Ok(message["result"].take());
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
    use crate::command::{Command, Request};
    use crate::fixture::{Line, MEMBER, OMNI, fake_daemon, group_message, sent};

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
        daemon.send_to_group("invented-group-id", "hello").unwrap();
        let envelope = daemon.next_envelope_within(SHORT_WAIT).unwrap().unwrap();
        let request = Request::addressed_to(OMNI, envelope).unwrap();
        assert_eq!(
            request.command,
            Command::Fork {
                topic: "Bavaria trip".to_owned()
            }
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
        let (mut daemon, _fake) = fake_daemon(vec![Line::Error(
            json!({ "code": -1, "message": "invented refusal" }),
        )]);
        assert!(daemon.send_to_group("invented-group-id", "hello").is_err());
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
