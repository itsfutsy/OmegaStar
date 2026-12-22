//! Cards: what an employee asks you with the answer built in (`notify` with choices, items, a chore, a task, a
//! question or news), and the fixed text your answer sends back. A card is one thing, short enough to answer from the
//! Inbox without opening anything. Pure.

use crate::claude::{clip, one_line};
use crate::model::*;
use chrono::{Local, Utc};
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;

/// The chore of reconnecting Claude in Chrome.
pub const CHROME: &str = "chrome";
const SIGN_IN: &str = "sign-in:";
/// What starts the key of the card OmegaStar raises when a run's helpers were cut off (`loose_ends_card`).
const LOOSE_ENDS: &str = "loose-ends:";
/// A card's question, as the Inbox item's title.
const QUESTION_CHARS: usize = 80;
/// The one line under the question.
pub const WHY_CHARS: usize = 140;
const KEY_CHARS: usize = 60;
const MAX_CHOICES: usize = 4;
/// The buttons every decision card has already, so never one of its choices.
const BUILT_IN: [&str; 3] = ["later", "not now", "no"];
const CHOICE_CHARS: usize = 40;
const DETAIL_CHARS: usize = 140;
const MAX_ITEMS: usize = 10;
const ITEM_ID_CHARS: usize = 20;
/// An item's text in full, never clipped: what you tick is what goes out.
pub const ITEM_CHARS: usize = 2000;
const ABOUT_CHARS: usize = 200;
const WHEN_CHARS: usize = 24;
const VERB_CHARS: usize = 20;
const NOTE_CHARS: usize = 300;
const DEFAULT_VERB: &str = "Approve";
/// A task's steps, in full.
const STEPS_CHARS: usize = 1000;
const LINK_CHARS: usize = 2000;
/// Kinds of file a card shows as text, and kinds it plays.
const FILE_KINDS: &[&str] = &["md", "markdown", "txt"];
const VIDEO_KINDS: &[&str] = &["mp4", "mov", "m4v", "webm"];
const AUDIO_KINDS: &[&str] = &["mp3", "m4a", "wav", "ogg"];
/// What a file of none of those kinds is told.
const KINDS_SAID: &str = "a markdown or text file (.md or .txt), a video (.mp4, .mov, .m4v or .webm) or a recording (.mp3, .m4a, .wav or .ogg)";
/// Largest text file a card shows. A video or recording plays from the file, so any size does.
pub const FILE_BYTES: u64 = 200 * 1024;
/// How many files a card compares, and their labels.
const COMPARED: std::ops::RangeInclusive<usize> = 2..=4;
const FILE_LABEL_CHARS: usize = 24;
/// Most images a card shows, and the kinds it shows.
const MAX_IMAGES: usize = 3;
const IMAGE_KINDS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp"];
/// A company page heading a line is proposed for, and the line.
const SECTION_CHARS: usize = 60;
const LINE_CHARS: usize = 300;
/// A brief's rows, a row's label and its text.
pub(crate) const BRIEF_ROWS: std::ops::RangeInclusive<usize> = 2..=5;
const BRIEF_LABEL_CHARS: usize = 24;
const BRIEF_TEXT_CHARS: usize = 400;
/// The question a line for the company page is put to you with.
pub const ADD_LINE: &str = "Add to the company page?";
/// The question a line that replaces lines already on the company page is put to you with.
pub const UPDATE_LINE: &str = "Update the company page?";

/// What a card's file is, by its extension: text it shows as it is, or a video or recording it plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Text,
    Video,
    Audio,
}

/// The kind of file `path` is, whatever its case; None for a kind a card does not show.
pub fn file_kind(path: &str) -> Option<FileKind> {
    [(FILE_KINDS, FileKind::Text), (VIDEO_KINDS, FileKind::Video), (AUDIO_KINDS, FileKind::Audio)].into_iter().find(|(kinds, _)| of_kind(path, kinds)).map(|(_, k)| k)
}

/// A notes file the app lays out to read beside a conversation: a .md or .txt file, in any letter case.
pub fn is_text_file(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("txt"))
}

/// The chore of signing in to `site`.
fn sign_in(site: &str) -> String {
    format!("{SIGN_IN}{site}")
}

/// A chore's subject as stored: lower case without spaces, exactly `chrome` or `sign-in:<site>`.
pub fn chore_subject(raw: &str) -> Result<String> {
    let s: String = raw.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase();
    let site_ok = |site: &str| (1..=40).contains(&site.len()) && site.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-');
    match s.strip_prefix(SIGN_IN) {
        _ if s == CHROME => Ok(s),
        Some(site) if site_ok(site) => Ok(sign_in(site)),
        _ => Err(AppError::invalid("chore must be 'chrome' or 'sign-in:<site>', for example 'sign-in:acme'.")),
    }
}

/// A key an employee names, as stored: lower case, spaces as dashes, under `ask:`, so `PR #12` is `ask:pr-#12`.
pub fn ask_key(raw: &str) -> Result<String> {
    let k: String = raw.trim().to_lowercase().split_whitespace().collect::<Vec<_>>().join("-");
    let k = k.strip_prefix(ASK).unwrap_or(&k).to_string();
    let ok = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || ":#._/-".contains(c);
    if !(2..=KEY_CHARS).contains(&k.chars().count()) || !k.chars().all(ok) {
        return Err(AppError::invalid(format!(
            "key names what the card is about in 2 to {KEY_CHARS} letters, digits and : # . _ / -, e.g. 'pr:12' or 'spring-sale'."
        )));
    }
    Ok(format!("{ASK}{k}"))
}

/// A key as the employee named it, without the prefix it is stored under.
pub fn key_label(key: &str) -> &str {
    key.strip_prefix(ASK).unwrap_or(key)
}

/// The stored key `close_ask` closes for `raw`: the loose-ends card OmegaStar raised on one of the employee's runs as it
/// is stored, any other as the employee's own (`ask_key`). Both are listed to them under their label, so either closes.
pub fn close_key(raw: &str) -> Result<String> {
    let k = ask_key(raw)?;
    Ok(match key_label(&k) {
        l if l.starts_with(LOOSE_ENDS) => l.to_string(),
        _ => k,
    })
}

/// The card `notify`'s arguments ask for: exactly one of choices, items, chore, task, question and news, a short
/// question, an optional line on why, and for anything but a chore a key naming what it is about. Any card may carry a
/// link and up to three images, and any but a chore the file it is about (text, a video or a recording) or two to four
/// labelled files to compare; files and images are as given (the caller checks where they are). An empty list or text,
/// or false, counts as left out.
pub fn card(args: &Value) -> Result<Card> {
    let list = |k: &str| args.get(k).and_then(Value::as_array).filter(|a| !a.is_empty());
    let text = |k: &str| args.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let flag = |k: &str| args.get(k).and_then(Value::as_bool) == Some(true);
    let message = text("message").ok_or_else(|| AppError::invalid("message is empty"))?;
    let n = message.chars().count();
    if n > QUESTION_CHARS {
        return Err(AppError::invalid(format!(
            "message is the question itself, at most {QUESTION_CHARS} characters (yours has {n}), e.g. 'Merge PR #12, the pricing page?'. \
Put the reason in why, at most {WHY_CHARS}."
        )));
    }
    if message.matches('?').count() > 1 {
        return Err(AppError::invalid("A card asks one thing. Raise one card for each decision."));
    }
    let why = text("why").map(one_line);
    if let Some(n) = why.as_ref().map(|w| w.chars().count()).filter(|n| *n > WHY_CHARS) {
        return Err(AppError::invalid(format!(
            "why is one line of at most {WHY_CHARS} characters (yours has {n}): what it changes or costs. The rest stays in your report."
        )));
    }
    let task = args.get("task").filter(|t| !t.is_null());
    let given = [list("choices").is_some(), list("items").is_some(), text("chore").is_some(), task.is_some(), flag("question"), flag("news")];
    let ask = match given.iter().filter(|g| **g).count() {
        0 => {
            return Err(AppError::invalid(
                "Give one of choices (e.g. Merge), items, chore, task, question or news. Routine updates and results go in your report.",
            ))
        }
        1 => match (list("choices"), list("items"), text("chore"), task) {
            (Some(c), ..) => choices_ask(c)?,
            (_, Some(i), ..) => items_ask(i, text("itemVerb"))?,
            (_, _, Some(c), _) => CardAsk::Chore { subject: chore_subject(c)?, url: None },
            (_, _, _, Some(t)) => task_ask(t)?,
            _ if flag("question") => CardAsk::Question,
            _ => CardAsk::News,
        },
        _ => return Err(AppError::invalid("Use one of choices, items, chore, task, question or news in a card, not several.")),
    };
    let ask = match (ask, text("url")) {
        (CardAsk::Chore { subject, .. }, Some(u)) => CardAsk::Chore { subject, url: Some(web_link(u)?) },
        (_, Some(_)) => return Err(AppError::invalid("url goes with chore: the page it is done on. A task takes its own in task; anything else takes link.")),
        (ask, None) => ask,
    };
    let chore = matches!(ask, CardAsk::Chore { .. });
    let key = match (chore, text("key")) {
        (true, _) => None,
        (false, Some(k)) => Some(ask_key(k)?),
        (false, None) => {
            return Err(AppError::invalid(
                "Add a key naming what this card is about, e.g. 'pr:12' or 'spring-sale', so asking about it again replaces this card.",
            ))
        }
    };
    let file = text("file");
    if file.is_some() && chore {
        return Err(AppError::invalid("file goes with any card but a chore: the draft or page it is about."));
    }
    if file.is_some_and(|f| file_kind(f).is_none()) {
        return Err(AppError::invalid(format!("file must be {KINDS_SAID}, so it shows on the card.")));
    }
    let files = list("files").map(|f| labelled_files(f)).transpose()?.unwrap_or_default();
    if !files.is_empty() && chore {
        return Err(AppError::invalid("files go with any card but a chore: the drafts it compares."));
    }
    if !files.is_empty() && file.is_some() {
        return Err(AppError::invalid("Give file for one file, or files to compare several, not both."));
    }
    let images: Vec<String> = list("images").map(|a| a.iter().filter_map(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()).unwrap_or_default();
    if images.len() > MAX_IMAGES {
        return Err(AppError::invalid(format!("Give at most {MAX_IMAGES} images.")));
    }
    if images.iter().any(|i| !of_kind(i, IMAGE_KINDS)) {
        return Err(AppError::invalid("images must be png, jpg, gif or webp files, so they show on the card."));
    }
    let mut card = Card::new(message, why, key, ask);
    card.file = file.map(String::from);
    card.files = files;
    card.link = text("link").map(web_link).transpose()?;
    card.images = images;
    card.brief = match args.get("brief") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(rows)) if rows.is_empty() => vec![],
        Some(Value::Array(rows)) => brief(rows, &card)?,
        Some(_) => return Err(AppError::invalid("brief is a list of rows, e.g. [{\"label\": \"The fix\", \"text\": \"...\"}], not text.")),
    };
    Ok(card)
}

/// A card's brief: 2 to 5 rows, each a one-line label and its text, and optionally which of the card's attachments it
/// shows, each attachment shown by one row at most.
fn brief(raw: &[Value], card: &Card) -> Result<Vec<BriefRow>> {
    if !BRIEF_ROWS.contains(&raw.len()) {
        return Err(AppError::invalid(format!(
            "brief is {} to {} labelled rows, e.g. [{{\"label\": \"The problem\", \"text\": \"...\"}}, {{\"label\": \"The fix\", \"text\": \"...\", \"shows\": \"link\"}}]. Leave it out on a card that needs none.",
            BRIEF_ROWS.start(),
            BRIEF_ROWS.end()
        )));
    }
    let mut rows: Vec<BriefRow> = vec![];
    for r in raw {
        if !r.is_object() || r.get("shows").is_some_and(|v| !v.is_string() && !v.is_null()) {
            return Err(AppError::invalid("Each brief row is {\"label\": \"...\", \"text\": \"...\"}, with shows, if given, one of images, file or link."));
        }
        let field = |k: &str| r.get(k).and_then(Value::as_str).map(str::trim).unwrap_or("");
        let label = one_line(field("label"));
        if label.is_empty() || label.chars().count() > BRIEF_LABEL_CHARS {
            return Err(AppError::invalid(format!("Each brief row needs a label of 1 to {BRIEF_LABEL_CHARS} characters on one line, e.g. 'The fix'.")));
        }
        let text = field("text");
        let n = text.chars().count();
        if n == 0 || n > BRIEF_TEXT_CHARS {
            return Err(AppError::invalid(format!(
                "Brief row '{label}': text is 1 to {BRIEF_TEXT_CHARS} characters (it has {n}). Say each fact once; a longer draft goes in file."
            )));
        }
        let shows = match field("shows") {
            "" => None,
            "images" if !card.images.is_empty() => Some(Shows::Images),
            "file" if card.file.is_some() || !card.files.is_empty() => Some(Shows::File),
            "link" if card.link.is_some() => Some(Shows::Link),
            s @ ("images" | "file" | "link") => return Err(AppError::invalid(format!("Brief row '{label}' shows the card's {s}, but the card has none. Add it, or leave shows out."))),
            _ => return Err(AppError::invalid(format!("Brief row '{label}': shows is one of images, file or link."))),
        };
        if let Some(other) = rows.iter().find(|x| shows.is_some() && x.shows == shows) {
            return Err(AppError::invalid(format!("One brief row at most shows each attachment: '{}' and '{label}' both show it.", other.label)));
        }
        rows.push(BriefRow { label, text: text.to_string(), shows });
    }
    Ok(rows)
}

/// The files a card compares: 2 to 4, each a short label of its own and a path of a kind a card shows.
fn labelled_files(raw: &[Value]) -> Result<Vec<LabelledFile>> {
    if !COMPARED.contains(&raw.len()) || raw.iter().any(|f| !f.is_object()) {
        return Err(AppError::invalid(format!(
            "files is {} to {} labelled files to compare, e.g. [{{\"label\": \"Before\", \"path\": \"workspace/clips/old.mp4\"}}, {{\"label\": \"After\", \"path\": \"workspace/clips/new.mp4\"}}]. Give one file as file.",
            COMPARED.start(),
            COMPARED.end()
        )));
    }
    let mut files: Vec<LabelledFile> = vec![];
    for f in raw {
        let field = |k: &str| f.get(k).and_then(Value::as_str).map(str::trim).unwrap_or("");
        let (label, path) = (one_line(field("label")), field("path"));
        if label.is_empty() || label.chars().count() > FILE_LABEL_CHARS || path.is_empty() {
            return Err(AppError::invalid(format!("Each of files needs a label of 1 to {FILE_LABEL_CHARS} characters, e.g. 'Before', and a path.")));
        }
        if files.iter().any(|x| x.label.to_lowercase() == label.to_lowercase()) {
            return Err(AppError::invalid(format!("Each of files needs its own label: '{label}' is there twice.")));
        }
        if file_kind(path).is_none() {
            return Err(AppError::invalid(format!("files must be markdown or text files, videos or recordings: '{path}' is not. A file is {KINDS_SAID}.")));
        }
        files.push(LabelledFile { label, path: path.to_string() });
    }
    Ok(files)
}

/// Whether `path`'s extension is one of `kinds`, whatever its case.
fn of_kind(path: &str, kinds: &[&str]) -> bool {
    Path::new(path).extension().and_then(|e| e.to_str()).is_some_and(|e| kinds.contains(&e.to_ascii_lowercase().as_str()))
}

