//! The videos and recordings cards play, served on the `omega-media` scheme a part at a time as the player asks
//! (HTTP Range), so seeking works and no file is read whole. Linux's webview cannot play from the scheme, so there the
//! player is handed the whole file instead (`Office::card_media_whole`).

use super::*;
use std::io::{Read, Seek, SeekFrom};

/// Most one answer carries; the player asks for the rest as it plays.
const PART_BYTES: u64 = 2 * 1024 * 1024;

/// The largest file handed over whole. A longer one is opened in its own app.
const WHOLE_BYTES: u64 = 256 * 1024 * 1024;

/// A part of a card's video or recording: `bytes`, from `start` of a file `total` bytes long. Empty, with `start` at
/// `total`, when the part asked for starts past the end.
#[derive(Debug, PartialEq)]
pub struct MediaPart {
    pub mime: &'static str,
    pub start: u64,
    pub total: u64,
    pub bytes: Vec<u8>,
}

impl Office {
    /// The part `range` asks for (an HTTP Range header; none asks from the start) of the video or recording at `slot`
    /// of card `card` on a run (`Card::file_at`), at most `PART_BYTES`. The path comes from the card itself, never
    /// from the asker, and must still be that file, not a link put in its place since.
    pub fn card_media(&self, run_id: &str, card: usize, slot: &str, range: Option<&str>) -> Result<MediaPart> {
        let (mime, mut file, total) = self.media_file(run_id, card, slot)?;
        let (start, end) = span(range, total);
        let mut bytes = Vec::with_capacity((end - start) as usize);
        file.seek(SeekFrom::Start(start))?;
        file.take(end - start).read_to_end(&mut bytes)?;
        Ok(MediaPart { mime, start, total, bytes })
    }

    /// The whole video or recording at `slot` of card `card` on a run, found as `card_media` finds it, when it is at
    /// most `WHOLE_BYTES`.
    pub fn card_media_whole(&self, run_id: &str, card: usize, slot: &str) -> Result<Vec<u8>> {
        let (_, file, total) = self.media_file(run_id, card, slot)?;
        if total > WHOLE_BYTES {
            return Err(AppError::invalid(format!("It is over {} MB, too long to play here. Open it instead.", WHOLE_BYTES / (1024 * 1024))));
        }
        let mut bytes = Vec::with_capacity(total as usize);
        // No more than the most allowed, even when the file has grown since it was measured.
        file.take(WHOLE_BYTES).read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    /// The video or recording at `slot` of card `card` on a run, opened, with its type and its length.
    fn media_file(&self, run_id: &str, card: usize, slot: &str) -> Result<(&'static str, fs::File, u64)> {
        let run = self.db().run(run_id)?.ok_or_else(|| AppError::not_found("run not found"))?.run;
        let path = run.cards.get(card).and_then(|c| c.file_at(slot)).map(String::from).ok_or_else(|| AppError::not_found("That card has no such file."))?;
        let mime = media_mime(&path).ok_or_else(|| AppError::invalid("That file is not a video or a recording."))?;
        if fs::canonicalize(&path).ok().as_deref() != Some(Path::new(&path)) {
            return Err(AppError::not_found(format!("Nothing is at {path} any more.")));
        }
        let file = super::visuals::open_file(Path::new(&path))?;
        let total = file.metadata()?.len();
        Ok((mime, file, total))
    }
}

/// The type a video or recording is served as, by its extension; None for any other file.
fn media_mime(path: &str) -> Option<&'static str> {
    let ext = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "mp4" | "m4v" => Some("video/mp4"),
        "mov" => Some("video/quicktime"),
        "webm" => Some("video/webm"),
        "mp3" => Some("audio/mpeg"),
        "m4a" => Some("audio/mp4"),
        "wav" => Some("audio/wav"),
        "ogg" => Some("audio/ogg"),
        _ => None,
    }
}

