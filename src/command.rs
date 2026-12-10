use std::iter;

use serde::Deserialize;
use uuid::Uuid;

use crate::daemon::GroupId;

const DESCRIPTION_WORDS: [&str; 2] = ["description", "popisek"];
const QUOTES: [char; 6] = ['"', '“', '”', '„', '«', '»'];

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
    Fork(WantedFork),
    ForkWithoutTopic,
    List,
    Unknown { word: String },
}

#[derive(Debug, PartialEq, Eq)]
pub struct WantedFork {
    pub topic: String,
    pub description: Option<String>,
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
        match word.to_lowercase().as_str() {
            "" | "help" => Self::Help,
            "fork" => WantedFork::parse(rest.trim()).map_or(Self::ForkWithoutTopic, Self::Fork),
            "list" => Self::List,
            _ => Self::Unknown {
                word: word.to_owned(),
            },
        }
    }
}

impl WantedFork {
    fn parse(text: &str) -> Option<Self> {
        let (topic, description) = split_description(text).unwrap_or((text, ""));
        let topic = without_quotes(topic);
        let description = without_quotes(description);
        (!topic.is_empty()).then(|| Self {
            topic: topic.to_owned(),
            description: (!description.is_empty()).then(|| description.to_owned()),
        })
    }
}

fn split_description(text: &str) -> Option<(&str, &str)> {
    let word_starts = text
        .char_indices()
        .filter(|(_, character)| character.is_whitespace())
        .map(|(index, space)| index + space.len_utf8());
    iter::once(0).chain(word_starts).find_map(|start| {
        let (topic, rest) = text.split_at(start);
        let (word, description) = rest.split_once(char::is_whitespace)?;
        if !DESCRIPTION_WORDS
            .iter()
            .any(|known| word.eq_ignore_ascii_case(known))
            || ends_inside_quotes(topic)
        {
            return None;
        }
        Some((topic.trim(), description.trim()))
    })
}

fn ends_inside_quotes(text: &str) -> bool {
    text.matches(QUOTES).count() % 2 == 1
}

fn without_quotes(text: &str) -> &str {
    text.strip_prefix(QUOTES)
        .and_then(|text| text.strip_suffix(QUOTES))
        .filter(|inner| !inner.contains(QUOTES))
        .map_or(text, str::trim)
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
            Command::Fork(WantedFork {
                topic: "Bavaria trip".to_owned(),
                description: None
            })
        );
    }

    fn wanted_fork(text: &str) -> (String, Option<String>) {
        let text = format!("\u{fffc} fork {text}");
        match request(&text, &[(OMNI, 0)]).unwrap().command {
            Command::Fork(wanted) => (wanted.topic, wanted.description),
            other => panic!("{text} is {other:?}"),
        }
    }

    #[test]
    fn a_description_is_split_from_the_topic_with_or_without_quotes() {
        for text in [
            "Bavaria trip description Trains and beds",
            "Bavaria trip popisek Trains and beds",
            r#""Bavaria trip" popisek Trains and beds"#,
            r#"Bavaria trip description "Trains and beds""#,
            r#""Bavaria trip" description "Trains and beds""#,
            r#""Bavaria trip"  Description  " Trains and beds ""#,
            "„Bavaria trip“ description „Trains and beds“",
            "„Bavaria trip“ popisek „Trains and beds“",
            r#"Bavaria trip Popisek "Trains and beds""#,
            "“Bavaria trip”\ndescription “Trains and beds”",
        ] {
            assert_eq!(
                wanted_fork(text),
                (
                    "Bavaria trip".to_owned(),
                    Some("Trains and beds".to_owned())
                ),
                "{text}"
            );
        }
    }

    #[test]
    fn a_description_keeps_its_own_lines_and_quotes() {
        assert_eq!(
            wanted_fork("Film night description \"Dune\"\nor \"Alien\"").1,
            Some("\"Dune\"\nor \"Alien\"".to_owned())
        );
    }

    #[test]
    fn a_topic_without_a_description_stays_whole() {
        for text in [
            "Job description",
            r#"Watching "Dune""#,
            r#""Dune" or "Alien""#,
        ] {
            assert_eq!(wanted_fork(text), (text.to_owned(), None));
        }
    }

    #[test]
    fn a_quoted_topic_may_contain_the_description_word() {
        assert_eq!(
            wanted_fork(r#""Job description ideas""#),
            ("Job description ideas".to_owned(), None)
        );
        assert_eq!(
            wanted_fork(r#""Job description ideas" description For the cook"#),
            (
                "Job description ideas".to_owned(),
                Some("For the cook".to_owned())
            )
        );
    }

    #[test]
    fn an_empty_description_is_no_description() {
        assert_eq!(
            wanted_fork(r#"trip description """#),
            ("trip".to_owned(), None)
        );
    }

    #[test]
    fn a_description_without_a_topic_is_a_fork_without_a_topic() {
        for text in [
            "\u{fffc} fork description Trains and beds",
            "\u{fffc} fork \"\" description \"Trains and beds\"",
        ] {
            assert_eq!(
                request(text, &[(OMNI, 0)]).unwrap().command,
                Command::ForkWithoutTopic
            );
        }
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
            Command::Fork(WantedFork {
                topic: "trip".to_owned(),
                description: None
            })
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