/// A web address as a card keeps it: http or https, with a host and no spaces.
fn web_link(raw: &str) -> Result<String> {
    let lower = raw.to_ascii_lowercase();
    let rest = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://")).unwrap_or("");
    if rest.is_empty() || rest.starts_with('/') || raw.chars().any(|c| c.is_whitespace() || c.is_control()) || raw.chars().count() > LINK_CHARS {
        return Err(AppError::invalid(format!(
            "A link is a web address starting with https:// or http://, at most {LINK_CHARS} characters, e.g. 'https://example.com/pull/12'."
        )));
    }
    Ok(raw.to_string())
}

fn task_ask(raw: &Value) -> Result<CardAsk> {
    let field = |k: &str| raw.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let steps = field("steps").ok_or_else(|| AppError::invalid("task is {steps, url}: the steps, in order, and optionally the page to do them on."))?;
    let n = steps.chars().count();
    if n > STEPS_CHARS {
        return Err(AppError::invalid(format!("A task's steps are at most {STEPS_CHARS} characters (yours have {n}). Put the rest in a file.")));
    }
    let after = field("after");
    if after.is_some_and(|a| a.chars().count() > ITEM_ID_CHARS) {
        return Err(AppError::invalid(format!("A task's after is the id of the item it belongs under, 1 to {ITEM_ID_CHARS} characters.")));
    }
    Ok(CardAsk::Task { steps: steps.to_string(), url: field("url").map(web_link).transpose()?, after: after.map(String::from) })
}

fn choices_ask(raw: &[Value]) -> Result<CardAsk> {
    if !(1..=MAX_CHOICES).contains(&raw.len()) {
        return Err(AppError::invalid(format!("Give 1 to {MAX_CHOICES} choices.")));
    }
    let mut choices: Vec<String> = vec![];
    let mut details: Vec<Option<String>> = vec![];
    let mut recommended = vec![];
    for (i, c) in raw.iter().enumerate() {
        let label = c.get("label").and_then(Value::as_str).map(str::trim).unwrap_or("");
        if label.is_empty() || label.chars().count() > CHOICE_CHARS {
            return Err(AppError::invalid(format!("Each choice needs a label of 1 to {CHOICE_CHARS} characters.")));
        }
        if BUILT_IN.contains(&label.trim_end_matches(['.', '!']).to_lowercase().as_str()) {
            return Err(AppError::invalid("Every card has Later and No built in: give only the ways to go ahead."));
        }
        if choices.iter().any(|x| x.to_lowercase() == label.to_lowercase()) {
            return Err(AppError::invalid(format!("Each choice must differ: '{label}' is there twice.")));
        }
        if c.get("recommended").and_then(Value::as_bool) == Some(true) {
            recommended.push(i);
        }
        let detail = Some(one_line(c.get("detail").and_then(Value::as_str).unwrap_or(""))).filter(|d| !d.is_empty());
        if let Some(n) = detail.as_ref().map(|d| d.chars().count()).filter(|n| *n > DETAIL_CHARS) {
            return Err(AppError::invalid(format!("Choice '{label}': detail is one line of at most {DETAIL_CHARS} characters (it has {n}).")));
        }
        choices.push(label.to_string());
        details.push(detail);
    }
    if details.iter().all(Option::is_none) {
        details.clear();
    }
    match recommended[..] {
        [i] => Ok(CardAsk::Choices { choices, recommended: i, details }),
        [] if choices.len() == 1 => Ok(CardAsk::Choices { choices, recommended: 0, details }),
        _ => Err(AppError::invalid("Mark exactly one choice with recommended: true: the one you recommend.")),
    }
}

fn items_ask(raw: &[Value], verb: Option<&str>) -> Result<CardAsk> {
    if raw.len() > MAX_ITEMS {
        return Err(AppError::invalid(format!("Give at most {MAX_ITEMS} items.")));
    }
    let verb = verb.unwrap_or(DEFAULT_VERB);
    if verb.chars().count() > VERB_CHARS {
        return Err(AppError::invalid(format!("itemVerb is one word of at most {VERB_CHARS} characters, e.g. 'Post'.")));
    }
    let mut ids = HashSet::new();
    let mut items = vec![];
    for i in raw {
        let field = |k: &str| i.get(k).and_then(Value::as_str).map(str::trim).unwrap_or("");
        let (id, text) = (field("id"), field("text"));
        if id.is_empty() || id.chars().count() > ITEM_ID_CHARS {
            return Err(AppError::invalid(format!("Each item needs an id of 1 to {ITEM_ID_CHARS} characters.")));
        }
        if !ids.insert(id.to_string()) {
            return Err(AppError::invalid(format!("Each item needs its own id: '{id}' is there twice.")));
        }
        if text.is_empty() {
            return Err(AppError::invalid(format!("Item '{id}' needs its text.")));
        }
        let n = text.chars().count();
        if n > ITEM_CHARS {
            return Err(AppError::invalid(format!(
                "Item '{id}': text is at most {ITEM_CHARS} characters (it has {n}). Put a longer draft in a file and ask about it on its own card."
            )));
        }
        let about = Some(one_line(field("about"))).filter(|a| !a.is_empty());
        if let Some(n) = about.as_ref().map(|a| a.chars().count()).filter(|n| *n > ABOUT_CHARS) {
            return Err(AppError::invalid(format!("Item '{id}': about is one line of at most {ABOUT_CHARS} characters (it has {n}).")));
        }
        let when = Some(one_line(field("when"))).filter(|w| !w.is_empty());
        if let Some(n) = when.as_ref().map(|w| w.chars().count()).filter(|n| *n > WHEN_CHARS) {
            return Err(AppError::invalid(format!("Item '{id}': when is a short time of at most {WHEN_CHARS} characters (it has {n}), e.g. 'Mon 7 Dec, 2 am'.")));
        }
        let recommended = i.get("recommended").and_then(Value::as_bool).unwrap_or(false);
        let file = Some(field("file")).filter(|f| !f.is_empty());
        if file.is_some_and(|f| file_kind(f).is_none()) {
            return Err(AppError::invalid(format!("Item '{id}': file must be {KINDS_SAID}, so it shows in the item.")));
        }
        items.push(CardItem { id: id.to_string(), text: text.to_string(), about, when, recommended, file: file.map(String::from), edited: false });
    }
    Ok(CardAsk::Items { verb: verb.to_string(), items })
}

/// The items of a list card raised while the same employee's list about the same thing is open: `lists`, oldest first
/// and the new card's last, as one list in the order each item first came, an item with an id already there taking the
/// newer one's place. One you edited keeps your words. Err past `MAX_ITEMS`.
pub fn grow(lists: impl IntoIterator<Item = Vec<CardItem>>) -> Result<Vec<CardItem>> {
    let mut items: Vec<CardItem> = vec![];
    for i in lists.into_iter().flatten() {
        match items.iter_mut().find(|x| x.id == i.id) {
            Some(x) => {
                let yours = (x.edited && !i.edited).then(|| std::mem::take(&mut x.text));
                *x = i;
                if let Some(text) = yours {
                    (x.text, x.edited) = (text, true);
                }
            }
            None => items.push(i),
        }
    }
    if items.len() > MAX_ITEMS {
        return Err(AppError::invalid(format!(
            "Your open list about this already has items, and with these it would hold {}, past the {MAX_ITEMS} a card holds. Ask about the rest once it is answered.",
            items.len()
        )));
    }
    Ok(items)
}

/// A choices, items or task card with no file, files, item file or link whose message or why names something written,
/// online, filmed or to fill in (a draft, a pull request, a post, an email, a page, a reply, a video, a clip, a film, a
/// recording or a form): it should carry what it is about.
pub fn wants_attachment(card: &Card) -> bool {
    const NAMES: [&str; 23] = [
        "draft", "drafts", "pr", "prs", "post", "posts", "email", "emails", "page", "pages", "reply", "replies", "video", "videos", "clip", "clips",
        "film", "films", "audio", "recording", "recordings", "form", "forms",
    ];
    let item_file = matches!(&card.ask, CardAsk::Items { items, .. } if items.iter().any(|i| i.file.is_some()));
    if card.file.is_some() || !card.files.is_empty() || item_file || card.link.is_some() || !matches!(card.ask, CardAsk::Choices { .. } | CardAsk::Items { .. } | CardAsk::Task { .. }) {
        return false;
    }
    let text = format!("{} {}", card.message, card.why.as_deref().unwrap_or_default()).to_lowercase();
    text.contains("pull request") || text.split(|c: char| !c.is_alphanumeric()).any(|w| NAMES.contains(&w))
}

/// The longest title `update_profile` sets.
const PROFILE_TITLE_CHARS: usize = 60;
/// The longest description `update_profile` sets.
const PROFILE_TEXT_CHARS: usize = 1000;

/// The most starters `update_profile` sets.
pub const STARTERS_MAX: usize = 4;
/// The longest label a starter has, so it stays on one line of a phone.
const STARTER_LABEL_CHARS: usize = 40;
/// The longest text a starter starts a message with.
const STARTER_TEXT_CHARS: usize = 200;

/// The starters `update_profile` sets, replacing them all; none given leaves them as they are. A text that is no
/// finished sentence gets a space after it, ready for the rest.
pub fn starters(args: &Value) -> Result<Option<Vec<Starter>>> {
    let Some(raw) = args.get("starters").filter(|v| !v.is_null()) else { return Ok(None) };
    let refuse = || {
        AppError::invalid(format!(
            "starters is a list of at most {STARTERS_MAX}, each with a label of at most {STARTER_LABEL_CHARS} characters and a text of at most {STARTER_TEXT_CHARS}, neither blank."
        ))
    };
    let rows = raw.as_array().filter(|rows| rows.len() <= STARTERS_MAX).ok_or_else(refuse)?;
    let field = |row: &Value, k: &str, max: usize| row.get(k).and_then(Value::as_str).map(one_line).filter(|v| !v.is_empty() && v.chars().count() <= max).ok_or_else(refuse);
    let starter = |row: &Value| {
        let mut text = field(row, "text", STARTER_TEXT_CHARS)?;
        if !text.trim_end_matches(['"', '\'', '”', '’', ')', '»', '」']).ends_with(['.', '?', '!', '。', '？', '！']) {
            text.push(' ');
        }
        Ok(Starter { label: field(row, "label", STARTER_LABEL_CHARS)?, text })
    };
    rows.iter().map(starter).collect::<Result<_>>().map(Some)
}

/// The change `update_profile` asks for, from its title and description: at least one of them given, unless it sets
/// `starters`.
pub fn profile_change(args: &Value) -> Result<ProfileChange> {
    if args.get("objective").is_some_and(|v| !v.is_null()) {
        return Err(AppError::invalid("Your profile has no objective any more: what you are there for is in `what-you-own.md` in your folder. Write it there."));
    }
    let field = |k: &str, max: usize| -> Result<Option<String>> {
        let Some(raw) = args.get(k).and_then(Value::as_str) else { return Ok(None) };
        let v = if k == "title" { one_line(raw) } else { raw.trim().to_string() };
        if v.is_empty() || v.chars().count() > max {
            return Err(AppError::invalid(format!("{k} is at most {max} characters, and not blank: leave it out to keep yours.")));
        }
        Ok(Some(v))
    };
    let change = ProfileChange { title: field("title", PROFILE_TITLE_CHARS)?, description: field("description", PROFILE_TEXT_CHARS)?, objective: None };
    if change == ProfileChange::default() && args.get("starters").is_none_or(Value::is_null) {
        return Err(AppError::invalid("Give at least one of title, description or starters."));
    }
    Ok(change)
}

/// The longest name a section of what someone owns has.
const SECTION_NAME_CHARS: usize = 60;
/// The longest outcome a section has.
const SECTION_OUTCOME_CHARS: usize = 200;
/// The longest measure a section has.
const SECTION_MEASURE_CHARS: usize = 100;
/// The longest decides-alone or asks-first text a section has.
const SECTION_RULE_CHARS: usize = 300;
/// The longest skill name a section lists.
const SECTION_SKILL_CHARS: usize = 80;
/// The most skills one section lists.
const SECTION_SKILLS_MAX: usize = 12;

/// The section of what someone owns a `propose_hire` call's `extend` asks for: each field given replaces the one the
/// section has, a field left out stays as it is, and a blank measure, decides or asksFirst clears it.
#[derive(Debug, Default)]
pub struct SectionChange {
    /// The name of the section they have that this widens. None for a new one.
    pub replaces: Option<String>,
    pub name: Option<String>,
    pub outcome: Option<String>,
    pub measure: Option<Option<String>>,
    pub skills: Option<Vec<String>>,
    pub decides: Option<Option<String>>,
    pub asks_first: Option<Option<String>>,
}

impl SectionChange {
    /// Puts each field it gives on `r`.
    pub fn apply(&self, r: &mut Responsibility) {
        let set = |field: &mut Option<String>, to: &Option<Option<String>>| {
            if let Some(to) = to {
                field.clone_from(to);
            }
        };
        if let Some(n) = &self.name {
            r.name.clone_from(n);
        }
        if let Some(o) = &self.outcome {
            r.outcome.clone_from(o);
        }
        set(&mut r.measure, &self.measure);
        set(&mut r.decides, &self.decides);
        set(&mut r.asks_first, &self.asks_first);
        if let Some(s) = &self.skills {
            r.skills.clone_from(s);
        }
    }
}

/// The section `extend.section` asks for. Without `replaces` it is a new one, so `name` and `outcome` are needed;
/// with `replaces`, at least one field besides it.
pub fn section_change(args: &Value) -> Result<SectionChange> {
    // Every field is one line, so nothing written in a section can start another section of the page it goes on.
    let text = |k: &str, max: usize| -> Result<Option<String>> {
        let Some(raw) = args.get(k).and_then(Value::as_str) else { return Ok(None) };
        let v = one_line(raw);
        if v.chars().count() > max {
            return Err(AppError::invalid(format!("{k} is at most {max} characters.")));
        }
        Ok(Some(v))
    };
    let needed = |k: &str, max: usize| -> Result<Option<String>> {
        match text(k, max)? {
            Some(v) if v.is_empty() => Err(AppError::invalid(format!("{k} cannot be blank: leave it out to keep it."))),
            v => Ok(v),
        }
    };
    let clearable = |k: &str, max: usize| -> Result<Option<Option<String>>> { Ok(text(k, max)?.map(|v| Some(v).filter(|v| !v.is_empty()))) };
    let skills = match args.get("skills") {
        None => None,
        Some(raw) => {
            let Some(items) = raw.as_array() else { return Err(AppError::invalid("skills is a list of names.")) };
            let mut out: Vec<String> = vec![];
            for v in items {
                let v = v.as_str().map(str::trim).unwrap_or_default();
                if v.is_empty() || v.contains(char::is_control) || v.contains(',') || v.chars().count() > SECTION_SKILL_CHARS {
                    return Err(AppError::invalid(format!("each of skills is one name of at most {SECTION_SKILL_CHARS} characters.")));
                }
                if !out.iter().any(|o| o == v) {
                    out.push(v.to_string());
                }
            }
            if out.len() > SECTION_SKILLS_MAX {
                return Err(AppError::invalid(format!("A section lists at most {SECTION_SKILLS_MAX} skills.")));
            }
            Some(out)
        }
    };
    let name = needed("name", SECTION_NAME_CHARS)?;
    if name.as_deref().is_some_and(|n| !crate::own_page::names_a_section(n)) {
        return Err(AppError::invalid("name needs at least one letter or digit, so the section can be told apart from the others."));
    }
    let change = SectionChange {
        replaces: args.get("replaces").and_then(Value::as_str).map(one_line).filter(|v| !v.is_empty()),
        name,
        outcome: needed("outcome", SECTION_OUTCOME_CHARS)?,
        measure: clearable("measure", SECTION_MEASURE_CHARS)?,
        skills,
        decides: clearable("decides", SECTION_RULE_CHARS)?,
        asks_first: clearable("asksFirst", SECTION_RULE_CHARS)?,
    };
    let given = change.name.is_some() || change.outcome.is_some() || change.measure.is_some() || change.skills.is_some() || change.decides.is_some() || change.asks_first.is_some();
    match &change.replaces {
        None if change.name.is_none() || change.outcome.is_none() => {
            Err(AppError::invalid("A new section needs a name and an outcome. To widen one they have, pass its name as replaces."))
        }
        Some(_) if !given => Err(AppError::invalid("Pass at least one field to change besides replaces.")),
        _ => Ok(change),
    }
}

