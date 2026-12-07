use serde::Deserialize;
use uuid::Uuid;

use crate::daemon::GroupId;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Envelope {
    source_uuid: Option<Uuid>,
    data_message: Option<DataMessage>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DataMessage {
    message: Option<String>,
    #[serde(default)]
    mentions: Vec<Mention>,
    #[serde(default)]
    attachments: Vec<Attachment>,
    group_info: Option<GroupInfo>,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub id: String,
    pub content_type: String,
    pub size: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct Mention {
    uuid: Option<Uuid>,
    start: usize,
    length: usize,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GroupInfo {
    group_id: GroupId,
    group_name: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    pub group_id: GroupId,
    pub group_name: String,
    pub requester: Uuid,
    pub command: Command,
    pub picture: Option<Attachment>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Help,
    Fork { topic: String },
    ForkWithoutTopic,
    List,
    Unknown { word: String },
}

impl Envelope {
    pub fn group_id(&self) -> Option<&GroupId> {
        let group = self.data_message.as_ref()?.group_info.as_ref()?;
        Some(&group.group_id)
    }
}

impl Request {
    pub fn addressed_to(account: Uuid, envelope: Envelope) -> Option<Self> {
        let requester = envelope.source_uuid.filter(|source| *source != account)?;
        let message = envelope.data_message?;
        let group = message.group_info?;
        let mention = message
            .mentions
            .iter()
            .find(|mention| mention.uuid == Some(account))?;
        let text = message.message.as_deref().unwrap_or_default();
        Some(Self {
            group_id: group.group_id,
            group_name: group.group_name.unwrap_or_default(),
            requester,
            command: Command::parse(after_utf16_offset(text, mention.start + mention.length)),
            picture: message.attachments.into_iter().find(Attachment::is_picture),
        })
    }
}

impl Attachment {
    fn is_picture(&self) -> bool {
        self.content_type.starts_with("image/")
    }
}

impl Command {
    fn parse(text: &str) -> Self {
        let text = text.trim();
        let (word, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        let topic = rest.trim();
        match word.to_lowercase().as_str() {
            "" | "help" => Self::Help,
            "fork" if topic.is_empty() => Self::ForkWithoutTopic,
            "fork" => Self::Fork {
                topic: topic.to_owned(),
            },
            "list" => Self::List,
            _ => Self::Unknown {
                word: word.to_owned(),
            },
        }
    }
}

fn after_utf16_offset(text: &str, offset: usize) -> &str {
    let mut units = 0;
    for (index, character) in text.char_indices() {
        if units >= offset {
            return &text[index..];
        }
        units += character.len_utf16();
    }
    ""
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::fixture::{
        ATTACHMENT_ID, MEMBER, OMNI, OTHER_MEMBER, direct_message, envelope, group_message,
        with_picture,
    };

    fn request(text: &str, mentions: &[(Uuid, usize)]) -> Option<Request> {
        Request::addressed_to(OMNI, envelope(&group_message(MEMBER, text, mentions)))
    }

    #[test]
    fn mention_triggers_a_command() {
        let request = request("\u{fffc} help", &[(OMNI, 0)]).unwrap();
        assert_eq!(request.command, Command::Help);
        assert_eq!(request.requester, MEMBER);
        assert_eq!(request.group_name, "Climbing crew");
    }

    #[test]
    fn command_word_ignores_case() {
        assert_eq!(
            request("\u{fffc} Help", &[(OMNI, 0)]).unwrap().command,
            Command::Help
        );
    }

    #[test]
    fn plain_text_is_not_a_command() {
        assert_eq!(request("@OMNI help", &[]), None);
    }

    #[test]
    fn mentioning_someone_else_is_not_a_command() {
        assert_eq!(request("\u{fffc} help", &[(OTHER_MEMBER, 0)]), None);
    }

    #[test]
    fn the_service_never_answers_itself() {
        let own = envelope(&group_message(OMNI, "\u{fffc} help", &[(OMNI, 0)]));
        assert_eq!(Request::addressed_to(OMNI, own), None);
    }

    #[test]
    fn direct_conversations_are_ignored() {
        let direct = envelope(&direct_message(MEMBER, "\u{fffc} help", &[(OMNI, 0)]));
        assert_eq!(Request::addressed_to(OMNI, direct), None);
    }

    #[test]
    fn a_bare_mention_asks_for_help() {
        assert_eq!(
            request("\u{fffc}", &[(OMNI, 0)]).unwrap().command,
            Command::Help
        );
    }

    #[test]
    fn an_unknown_word_is_kept_for_the_reply() {
        let command = request("\u{fffc} dance", &[(OMNI, 0)]).unwrap().command;
        assert_eq!(
            command,
            Command::Unknown {
                word: "dance".to_owned()
            }
        );
    }

    #[test]
    fn fork_takes_the_whole_trimmed_topic() {
        let command = request("\u{fffc} fork   Bavaria trip  ", &[(OMNI, 0)])
            .unwrap()
            .command;
        assert_eq!(
            command,
            Command::Fork {
                topic: "Bavaria trip".to_owned()
            }
        );
    }

    #[test]
    fn list_is_a_command_in_any_case() {
        for text in ["\u{fffc} list", "\u{fffc} LIST"] {
            assert_eq!(request(text, &[(OMNI, 0)]).unwrap().command, Command::List);
        }
    }

    #[test]
    fn fork_without_a_topic_is_its_own_command() {
        let command = request("\u{fffc} fork  ", &[(OMNI, 0)]).unwrap().command;
        assert_eq!(command, Command::ForkWithoutTopic);
    }

    #[test]
    fn mention_offsets_count_utf16_units() {
        let command = request("\u{1f44b} \u{fffc} fork trip", &[(OMNI, 3)])
            .unwrap()
            .command;
        assert_eq!(
            command,
            Command::Fork {
                topic: "trip".to_owned()
            }
        );
    }

    fn forked_with(attachment: &Value) -> Request {
        let mut notification = group_message(MEMBER, "\u{fffc} fork trip", &[(OMNI, 0)]);
        notification["params"]["envelope"]["dataMessage"]["attachments"] = json!([attachment]);
        Request::addressed_to(OMNI, envelope(&notification)).unwrap()
    }

    #[test]
    fn an_attached_picture_comes_with_the_request() {
        let notification = with_picture(group_message(MEMBER, "\u{fffc} fork trip", &[(OMNI, 0)]));
        let request = Request::addressed_to(OMNI, envelope(&notification)).unwrap();
        assert_eq!(
            request.picture,
            Some(Attachment {
                id: ATTACHMENT_ID.to_owned(),
                content_type: "image/jpeg".to_owned(),
                size: Some(25)
            })
        );
    }

    #[test]
    fn an_attachment_that_is_not_a_picture_is_ignored() {
        let request =
            forked_with(&json!({ "id": "invented-notes.pdf", "contentType": "application/pdf" }));
        assert_eq!(request.picture, None);
    }
}
