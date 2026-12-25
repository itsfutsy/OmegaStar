//! Cards: what a run asks you, your answers, and news between colleagues.

use super::*;
use serde::{Deserialize, Serialize};

/// What a key an employee names is stored under, so it never meets a chore's.
pub(crate) const ASK: &str = "ask:";
/// What a chore's key is stored under, so every run waiting on the same chore shares it.
const CHORE: &str = "chore:";

fn chore_key(subject: &str) -> String {
    format!("{CHORE}{subject}")
}

/// One thing a run asks you with the answer built in: a choice, a list to approve, a chore or a task only you can
/// do, a question only you can answer, or news to read (`notify`). A run can ask several.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Card {
    /// The question, as the Inbox item's title.
    pub message: String,
    /// The one text under the question. On a card that asks, what a yes does and then the catch; on news and chores,
    /// one line.
    #[serde(default)]
    pub why: Option<String>,
    /// What it is about, so the same question from anyone is one Inbox item and asking again replaces it:
    /// `ask:<what the employee named it>`, `chore:<subject>`, or for a proposal OmegaStar raised `company:`,
    /// `owns:`, `company-page:` or `skill-rewrite:` and what it is about, `loose-ends:<run id>`, or `work:<work id>`. None on cards asked before keys.
    #[serde(default)]
    pub key: Option<String>,
    /// The file it is about, e.g. a draft to approve, which the card shows as it is now: a full path in the
    /// employee's folder or one of their workspaces.
    #[serde(default)]
    pub file: Option<String>,
    /// Two to four labelled files to compare, e.g. a Before and an After, kept as `file` is. Empty on most cards.
    #[serde(default)]
    pub files: Vec<LabelledFile>,
    /// A web page it is about, e.g. the pull request: http or https only.
    #[serde(default)]
    pub link: Option<String>,
    /// Up to three images it shows, as full paths in the employee's folder or one of their workspaces.
    #[serde(default)]
    pub images: Vec<String>,
    pub ask: CardAsk,
    #[serde(default)]
    pub answer: Option<CardAnswer>,
    /// You said Later: the card opens again then, by itself.
    #[serde(default)]
    pub back_at: Option<Ts>,
    /// Times it came back after a Later.
    #[serde(default)]
    pub times_back: u32,
    /// You said Later again once it came back: parked in your Later list, answerable, it never comes back by itself.
    #[serde(default)]
    pub parked: bool,
    /// What OmegaStar does when you go ahead: the card is its proposal, not an employee's ask.
    #[serde(default)]
    pub proposal: Option<Proposal>,
    /// Labelled rows shown under the card: what a proposal OmegaStar raised conflicts with, or the facts to decide on
    /// from a card asked before `why` held them. `notify` no longer takes it, so it is empty on every new ask.
    #[serde(default)]
    pub brief: Vec<BriefRow>,
    #[serde(default)]
    pub edited: bool,
    /// When OmegaStar put this line on a turn that had already ended (`office::work_lines`). None on a card its own run raised.
    #[serde(default)]
    pub said_at: Option<Ts>,
}

/// One of a card's files to compare: a short label shown above it, and its full path.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LabelledFile {
    pub label: String,
    pub path: String,
}

/// A row of a card's brief: a short label, its text (simple markdown), and the attachment it shows under the text.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BriefRow {
    pub label: String,
    pub text: String,
    #[serde(default)]
    pub shows: Option<Shows>,
}

/// Which of the card's attachments a brief row shows.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Shows {
    Images,
    File,
    Link,
}

impl Card {
    pub fn new(message: &str, why: Option<String>, key: Option<String>, ask: CardAsk) -> Card {
        let key = match &ask {
            CardAsk::Chore { subject, .. } => Some(chore_key(subject)),
            _ => key,
        };
        Card {
            message: message.to_string(),
            why,
            key,
            file: None,
            files: vec![],
            link: None,
            images: vec![],
            ask,
            answer: None,
            back_at: None,
            times_back: 0,
            parked: false,
            proposal: None,
            brief: vec![],
            edited: false,
            said_at: None,
        }
    }

