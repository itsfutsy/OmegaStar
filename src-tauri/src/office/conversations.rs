//! Every conversation across the office in one read: the open threads and which of them lead an Inbox
//! row, composed from the Inbox's queries and the open conversations you started.

use super::*;
use std::cmp::Reverse;

impl Office {
    /// Every conversation, for the Inbox, its badge and the sidebar.
    pub fn conversations(&self) -> Result<Conversations> {
        self.read_snapshot(Self::conversations_in)
    }

    /// `conversations` over a store. An Inbox row stands for every thread filed under it, so those
    /// threads never show again on their own.
    fn conversations_in(db: &Store) -> Result<Conversations> {
        let employees = db.employees()?;
        let current: HashSet<&str> = employees.iter().map(|e| e.id.as_str()).collect();
        let top = Self::top_ids(&employees);

        let mut open = Self::rows(db, threads::View::Inbox)?;
        let inbox: Vec<String> = open.iter().map(|t| t.root.id.clone()).collect();
        let mut filed: HashSet<String> = open.iter().flat_map(|t| std::iter::once(t).chain(&t.related)).map(|t| t.root.id.clone()).collect();
        let mut grouped = threads::group(db.open_replies()?);
        let mut roots = db.open_tasks()?;
        let replied: Vec<String> = grouped.keys().cloned().collect();
        roots.extend(db.runs_by_id(&replied)?.into_iter().filter(|r| r.archived_at.is_none()));
        for state in [RunState::Queued, RunState::Running] {
            roots.extend(db.runs_in_state(state)?.into_iter().filter(|r| top.contains(&r.employee_id) && Self::live_report(r)));
        }
        for root in roots {
            if !current.contains(root.employee_id.as_str()) || !filed.insert(root.id.clone()) {
                continue;
            }
            let replies = grouped.remove(&root.id).unwrap_or_default();
            open.push(Thread::new(root, replies));
        }
        open.sort_by_key(|t| Reverse(threads::activity_at(&t.root, &t.replies)));
        let schedules: Vec<Schedule> = db.all_schedules()?.into_iter().map(|(s, _)| s).collect();
        let routines = threads::review_routines(&open, &schedules);
        Ok(Conversations { threads: open, inbox, routines })
    }