/// What a responsibility card an older build raised shows in its file: the responsibility as proposed, each field
/// changed beside what it is now, then decides alone and asks first, each now and as proposed. `routine` names a
/// schedule by its id. Kept so such a card still waiting is used only as it was shown (`carry_out`).
pub fn duty_text(before: Option<&Responsibility>, after: Option<&Responsibility>, routine: impl Fn(&str) -> String) -> String {
    let none = || "Nothing written.".to_string();
    let Some(shown) = after.or(before) else { return String::new() };
    let mut t = format!("# {}\n\n", shown.name);
    t += match (before, after) {
        (None, _) => "A new responsibility.\n\n",
        (_, None) => "Dropped: it would no longer be theirs.\n\n",
        _ => "A change to this responsibility.\n\n",
    };
    if let Some(a) = after {
        let names = |v: &[String], f: &dyn Fn(&str) -> String| if v.is_empty() { "none".to_string() } else { v.iter().map(|x| f(x)).collect::<Vec<_>>().join(", ") };
        let fields = |r: &Responsibility| {
            [
                ("Name", r.name.clone()),
                ("Outcome", r.outcome.clone()),
                ("Measure", r.measure.clone().unwrap_or_else(|| "none".into())),
                ("Skills", names(&r.skills, &|s| s.to_string())),
                ("Routines", names(&r.routines, &routine)),
            ]
        };
        let was = before.map(fields);
        for (i, (label, now)) in fields(a).into_iter().enumerate() {
            t += &format!("{label}: {now}");
            if let Some(old) = was.as_ref().map(|w| &w[i].1).filter(|old| **old != now) {
                t += &format!(" (now: {old})");
            }
            t += "\n";
        }
        t += "\n";
    }
    let rule = |r: Option<&Responsibility>, f: fn(&Responsibility) -> Option<&String>| r.and_then(f).cloned().unwrap_or_else(none);
    t += &format!(
        "## Decides alone\n\nNow: {}\n\nProposed: {}\n\n## Asks first\n\nNow: {}\n\nProposed: {}\n",
        rule(before, |r| r.decides.as_ref()),
        rule(after, |r| r.decides.as_ref()),
        rule(before, |r| r.asks_first.as_ref()),
        rule(after, |r| r.asks_first.as_ref()),
    );
    t
}

/// The text of a company page bullet, trimmed and without its `- ` or `* `; None for a line that is no bullet.
pub fn page_bullet(line: &str) -> Option<&str> {
    let t = line.trim();
    t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")).map(str::trim)
}

/// The card `propose_company_line` raises: `line` as a bullet under the company page's `section`, in place of the
/// bullets of `page` it `replaces`, with `why` under the question. Each replaced line must be a bullet on `page` now.
/// A line the page already has on the same subject (`line_relation`) in a bullet it does not replace is refused, so a
/// change rewrites the line it changes instead of adding a second one. Keyed by the section and the line, so the same line proposed
/// again, by anyone, is the same card.
pub fn company_line_card(section: &str, line: &str, why: &str, replaces: &[String], page: &str) -> Result<Card> {
    let section = one_line(section.trim().trim_start_matches('#'));
    let line = one_line(page_bullet(line).unwrap_or(line.trim()));
    let why = one_line(why);
    if section.is_empty() || section.chars().count() > SECTION_CHARS {
        return Err(AppError::invalid(format!("section is the page's heading the line goes under, e.g. 'Who to ask', at most {SECTION_CHARS} characters.")));
    }
    if line.is_empty() || line.chars().count() > LINE_CHARS {
        return Err(AppError::invalid(format!("line is one fact for everyone, at most {LINE_CHARS} characters.")));
    }
    if why.is_empty() || why.chars().count() > WHY_CHARS {
        return Err(AppError::invalid(format!("why is one line of at most {WHY_CHARS} characters: why everyone should know it.")));
    }
    let bullets: Vec<&str> = page.lines().filter_map(page_bullet).collect();
    let mut replaced: Vec<String> = vec![];
    for r in replaces {
        let r = one_line(page_bullet(r).unwrap_or(r.trim()));
        // Spacing is not wording: the bullet is found by its words, and kept as the page has it so it can be removed.
        let Some(on_page) = bullets.iter().find(|b| one_line(b) == r).map(|b| b.to_string()) else {
            return Err(AppError::invalid(format!("replaces lists lines on the company page word for word, and this one is not on it: \"{}\". Copy each line as the page has it now.", clip(&r, 200))));
        };
        if !replaced.contains(&on_page) {
            replaced.push(on_page);
        }
    }
    if let Some(said) = bullets.iter().find(|b| !replaced.iter().any(|r| r == *b) && line_relation(&line, b) != Relation::Unrelated) {
        return Err(AppError::invalid(format!(
            "The company page already has a line on this: \"{}\". If yours changes it, pass that line in replaces so yours takes its place. If it says the same, do not propose it.",
            clip(said, 300)
        )));
    }
    let slug = section.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join("-");
    let key = format!("company:{slug}:{}", short_hash(&line));
    let (message, choice) = if replaced.is_empty() { (ADD_LINE, "Add it") } else { (UPDATE_LINE, "Update it") };
    let mut card = Card::new(message, Some(why), Some(key), CardAsk::Choices { choices: vec![choice.into()], recommended: 0, details: vec![] });
    // A line that shares most of its words with one on the page but names something else is added, and the card
    // names that line, so you see both before the page keeps both.
    card.brief = close_on_page(&line, &replaced, page)
        .into_iter()
        .map(|b| BriefRow { label: "On the page".into(), text: format!("\"{}\" is already on the company page. If you add this, the page keeps both.", clip(b, 300)), shows: None })
        .collect();
    card.proposal = Some(Proposal::CompanyLine { section, line, replaces: replaced });
    Ok(card)
}

/// The bullets of `page` that `line` shares most of its words with (`tidy::near_duplicate`) and does not replace: on a
/// line the page check let through, the ones that name something else. At most `BRIEF_ROWS` of them.
pub fn close_on_page<'a>(line: &str, replaces: &[String], page: &'a str) -> Vec<&'a str> {
    page.lines()
        .filter_map(page_bullet)
        .filter(|b| !replaces.iter().any(|r| r == b) && crate::tidy::near_duplicate(line, b))
        .take(*BRIEF_ROWS.end())
        .collect()
}

/// Each bullet of the company page (`page_bullet`) with the `## ` section it sits under, "" above the first.
pub fn section_bullets(page: &str) -> Vec<(&str, &str)> {
    let mut section = "";
    page.lines()
        .filter_map(|l| {
            if l.starts_with("# ") {
                section = "";
            } else if let Some(h) = l.strip_prefix("## ") {
                section = h.trim();
            }
            page_bullet(l).map(|b| (section, b))
        })
        .collect()
}

/// How one company line stands to another (`relation`, `line_relation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relation {
    /// About different things, so each is its own decision.
    Unrelated,
    /// The same decision, however it is worded: one card, one approval.
    Repeats,
    /// The same subject with a different value (a day, an amount, a date, a condition): you see both and decide.
    Conflicts,
}

/// What a detail of a company line pins down, for telling two lines that share most of their words apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Detail {
    /// What the line is about: a person, product, channel or place. A word capitalised mid-sentence or at the start of
    /// one when it is not a common opener ("Instagram posts go out"), a word written like a name ("LinkedIn", "ATO"),
    /// or part of an address.
    Name,
    /// A number, amount, price, date, weekday, month or how often.
    Value,
    /// A condition with the word after it ("over 100", "before shipping", "unless").
    Condition,
    /// Which way the line goes: "no", "not", "never", "don't" or "always".
    Polarity,
}

const WEEKDAYS: [&str; 7] = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];
/// Weekdays cut short, counted only when capitalised: "sat" and "wed" are words too.
const SHORT_DAYS: [(&str, usize); 10] = [("mon", 0), ("tue", 1), ("tues", 1), ("wed", 2), ("thu", 3), ("thur", 3), ("thurs", 3), ("fri", 4), ("sat", 5), ("sun", 6)];
/// Words that say how many or how often.
const AMOUNTS: &[&str] = &[
    "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen",
    "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety", "hundred", "thousand", "million", "dozen", "once", "twice", "half", "double", "daily", "weekly",
    "fortnightly", "monthly", "quarterly", "yearly", "annually", "hourly", "nightly", "weekday", "weekdays", "weekend", "weekends", "first", "last",
    "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth", "tenth", "am", "pm", "noon", "midnight", "morning", "afternoon",
    "evening", "night",
];
/// Units of time, compared in one spelling ("days" is "day").
const UNITS: [&str; 7] = ["minute", "hour", "day", "week", "fortnight", "month", "year"];
/// Words that turn a line round, each with the way it turns it: "t" is what is left of "don't" once the apostrophe
/// splits it.
const POLARITY: [(&str, &str); 12] = [
    ("no", "not"), ("not", "not"), ("never", "not"), ("cannot", "not"), ("t", "not"), ("dont", "not"), ("nobody", "not"), ("none", "not"), ("nothing", "not"),
    ("neither", "not"), ("nor", "not"), ("always", "always"),
];
const CONDITIONS: [&str; 14] = ["over", "under", "above", "below", "only", "unless", "except", "before", "after", "until", "within", "without", "least", "most"];
/// Capitalised words that open a sentence without naming anything ("Don" is what is left of "Don't").
const OPENERS: &[&str] = &[
    "do", "does", "don", "doesn", "didn", "a", "an", "the", "each", "every", "all", "any", "some", "no", "never", "always", "from", "for", "in", "on", "at", "by", "to", "of", "if", "when", "whenever", "while", "our", "we",
    "you", "your", "they", "their", "it", "its", "this", "that", "these", "those", "there", "and", "or", "but", "so", "as", "with", "please",
];

/// `word` as lines are compared: lowercased, a weekday or unit of time in one spelling ("Mondays" and "Mon" are
/// "monday", "days" is "day"), a word that turns the line round as the way it turns it ("never" and "don't" are "not").
fn canonical(word: &str) -> String {
    let lower = word.to_lowercase();
    if let Some((_, way)) = POLARITY.iter().find(|(w, _)| *w == lower) {
        return (*way).to_string();
    }
    let capital = word.chars().next().is_some_and(char::is_uppercase);
    let day = WEEKDAYS.iter().position(|d| lower == *d || lower.strip_suffix('s') == Some(d)).or_else(|| capital.then(|| SHORT_DAYS.iter().find(|(s, _)| lower == *s).map(|(_, d)| *d)).flatten());
    if let Some(d) = day {
        return WEEKDAYS[d].to_string();
    }
    UNITS.iter().find(|u| lower == **u || lower.strip_suffix('s') == Some(u)).map_or(lower, |u| (*u).to_string())
}

/// Each word of `line` without its provenance (`tidy::body`), in order, with whether it opens a sentence and whether it
/// is part of an address (an email, a link, a path or a domain).
fn words_of(line: &str) -> Vec<(&str, bool, bool)> {
    let (mut out, mut opens) = (vec![], true);
    for chunk in crate::tidy::body(line).split_whitespace() {
        let chars: Vec<char> = chunk.chars().collect();
        let address = chunk.contains(['@', '/']) || chars.windows(3).any(|w| w[1] == '.' && w[0].is_alphanumeric() && w[2].is_alphanumeric());
        for word in chunk.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
            out.push((word, opens, address));
            opens = false;
        }
        opens |= chunk.trim_end_matches(['"', '\'', ')', ']', '\u{201d}', '\u{2019}']).ends_with(['.', '!', '?', ':']);
    }
    out
}

/// What `word` pins down, if anything (`Detail`), given whether it opens a sentence and is part of an address.
fn detail(word: &str, opens: bool, address: bool) -> Option<Detail> {
    let lower = word.to_lowercase();
    let capital = word.chars().next().is_some_and(char::is_uppercase);
    let month = capital && word.chars().count() >= 3 && crate::tidy::month(word).is_some();
    if POLARITY.iter().any(|(w, _)| *w == lower) {
        return Some(Detail::Polarity);
    }
    if word.chars().any(char::is_numeric) || AMOUNTS.contains(&lower.as_str()) || canonical(word) != lower || WEEKDAYS.contains(&lower.as_str()) || UNITS.contains(&lower.as_str()) || month {
        return Some(Detail::Value);
    }
    if CONDITIONS.contains(&lower.as_str()) {
        return Some(Detail::Condition);
    }
    let written_as_name = word.chars().skip(1).any(char::is_uppercase);
    let named = address || written_as_name || (capital && !(opens && OPENERS.contains(&lower.as_str())));
    (named && word.chars().count() >= 2).then_some(Detail::Name)
}

/// The details of `line` (`detail`), each with what it says: the word as compared (`canonical`), and for a condition the
/// word after it too.
fn details(line: &str) -> Vec<(Detail, String)> {
    let words = words_of(line);
    words
        .iter()
        .enumerate()
        .filter_map(|(i, &(word, opens, address))| {
            let d = detail(word, opens, address)?;
            let said = match d {
                Detail::Condition => format!("{} {}", word.to_lowercase(), words.get(i + 1).map_or(String::new(), |(next, ..)| canonical(next))),
                _ => canonical(word),
            };
            Some((d, said))
        })
        .collect()
}

/// How company line `a` stands to `b` by their words. Sharing most words (`tidy::near_duplicate`) is only a start: a
/// detail one line has and the other lacks tells them apart. A different named thing makes them unrelated; the same
/// things with a different value or condition conflict; no such difference makes them the same decision.
pub fn line_relation(a: &str, b: &str) -> Relation {
    if !crate::tidy::near_duplicate(a, b) {
        return Relation::Unrelated;
    }
    let (da, db) = (details(a), details(b));
    let said = |line: &str| words_of(line).into_iter().map(|(w, ..)| canonical(w)).collect::<HashSet<_>>();
    let (sa, sb) = (said(a), said(b));
    let lacks = |(d, w): &(Detail, String), theirs: &[(Detail, String)], their_words: &HashSet<String>| match d {
        Detail::Condition => !theirs.iter().any(|t| t.0 == Detail::Condition && t.1 == *w),
        _ => !their_words.contains(w),
    };
    let apart: Vec<Detail> = da.iter().filter(|x| lacks(x, &db, &sb)).chain(db.iter().filter(|x| lacks(x, &da, &sa))).map(|(d, _)| *d).collect();
    if apart.contains(&Detail::Name) {
        Relation::Unrelated
    } else if apart.is_empty() {
        Relation::Repeats
    } else {
        Relation::Conflicts
    }
}