    /// Waiting on your answer. News waits on nothing: it is only unseen until you see it.
    pub fn is_open(&self) -> bool {
        self.answer.is_none() && self.ask != CardAsk::News
    }

    /// No answer yet: open, or news you have not seen.
    pub fn pending(&self) -> bool {
        self.answer.is_none()
    }

    /// You put it off with Later: it comes back by itself (`back_at`), or waits in your Later list, parked.
    pub fn put_off(&self) -> bool {
        self.back_at.is_some() || self.parked
    }

    /// Still waiting on you: no answer yet, or put off with Later. A newer card about the same thing replaces it,
    /// `close_ask` withdraws it, and any answer settles it.
    pub fn waiting(&self) -> bool {
        self.pending() || self.put_off()
    }

    /// The path of the file at `slot`: `file` for its one file, `files/<n>` for one it compares, or `item/<n>` for a
    /// list item's. None when the card has no file there.
    pub fn file_at(&self, slot: &str) -> Option<&str> {
        let nth = |s: &str| s.parse::<usize>().ok();
        match slot.split_once('/') {
            None if slot == "file" => self.file.as_deref(),
            Some(("files", n)) => nth(n).and_then(|n| self.files.get(n)).map(|f| f.path.as_str()),
            Some(("item", n)) => match (&self.ask, nth(n)) {
                (CardAsk::Items { items, .. }, Some(n)) => items.get(n).and_then(|i| i.file.as_deref()),
                _ => None,
            },
            _ => None,
        }
    }

    /// What the card is about: its key, or for a chore asked before keys `chore:<subject>`.
    pub fn topic(&self) -> Option<String> {
        match (&self.key, &self.ask) {
            (Some(k), _) => Some(k.clone()),
            (None, CardAsk::Chore { subject, .. }) => Some(chore_key(subject)),
            _ => None,
        }
    }
}

/// What a card OmegaStar raised for an employee does when you go ahead.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Proposal {
    /// Adds `line` as a bullet under the company page's `## <section>` (`propose_company_line`), in place of the
    /// bullets it `replaces`. A card saved before replaces loads with none.
    CompanyLine {
        section: String,
        line: String,
        #[serde(default)]
        replaces: Vec<String>,
    },
    /// Writes the employee's version of what they own, saved as the card's file, into their what-you-own.md.
    Owns,
    /// Writes the employee's version of the company page, saved as the card's file, into the page, together with the
    /// shared `references` it adds or changes, saved by name in a `references` folder beside it. A card saved before
    /// references loads with none. `id` is also written in the base file saved beside them, so a later proposal that
    /// replaces those files is never used through this card; a card saved before ids loads with none.
    CompanyPage {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        references: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    /// Puts the employee's shorter version of `page` in their skill `skill` in place, saved as the card's After file,
    /// together with the skill's other `files` it adds or changes, saved by path in a `beside` folder next to it
    /// (`rewrite_skill`). `id` is also written in the base file saved with them, as for a company page.
    Skill {
        skill: String,
        page: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<String>,
        id: String,
    },
    /// Makes the shared reference `name`, which nobody has yet, from the card's file, and its proposer the keeper.
    Reference { name: String },
    /// Puts `new` in place of `old` in the shared reference `name`, which nobody keeps (`edit_reference`).
    ReferenceChange { name: String, old: String, new: String },
    /// Starts one run that finishes only what `helpers` were doing when they were stopped (`Run::loose_ends`).
    Resume { helpers: Vec<String> },
    /// Changes the employee's own title or description (`update_profile`).
    Profile(ProfileChange),
    /// A card an older build raised, while responsibilities were kept beside what an employee owns: puts one from
    /// `before` (None: a new one) to exactly `after` (None: dropped). Using it now writes that section of their page
    /// (`put_own_section`). Nothing raises one any more.
    Responsibility {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<Box<Responsibility>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<Box<Responsibility>>,
    },
}

/// What an employee changes on their own profile: each field given replaces theirs, and one left out stays as it is.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProfileChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Set only on a card an older build raised, while an employee had an objective beside what they own: using it
    /// writes it onto their page (`put_own_objective`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objective: Option<String>,
}