    /// A queued or running run that will be a report of its own once it finishes, under the same root
    /// id: not a conversation turn, a hand-off, a task, or a quiet run.
    fn live_report(r: &Run) -> bool {
        r.kind.lane() == Lane::Work && !threads::continues(&r.kind) && !threads::quiet(r) && !matches!(r.kind, RunKind::Task { .. } | RunKind::ReplyCheck { .. } | RunKind::WaitLook { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{employee_named, saved_run, task, temp_dir};

    #[tokio::test]
    async fn thread_reads_only_its_turns_including_same_time_replies_in_order() {
        let o = crate::office::fixtures::office();
        let e = crate::office::fixtures::employee(&o.db, "Reed", None);
        let root = saved_run(&o.db, &e, task("Plan"), "go", RunState::Succeeded, 10, None);
        let other = saved_run(&o.db, &e, task("Other"), "go", RunState::Succeeded, 9, None);
        let at = now();
        let reply = |to: &Run| {
            let kind = RunKind::Reply { to_run_id: to.id.clone(), label: "Plan".into(), task: true, card: false };
            let r = Run::new(&e.id, kind, "Reply".into(), at);
            o.db.insert_run(&r, &to.id).unwrap();
            r
        };
        let first = reply(&root);
        reply(&other);
        let last = reply(&root);
        let office = crate::office::fixtures::held_office(&o).await;
        let thread = office.thread(&last.id).unwrap();
        assert_eq!(thread.root.id, root.id);
        assert_eq!(thread.replies.iter().map(|r| &r.id).collect::<Vec<_>>(), [&first.id, &last.id]);
        assert_eq!(office.team_stats(false).unwrap().staff.len(), 1);
    }

    #[test]
    fn conversations_gather_every_open_thread_once() {
        let dir = temp_dir("conversations");
        let db = Store::open(&dir.join("office.db")).unwrap();
        let ada = employee_named("Ada");
        let bo = Employee { manager_id: Some(ada.id.clone()), ..employee_named("Bo") };
        db.save_employee(&ada).unwrap();
        db.save_employee(&bo).unwrap();

        let mut report = saved_run(&db, &ada, RunKind::Manual, "go", RunState::Succeeded, 60, None);
        report.needs_you = vec!["Look at this.".into()];
        db.save_run(&report).unwrap();
        let plain = saved_run(&db, &ada, RunKind::Manual, "go", RunState::Succeeded, 55, None);
        let replied = saved_run(&db, &ada, RunKind::Manual, "go", RunState::Succeeded, 50, None);
        let reply = Run::new(&ada.id, RunKind::Reply { to_run_id: replied.id.clone(), label: "Manual run".into(), task: false, card: false }, "ok".into(), now());
        db.insert_run(&reply, &replied.id).unwrap();
        let open_task = saved_run(&db, &ada, task("Draft it"), "go", RunState::Running, 0, None);
        let sub_report = saved_run(&db, &bo, RunKind::Manual, "go", RunState::Succeeded, 40, None);
        let sub_reply = Run::new(&bo.id, RunKind::Reply { to_run_id: sub_report.id.clone(), label: "Manual run".into(), task: false, card: false }, "and?".into(), now());
        db.insert_run(&sub_reply, &sub_report.id).unwrap();
        // A reply an older build let you type into a report while it worked is no later turn: once it needs nothing,
        // it is in the Archive.
        let mut steered = saved_run(&db, &ada, RunKind::Manual, "go", RunState::Succeeded, 45, None);
        steered.replied_at = Some(now());
        db.save_run(&steered).unwrap();
        let live = saved_run(&db, &ada, RunKind::Manual, "go", RunState::Running, 0, None);
        let quiet = RunKind::Scheduled { schedule_id: "s".into(), slot: now(), label: "Sweep".into(), quiet: true, model: None, effort: None, review: false, office: false };
        let live_quiet = saved_run(&db, &ada, quiet, "go", RunState::Running, 0, None);
        let live_sub = saved_run(&db, &bo, RunKind::Manual, "go", RunState::Queued, 0, None);

        let mut done = Run::new(&ada.id, task("Ship it"), "go".into(), now());
        done.state = RunState::Succeeded;
        done.ended_at = Some(now());
        done.archived_at = Some(now());
        db.insert_run(&done, &done.id).unwrap();

        // A turn of an older build's chat is in no thread; it is a run of its own.
        let chat = saved_run(&db, &ada, RunKind::Chat, "go", RunState::Succeeded, 5, Some(&ada.chat_session));
        // A colleague's answer that came back into the open task is its next turn.
        let came = RunKind::Answered { asked_run_id: "r1".into(), from: bo.id.clone(), task: false, chat: false, thread: Some(open_task.id.clone()) };
        let answer = saved_run(&db, &ada, came, "go", RunState::Succeeded, 1, Some(&open_task.id));

        let c = Office::conversations_in(&db).unwrap();
        let ids: Vec<&str> = c.threads.iter().map(|t| t.root.id.as_str()).collect();
        for want in [&report.id, &replied.id, &open_task.id, &sub_report.id, &live.id] {
            assert_eq!(ids.iter().filter(|id| **id == want.as_str()).count(), 1, "{want} once in threads: {ids:?}");
        }
        for unwanted in [&plain.id, &steered.id, &live_quiet.id, &live_sub.id, &done.id, &chat.id, &answer.id] {
            assert!(!ids.contains(&unwanted.as_str()), "{unwanted} not in threads");
        }
        let archive = Office::rows(&db, threads::View::Archive).unwrap();
        let shown = |id: &str| archive.iter().flat_map(|t| std::iter::once(t).chain(&t.related)).filter(|t| t.root.id == id).count();
        assert_eq!((shown(&steered.id), shown(&replied.id)), (1, 0), "each shows in exactly one place");
        let with_reply = c.threads.iter().find(|t| t.root.id == replied.id).unwrap();
        assert_eq!(with_reply.replies.len(), 1, "the inbox row keeps its reply");
        assert_eq!(c.threads.iter().find(|t| t.root.id == sub_report.id).unwrap().replies.len(), 1);
        let task = c.threads.iter().find(|t| t.root.id == open_task.id).unwrap();
        assert_eq!(task.replies.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec![answer.id.as_str()]);

        let mut inbox: Vec<&str> = c.inbox.iter().map(String::as_str).collect();
        inbox.sort();
        assert_eq!(inbox, vec![report.id.as_str()], "only a report that needs you leads an Inbox row; a plain one is in the Archive");

        drop(db);
        let _ = fs::remove_dir_all(&dir);
    }
}