/// How two company lines put to you stand to each other: one decision when they replace a line in common, else as
/// their words say (`line_relation`) when they go in the same section, else unrelated.
pub fn relation(a: &Proposal, b: &Proposal) -> Relation {
    match (a, b) {
        (Proposal::CompanyLine { section: sa, line: a, replaces: ra }, Proposal::CompanyLine { section: sb, line: b, replaces: rb }) => {
            if ra.iter().any(|r| rb.contains(r)) {
                Relation::Repeats
            } else if sa.eq_ignore_ascii_case(sb) {
                line_relation(a, b)
            } else {
                Relation::Unrelated
            }
        }
        _ => Relation::Unrelated,
    }
}

/// Why `p`, a company line still waiting on you, is settled by a change to the company page that left it reading
/// `page` and `added` those bullets (`section_bullets`): a line it replaces is gone from the page, or it repeats a line
/// the change added to its section that it does not replace (`line_relation`). A line that conflicts with an added one
/// still stands: you decide it. What its proposer is told; None while it still stands.
pub fn settled_by(p: &Proposal, page: &str, added: &[(&str, &str)]) -> Option<String> {
    let Proposal::CompanyLine { section, line, replaces } = p else { return None };
    let bullets: Vec<&str> = page.lines().filter_map(page_bullet).collect();
    if let Some(gone) = replaces.iter().find(|r| !bullets.contains(&r.as_str())) {
        return Some(format!(
            "It replaced \"{gone}\", which is no longer on the company page. If your line \"{line}\" still says something the page does not, propose that again against the page as it is now."
        ));
    }
    let (_, said) = added.iter().find(|(s, a)| s.eq_ignore_ascii_case(section) && !replaces.iter().any(|r| r == a) && line_relation(line, a) == Relation::Repeats)?;
    Some(format!("The company page now has a line on this: \"{said}\". If your line \"{line}\" says something it does not, propose only that part."))
}

/// The card OmegaStar raises on run `run_id` of `name`'s when Claude Code stopped `helpers` of it that were still
/// working (`Run::loose_ends`): Resume what's left, or No, which the app shows as Dismiss. One per run, by its key.
pub fn loose_ends_card(name: &str, run_id: &str, helpers: Vec<String>) -> Card {
    let names = quoted(&helpers);
    let cut_off = if names.is_empty() {
        "Claude Code stopped them before they finished, without saying which.".to_string()
    } else {
        format!("Claude Code stopped these before they finished: {names}.")
    };
    let mut card = Card::new(
        &format!("{name}'s helpers were cut off. Resume what's left?"),
        Some(format!("Resume has {name} finish only that work, checking first what is already done.")),
        Some(format!("{LOOSE_ENDS}{run_id}")),
        CardAsk::Choices { choices: vec!["Resume what's left".into()], recommended: 0, details: vec![] },
    );
    card.brief = vec![
        BriefRow { label: "Cut off".into(), text: cut_off, shows: None },
        BriefRow { label: "Resume".into(), text: format!("{name} finishes only that work, and checks first what is already done, so nothing is sent, merged or paid twice."), shows: None },
    ];
    card.proposal = Some(Proposal::Resume { helpers });
    card
}

/// Each of `names` in quotes, joined with commas. Empty when there are none.
fn quoted(names: &[String]) -> String {
    names.iter().map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(", ")
}

/// Eight hex digits of FNV-1a over `s`: short, and the same in every build.
fn short_hash(s: &str) -> String {
    format!("{:08x}", s.bytes().fold(0x811c_9dc5_u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193)))
}

/// What No on a decision tells the employee.
pub const REJECTED: &str = "No. Do not do it, and do not ask again.";

/// What Later tells the employee: busy, not a no, and the day the card comes back to you by itself.
pub fn later_text(ceo: &str, until: Ts) -> String {
    let day = until.with_timezone(&Local).format("%A, %-d %B");
    format!("Later: {ceo} is busy, not a no. The card comes back to them on {day} by itself. Leave it as it is.")
}

/// What Later tells the employee about a card that came back once already: it is parked.
pub fn parked_text(ceo: &str) -> String {
    format!("Later again: {ceo} parked it. It stays in their Later list and no longer comes back by itself.")
}

/// 9 am on the day after `at`, on your local calendar: when Not now on a decision brings it back.
pub fn tomorrow_morning(at: Ts) -> Ts {
    let day = at.with_timezone(&Local).date_naive() + chrono::Days::new(1);
    day.and_hms_opt(9, 0, 0).and_then(|t| t.and_local_timezone(Local).earliest()).map_or(at + chrono::Duration::days(1), |t| t.with_timezone(&Utc))
}

/// Puts your `reply` on `card` at `at`, as the employee is to hear it (`answer_text`). Later, and Not now on anything but
/// a chore (Later until 9 am tomorrow), sets when the card comes back, or parks it once it came back already. Any answer
/// on a card put off with Later (`Card::put_off`), waiting to come back or parked, takes the place of its Later. A
/// proposal's own answers say what OmegaStar did with it. When the answer does not fit, the card is left as it was.
pub fn answer(card: &mut Card, reply: &CardReply, ceo: &str, at: Ts) -> Result<()> {
    if !card.waiting() {
        return Err(AppError::conflict("That card was already answered."));
    }
    let later = match reply {
        CardReply::Later { until } => Some(*until),
        CardReply::Dismiss if !matches!(card.ask, CardAsk::Chore { .. }) => Some(tomorrow_morning(at)),
        _ => None,
    };
    let waits = matches!(card.ask, CardAsk::Choices { .. } | CardAsk::Items { .. } | CardAsk::Task { .. } | CardAsk::Question);
    let (text, back_at, parked) = match later {
        Some(_) if !waits => return Err(AppError::invalid("That answer does not fit this card.")),
        Some(_) if card.parked => return Err(AppError::conflict("That card is parked already: answer it, or leave it in Later.")),
        Some(until) if until <= at => return Err(AppError::invalid("Pick a time after now.")),
        Some(_) if card.times_back > 0 => (parked_text(ceo), None, true),
        Some(until) => (later_text(ceo, until), Some(until), false),
        None => {
            let fixed = answer_text(&card.ask, reply, ceo)?;
            let text = match (&card.proposal, reply) {
                (Some(p), CardReply::Choice { .. }) => Some(proposal_text(p, true)),
                (Some(p), CardReply::Reject) => Some(proposal_text(p, false)),
                _ => fixed,
            };
            (text.unwrap_or_default(), None, false)
        }
    };
    let how = match reply {
        CardReply::Dismiss | CardReply::Later { .. } => AnswerHow::Dismissed,
        CardReply::Reject => AnswerHow::Rejected,
        CardReply::Text { .. } => AnswerHow::Typed,
        _ => AnswerHow::Tapped,
    };
    card.answer = Some(CardAnswer { at, how, text, held: false });
    card.back_at = back_at;
    card.parked = parked;
    Ok(())
}

/// What an answer that goes on tells the employee you changed on the card first: its file, to read again, and each
/// list item you edited, in full.
pub fn edited_text(card: &Card, answer: &CardAnswer, ceo: &str) -> Option<String> {
    let goes_on = matches!(answer.how, AnswerHow::Tapped | AnswerHow::Typed) && !answer.text.is_empty();
    if !goes_on || card.proposal.is_some() {
        return None;
    }
    let file = card.file.as_deref().filter(|_| card.edited).map(|path| format!("{ceo} edited {path} before answering: read it again and use it exactly as it is now."));
    let said: Vec<String> = file.into_iter().chain(edited_items_text(&card.ask, ceo)).collect();
    (!said.is_empty()).then(|| said.join(" "))
}

fn edited_items_text(ask: &CardAsk, ceo: &str) -> Option<String> {
    let edited = edited_items(ask);
    let ids: Vec<&str> = edited.iter().map(|i| i.id.as_str()).collect();
    let texts: String = edited.iter().map(|i| format!("\n\n{}:\n{}", i.id, i.text)).collect();
    (!ids.is_empty()).then(|| {
        format!("{ceo} edited {} before answering. When you use one, use it word for word as it is here, not your version or a copy in a file.{texts}", listed(&ids))
    })
}

/// The items of a list you edited, in the card's order.
pub fn edited_items(ask: &CardAsk) -> Vec<&CardItem> {
    match ask {
        CardAsk::Items { items, .. } => items.iter().filter(|i| i.edited).collect(),
        _ => vec![],
    }
}

/// "d1", "d1 and d3", or "d1, d3 and d4".
pub fn listed(ids: &[&str]) -> String {
    match ids {
        [rest @ .., last] if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => ids.concat(),
    }
}

/// Puts the items you edited on `from` in place of the same items on `to`, another card about the same thing.
pub fn share_edits(from: &Card, to: &mut Card) {
    let CardAsk::Items { items, .. } = &mut to.ask else { return };
    for yours in edited_items(&from.ask) {
        if let Some(i) = items.iter_mut().find(|i| i.id == yours.id) {
            i.text.clone_from(&yours.text);
            i.edited = true;
        }
    }
}

/// What going ahead with a proposal, or No, tells the employee. No on loose ends tells nothing, so no run starts.
fn proposal_text(p: &Proposal, yes: bool) -> String {
    match (p, yes) {
        (Proposal::Resume { helpers }, true) => {
            let which = match quoted(helpers) {
                n if n.is_empty() => "Claude Code stopped helpers of yours (it did not say which) before they finished.".to_string(),
                n => format!("Claude Code stopped these helpers of yours before they finished: {n}."),
            };
            format!("{which} Finish only their work. First check what is already done (sent, merged, paid, posted or saved), and never do any of it twice.")
        }
        (Proposal::Resume { .. }, false) => String::new(),
        (Proposal::CompanyLine { section, replaces, .. }, true) if !replaces.is_empty() => format!("Updated the company page under {section}."),
        (Proposal::CompanyLine { section, .. }, true) => format!("Added to the company page under {section}."),
        (Proposal::CompanyLine { replaces, .. }, false) if !replaces.is_empty() => "Not updated.".into(),
        (Proposal::CompanyLine { .. }, false) => "Not added.".into(),
        (Proposal::Owns, true) => "Used: your update to what you own is in what-you-own.md now.".into(),
        (Proposal::Reference { name }, true) => format!("Used: the shared reference {name} is there now, and you keep it."),
        (Proposal::CompanyPage { .. }, true) => "Used: your change to the company page is on it now.".into(),
        (Proposal::Profile(_), true) => "Used: your profile reads your update now, and your handbook shows it from your next run.".into(),
        (Proposal::Responsibility { after: Some(_), .. }, true) => "Used: your responsibility reads exactly as the card showed it, and your handbook shows it from your next run.".into(),
        (Proposal::Responsibility { after: None, .. }, true) => "Used: that responsibility is dropped.".into(),
        (Proposal::Responsibility { after: None, .. }, false) => "Not used: that responsibility stays yours.".into(),
        (_, false) => "Not used.".into(),
    }
}

/// Whether two cards ask the same question: the same words and choices, whatever their case and spacing, about the same
/// files and link. Two cards about one thing can ask different ones: to draft an email, then to send it. Pure.
pub fn same_question(a: &Card, b: &Card) -> bool {
    let plain = |s: &String| s.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
    let choices = |c: &Card| match &c.ask {
        CardAsk::Choices { choices, .. } => choices.iter().map(plain).collect(),
        _ => vec![],
    };
    let files = |c: &Card| c.file.iter().chain(c.files.iter().map(|f| &f.path)).cloned().collect::<Vec<_>>();
    std::mem::discriminant(&a.ask) == std::mem::discriminant(&b.ask)
        && plain(&a.message) == plain(&b.message)
        && choices(a) == choices(b)
        && files(a) == files(b)
        && a.link == b.link
}

/// Your reply on a card that asks `ask`, as it reaches another card about the same thing that asks `other`, or None
/// when it does not fit there: a choice reaches only a card offering the same label, whatever its case.
pub fn same_reply(ask: &CardAsk, reply: &CardReply, other: &CardAsk) -> Option<CardReply> {
    match (ask, reply, other) {
        (CardAsk::Choices { choices, .. }, CardReply::Choice { index }, CardAsk::Choices { choices: theirs, .. }) => {
            let label = choices.get(*index)?.to_lowercase();
            theirs.iter().position(|c| c.to_lowercase() == label).map(|index| CardReply::Choice { index })
        }
        (_, CardReply::Choice { .. }, _) => None,
        _ => Some(reply.clone()),
    }
}

/// The fixed message your answer sends to the employee, or None when it sends nothing (a dismissed chore, news you
/// saw). An answer in your own words is your words as you typed them, on any card: on news, a follow-up that also
/// counts as seeing it. Later is `answer`'s.
fn answer_text(ask: &CardAsk, reply: &CardReply, ceo: &str) -> Result<Option<String>> {
    let unfit = || AppError::invalid("That answer does not fit this card.");
    let text = match (ask, reply) {
        (CardAsk::News, CardReply::Seen) => return Ok(None),
        (_, CardReply::Text { text }) => Some(text.trim()).filter(|t| !t.is_empty()).ok_or_else(|| AppError::invalid("Type your answer first."))?.to_string(),
        (CardAsk::News, _) | (_, CardReply::Seen) => return Err(unfit()),
        (CardAsk::Choices { choices, .. }, CardReply::Choice { index }) => format!("Chose: {}.", choices.get(*index).ok_or_else(unfit)?),
        (CardAsk::Items { verb, items }, CardReply::Items { picks }) => items_text(verb, items, picks, ceo)?,
        (CardAsk::Choices { .. } | CardAsk::Items { .. }, CardReply::Reject) => REJECTED.into(),
        (CardAsk::Chore { subject, .. }, CardReply::Done) => match subject.strip_prefix(SIGN_IN) {
            Some(site) => format!("{ceo} signed in to {site}. Carry on with what was waiting on it."),
            // Done is what they say, not a check: Chrome can still be down.
            None => format!(
                "{ceo} pressed Done on reconnecting Chrome. Check with list_connected_browsers first. If Chrome is connected, carry on \
with what was waiting on it. If it is still not connected, say so in one line and stop. Do not raise another Chrome card in this run."
            ),
        },
        (CardAsk::Chore { .. }, CardReply::Dismiss) => return Ok(None),
        (CardAsk::Task { .. }, CardReply::Done) => format!("{ceo} did it."),
        (CardAsk::Task { .. }, CardReply::Cant) => format!("{ceo} can't do this. Find another way, or say exactly what you need from them."),
        _ => return Err(unfit()),
    };
    Ok(Some(text))
}

