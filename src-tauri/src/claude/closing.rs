//! The check on the message a run ends with. Claude Code asks for it before the run ends (the `Stop` hook in the run's
//! settings), and a message longer than its reader takes in at once goes back, one time, to be written again.

use super::*;
use serde::{Deserialize, Serialize};

/// Who reads the message, which says how long it may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Closing {
    /// The next message in a conversation with you.
    Conversation,
    /// One line in your Inbox.
    Report,
}

/// The most words a message in a conversation has, and the most characters a report has. A run is asked for about 50
/// words (`SHORT_ANSWER`), so only one well over that goes back.
const CONVERSATION_WORDS: usize = 80;
const REPORT_CHARS: usize = 300;

impl Closing {
    /// How `run` closes, when its length is OmegaStar's to check. A quiet run, work for a colleague or a manager and a
    /// review follow rules of their own.
    pub fn of(s: &Snapshot, run: &Run) -> Option<Self> {
        match run.kind {
            _ if run.kind.is_conversation() => Some(Self::Conversation),
            RunKind::Manual | RunKind::Scheduled { quiet: false, review: false, office: false, .. } if !s.manager_is_agent => Some(Self::Report),
            _ => None,
        }
    }

    /// The hook that asks `mcp::closing` about it.
    pub(super) fn hook(self, mcp_url: &str) -> Value {
        json!({ "type": "http", "url": format!("{mcp_url}/closing/{}", json!(self).as_str().unwrap_or_default()), "timeout": 10 })
    }

    /// What a run that ends with `text` is told, when that is too long for `ceo` to take in at once.
    pub fn too_long(self, text: &str, ceo: &str) -> Option<String> {
        let read = to_read(text);
        match self {
            Self::Conversation => (read.len() > CONVERSATION_WORDS).then(|| {
                format!(
                    "OmegaStar: that message is not sent yet. At {} words it takes {ceo} more than one quick read, and \
they read on a phone between other things. If they asked in so many words for all of it (a list, a text to use, every step, \
the rest of your last answer), send that again, whole, and leave out only what they did not ask for. Wanting to understand \
something better is not that. Otherwise write it again as you would say it to them in passing: the answer to each part of \
what they asked (what went wrong and what puts it right, say), the one reason for it, and what happens next or what they or \
their customer can do. Say each of these outright in a few words, never that a draft or a card has it. Whatever holds only \
for now says until when. That is three or four short sentences with one fact each, about 50 words in all, and nothing else \
you know: no numbers behind the answer, other cards or other topics, only \"Want the rest?\" if there is more. A picture or \
link they asked for, or a text they will paste, stays in. Your next message replaces that one, so send only the message and \
say nothing of this note.",
                    read.len()
                )
            }),
            Self::Report => {
                let chars = read.join(" ").chars().count();
                (chars > REPORT_CHARS).then(|| {
                    format!(
                        "OmegaStar: that report is not sent yet. It has {chars} characters, and a report in {ceo}'s Inbox has at \
most {REPORT_CHARS}, unless this run was asked for a list, a briefing or a text: then send that again, whole, and nothing \
else. If not, write it again in one or two plain sentences: what you changed, decided or found, with the number when there is \
one. Your next message replaces that one, so send only the report and say nothing of this note."
                    )
                })
            }
        }
    }
}

/// The words of `text` its reader has to take in. A text to copy (a code block or a quote), a picture and a link's
/// address are not among them.
fn to_read(text: &str) -> Vec<&str> {
    let mut copied = false;
    text.lines()
        .filter(|line| {
            let line = line.trim_start();
            let fence = line.starts_with("```");
            copied ^= fence;
            !(copied || fence || line.starts_with('>') || line.starts_with("!["))
        })
        .flat_map(str::split_whitespace)
        .filter(|w| !w.starts_with("https://"))
        .map(|w| w.split("](").next().unwrap_or(w))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude::fixtures::*;
    use crate::fixtures::scheduled;

    #[test]
    fn a_long_message_goes_back_and_a_short_one_does_not() {
        let eighty = "word ".repeat(80);
        assert_eq!(Closing::Conversation.too_long(&eighty, "Pat"), None);
        let told = Closing::Conversation.too_long(&format!("{eighty}more"), "Pat").expect("one word over");
        assert!(told.contains("At 81 words it takes Pat more than one quick read"), "{told}");

        assert_eq!(Closing::Report.too_long(&"x".repeat(300), "Pat"), None);
        let told = Closing::Report.too_long(&"x".repeat(301), "Pat").expect("one character over");
        assert!(told.contains("It has 301 characters, and a report in Pat's Inbox has at most 300"), "{told}");
    }

    #[test]
    fn what_they_asked_for_does_not_make_a_message_long() {
        let long = "word ".repeat(200);
        let address = "a".repeat(400);
        let text = format!("Here it is:\n```text\n{long}\n```\n> {long}\n![{long}](/a.png)\nRead [the page](https://a.co/{address}) or https://a.co/{address}");
        assert_eq!(to_read(&text), ["Here", "it", "is:", "Read", "[the", "page", "or"]);
    }

    #[test]
    fn only_a_message_you_read_has_a_length() {
        let mut s = snap();
        let of = |s: &Snapshot, kind| Closing::of(s, &run(kind));
        let answered = |thread| RunKind::Answered { asked_run_id: "r0".into(), from: "e2".into(), task: true, chat: false, thread };
        assert_eq!(of(&s, RunKind::Task { label: "Draft it".into(), from: None, context: String::new() }), Some(Closing::Conversation));
        assert_eq!(of(&s, answered(Some("t1".into()))), Some(Closing::Conversation));
        assert_eq!(of(&s, answered(None)), None);
        assert_eq!(of(&s, RunKind::Asked { parent_run_id: "r0".into(), asked_by: "e2".into(), task: true }), None);
        assert_eq!(of(&s, scheduled("s1", true)), None);
        assert_eq!(of(&s, scheduled("s1", false)), Some(Closing::Report));
        s.manager_is_agent = true;
        assert_eq!(of(&s, scheduled("s1", false)), None, "it reports to its manager");
    }
}