/// Where the part `range` asks for starts and ends (exclusive) in a file `total` bytes long, at most `PART_BYTES`.
/// `bytes=a-b`, `bytes=a-` and `bytes=-n` are read; of several ranges only the first; a range that cannot be read
/// asks from the start, as HTTP ignores it. One starting past the end starts and ends at `total`.
fn span(range: Option<&str>, total: u64) -> (u64, u64) {
    let asked = range.and_then(|r| r.trim().strip_prefix("bytes=")).and_then(|r| r.split(',').next()).and_then(|r| r.trim().split_once('-'));
    let (start, last) = match asked {
        Some(("", n)) => n.parse::<u64>().ok().map(|n| (total.saturating_sub(n), None)),
        Some((a, "")) => a.parse().ok().map(|a| (a, None)),
        Some((a, b)) => a.parse::<u64>().ok().zip(b.parse::<u64>().ok()).filter(|(a, b)| a <= b).map(|(a, b)| (a, Some(b))),
        None => None,
    }
    .unwrap_or((0, None));
    let start = start.min(total);
    let end = last.map_or(total, |b| b.saturating_add(1)).min(total).min(start + PART_BYTES);
    (start, end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{open_office, saved_run};
    use crate::office::fixtures::{employee, office};

    #[test]
    fn a_range_asks_for_a_part_of_at_most_two_megabytes() {
        let mb = 1024 * 1024;
        assert_eq!(span(Some("bytes=0-99"), 1000), (0, 100));
        assert_eq!(span(Some("bytes=900-"), 1000), (900, 1000));
        assert_eq!(span(Some("bytes=-100"), 1000), (900, 1000));
        assert_eq!(span(Some("bytes=990-2000"), 1000), (990, 1000), "an end past the file stops at it");
        assert_eq!(span(Some("bytes=0-1, 5-9"), 1000), (0, 2), "only the first of several");
        assert_eq!(span(None, 10 * mb), (0, 2 * mb), "no range asks from the start, a part at a time");
        assert_eq!(span(Some("bytes=0-"), 10 * mb), (0, 2 * mb));
        for unread in ["bytes=9-1", "bytes=a-b", "lines=0-9", "bytes=", ""] {
            assert_eq!(span(Some(unread), 1000), (0, 1000), "{unread}");
        }
        assert_eq!(span(Some("bytes=1000-"), 1000), (1000, 1000), "past the end");
        assert_eq!(span(Some("bytes=-0"), 1000), (1000, 1000));
    }

    #[test]
    fn only_videos_and_recordings_are_served_as_media() {
        assert_eq!(media_mime("/w/Clip.MP4"), Some("video/mp4"));
        assert_eq!(media_mime("/w/clip.mov"), Some("video/quicktime"));
        assert_eq!(media_mime("/w/voice.m4a"), Some("audio/mp4"));
        for other in ["/w/draft.md", "/w/notes.txt", "/w/shot.png", "/w/form.pdf", "/w/clip"] {
            assert_eq!(media_mime(other), None, "{other}");
        }
    }

    #[tokio::test]
    async fn a_card_plays_its_own_videos_a_part_at_a_time() {
        let o = office();
        let ada = employee(&o.db, "Ada", None);
        let r = saved_run(&o.db, &ada, RunKind::Manual, "Cut the clips.", RunState::Succeeded, 5, None);
        let office = open_office(&o.dir).await;
        let clips = office.employee_dir(&ada.id).join("workspace/clips");
        fs::create_dir_all(&clips).unwrap();
        let clip: Vec<u8> = (0..=255u8).cycle().take(3000).collect();
        for name in ["old.mp4", "new.mp4", "c1.mov"] {
            fs::write(clips.join(name), &clip).unwrap();
        }
        fs::write(clips.join("notes.md"), "Notes").unwrap();
        let args = json!({ "message": "Which cut goes out?", "key": "cut", "choices": [{ "label": "Use the new cut", "recommended": true }],
            "files": [{ "label": "Before", "path": "workspace/clips/old.mp4" }, { "label": "After", "path": "workspace/clips/new.mp4" }] });
        office.notify_tool(&r.id, &ada, &args).unwrap();
        let items = json!({ "message": "Post these clips?", "key": "clips", "itemVerb": "Post",
            "items": [{ "id": "c1", "text": "The morning clip.", "file": "workspace/clips/c1.mov" }, { "id": "c2", "text": "Words only." }] });
        office.notify_tool(&r.id, &ada, &items).unwrap();

        let part = office.card_media(&r.id, 0, "files/1", Some("bytes=100-199")).unwrap();
        assert_eq!((part.mime, part.start, part.total), ("video/mp4", 100, 3000));
        assert_eq!(part.bytes, clip[100..200]);
        assert_eq!(office.card_media(&r.id, 1, "item/0", None).unwrap().mime, "video/quicktime");
        assert_eq!(office.card_media_whole(&r.id, 0, "files/1").unwrap(), clip, "the whole file, for a webview that cannot ask for parts");
        assert_eq!(office.card_media_whole(&r.id, 0, "files/2").unwrap_err().message, "That card has no such file.");
        assert_eq!(office.card_media(&r.id, 0, "files/0", Some("bytes=3000-")).unwrap().bytes.len(), 0, "past the end");
        for (card, slot) in [(0, "files/2"), (0, "file"), (1, "item/1"), (3, "file")] {
            assert_eq!(office.card_media(&r.id, card, slot, None).unwrap_err().message, "That card has no such file.", "{card} {slot}");
        }
        assert!(office.card_media("nope", 0, "file", None).is_err());
        assert_eq!(office.card_file_at(&r.id, 0, "files/1").unwrap_err().message, "It is a video, so it plays on the computer.", "no text to read");
        fs::write(clips.join("short.md"), "The short caption").unwrap();
        let drafts = json!({ "message": "Which caption?", "key": "caption", "choices": [{ "label": "Use the short one", "recommended": true }],
            "files": [{ "label": "Long", "path": "workspace/clips/notes.md" }, { "label": "Short", "path": "workspace/clips/short.md" }] });
        office.notify_tool(&r.id, &ada, &drafts).unwrap();
        assert_eq!(office.card_file_at(&r.id, 2, "files/1").unwrap(), "The short caption", "a text file it compares reads as a card's file does");
        assert_eq!(office.card_media(&r.id, 2, "files/1", None).unwrap_err().message, "That file is not a video or a recording.");
        assert_eq!(office.card_media_whole(&r.id, 2, "files/1").unwrap_err().message, "That file is not a video or a recording.");
        fs::File::create(clips.join("new.mp4")).unwrap().set_len(WHOLE_BYTES + 1).unwrap();
        assert!(office.card_media_whole(&r.id, 0, "files/1").unwrap_err().message.starts_with("It is over 256 MB"), "too long to hand over whole");
        assert_eq!(office.card_media(&r.id, 0, "files/1", Some("bytes=0-9")).unwrap().bytes.len(), 10, "and it still plays a part at a time");
        let old = clips.join("old.mp4");
        fs::remove_file(&old).unwrap();
        assert!(office.card_media(&r.id, 0, "files/0", None).unwrap_err().message.starts_with("Nothing is at"));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(o.dir.join("office.db"), &old).unwrap();
            assert!(office.card_media(&r.id, 0, "files/0", None).unwrap_err().message.starts_with("Nothing is at"), "a link put in its place is not followed");
            let aside = clips.with_file_name("elsewhere");
            fs::rename(&clips, &aside).unwrap();
            std::os::unix::fs::symlink(&aside, &clips).unwrap();
            assert!(office.card_media(&r.id, 0, "files/1", None).unwrap_err().message.starts_with("Nothing is at"), "nor is a folder above it swapped for a link");
        }
        drop(office);
    }
}