/// `Post d1, d3. Skip d2 (Pat: 'too late'). No answer on d4.`, in the card's order.
fn items_text(verb: &str, items: &[CardItem], picks: &[ItemPick], ceo: &str) -> Result<String> {
    if let Some(p) = picks.iter().find(|p| !items.iter().any(|i| i.id == p.id)) {
        return Err(AppError::invalid(format!("'{}' is not on this card.", p.id)));
    }
    let (mut plain, mut noted, mut untouched) = (vec![], vec![], vec![]);
    for i in items {
        let pick = picks.iter().find(|p| p.id == i.id);
        let tick = pick.is_some_and(|p| p.tick);
        let note = pick.and_then(|p| p.note.as_deref()).map(one_line).filter(|n| !n.is_empty()).map(|n| clip(&n, NOTE_CHARS));
        match (tick, note) {
            (true, None) => plain.push(i.id.as_str()),
            (true, Some(n)) => noted.push(format!("{verb} {} ({ceo}: '{n}').", i.id)),
            (false, Some(n)) => noted.push(format!("Skip {} ({ceo}: '{n}').", i.id)),
            (false, None) => untouched.push(i.id.as_str()),
        }
    }
    if plain.is_empty() && noted.is_empty() {
        return Err(AppError::invalid("Tick or note at least one item."));
    }
    let mut parts = vec![];
    if !plain.is_empty() {
        parts.push(format!("{verb} {}.", plain.join(", ")));
    }
    parts.extend(noted);
    if !untouched.is_empty() {
        parts.push(format!("No answer on {}.", untouched.join(", ")));
    }
    Ok(parts.join(" "))
}