impl ProfileChange {
    /// The fields it changes, as (name, now, proposed), in the order the profile shows them.
    pub fn fields<'a>(&'a self, e: &'a Employee) -> Vec<(&'static str, &'a str, &'a str)> {
        [("Title", &e.title, &self.title), ("Description", &e.description, &self.description), ("Objective", &e.objective, &self.objective)]
            .into_iter()
            .filter_map(|(name, now, to)| to.as_deref().map(|to| (name, now.as_str(), to)))
            .collect()
    }

    /// Takes `newer`'s fields over these, so several proposals make one.
    pub fn merge(&mut self, newer: &ProfileChange) {
        for (field, to) in [(&mut self.title, &newer.title), (&mut self.description, &newer.description), (&mut self.objective, &newer.objective)] {
            if to.is_some() {
                field.clone_from(to);
            }
        }
    }

    /// What its card shows: each field it changes, now and proposed.
    pub fn text(&self, e: &Employee) -> String {
        let now = |v: &str| if v.trim().is_empty() { "not set".to_string() } else { v.trim().to_string() };
        self.fields(e).iter().map(|(name, was, to)| format!("## {name}\n\nNow: {}\n\nProposed: {to}\n", now(was))).collect::<Vec<_>>().join("\n")
    }

    pub fn apply(&self, e: &mut Employee) {
        for (field, to) in [(&mut e.title, &self.title), (&mut e.description, &self.description), (&mut e.objective, &self.objective)] {
            if let Some(to) = to {
                field.clone_from(to);
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum CardAsk {
    /// Up to four buttons; `recommended` is the index of the one the employee recommends. `details` is one line on what
    /// each choice means, by index: empty when no choice has one.
    Choices {
        choices: Vec<String>,
        recommended: usize,
        #[serde(default)]
        details: Vec<Option<String>>,
    },
    /// A list you tick one by one; `verb` is what a tick means, e.g. "Post".
    Items { verb: String, items: Vec<CardItem> },
    /// `chrome` or `sign-in:<site>`: every run waiting on the same subject carries on when you press Done. `url`: the
    /// page to do it on.
    Chore {
        subject: String,
        #[serde(default)]
        url: Option<String>,
    },
    /// A to-do only you can do: the steps, and the page to do it on. Done or Can't.
    Task {
        steps: String,
        #[serde(default)]
        url: Option<String>,
        /// The id of the item, in a list card of the same run, this task belongs under.
        #[serde(default)]
        after: Option<String>,
    },
    /// A fact only you know, answered in your own words.
    Question,
    /// Something you should know that needs no decision. Seen sends nothing.
    News,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CardItem {
    pub id: String,
    /// What would go out, in full, e.g. the post.
    pub text: String,
    /// A one-line gist, e.g. the review it answers, shown beside its id.
    #[serde(default)]
    pub about: Option<String>,
    /// A short time for it, e.g. "Mon 7 Dec, 2 am".
    #[serde(default)]
    pub when: Option<String>,
    #[serde(default)]
    pub recommended: bool,
    /// The file it is about, e.g. the clip that would go out, shown inside the item: a full path, kept as a card's
    /// `file` is.
    #[serde(default)]
    pub file: Option<String>,
    /// You changed its text yourself with Edit before answering, so `text` is your words.
    #[serde(default)]
    pub edited: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CardAnswer {
    pub at: Ts,
    pub how: AnswerHow,
    /// The fixed answer sent to the employee, e.g. "Chose: Not now."; empty when nothing was sent.
    pub text: String,
    /// Not sent yet: its run still asks something else, and hears all your answers in one message once nothing is
    /// left open.
    #[serde(default)]
    pub held: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum AnswerHow {
    /// You pressed one of its buttons.
    Tapped,
    /// You answered in your own words on the card. An older build counted any reply in the thread as one.
    Typed,
    /// You pressed Later (Not now): busy, not a no. The card comes back once by itself (`Card::back_at`), then is parked.
    /// On a chore it sends nothing and never comes back: the employee reads it in their next run's note.
    Dismissed,
    /// You pressed No: drop it.
    Rejected,
    /// A newer card from the same routine, or about the same thing, took its place.
    Replaced,
    /// The employee closed it: it was settled without you.
    Withdrawn,
}

/// Your answer to a card, from the Inbox.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum CardReply {
    Choice { index: usize },
    Items { picks: Vec<ItemPick> },
    /// You did the chore or the task.
    Done,
    /// Not now: on a chore it sends nothing; on anything else it is Later until 9 am tomorrow.
    Dismiss,
    /// No, on a decision.
    Reject,
    /// An answer in your own words, to this card only.
    Text { text: String },
    /// A question about the card: it goes to the employee now, and the card stays open.
    Ask { text: String },
    /// Busy, not a no: the card comes back by itself at `until`, or is parked if it came back once already.
    Later { until: Ts },
    /// You cannot do the task.
    Cant,
    /// You read the news.
    Seen,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ItemPick {
    pub id: String,
    pub tick: bool,
    #[serde(default)]
    pub note: Option<String>,
}

/// News a colleague sent with `ask_colleague` kind info. It starts no run: the receiver reads it at the top of
/// their next run, and then it is read.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct News {
    pub id: String,
    /// Who it is for.
    pub employee_id: String,
    /// The employee who sent it.
    pub from: String,
    pub text: String,
    pub created_at: Ts,
    #[serde(default)]
    pub read_at: Option<Ts>,
    /// The run whose opening note showed it, so a run that never started gives it back for the next one. The run
    /// that sent it (`sent_in`) when it came inside that run's report instead.
    #[serde(default)]
    pub read_in: Option<String>,
    /// The run that sent it. None for a quiet report and for news an older build saved.
    #[serde(default)]
    pub sent_in: Option<String>,
    /// For the report of a quiet hand-off, which comes as news: the task it reports on.
    #[serde(default)]
    pub task: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn a_card_reads_its_own_shapes() {
        let card = Card::new("Boost it?", None, None, CardAsk::Choices { choices: vec!["Not now".into(), "Try it".into()], recommended: 0, details: vec![] });
        let v = serde_json::to_value(&card).unwrap();
        assert_eq!(
            v,
            json!({
                "message": "Boost it?", "why": null, "key": null, "file": null, "files": [], "link": null, "images": [],
                "ask": { "type": "choices", "choices": ["Not now", "Try it"], "recommended": 0, "details": [] }, "answer": null,
                "backAt": null, "timesBack": 0, "parked": false, "proposal": null, "brief": [], "edited": false, "saidAt": null
            })
        );
        assert_eq!(serde_json::from_value::<Card>(v).unwrap(), card);
        let chrome = CardAsk::Chore { subject: "chrome".into(), url: None };
        assert_eq!(Card::new("Open Chrome.", None, Some("ignored".into()), chrome).key.as_deref(), Some("chore:chrome"));
        let reply: CardReply = serde_json::from_value(json!({ "type": "items", "picks": [{ "id": "d1", "tick": true }] })).unwrap();
        assert_eq!(reply, CardReply::Items { picks: vec![ItemPick { id: "d1".into(), tick: true, note: None }] });
        assert_eq!(serde_json::from_value::<CardReply>(json!({ "type": "done" })).unwrap(), CardReply::Done);
    }

    #[test]
    fn the_new_card_shapes_read_as_the_inbox_sends_them() {
        let ask = |v: Value| serde_json::from_value::<CardAsk>(v).unwrap();
        assert_eq!(ask(json!({ "type": "task", "steps": "Renew the domain.", "url": "https://example.com" })), CardAsk::Task { steps: "Renew the domain.".into(), url: Some("https://example.com".into()), after: None });
        assert_eq!(ask(json!({ "type": "question" })), CardAsk::Question);
        assert_eq!(ask(json!({ "type": "news" })), CardAsk::News);
        assert_eq!(ask(json!({ "type": "chore", "subject": "chrome" })), CardAsk::Chore { subject: "chrome".into(), url: None }, "a chore saved before urls");
        assert_eq!(serde_json::to_value(CardAsk::Chore { subject: "sign-in:acme".into(), url: None }).unwrap(), json!({ "type": "chore", "subject": "sign-in:acme", "url": null }));
        assert_eq!(serde_json::to_value(CardAsk::Question).unwrap(), json!({ "type": "question" }));
        let line = Proposal::CompanyLine { section: "Who to ask".into(), line: "Bo signs off refunds.".into(), replaces: vec!["Cy signs off refunds.".into()] };
        assert_eq!(serde_json::to_value(&line).unwrap(), json!({ "type": "companyLine", "section": "Who to ask", "line": "Bo signs off refunds.", "replaces": ["Cy signs off refunds."] }));
        let older = serde_json::from_value::<Proposal>(json!({ "type": "companyLine", "section": "Who to ask", "line": "Bo signs off refunds." })).unwrap();
        assert_eq!(older, Proposal::CompanyLine { section: "Who to ask".into(), line: "Bo signs off refunds.".into(), replaces: vec![] }, "a card saved before replaces");
        assert_eq!(serde_json::to_value(Proposal::Owns).unwrap(), json!({ "type": "owns" }));
        assert_eq!(serde_json::to_value(Proposal::CompanyPage { references: vec![], id: None }).unwrap(), json!({ "type": "companyPage" }));
        assert_eq!(serde_json::from_value::<Proposal>(json!({ "type": "companyPage" })).unwrap(), Proposal::CompanyPage { references: vec![], id: None }, "a card saved before references and ids");
        let with = Proposal::CompanyPage { references: vec!["forums.md".into()], id: Some("p1".into()) };
        assert_eq!(serde_json::to_value(&with).unwrap(), json!({ "type": "companyPage", "references": ["forums.md"], "id": "p1" }));
        assert_eq!(serde_json::from_value::<Proposal>(json!({ "type": "companyPage", "references": ["forums.md"], "id": "p1" })).unwrap(), with);
        let skill = Proposal::Skill { skill: "ada-invoices".into(), page: "SKILL.md".into(), files: vec!["examples.md".into()], id: "s1".into() };
        assert_eq!(serde_json::to_value(&skill).unwrap(), json!({ "type": "skill", "skill": "ada-invoices", "page": "SKILL.md", "files": ["examples.md"], "id": "s1" }));
        assert_eq!(serde_json::from_value::<Proposal>(json!({ "type": "skill", "skill": "ada-invoices", "page": "SKILL.md", "files": ["examples.md"], "id": "s1" })).unwrap(), skill);
        let resume = Proposal::Resume { helpers: vec!["Check the totals".into()] };
        assert_eq!(serde_json::to_value(&resume).unwrap(), json!({ "type": "resume", "helpers": ["Check the totals"] }));
        assert_eq!(serde_json::from_value::<Proposal>(json!({ "type": "resume", "helpers": ["Check the totals"] })).unwrap(), resume);
        let profile = Proposal::Profile(ProfileChange { title: Some("Member of technical staff".into()), ..Default::default() });
        assert_eq!(serde_json::to_value(&profile).unwrap(), json!({ "type": "profile", "title": "Member of technical staff" }));
        assert_eq!(serde_json::from_value::<Proposal>(json!({ "type": "profile", "title": "Member of technical staff" })).unwrap(), profile);
        let since: Ts = "2026-11-02T09:00:00Z".parse().unwrap();
        let duty = Responsibility { id: "r1".into(), name: "Payroll".into(), outcome: "Paid on time.".into(), asks_first: Some("A new payee.".into()), since, ..Default::default() };
        let change = Proposal::Responsibility { before: None, after: Some(Box::new(duty.clone())) };
        assert_eq!(
            serde_json::to_value(&change).unwrap(),
            json!({ "type": "responsibility", "after": { "id": "r1", "name": "Payroll", "outcome": "Paid on time.", "skills": [], "routines": [], "asksFirst": "A new payee.", "since": "2026-11-02T09:00:00Z" } })
        );
        assert_eq!(serde_json::from_value::<Proposal>(serde_json::to_value(&change).unwrap()).unwrap(), change);
        let reply = |v: Value| serde_json::from_value::<CardReply>(v).unwrap();
        let until: Ts = "2026-11-02T09:00:00Z".parse().unwrap();
        assert_eq!(reply(json!({ "type": "later", "until": "2026-11-02T09:00:00Z" })), CardReply::Later { until });
        assert_eq!(reply(json!({ "type": "cant" })), CardReply::Cant);
        assert_eq!(reply(json!({ "type": "seen" })), CardReply::Seen);
        // A card an older build saved loads with none of what came later.
        let old: Card = serde_json::from_value(json!({ "message": "Boost it?", "ask": { "type": "choices", "choices": ["Go"], "recommended": 0 }, "answer": null })).unwrap();
        assert_eq!((old.link, old.images.len(), old.back_at, old.times_back, old.parked, old.proposal, old.brief.len()), (None, 0, None, 0, false, None, 0));
        assert!(!old.edited, "a card saved before Edit");
        assert!(old.files.is_empty());
        let CardAsk::Choices { details, .. } = old.ask else { panic!("choices") };
        assert!(details.is_empty(), "choices saved before details");
        let item: CardItem = serde_json::from_value(json!({ "id": "d1", "text": "Post it." })).unwrap();
        assert_eq!((item.file, item.when, item.edited), (None, None, false), "an item saved before item files, times and Edit");
        assert_eq!(ask(json!({ "type": "task", "steps": "Sign it." })), CardAsk::Task { steps: "Sign it.".into(), url: None, after: None }, "a task saved before after");
        let detailed = CardAsk::Choices { choices: vec!["Go".into(), "Wait".into()], recommended: 0, details: vec![Some("Starts today.".into()), None] };
        assert_eq!(serde_json::to_value(&detailed).unwrap(), json!({ "type": "choices", "choices": ["Go", "Wait"], "recommended": 0, "details": ["Starts today.", null] }));
        let task = CardAsk::Task { steps: "Sign up.".into(), url: None, after: Some("forum".into()) };
        assert_eq!(serde_json::from_value::<CardAsk>(serde_json::to_value(&task).unwrap()).unwrap(), task);
        let row: BriefRow = serde_json::from_value(json!({ "label": "The fix", "text": "Upgrade it.", "shows": "link" })).unwrap();
        assert_eq!(row, BriefRow { label: "The fix".into(), text: "Upgrade it.".into(), shows: Some(Shows::Link) });
    }

    #[test]
    fn a_card_finds_each_of_its_files_by_slot() {
        let item = |id: &str, file: Option<&str>| CardItem { id: id.into(), text: "Post it.".into(), about: None, recommended: false, file: file.map(String::from), when: None, edited: false };
        let mut card = Card::new("Post these?", None, Some("ask:clips".into()), CardAsk::Items { verb: "Post".into(), items: vec![item("a", Some("/w/a.mp4")), item("b", None)] });
        card.file = Some("/w/draft.md".into());
        card.files = vec![LabelledFile { label: "Before".into(), path: "/w/before.mp4".into() }, LabelledFile { label: "After".into(), path: "/w/after.mp4".into() }];
        assert_eq!(card.file_at("file"), Some("/w/draft.md"));
        assert_eq!(card.file_at("files/1"), Some("/w/after.mp4"));
        assert_eq!(card.file_at("item/0"), Some("/w/a.mp4"));
        for none in ["item/1", "item/2", "files/2", "files/x", "files", "file/0", "images/0", "", "/w/a.mp4"] {
            assert_eq!(card.file_at(none), None, "{none}");
        }
    }

    #[test]
    fn news_is_unseen_until_answered_and_waits_on_nothing() {
        let mut run = Run::new("e1", RunKind::Manual, "Go".into(), Utc::now());
        run.cards = vec![Card::new("The spring sale is live.", None, Some("ask:sale".into()), CardAsk::News)];
        assert!(run.has_news() && !run.has_open_card(), "it holds back no answer");
        assert!(run.cards[0].pending() && !run.cards[0].is_open());
        run.cards[0].answer = Some(CardAnswer { at: Utc::now(), how: AnswerHow::Tapped, text: String::new(), held: false });
        assert!(!run.has_news());
    }

    #[test]
    fn colleague_news_an_older_build_saved_loads_with_no_sending_run() {
        let old: News = serde_json::from_value(json!({ "id": "n1", "employeeId": "e2", "from": "e1", "text": "The till is counted.", "createdAt": "2026-11-02T09:00:00Z" })).unwrap();
        assert_eq!((old.read_at, old.read_in, old.sent_in), (None, None, None));
    }
}
