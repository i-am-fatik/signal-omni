use std::io::{BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{fs, process};

use serde_json::{Value, json};
use uuid::{Uuid, uuid};

use crate::command::{Command, Envelope, Request};
use crate::daemon::{Daemon, GroupId};
use crate::fork_record::ForkRecord;
use crate::omni::{Omni, Settings};

pub const NOW: u64 = 1_700_000_000;
pub const OMNI: Uuid = uuid!("00000000-0000-4000-8000-00000000a001");
pub const MEMBER: Uuid = uuid!("00000000-0000-4000-8000-00000000b002");
pub const OTHER_MEMBER: Uuid = uuid!("00000000-0000-4000-8000-00000000c003");
pub const ORIGIN_GROUP_ID: &str = "invented-origin-group-id";
pub const FORKED_GROUP_ID: &str = "invented-forked-group-id";
pub const FORKED_INVITE_LINK: &str = "https://signal.group/#invented-forked-invite-link";
pub const ORIGIN_INVITE_LINK: &str = "https://signal.group/#invented-origin-invite-link";
pub const ORIGIN_AVATAR_BASE64: &str = "aW52ZW50ZWQgcGljdHVyZQ==";
pub const ATTACHMENT_ID: &str = "invented-attachment-id.jpg";
pub const ATTACHED_PICTURE_BASE64: &str = "aW52ZW50ZWQgYXR0YWNoZWQgcGljdHVyZQ==";

#[derive(Debug)]
pub enum Line {
    Result(Value),
    Error(Value),
    Notification(Value),
}

#[derive(Debug)]
pub struct FakeDaemon {
    peer: UnixStream,
}

pub fn direct_message(source: Uuid, text: &str, mentions: &[(Uuid, usize)]) -> Value {
    let mentions: Vec<Value> = mentions
        .iter()
        .map(|(uuid, start)| {
            json!({ "name": uuid.to_string(), "number": null, "uuid": uuid.to_string(), "start": start, "length": 1 })
        })
        .collect();
    json!({
        "jsonrpc": "2.0",
        "method": "receive",
        "params": { "envelope": {
            "source": source.to_string(),
            "sourceNumber": null,
            "sourceUuid": source.to_string(),
            "sourceName": "Invented Member",
            "sourceDevice": 1,
            "timestamp": 1_700_000_000_000_u64,
            "serverReceivedTimestamp": 1_700_000_000_100_u64,
            "serverDeliveredTimestamp": 1_700_000_000_200_u64,
            "dataMessage": {
                "timestamp": 1_700_000_000_000_u64,
                "message": text,
                "expiresInSeconds": 0,
                "viewOnce": false,
                "mentions": mentions,
                "attachments": [],
                "contacts": []
            }
        } }
    })
}

pub fn group_message(source: Uuid, text: &str, mentions: &[(Uuid, usize)]) -> Value {
    let mut notification = direct_message(source, text, mentions);
    notification["params"]["envelope"]["dataMessage"]["groupInfo"] = json!({
        "groupId": ORIGIN_GROUP_ID,
        "groupName": "Climbing crew",
        "revision": 3,
        "type": "DELIVER"
    });
    notification
}

pub fn with_picture(mut notification: Value) -> Value {
    notification["params"]["envelope"]["dataMessage"]["attachments"] = json!([{
        "contentType": "image/jpeg",
        "filename": null,
        "id": ATTACHMENT_ID,
        "size": 25,
        "width": 64,
        "height": 64,
        "caption": null,
        "uploadTimestamp": 1_700_000_000_000_u64
    }]);
    notification
}

pub fn envelope(notification: &Value) -> Envelope {
    serde_json::from_value(notification["params"]["envelope"].clone()).unwrap()
}

pub fn group_id(id: &str) -> GroupId {
    serde_json::from_value(json!(id)).unwrap()
}

pub fn request(command: Command) -> Request {
    Request {
        group_id: group_id(ORIGIN_GROUP_ID),
        group_name: "Climbing crew".to_owned(),
        requester: MEMBER,
        command,
        picture: None,
    }
}

pub fn settings() -> Settings {
    Settings {
        account: OMNI,
        allow_nested_forks: false,
        close_idle_forks: false,
        fork_pictures: false,
    }
}

pub fn empty_record() -> ForkRecord {
    ForkRecord::load(&fork_record_file()).unwrap()
}

pub fn omni_with(record: ForkRecord, settings: Settings, script: Vec<Line>) -> (Omni, FakeDaemon) {
    let (daemon, fake) = fake_daemon(script);
    (Omni::new(daemon, record, settings), fake)
}

pub fn listed_group(id: &str, name: &str, invite_link: Option<&str>, is_member: bool) -> Value {
    json!({ "id": id, "name": name, "groupInviteLink": invite_link, "isMember": is_member, "members": [] })
}

pub fn forked_group_created() -> Line {
    Line::Result(json!({ "groupId": FORKED_GROUP_ID, "timestamp": 1, "results": [] }))
}

pub fn forked_group_link() -> Line {
    Line::Result(json!([listed_group(
        FORKED_GROUP_ID,
        "(Bavaria trip) Climbing crew",
        Some(FORKED_INVITE_LINK),
        true
    )]))
}

pub fn fork_record_file() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/test-fork-records");
    fs::create_dir_all(&folder).unwrap();
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    folder.join(format!("{}-{number}.json", process::id()))
}

pub fn sent() -> Line {
    Line::Result(json!({ "timestamp": 1 }))
}

pub fn failed() -> Line {
    Line::Error(json!({ "code": -1, "message": "invented failure" }))
}

pub fn fake_daemon(script: Vec<Line>) -> (Daemon, FakeDaemon) {
    let (client, mut peer) = UnixStream::pair().unwrap();
    let mut response_id = 0;
    for line in script {
        let message = match line {
            Line::Notification(notification) => notification,
            Line::Result(result) => {
                response_id += 1;
                json!({ "jsonrpc": "2.0", "id": response_id, "result": result })
            }
            Line::Error(error) => {
                response_id += 1;
                json!({ "jsonrpc": "2.0", "id": response_id, "error": error })
            }
        };
        peer.write_all(format!("{message}\n").as_bytes()).unwrap();
    }
    peer.shutdown(Shutdown::Write).unwrap();
    (Daemon::new(client).unwrap(), FakeDaemon { peer })
}

impl FakeDaemon {
    pub fn calls(self, daemon: Daemon) -> Vec<(String, Value)> {
        drop(daemon);
        BufReader::new(self.peer)
            .lines()
            .map(|line| {
                let mut request: Value = serde_json::from_str(&line.unwrap()).unwrap();
                (
                    request["method"].as_str().unwrap().to_owned(),
                    request["params"].take(),
                )
            })
            .collect()
    }
}

pub fn methods(calls: &[(String, Value)]) -> Vec<&str> {
    calls.iter().map(|(method, _)| method.as_str()).collect()
}

pub fn params_of<'a>(calls: &'a [(String, Value)], method: &str) -> &'a Value {
    calls
        .iter()
        .find(|(called, _)| called == method)
        .map(|(_, params)| params)
        .unwrap()
}