/// Whether `ceo` decided `card` as the employee recommended, read from its stored answer: Some(true) when they tapped
/// the recommended choice, or ticked exactly the recommended items with no note, and edited nothing on it. None
/// when the card is no decision of theirs to count: not a choice or a list, a proposal OmegaStar carries out, not
/// answered yet, put off with Later, or settled without them (replaced or withdrawn). A list with no item
/// recommended, a typed answer and a No are Some(false). Pure.
pub fn as_recommended(card: &Card, ceo: &str) -> Option<bool> {
    let answer = card.answer.as_ref().filter(|_| card.proposal.is_none())?;
    let recommended = match &card.ask {
        CardAsk::Choices { recommended, .. } => CardReply::Choice { index: *recommended },
        CardAsk::Items { items, .. } => CardReply::Items {
            picks: items.iter().filter(|i| i.recommended).map(|i| ItemPick { id: i.id.clone(), tick: true, note: None }).collect(),
        },
        _ => return None,
    };
    match answer.how {
        AnswerHow::Dismissed | AnswerHow::Replaced | AnswerHow::Withdrawn => None,
        AnswerHow::Typed | AnswerHow::Rejected => Some(false),
        // The fixed text a tap sends is the only trace of which button it was, so the tap is compared by it.
        AnswerHow::Tapped => Some(!card.edited && edited_items(&card.ask).is_empty() && answer_text(&card.ask, &recommended, ceo).ok().flatten().is_some_and(|t| t == answer.text)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// `args` with a question and a key, as most cards need.
    fn asked(mut args: Value) -> Value {
        let o = args.as_object_mut().unwrap();
        o.entry("message").or_insert(json!("Boost it?"));
        o.entry("key").or_insert(json!("boost"));
        args
    }

    fn ask_of(args: Value) -> CardAsk {
        card(&asked(args)).unwrap().ask
    }

    fn err(args: Value) -> String {
        card(&asked(args)).unwrap_err().message
    }

    #[test]
    fn choices_need_one_to_four_distinct_labels_and_one_recommendation() {
        let ok = ask_of(json!({ "choices": [{ "label": " Try it for a day " }, { "label": "Try it for a week", "recommended": true }] }));
        assert_eq!(ok, CardAsk::Choices { choices: vec!["Try it for a day".into(), "Try it for a week".into()], recommended: 1, details: vec![] });
        assert_eq!(ask_of(json!({ "choices": [{ "label": "Merge" }] })), CardAsk::Choices { choices: vec!["Merge".into()], recommended: 0, details: vec![] }, "one choice is the one recommended");
        let five: Vec<Value> = (0..5).map(|i| json!({ "label": format!("Option {i}"), "recommended": i == 0 })).collect();
        assert_eq!(err(json!({ "choices": five })), "Give 1 to 4 choices.");
        assert_eq!(err(json!({ "choices": [{ "label": "Yes" }, { "label": "Soon" }] })), "Mark exactly one choice with recommended: true: the one you recommend.");
        assert_eq!(err(json!({ "choices": [{ "label": "Yes", "recommended": true }, { "label": "Soon", "recommended": true }] })), "Mark exactly one choice with recommended: true: the one you recommend.");
        for built_in in ["Not now", " not now. ", "Later", "No", "NO!"] {
            let e = err(json!({ "choices": [{ "label": "Merge", "recommended": true }, { "label": built_in }] }));
            assert_eq!(e, "Every card has Later and No built in: give only the ways to go ahead.", "{built_in}");
        }
        assert!(err(json!({ "choices": [{ "label": "Yes", "recommended": true }, { "label": "yes" }] })).contains("'yes' is there twice"));
        assert!(err(json!({ "choices": [{ "label": "Yes", "recommended": true }, { "label": " " }] })).starts_with("Each choice needs a label"));
        assert!(err(json!({ "choices": [{ "label": "Yes", "recommended": true }, { "label": "x".repeat(41) }] })).starts_with("Each choice needs a label"));
    }

    #[test]
    fn items_need_short_unique_ids_and_text() {
        let long = "y".repeat(2000);
        let about = " 1 star, 3 May:\n\"Too slow.\" ";
        let CardAsk::Items { verb, items } = ask_of(json!({ "items": [{ "id": " d1 ", "text": "Reply to the launch post", "about": about, "recommended": true }, { "id": "d2", "text": long, "about": " " }], "itemVerb": " Post " })) else { panic!("items") };
        assert_eq!(verb, "Post");
        assert_eq!(items[0], CardItem { id: "d1".into(), text: "Reply to the launch post".into(), about: Some("1 star, 3 May: \"Too slow.\"".into()), recommended: true, file: None, when: None, edited: false });
        assert!(!items[1].recommended && items[1].text.chars().count() == 2000, "never clipped");
        assert_eq!(items[1].about, None, "a blank about counts as left out");
        assert!(err(json!({ "items": [{ "id": "d1", "text": "y".repeat(2001) }] })).starts_with("Item 'd1': text is at most 2000 characters (it has 2001)"));
        assert!(err(json!({ "items": [{ "id": "d1", "text": "a", "about": "y".repeat(201) }] })).starts_with("Item 'd1': about is one line of at most 200 characters (it has 201)"));
        let CardAsk::Items { verb, .. } = ask_of(json!({ "items": [{ "id": "a", "text": "One" }] })) else { panic!("items") };
        assert_eq!(verb, "Approve");
        let eleven: Vec<Value> = (0..11).map(|i| json!({ "id": format!("d{i}"), "text": "x" })).collect();
        assert_eq!(err(json!({ "items": eleven })), "Give at most 10 items.");
        assert!(err(json!({ "items": [{ "id": "d1", "text": "a" }, { "id": "d1", "text": "b" }] })).contains("'d1' is there twice"));
        assert!(err(json!({ "items": [{ "id": "x".repeat(21), "text": "a" }] })).starts_with("Each item needs an id"));
        assert_eq!(err(json!({ "items": [{ "id": "d1", "text": " " }] })), "Item 'd1' needs its text.");
        assert!(err(json!({ "items": [{ "id": "d1", "text": "a" }], "itemVerb": "x".repeat(21) })).starts_with("itemVerb"));
    }

    #[test]
    fn choices_items_and_tasks_can_say_more_in_one_line() {
        let CardAsk::Choices { details, .. } = ask_of(json!({ "choices": [{ "label": "Book it", "recommended": true, "detail": " Holds the date.\nRefundable. " }, { "label": "Book next month" }] })) else { panic!("choices") };
        assert_eq!(details, vec![Some("Holds the date. Refundable.".to_string()), None], "one per choice, by index");
        let CardAsk::Choices { details, .. } = ask_of(json!({ "choices": [{ "label": "Book it", "recommended": true, "detail": " " }, { "label": "Wait" }] })) else { panic!("choices") };
        assert!(details.is_empty(), "no detail on any choice is no details");
        let e = err(json!({ "choices": [{ "label": "Book it", "recommended": true, "detail": "y".repeat(141) }] }));
        assert_eq!(e, "Choice 'Book it': detail is one line of at most 140 characters (it has 141).");
        let CardAsk::Items { items, .. } = ask_of(json!({ "items": [{ "id": "blog", "text": "Post it.", "when": " Mon 7 Dec,\n2 am " }, { "id": "forum", "text": "Post it." }] })) else { panic!("items") };
        assert_eq!((items[0].when.as_deref(), items[1].when.as_deref()), (Some("Mon 7 Dec, 2 am"), None));
        let e = err(json!({ "items": [{ "id": "blog", "text": "Post it.", "when": "y".repeat(25) }] }));
        assert!(e.starts_with("Item 'blog': when is a short time of at most 24 characters (it has 25)"), "{e}");
        let task = ask_of(json!({ "task": { "steps": "Sign up to the forum.", "after": " forum " } }));
        assert_eq!(task, CardAsk::Task { steps: "Sign up to the forum.".into(), url: None, after: Some("forum".into()) });
        assert!(err(json!({ "task": { "steps": "Sign up.", "after": "x".repeat(21) } })).starts_with("A task's after is the id of the item"));
        assert_eq!(ask_of(json!({ "task": { "steps": "Sign up.", "after": " " } })), CardAsk::Task { steps: "Sign up.".into(), url: None, after: None }, "a blank after counts as left out");
    }

    #[test]
    fn a_card_asks_one_short_thing() {
        let yes_no = json!([{ "label": "Merge", "recommended": true }]);
        assert!(err(json!({ "message": "FYI: signups are up." })).starts_with("Give one of choices (e.g. Merge), items, chore, task, question or news."), "an update is not a card");
        assert!(err(json!({ "choices": [], "chore": "", "question": false })).starts_with("Give one of choices"));
        let several = "Use one of choices, items, chore, task, question or news in a card, not several.";
        assert_eq!(err(json!({ "choices": [{ "label": "A", "recommended": true }, { "label": "B" }], "chore": "chrome" })), several);
        assert_eq!(err(json!({ "question": true, "news": true })), several);
        assert!(err(json!({ "message": "x".repeat(81), "choices": yes_no })).contains("at most 80 characters (yours has 81)"));
        assert_eq!(err(json!({ "message": "Merge #12? And #13?", "choices": yes_no })), "A card asks one thing. Raise one card for each decision.");
        assert!(err(json!({ "why": "y".repeat(141), "choices": yes_no })).starts_with("why is one line of at most 140 characters (yours has 141)"));
        let c = card(&json!({ "message": " Merge PR #12? ", "why": "Busiest page.\nReviewed.", "key": "PR #12", "choices": yes_no })).unwrap();
        assert_eq!((c.message.as_str(), c.why.as_deref(), c.key.as_deref()), ("Merge PR #12?", Some("Busiest page. Reviewed."), Some("ask:pr-#12")));
        assert!(card(&json!({ "message": "Merge PR #12?", "choices": yes_no })).unwrap_err().message.starts_with("Add a key"));
        assert!(card(&json!({ "message": "The sale is live.", "news": true })).unwrap_err().message.starts_with("Add a key"), "news names what it is about too");
        let chore = card(&json!({ "message": "Reconnect Chrome.", "chore": "chrome" })).unwrap();
        assert_eq!(chore.key.as_deref(), Some("chore:chrome"), "a chore needs no key of its own");
    }

    #[test]
    fn a_card_is_a_task_a_question_or_news_too() {
        assert_eq!(
            ask_of(json!({ "task": { "steps": " Open the bank's site.\nApprove the new payee. ", "url": "https://bank.example.com/payees" } })),
            CardAsk::Task { steps: "Open the bank's site.\nApprove the new payee.".into(), url: Some("https://bank.example.com/payees".into()), after: None }
        );
        assert_eq!(ask_of(json!({ "task": { "steps": "Sign the form." } })), CardAsk::Task { steps: "Sign the form.".into(), url: None, after: None });
        assert!(err(json!({ "task": { "url": "https://example.com" } })).starts_with("task is {steps, url}"));
        assert!(err(json!({ "task": "Sign the form." })).starts_with("task is {steps, url}"));
        assert!(err(json!({ "task": { "steps": "y".repeat(1001) } })).starts_with("A task's steps are at most 1000 characters (yours have 1001)"));
        assert!(err(json!({ "task": { "steps": "Sign it.", "url": "ftp://example.com" } })).starts_with("A link is a web address"));
        assert_eq!(ask_of(json!({ "question": true })), CardAsk::Question);
        assert_eq!(ask_of(json!({ "news": true, "choices": [] })), CardAsk::News);
    }

    #[test]
    fn a_chore_is_chrome_or_a_sign_in_on_its_page() {
        assert_eq!(ask_of(json!({ "chore": "Sign-In: Acme" })), CardAsk::Chore { subject: "sign-in:acme".into(), url: None });
        assert_eq!(
            ask_of(json!({ "chore": "sign-in:acme", "url": " https://acme.example.com/login " })),
            CardAsk::Chore { subject: "sign-in:acme".into(), url: Some("https://acme.example.com/login".into()) }
        );
        assert!(err(json!({ "choices": [{ "label": "Go" }], "url": "https://example.com" })).starts_with("url goes with chore"));
        assert_eq!(chore_subject(" Chrome ").unwrap(), CHROME);
        assert_eq!(chore_subject("sign-in:app.example-bank.com").unwrap(), sign_in("app.example-bank.com"));
        for bad in ["gmail", "account", "sign-in:", "sign-in:acme/login", &format!("sign-in:{}", "a".repeat(41))] {
            assert_eq!(chore_subject(bad).unwrap_err().message, "chore must be 'chrome' or 'sign-in:<site>', for example 'sign-in:acme'.", "{bad}");
        }
    }

    #[test]
    fn a_card_can_show_the_text_file_it_is_about() {
        let yes_no = json!([{ "label": "Send", "recommended": true }]);
        let c = card(&asked(json!({ "choices": yes_no, "file": " workspace/drafts/Reply.MD " }))).unwrap();
        assert_eq!(c.file.as_deref(), Some("workspace/drafts/Reply.MD"));
        assert_eq!(card(&asked(json!({ "choices": yes_no, "file": "" }))).unwrap().file, None);
        assert!(card(&asked(json!({ "items": [{ "id": "d1", "text": "One" }], "file": "/tmp/notes.txt" }))).is_ok());
        assert!(card(&asked(json!({ "task": { "steps": "Sign it." }, "file": "workspace/form.md" }))).is_ok());
        for bad in ["workspace/drafts/reply.pdf", "workspace/drafts", "notes.md.sh"] {
            assert!(err(json!({ "choices": yes_no, "file": bad })).starts_with("file must be a markdown or text file"), "{bad}");
        }
        assert!(card(&json!({ "message": "Reconnect Chrome.", "chore": "chrome", "file": "a.md" })).unwrap_err().message.starts_with("file goes with any card but a chore"));
    }

    #[test]
    fn a_card_can_play_the_video_or_recording_it_is_about() {
        let go = json!([{ "label": "Post", "recommended": true }]);
        for ok in ["workspace/clips/Intro.MP4", "a.mov", "a.m4v", "a.webm", "voice.mp3", "voice.m4a", "voice.wav", "voice.ogg"] {
            assert_eq!(card(&asked(json!({ "choices": go, "file": ok }))).unwrap().file.as_deref(), Some(ok));
        }
        assert_eq!(file_kind("a.MOV"), Some(FileKind::Video));
        assert_eq!(file_kind("a.ogg"), Some(FileKind::Audio));
        assert_eq!(file_kind("a.md"), Some(FileKind::Text));
        assert_eq!(file_kind("a.pdf"), None);
        assert!(err(json!({ "choices": go, "file": "clip.avi" })).contains("a video (.mp4, .mov, .m4v or .webm) or a recording (.mp3, .m4a, .wav or .ogg)"));
    }

    #[test]
    fn a_card_compares_two_to_four_labelled_files() {
        let go = json!([{ "label": "Use After", "recommended": true }]);
        let pair = json!([{ "label": " Before ", "path": " clips/old.mp4 " }, { "label": "After", "path": "clips/new.mp4" }]);
        let c = card(&asked(json!({ "choices": go, "files": pair }))).unwrap();
        assert_eq!(c.files, vec![LabelledFile { label: "Before".into(), path: "clips/old.mp4".into() }, LabelledFile { label: "After".into(), path: "clips/new.mp4".into() }]);
        assert_eq!(c.file, None);
        assert!(card(&asked(json!({ "choices": go, "files": [] }))).unwrap().files.is_empty(), "an empty list counts as left out");
        let f = |label: &str, path: &str| json!({ "label": label, "path": path });
        let files_err = |files: Value| err(json!({ "choices": go, "files": files }));
        assert!(files_err(json!([f("Only", "a.mp4")])).starts_with("files is 2 to 4 labelled files to compare"));
        assert!(files_err(json!((0..5).map(|i| f(&format!("Take {i}"), "a.mp4")).collect::<Vec<_>>())).starts_with("files is 2 to 4 labelled files to compare"));
        assert!(files_err(json!([f(" ", "a.mp4"), f("B", "b.mp4")])).starts_with("Each of files needs a label of 1 to 24 characters"));
        assert!(files_err(json!([f(&"l".repeat(25), "a.mp4"), f("B", "b.mp4")])).starts_with("Each of files needs a label"));
        assert!(files_err(json!([f("A", ""), f("B", "b.mp4")])).starts_with("Each of files needs a label"));
        assert_eq!(files_err(json!([f("Take", "a.mp4"), f("take", "b.mp4")])), "Each of files needs its own label: 'take' is there twice.");
        assert!(files_err(json!([f("A", "a.mp4"), f("B", "b.pdf")])).starts_with("files must be markdown or text files"));
        assert!(files_err(json!(["a.mp4", "b.mp4"])).starts_with("files is 2 to 4 labelled files to compare"));
        assert_eq!(err(json!({ "choices": go, "files": pair, "file": "draft.md" })), "Give file for one file, or files to compare several, not both.");
        assert!(card(&json!({ "message": "Reconnect Chrome.", "chore": "chrome", "files": pair })).unwrap_err().message.starts_with("files go with any card but a chore"));
        let shows = json!([{ "label": "Why", "text": "Shorter." }, { "label": "Takes", "text": "Two cuts.", "shows": "file" }]);
        assert_eq!(card(&asked(json!({ "choices": go, "files": pair, "brief": shows }))).unwrap().brief[1].shows, Some(Shows::File), "a brief row shows the files as it shows a file");
    }

    #[test]
    fn a_list_item_can_carry_its_own_file() {
        let items = json!([
            { "id": "c1", "text": "Post the morning clip.", "file": " clips/morning.mp4 " },
            { "id": "c2", "text": "Post the caption.", "file": "" },
        ]);
        let CardAsk::Items { items, .. } = ask_of(json!({ "items": items })) else { panic!("a list") };
        assert_eq!((items[0].file.as_deref(), items[1].file.as_deref()), (Some("clips/morning.mp4"), None));
        assert_eq!(
            err(json!({ "items": [{ "id": "c1", "text": "Post it.", "file": "clip.avi" }] })),
            "Item 'c1': file must be a markdown or text file (.md or .txt), a video (.mp4, .mov, .m4v or .webm) or a recording (.mp3, .m4a, .wav or .ogg), so it shows in the item."
        );
    }

    #[test]
    fn a_card_can_carry_a_link_and_up_to_three_images() {
        let go = json!([{ "label": "Merge", "recommended": true }]);
        let c = card(&asked(json!({ "choices": go, "link": " https://example.com/acme/site/pull/12 ", "images": [" shots/before.png", "shots/after.JPG", ""] }))).unwrap();
        assert_eq!(c.link.as_deref(), Some("https://example.com/acme/site/pull/12"));
        assert_eq!(c.images, vec!["shots/before.png".to_string(), "shots/after.JPG".to_string()]);
        assert!(card(&asked(json!({ "news": true, "link": "http://example.com" }))).is_ok());
        for bad in ["example.com/pull/12", "javascript:alert(1)", "file:///etc/hosts", "https://", "https:///path", "https://example.com/a b"] {
            assert!(err(json!({ "choices": go, "link": bad })).starts_with("A link is a web address"), "{bad}");
        }
        assert_eq!(err(json!({ "choices": go, "images": ["a.png", "b.png", "c.png", "d.png"] })), "Give at most 3 images.");
        assert!(err(json!({ "choices": go, "images": ["chart.svg"] })).starts_with("images must be png, jpg, gif or webp files"));
    }

    #[test]
    fn a_brief_is_a_few_labelled_rows_placing_the_attachments() {
        let go = json!([{ "label": "Merge", "recommended": true }]);
        let rows = json!([
            { "label": " The problem ", "text": " Grouped cards leave out the line.\n\n- One\n- Two " },
            { "label": "The fix", "text": "Show it.", "shows": "images" },
            { "label": "If you\nmerge", "text": "Only the Inbox changes.", "shows": "link" },
        ]);
        let c = card(&asked(json!({ "choices": go, "brief": rows, "images": ["a.png"], "link": "https://example.com/pull/12" }))).unwrap();
        assert_eq!(c.brief[0], BriefRow { label: "The problem".into(), text: "Grouped cards leave out the line.\n\n- One\n- Two".into(), shows: None });
        assert_eq!((c.brief[1].shows, c.brief[2].label.as_str(), c.brief[2].shows), (Some(Shows::Images), "If you merge", Some(Shows::Link)));
        assert!(card(&asked(json!({ "choices": go, "brief": [] }))).unwrap().brief.is_empty(), "an empty brief counts as left out");
        let row = |label: &str, text: &str| json!({ "label": label, "text": text });
        let brief_err = |brief: Value| err(json!({ "choices": go, "brief": brief, "file": "draft.md" }));
        assert!(brief_err(json!([row("Who", "Tim")])).starts_with("brief is 2 to 5 labelled rows"));
        assert!(brief_err(json!((0..6).map(|i| row(&format!("Row {i}"), "x")).collect::<Vec<_>>())).starts_with("brief is 2 to 5 labelled rows"));
        assert!(brief_err(json!([row(" ", "x"), row("B", "y")])).starts_with("Each brief row needs a label of 1 to 24 characters"));
        assert!(brief_err(json!([row(&"l".repeat(25), "x"), row("B", "y")])).starts_with("Each brief row needs a label"));
        assert_eq!(brief_err(json!([row("Who", " "), row("B", "y")])), "Brief row 'Who': text is 1 to 400 characters (it has 0). Say each fact once; a longer draft goes in file.");
        assert!(brief_err(json!([row("Who", &"y".repeat(401)), row("B", "y")])).starts_with("Brief row 'Who': text is 1 to 400 characters (it has 401)"));
        assert!(card(&asked(json!({ "choices": go, "brief": [row("Who", &"y".repeat(400)), row("B", "y")] }))).is_ok());
        let shows = |s: &str| json!([row("Who", "Tim"), { "label": "Draft", "text": "Here.", "shows": s }]);
        assert_eq!(brief_err(shows("images")), "Brief row 'Draft' shows the card's images, but the card has none. Add it, or leave shows out.");
        assert!(brief_err(shows("link")).starts_with("Brief row 'Draft' shows the card's link, but the card has none"));
        assert_eq!(brief_err(shows("picture")), "Brief row 'Draft': shows is one of images, file or link.");
        assert_eq!(card(&asked(json!({ "choices": go, "brief": shows("file"), "file": "draft.md" }))).unwrap().brief[1].shows, Some(Shows::File));
        let twice = json!([{ "label": "Who", "text": "Tim", "shows": "file" }, { "label": "Draft", "text": "Here.", "shows": "file" }]);
        assert_eq!(brief_err(twice), "One brief row at most shows each attachment: 'Who' and 'Draft' both show it.");
        assert!(brief_err(json!("The fix: show it.")).starts_with("brief is a list of rows"));
        assert!(brief_err(json!([row("Who", "Tim"), "Draft"])).starts_with("Each brief row is"));
        assert!(brief_err(json!([row("Who", "Tim"), { "label": "Draft", "text": "Here.", "shows": true }])).starts_with("Each brief row is"));
    }

    #[test]
    fn keys_are_short_plain_names() {
        assert_eq!(ask_key(" ask:Spring  Sale ").unwrap(), "ask:spring-sale");
        assert_eq!(key_label("ask:pr:12"), "pr:12");
        for bad in ["x", "pr 12!", &"k".repeat(61)] {
            assert!(ask_key(bad).unwrap_err().message.starts_with("key names what the card is about"), "{bad}");
        }
    }

    fn items() -> CardAsk {
        let item = |id: &str| CardItem { id: id.into(), text: format!("Draft {id}"), about: None, recommended: false, file: None, when: None, edited: false };
        CardAsk::Items { verb: "Post".into(), items: vec![item("d1"), item("d2"), item("d3"), item("d4")] }
    }

    /// `ask` with these items edited to these texts.
    fn edit(mut ask: CardAsk, edits: &[(&str, &str)]) -> CardAsk {
        let CardAsk::Items { items, .. } = &mut ask else { panic!("items") };
        for i in items {
            if let Some((_, text)) = edits.iter().find(|(id, _)| *id == i.id) {
                (i.text, i.edited) = (text.to_string(), true);
            }
        }
        ask
    }

    fn pick(id: &str, tick: bool, note: Option<&str>) -> ItemPick {
        ItemPick { id: id.into(), tick, note: note.map(String::from) }
    }

    #[test]
    fn answers_are_fixed_text() {
        let choices = CardAsk::Choices { choices: vec!["Try it".into(), "Try it for a week".into()], recommended: 0, details: vec![] };
        assert_eq!(answer_text(&choices, &CardReply::Choice { index: 0 }, "Pat").unwrap().as_deref(), Some("Chose: Try it."));
        assert_eq!(answer_text(&choices, &CardReply::Choice { index: 2 }, "Pat").unwrap_err().message, "That answer does not fit this card.");
        for ask in [&choices, &items()] {
            assert_eq!(answer_text(ask, &CardReply::Reject, "Pat").unwrap().as_deref(), Some(REJECTED));
        }
        assert!(answer_text(&choices, &CardReply::Done, "Pat").is_err());

        let picks = vec![pick("d1", true, None), pick("d2", false, Some("too late")), pick("d3", true, Some(" ")), pick("d4", false, None)];
        assert_eq!(
            answer_text(&items(), &CardReply::Items { picks }, "Pat").unwrap().as_deref(),
            Some("Post d1, d3. Skip d2 (Pat: 'too late'). No answer on d4.")
        );
        let noted = vec![pick("d2", true, Some("shorter"))];
        assert_eq!(answer_text(&items(), &CardReply::Items { picks: noted }, "Pat").unwrap().as_deref(), Some("Post d2 (Pat: 'shorter'). No answer on d1, d3, d4."));
        assert_eq!(answer_text(&items(), &CardReply::Items { picks: vec![pick("d1", false, None)] }, "Pat").unwrap_err().message, "Tick or note at least one item.");
        assert_eq!(answer_text(&items(), &CardReply::Items { picks: vec![pick("d9", true, None)] }, "Pat").unwrap_err().message, "'d9' is not on this card.");

        let chrome = CardAsk::Chore { subject: CHROME.into(), url: None };
        let back = answer_text(&chrome, &CardReply::Done, "Pat").unwrap().unwrap();
        assert!(back.starts_with("Pat pressed Done on reconnecting Chrome. Check with list_connected_browsers first."), "{back}");
        assert!(back.contains("If it is still not connected, say so in one line and stop. Do not raise another Chrome card"), "{back}");
        let acme = CardAsk::Chore { subject: sign_in("acme"), url: Some("https://acme.example.com".into()) };
        assert_eq!(answer_text(&acme, &CardReply::Done, "Pat").unwrap().as_deref(), Some("Pat signed in to acme. Carry on with what was waiting on it."));
        assert_eq!(answer_text(&acme, &CardReply::Dismiss, "Pat").unwrap(), None);
        assert!(answer_text(&acme, &CardReply::Reject, "Pat").is_err(), "a chore is done or not now");
        assert!(answer_text(&acme, &CardReply::Choice { index: 0 }, "Pat").is_err());

        let task = CardAsk::Task { steps: "Sign the form.".into(), url: None, after: None };
        assert_eq!(answer_text(&task, &CardReply::Done, "Pat").unwrap().as_deref(), Some("Pat did it."));
        assert_eq!(answer_text(&task, &CardReply::Cant, "Pat").unwrap().as_deref(), Some("Pat can't do this. Find another way, or say exactly what you need from them."));
        assert!(answer_text(&task, &CardReply::Reject, "Pat").is_err(), "Can't is a task's no");
        assert!(answer_text(&CardAsk::Question, &CardReply::Done, "Pat").is_err(), "a question is answered in words");
        assert_eq!(answer_text(&CardAsk::News, &CardReply::Seen, "Pat").unwrap(), None, "seen sends nothing");
        assert!(answer_text(&CardAsk::News, &CardReply::Done, "Pat").is_err(), "news is seen, or followed up in words");
        assert!(answer_text(&choices, &CardReply::Seen, "Pat").is_err());

        let typed = CardReply::Text { text: " Only after the copy fix lands. ".into() };
        for ask in [&choices, &items(), &acme, &task, &CardAsk::Question, &CardAsk::News] {
            assert_eq!(answer_text(ask, &typed, "Pat").unwrap().as_deref(), Some("Only after the copy fix lands."), "your words on any card");
        }
        assert_eq!(answer_text(&choices, &CardReply::Text { text: " ".into() }, "Pat").unwrap_err().message, "Type your answer first.");
        assert!(answer_text(&choices, &CardReply::Ask { text: "Why?".into() }, "Pat").is_err(), "a question answers nothing");
    }

    #[test]
    fn later_brings_a_card_back_once_then_parks_it() {
        let at: Ts = "2026-10-30T02:00:00Z".parse().unwrap();
        let until = at + chrono::Duration::days(3);
        let mut c = Card::new("Book the venue?", None, Some("ask:venue".into()), CardAsk::Choices { choices: vec!["Book it".into()], recommended: 0, details: vec![] });
        answer(&mut c, &CardReply::Later { until }, "Pat", at).unwrap();
        let a = c.answer.clone().unwrap();
        assert_eq!((a.how, a.text.as_str(), c.back_at, c.parked), (AnswerHow::Dismissed, later_text("Pat", until).as_str(), Some(until), false));
        let day = until.with_timezone(&Local).format("%A, %-d %B").to_string();
        assert_eq!(a.text, format!("Later: Pat is busy, not a no. The card comes back to them on {day} by itself. Leave it as it is."));
        // Put off, it still waits: an answer before its day takes the place of Later, so it never comes back.
        let mut early = c.clone();
        answer(&mut early, &CardReply::Choice { index: 0 }, "Pat", at).unwrap();
        assert_eq!((early.answer.clone().map(|a| (a.how, a.text)), early.back_at), (Some((AnswerHow::Tapped, "Chose: Book it.".into())), None));
        assert_eq!(answer(&mut early, &CardReply::Choice { index: 0 }, "Pat", at).unwrap_err().message, "That card was already answered.");

        // It came back once, so Later parks it.
        (c.answer, c.back_at, c.times_back) = (None, None, 1);
        answer(&mut c, &CardReply::Later { until }, "Pat", at).unwrap();
        assert_eq!((c.answer.as_ref().map(|a| a.text.clone()), c.back_at, c.parked), (Some(parked_text("Pat")), None, true));
        assert_eq!(parked_text("Pat"), "Later again: Pat parked it. It stays in their Later list and no longer comes back by itself.");
        assert_eq!(answer(&mut c, &CardReply::Later { until }, "Pat", at).unwrap_err().message, "That card is parked already: answer it, or leave it in Later.");
        answer(&mut c, &CardReply::Choice { index: 0 }, "Pat", at).unwrap();
        assert_eq!((c.answer.as_ref().map(|a| (a.how, a.text.clone())), c.parked), (Some((AnswerHow::Tapped, "Chose: Book it.".into())), false), "any answer takes its place");

        let mut q = Card::new("Which bank holds the account?", None, Some("ask:bank".into()), CardAsk::Question);
        assert_eq!(answer(&mut q, &CardReply::Later { until: at }, "Pat", at).unwrap_err().message, "Pick a time after now.");
        answer(&mut q, &CardReply::Dismiss, "Pat", at).unwrap();
        assert_eq!(q.back_at, Some(tomorrow_morning(at)), "Not now from an older Inbox is Later until tomorrow morning");
        let mut news = Card::new("The sale is live.", None, Some("ask:sale".into()), CardAsk::News);
        assert!(answer(&mut news, &CardReply::Later { until }, "Pat", at).is_err(), "news is only seen");
        assert!(news.answer.is_none(), "left as it was");
        let mut chore = Card::new("Reconnect Chrome.", None, None, CardAsk::Chore { subject: CHROME.into(), url: None });
        answer(&mut chore, &CardReply::Dismiss, "Pat", at).unwrap();
        assert_eq!((chore.answer.as_ref().map(|a| a.text.as_str()), chore.back_at), (Some(""), None), "a chore's Not now sends nothing and never comes back");
    }

    #[test]
    fn no_card_text_has_an_em_dash() {
        // Every text here reaches an employee or you: the answers, Later's words, and what a card that does not fit says.
        assert!(!include_str!("cards.rs").contains('\u{2014}'));
    }

    #[test]
    fn a_decision_is_as_recommended_only_when_tapped_as_recommended_and_left_unedited() {
        let at = Utc::now();
        let answered = |ask: CardAsk, how: AnswerHow, text: &str| {
            let mut c = Card::new("Order more?", None, Some("ask:order".into()), ask);
            c.answer = Some(CardAnswer { at, how, text: text.into(), held: true });
            c
        };
        let choices = || CardAsk::Choices { choices: vec!["Skip".into(), "Order Zoë's 6".into()], recommended: 1, details: vec![] };
        assert_eq!(as_recommended(&answered(choices(), AnswerHow::Tapped, "Chose: Order Zoë's 6."), "Pat"), Some(true));
        assert_eq!(as_recommended(&answered(choices(), AnswerHow::Tapped, "Chose: Skip."), "Pat"), Some(false));
        assert_eq!(as_recommended(&answered(choices(), AnswerHow::Typed, "Chose: Order Zoë's 6."), "Pat"), Some(false), "own words");
        assert_eq!(as_recommended(&answered(choices(), AnswerHow::Rejected, REJECTED), "Pat"), Some(false));
        let mut edited = answered(choices(), AnswerHow::Tapped, "Chose: Order Zoë's 6.");
        edited.edited = true;
        assert_eq!(as_recommended(&edited, "Pat"), Some(false), "Pat changed its file first");
        for how in [AnswerHow::Dismissed, AnswerHow::Replaced, AnswerHow::Withdrawn] {
            assert_eq!(as_recommended(&answered(choices(), how, ""), "Pat"), None, "{how:?} is no decision of Pat's");
        }
        assert_eq!(as_recommended(&Card::new("Order more?", None, None, choices()), "Pat"), None, "not answered yet");
        let mut proposal = answered(choices(), AnswerHow::Tapped, "Chose: Order Zoë's 6.");
        proposal.proposal = Some(Proposal::Owns);
        assert_eq!(as_recommended(&proposal, "Pat"), None, "OmegaStar's proposal, not the routine's decision");
        assert_eq!(as_recommended(&answered(CardAsk::Question, AnswerHow::Typed, "Six."), "Pat"), None);
        let item = |id: &str, recommended: bool| CardItem { id: id.into(), text: "Hi Bo".into(), about: None, when: None, recommended, file: None, edited: false };
        let items = |recommended: bool| CardAsk::Items { verb: "Send".into(), items: vec![item("d1", recommended), item("d2", false)] };
        assert_eq!(as_recommended(&answered(items(true), AnswerHow::Tapped, "Send d1. No answer on d2."), "Pat"), Some(true));
        assert_eq!(as_recommended(&answered(items(true), AnswerHow::Tapped, "Send d1, d2."), "Pat"), Some(false));
        assert_eq!(as_recommended(&answered(items(false), AnswerHow::Tapped, "Send d1. No answer on d2."), "Pat"), Some(false), "nothing was recommended");
        let edited = edit(items(true), &[("d1", "Hi Zoë")]);
        assert_eq!(as_recommended(&answered(edited, AnswerHow::Tapped, "Send d1. No answer on d2."), "Pat"), Some(false), "Pat changed an item first");
    }

    #[test]
    fn tomorrow_morning_is_nine_on_the_next_local_day() {
        let at: Ts = "2026-10-30T23:30:00Z".parse().unwrap();
        let t = tomorrow_morning(at).with_timezone(&Local);
        assert_eq!(t.date_naive(), at.with_timezone(&Local).date_naive() + chrono::Days::new(1));
        assert_eq!(t.format("%H:%M").to_string(), "09:00");
    }

    #[test]
    fn a_choice_reaches_only_cards_offering_it() {
        let ours = CardAsk::Choices { choices: vec!["Merge".into(), "Merge after the fix".into()], recommended: 0, details: vec![] };
        let theirs = CardAsk::Choices { choices: vec!["Hold it".into(), "merge".into()], recommended: 0, details: vec![] };
        let other = CardAsk::Choices { choices: vec!["Hold it".into()], recommended: 0, details: vec![] };
        assert_eq!(same_reply(&ours, &CardReply::Choice { index: 0 }, &theirs), Some(CardReply::Choice { index: 1 }), "the same label, whatever its case");
        assert_eq!(same_reply(&ours, &CardReply::Choice { index: 0 }, &other), None);
        assert_eq!(same_reply(&ours, &CardReply::Choice { index: 1 }, &CardAsk::Question), None);
        assert_eq!(same_reply(&ours, &CardReply::Reject, &other), Some(CardReply::Reject));
    }

    #[test]
    fn a_list_grows_by_id_and_the_newer_text_wins() {
        let item = |id: &str, text: &str| CardItem { id: id.into(), text: text.into(), about: None, recommended: false, file: None, when: None, edited: false };
        let grown = grow([vec![item("pr:1", "Old one"), item("pr:2", "Two")], vec![item("pr:1", "New one"), item("pr:3", "Three")]]).unwrap();
        assert_eq!(grown, vec![item("pr:1", "New one"), item("pr:2", "Two"), item("pr:3", "Three")]);
        let many: Vec<CardItem> = (0..8).map(|i| item(&format!("a{i}"), "x")).collect();
        let more: Vec<CardItem> = (0..3).map(|i| item(&format!("b{i}"), "x")).collect();
        assert!(grow([many, more]).unwrap_err().message.contains("it would hold 11, past the 10 a card holds"));
    }

    #[test]
    fn a_list_that_grows_keeps_the_words_you_edited() {
        let item = |text: &str, edited: bool| CardItem { id: "d1".into(), text: text.into(), about: None, recommended: false, file: None, when: None, edited };
        let newer = CardItem { about: Some("Asks again".into()), when: Some("Mon 7 Dec".into()), recommended: true, file: Some("/w/d1.md".into()), ..item("New draft", false) };
        let kept = CardItem { text: "Hi Zoë".into(), edited: true, ..newer.clone() };
        assert_eq!(grow([vec![item("Hi Zoë", true)], vec![newer.clone()]]).unwrap(), vec![kept.clone()], "your words, and the rest as the employee has it now");
        assert_eq!(grow([vec![item("Hi Zoë", true)], vec![item("Second draft", false)], vec![newer]]).unwrap(), vec![kept], "however often it is raised again");
        assert_eq!(grow([vec![item("Hi Zoë", true)], vec![item("Hi Al", true)]]).unwrap(), vec![item("Hi Al", true)], "your newer edit wins");
    }

    #[test]
    fn an_answer_that_goes_on_gives_the_items_you_edited_word_for_word() {
        let told = |ask: CardAsk, how: AnswerHow| {
            let c = Card::new("Post these?", None, Some("ask:drafts".into()), ask);
            edited_text(&c, &CardAnswer { at: Utc::now(), how, text: "Post d1.".into(), held: false }, "Pat")
        };
        let rule = "before answering. When you use one, use it word for word as it is here, not your version or a copy in a file.";
        let long = "é".repeat(ITEM_CHARS);
        let one = edit(items(), &[("d3", &long)]);
        assert_eq!(told(one, AnswerHow::Tapped).unwrap(), format!("Pat edited d3 {rule}\n\nd3:\n{long}"), "in full, never clipped");
        let two = edit(items(), &[("d3", "Three"), ("d1", "Hi Zoë,\n\nIt ships Tuesday.")]);
        assert_eq!(told(two.clone(), AnswerHow::Typed).unwrap(), format!("Pat edited d1 and d3 {rule}\n\nd1:\nHi Zoë,\n\nIt ships Tuesday.\n\nd3:\nThree"));
        let three = edit(items(), &[("d1", "One"), ("d3", "Three"), ("d4", "Four")]);
        assert_eq!(told(three, AnswerHow::Tapped).unwrap(), format!("Pat edited d1, d3 and d4 {rule}\n\nd1:\nOne\n\nd3:\nThree\n\nd4:\nFour"));
        for how in [AnswerHow::Rejected, AnswerHow::Dismissed, AnswerHow::Withdrawn, AnswerHow::Replaced] {
            assert_eq!(told(two.clone(), how), None, "{how:?} sends nothing out");
        }
        assert_eq!(told(items(), AnswerHow::Tapped), None, "nothing edited");
    }

    #[test]
    fn an_item_you_edited_reaches_another_card_that_holds_it() {
        let card = |ask: CardAsk| Card::new("Post these?", None, Some("ask:drafts".into()), ask);
        let mut other = card(edit(items(), &[("d2", "Theirs, edited")]));
        share_edits(&card(edit(items(), &[("d1", "Hi Zoë")])), &mut other);
        assert_eq!(other.ask, edit(items(), &[("d1", "Hi Zoë"), ("d2", "Theirs, edited")]));
        let mut question = card(CardAsk::Question);
        share_edits(&card(edit(items(), &[("d1", "Hi Zoë")])), &mut question);
        assert_eq!(question.ask, CardAsk::Question);
    }

    #[test]
    fn a_card_about_something_written_without_it_wants_it_attached() {
        let card = |message: &str, ask: CardAsk| Card::new(message, None, Some("ask:x".into()), ask);
        let go = || CardAsk::Choices { choices: vec!["Go".into()], recommended: 0, details: vec![] };
        assert!(wants_attachment(&card("Merge PR #12?", go())));
        assert!(wants_attachment(&card("Send the supplier email?", go())));
        let mut why = card("Go ahead?", go());
        why.why = Some("The pull request fixes the pricing page.".into());
        assert!(wants_attachment(&why));
        assert!(!wants_attachment(&card("Book the bigger room?", go())));
        assert!(!wants_attachment(&card("Approve the draft?", CardAsk::Question)), "only decisions and tasks");
        assert!(!wants_attachment(&card("The new page is live.", CardAsk::News)));
        let mut linked = card("Merge PR #12?", go());
        linked.link = Some("https://example.com/pull/12".into());
        assert!(!wants_attachment(&linked));
        assert!(!wants_attachment(&card("Postpone the offsite?", go())), "a whole word");
        for media in ["Approve the new video?", "Use the shorter clip?", "Approve the film?", "Send the audio?", "Keep this recording?", "Sign the form?"] {
            assert!(wants_attachment(&card(media, go())), "{media}");
        }
        assert!(!wants_attachment(&card("Change the format?", go())), "a whole word");
        let mut compared = card("Which video goes out?", go());
        compared.files = vec![LabelledFile { label: "A".into(), path: "/w/a.mp4".into() }, LabelledFile { label: "B".into(), path: "/w/b.mp4".into() }];
        assert!(!wants_attachment(&compared));
        let clip = CardItem { id: "c1".into(), text: "Post it.".into(), about: None, recommended: false, file: Some("/w/c1.mp4".into()), when: None, edited: false };
        assert!(!wants_attachment(&card("Post these clips?", CardAsk::Items { verb: "Post".into(), items: vec![clip] })), "each item carries its own");
    }

    #[test]
    fn a_company_line_is_one_fact_keyed_by_its_section_and_text() {
        let c = company_line_card(" ## Who to ask ", "- Bo signs off refunds over 100.", "Three of us asked this week.", &[], "").unwrap();
        assert_eq!(c.message, ADD_LINE);
        assert_eq!(c.why.as_deref(), Some("Three of us asked this week."));
        assert_eq!(c.ask, CardAsk::Choices { choices: vec!["Add it".into()], recommended: 0, details: vec![] });
        assert_eq!(c.proposal, Some(Proposal::CompanyLine { section: "Who to ask".into(), line: "Bo signs off refunds over 100.".into(), replaces: vec![] }));
        let key = c.key.clone().unwrap();
        assert!(key.starts_with("company:who-to-ask:") && key.len() == "company:who-to-ask:".len() + 8, "{key}");
        assert_eq!(company_line_card("Who to ask", "Bo signs off refunds over 100.", "Again.", &[], "").unwrap().key, Some(key.clone()), "the same line is the same card");
        assert_ne!(company_line_card("Who to ask", "Cy signs off refunds.", "Again.", &[], "").unwrap().key, Some(key));
        assert!(company_line_card(" ", "A fact.", "Why.", &[], "").unwrap_err().message.starts_with("section is the page's heading"));
        assert!(company_line_card("Tools", &"y".repeat(301), "Why.", &[], "").unwrap_err().message.starts_with("line is one fact for everyone"));
        assert!(company_line_card("Tools", "We use Acme Mail.", "", &[], "").unwrap_err().message.starts_with("why is one line"));

        let mut c = c;
        answer(&mut c, &CardReply::Choice { index: 0 }, "Pat", Utc::now()).unwrap();
        assert_eq!(c.answer.map(|a| a.text), Some("Added to the company page under Who to ask.".into()));
        let mut no = company_line_card("Tools", "We use Acme Mail.", "Asked twice.", &[], "").unwrap();
        answer(&mut no, &CardReply::Reject, "Pat", Utc::now()).unwrap();
        assert_eq!(no.answer.map(|a| a.text), Some("Not added.".into()));
    }

    #[test]
    fn a_company_line_that_changes_one_on_the_page_replaces_it() {
        let page = "# Company page\n\n## Who to ask\n\n- Refunds over 100 go to Bo for sign off (Ada, 5 Nov 2026)\n- Invoices: Kofi.\n";
        let refused = company_line_card("Who to ask", "Refunds over 500 go to Bo for sign off", "The limit went up.", &[], page).unwrap_err().message;
        assert!(refused.contains("\"Refunds over 100 go to Bo for sign off (Ada, 5 Nov 2026)\"") && refused.contains("pass that line in replaces"), "{refused}");
        let beside = company_line_card("Who to ask", "Refunds over 100 go to Maren for sign off", "Bo moved teams.", &[], page).unwrap();
        assert_eq!(
            beside.brief,
            vec![BriefRow { label: "On the page".into(), text: "\"Refunds over 100 go to Bo for sign off (Ada, 5 Nov 2026)\" is already on the company page. If you add this, the page keeps both.".into(), shows: None }],
            "another name may be another rule, so it goes up, naming the line it is close to"
        );
        let new = company_line_card("Who to ask", "Payroll questions go to Kofi on Mondays", "Asked twice.", &[], page).unwrap();
        assert!(new.brief.is_empty(), "a new subject is added");

        let old = "- Refunds over 100 go to Bo for sign off (Ada, 5 Nov 2026)".to_string();
        let mut c = company_line_card("Who to ask", "Refunds over 100 go to Maren for sign off", "Bo moved teams.", &[old.clone(), old], page).unwrap();
        assert_eq!(c.message, UPDATE_LINE);
        assert_eq!(c.ask, CardAsk::Choices { choices: vec!["Update it".into()], recommended: 0, details: vec![] });
        let replaces = vec!["Refunds over 100 go to Bo for sign off (Ada, 5 Nov 2026)".to_string()];
        assert_eq!(c.proposal, Some(Proposal::CompanyLine { section: "Who to ask".into(), line: "Refunds over 100 go to Maren for sign off".into(), replaces }), "once, without its dash");
        answer(&mut c, &CardReply::Choice { index: 0 }, "Pat", Utc::now()).unwrap();
        assert_eq!(c.answer.map(|a| a.text), Some("Updated the company page under Who to ask.".into()));

        let gone = company_line_card("Who to ask", "Refunds go to Maren", "Bo moved teams.", &["Refunds go to Bo".into()], page).unwrap_err().message;
        assert!(gone.contains("not on it: \"Refunds go to Bo\""), "{gone}");

        let spaced = "## Who to ask\n\n- Refunds go to Bo.  Ask by Friday\n";
        let c = company_line_card("Who to ask", "Refunds go to Maren", "Bo moved teams.", &["Refunds go to Bo. Ask by Friday".into()], spaced).unwrap();
        let kept = Some(Proposal::CompanyLine { section: "Who to ask".into(), line: "Refunds go to Maren".into(), replaces: vec!["Refunds go to Bo.  Ask by Friday".into()] });
        assert_eq!(c.proposal, kept, "found despite its spacing, and kept as the page has it");

        let two = "## Who to ask\n\n- Refunds go to Bo.\n- Invoices go to Kofi on Mondays and Thursdays.\n";
        let repeat = company_line_card("Who to ask", "Invoices go to Kofi on Mondays and Thursdays", "Merged.", &["Refunds go to Bo.".into()], two).unwrap_err().message;
        assert!(repeat.contains("\"Invoices go to Kofi on Mondays and Thursdays.\""), "replacing one line does not let it repeat another: {repeat}");
    }

    /// A company line `line` under Who to ask, in place of `replaces`.
    fn line(line: &str, replaces: &[&str]) -> Proposal {
        Proposal::CompanyLine { section: "Who to ask".into(), line: line.into(), replaces: replaces.iter().map(|r| r.to_string()).collect() }
    }

    /// A company line `line` under How things work here, in place of `replaces`.
    fn here(line: &str, replaces: &[&str]) -> Proposal {
        Proposal::CompanyLine { section: "How things work here".into(), line: line.into(), replaces: replaces.iter().map(|r| r.to_string()).collect() }
    }

    #[test]
    fn two_company_lines_are_one_decision_when_they_say_or_replace_the_same() {
        let posts = line("Posts go out Monday, Wednesday and Friday on every channel", &["Posts go out daily."]);
        assert_eq!(Relation::Repeats, relation(&posts, &line("Every channel posts on Monday, Wednesday and Friday from now on", &[])), "the same thing in other words");
        assert_eq!(Relation::Repeats, relation(&posts, &line("Video goes up three days a week", &["Posts go out daily."])), "a line in common to replace");
        assert_eq!(Relation::Unrelated, relation(&posts, &line("Refunds over 100 go to Maren for sign off", &[])), "another subject in the same section");
        let elsewhere = here("Every channel posts on Monday, Wednesday and Friday from now on", &[]);
        assert_eq!(Relation::Unrelated, relation(&posts, &elsewhere), "a rule in another section may say some of the same");
        assert_eq!(Relation::Repeats, relation(&posts, &here("Video goes up three days a week", &["Posts go out daily."])), "but replaces the same line");
        let accents = line("Les remboursements passent par Zoë le vendredi", &[]);
        assert_eq!(Relation::Repeats, relation(&accents, &line("Les remboursements passent par Zoë chaque vendredi", &[])));
        assert_eq!(Relation::Unrelated, relation(&accents, &line("Les factures passent par Kofi le lundi", &[])));
        assert_eq!(Relation::Unrelated, relation(&posts, &Proposal::Owns), "only company lines are compared");
    }

    #[test]
    fn words_in_common_make_one_decision_only_when_no_detail_sets_the_lines_apart() {
        let cases = [
            ("Publish Instagram posts on Mondays.", "Publish Instagram posts every Monday.", Relation::Repeats),
            ("Publish Instagram posts on Wed.", "Publish Instagram posts on Wednesdays.", Relation::Repeats),
            ("Bo signs off refunds over 100. (Ada, 5 Nov 2026)", "Bo signs off refunds over 100 (Cy, 9 Dec 2026)", Relation::Repeats),
            ("Les remboursements passent par Zoë le vendredi", "Zoë: les remboursements passent le vendredi", Relation::Repeats),
            ("Publish Instagram posts on Mondays.", "Publish LinkedIn posts on Fridays.", Relation::Unrelated),
            ("Publish Instagram posts on Mondays.", "Publish LinkedIn posts on Mondays.", Relation::Unrelated),
            ("Instagram posts go out on Mondays.", "LinkedIn posts go out on Mondays.", Relation::Unrelated),
            ("Refunds go to Maren for sign-off.", "Refunds go to Kofi for sign-off.", Relation::Unrelated),
            ("Zoë approuve les remboursements le vendredi.", "Chloé approuve les remboursements le vendredi.", Relation::Unrelated),
            ("Publish Instagram posts on Mondays.", "Publish Instagram posts on Fridays.", Relation::Conflicts),
            ("Refunds over 100 need sign-off.", "Refunds over 500 need sign-off.", Relation::Conflicts),
            ("Refunds over 100 need sign-off.", "Refunds under 100 need sign-off.", Relation::Conflicts),
            ("Refunds need sign-off before shipping.", "Refunds need sign-off after shipping.", Relation::Conflicts),
            ("The office closes on 24 Dec 2026 for the holidays.", "The office closes on 31 Dec 2026 for the holidays.", Relation::Conflicts),
            ("Posts go out three days a week on every channel.", "Posts go out five days a week on every channel.", Relation::Conflicts),
            ("Posts go out on weekdays on every channel.", "Posts go out on weekends on every channel.", Relation::Conflicts),
            ("Le loyer de 1 200 € est payé à Zoë.", "Le loyer de 1 300 € est payé à Zoë.", Relation::Conflicts),
            ("Keep fifteen days of logs.", "Keep sixty days of logs.", Relation::Conflicts),
            ("Keep a dozen backups.", "Keep twenty backups.", Relation::Conflicts),
            ("Reply to support mail within a day.", "Reply to support mail within a week.", Relation::Conflicts),
            ("Reply to support mail within two days.", "Reply to support mail within two weeks.", Relation::Conflicts),
            ("The standup starts at 9 am every weekday.", "The standup starts at 9 pm every weekday.", Relation::Conflicts),
            ("Payroll runs on the second Tuesday of each month.", "Payroll runs on the third Tuesday of each month.", Relation::Conflicts),
            ("Send the digest every morning to the team.", "Send the digest every evening to the team.", Relation::Conflicts),
            ("Reply to support mail within a day.", "Reply to all support mail within a day.", Relation::Repeats),
            ("No posts go out on Sunday.", "Posts go out on Sunday.", Relation::Conflicts),
            ("Never post from the personal LinkedIn account.", "Always post from the personal LinkedIn account.", Relation::Conflicts),
            ("Do not merge on Fridays.", "Merge on Fridays.", Relation::Conflicts),
            ("Don't merge on Fridays.", "Do not merge on Fridays.", Relation::Repeats),
            ("Don’t merge on Fridays.", "Never merge on Fridays.", Relation::Repeats),
            ("Publish Instagram posts on Mondays (Pat, 5 Nov 2026).", "Publish Instagram posts every Monday.", Relation::Repeats),
            ("Publish Instagram posts on Mondays. (Pat, 5 Nov 2026)", "Publish Instagram posts on Mondays (Ada, 13 Dec 2026).", Relation::Repeats),
            ("Publish Instagram posts on Mondays (Pat, 5 Nov 2026).", "Publish LinkedIn posts on Mondays (Pat, 5 Nov 2026).", Relation::Unrelated),
        ];
        for (a, b, want) in cases {
            assert_eq!((line_relation(a, b), line_relation(b, a)), (want, want), "{a} / {b}");
        }
        assert_eq!(line_relation("Refunds go to Bo.", "Invoices go to Kofi on Mondays and Thursdays."), Relation::Unrelated, "few words in common");
    }

    #[test]
    fn a_page_change_settles_only_the_lines_that_repeat_what_it_added() {
        let page = "## How things work here\n\n- Publish Instagram posts on Mondays.\n";
        let added = [("How things work here", "Publish Instagram posts on Mondays.")];
        assert_eq!(settled_by(&here("Publish LinkedIn posts on Fridays.", &[]), page, &added), None, "another channel");
        assert_eq!(settled_by(&here("Publish Instagram posts on Fridays.", &[]), page, &added), None, "the same channel on another day is yours to settle");
        assert_eq!(settled_by(&here("Refunds over 500 need sign-off.", &[]), "## How things work here\n\n- Refunds over 100 need sign-off.\n", &[("How things work here", "Refunds over 100 need sign-off.")]), None, "another amount");
        let said = settled_by(&here("Publish Instagram posts every Monday.", &[]), page, &added).unwrap();
        assert!(said.starts_with("The company page now has a line on this: \"Publish Instagram posts on Mondays.\""), "the same decision in other words: {said}");
    }

    #[test]
    fn a_line_in_the_pages_own_style_is_read_without_its_attribution() {
        let page = "## How things work here\n\n- Publish Instagram posts on Mondays (Pat, 5 Nov 2026).\n";
        let propose = |line: &str| company_line_card("How things work here", line, "Asked twice this week.", &[], page);
        let again = propose("Publish Instagram posts every Monday.").unwrap_err().message;
        assert!(again.starts_with("The company page already has a line on this: \"Publish Instagram posts on Mondays (Pat, 5 Nov 2026).\""), "a reworded repeat: {again}");
        assert!(propose("Publish Instagram posts on Fridays (Ada, 12 Dec 2026).").unwrap_err().message.contains("pass that line in replaces"), "a change, attributed too");
        assert!(propose("Publish LinkedIn posts on Fridays.").is_ok(), "another channel");

        let added = [("How things work here", "Publish Instagram posts on Mondays (Pat, 13 Dec 2026).")];
        let page = "## How things work here\n\n- Publish Instagram posts on Mondays (Pat, 13 Dec 2026).\n";
        let said = settled_by(&here("Publish Instagram posts on Mondays (Ada, 12 Dec 2026).", &[]), page, &added).unwrap();
        assert!(said.starts_with("The company page now has a line on this"), "the same line taught on another day: {said}");
        assert_eq!(settled_by(&here("Publish Instagram posts on Fridays (Ada, 12 Dec 2026).", &[]), page, &added), None, "another day");
    }

    #[test]
    fn approving_a_line_never_settles_the_one_that_says_the_opposite() {
        let pairs = [("No posts go out on Sunday.", "Posts go out on Sunday."), ("Never post from the personal LinkedIn account.", "Always post from the personal LinkedIn account.")];
        for (a, b) in pairs {
            for (waiting, added) in [(a, b), (b, a)] {
                let page = format!("## How things work here\n\n- {added}\n");
                assert_eq!(settled_by(&here(waiting, &[]), &page, &[("How things work here", added)]), None, "{added} leaves {waiting} waiting");
                let refused = company_line_card("How things work here", waiting, "Asked twice this week.", &[], &page).unwrap_err().message;
                assert!(refused.contains("pass that line in replaces"), "on the page, the opposite changes it: {refused}");
            }
        }
    }

    #[test]
    fn the_page_refuses_only_a_line_on_a_subject_it_already_has() {
        let page = "## How things work here\n\n- Publish Instagram posts on Mondays. (Ada, 5 Nov 2026)\n";
        let propose = |line: &str| company_line_card("How things work here", line, "Asked twice this week.", &[], page);
        assert!(propose("Publish LinkedIn posts on Fridays.").is_ok(), "another channel");
        assert!(propose("Publish Instagram posts every Monday.").unwrap_err().message.starts_with("The company page already has a line on this"), "the same in other words");
        assert!(propose("Publish Instagram posts on Fridays.").unwrap_err().message.contains("pass that line in replaces"), "a change to it replaces it");
    }

    #[test]
    fn a_page_change_settles_the_lines_it_made_moot() {
        let page = "## How things work here\n\n- Posts go out Monday, Wednesday and Friday on every channel.\n- The kitchen closes at 6.\n";
        let added = [("How things work here", "Posts go out Monday, Wednesday and Friday on every channel.")];
        assert_eq!(section_bullets(page)[0], added[0]);
        let gone = settled_by(&line("Video goes up three days a week", &["Posts go out daily."]), page, &added).unwrap();
        assert!(gone.starts_with("It replaced \"Posts go out daily.\", which is no longer on the company page.") && gone.contains("\"Video goes up three days a week\""), "{gone}");
        let said = settled_by(&here("Every channel posts on Monday, Wednesday and Friday", &[]), page, &added).unwrap();
        assert!(said.starts_with("The company page now has a line on this: \"Posts go out Monday, Wednesday and Friday on every channel.\""), "{said}");
        assert_eq!(settled_by(&here("The kitchen closes at 6 on Fridays too", &["The kitchen closes at 6."]), page, &added), None, "what it replaces is still there");
        assert_eq!(settled_by(&here("The kitchen shuts at 6 every evening", &[]), page, &added), None, "only lines the change added settle a rewording");
        assert_eq!(settled_by(&line("Every channel posts on Monday, Wednesday and Friday", &[]), page, &added), None, "a line for another section");
        let rewrite = here("Posts go out Monday, Wednesday and Friday on every channel but TikTok.", &[added[0].1]);
        assert_eq!(settled_by(&rewrite, page, &added), None, "a change to the added line itself");
    }
}
