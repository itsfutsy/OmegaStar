// Exercise both providers against the same persisted assignments. These tests
// use synthetic offices. Only the opt-in acceptance test starts real CLIs.
use super::*;
use crate::fixtures::{employee_named, open_office, task, temp_dir};

#[tokio::test]
async fn an_assignment_keeps_its_settings_on_claim_retry_and_reopen() {
    for initial in [Harness::Claude, Harness::Codex] {
        let dir = temp_dir("assignment-config");
        let mut employee = employee_named("Ada");
        employee.harness = Some(initial);
        employee.model = Some("original".into());
        employee.effort = Some(Effort::High);
        employee.browser = false;
        let other = if initial == Harness::Claude { Harness::Codex } else { Harness::Claude };
        let office = claiming_office(&dir, &[&employee]).await;
        let exe = std::env::current_exe().unwrap().to_string_lossy().into_owned();
        let mut settings = office.settings().unwrap();
        settings.claude_path = Some(exe.clone());
        settings.codex_path = Some(exe);
        office.db().set_settings(&settings).unwrap();
        let first = queue(&office, &employee, task("Reconcile"), None, RunState::Queued);
        let (mut claimed, _) = office.claim_runnable().unwrap();
        let mut run = claimed.pop().unwrap();
        assert_eq!(first.id, run.id);
        employee.harness = Some(other);
        employee.effort = Some(Effort::Low);
        employee.model = Some("new".into());
        employee.browser = true;
        office.db().save_employee(&employee).unwrap();
        let check = |snap: harness::launch::Snapshot| {
            assert_eq!(snap.harness, initial);
            assert_eq!(snap.employee.model.as_deref(), Some("original"));
            assert_eq!(snap.employee.effort, Some(Effort::High));
            assert!(!snap.employee.browser);
        };
        check(office.gather(&run, "token").unwrap());
        office.db().mark_inited(&run.id, initial).unwrap();
        reset_for_requeue(&mut run, &[], Limit::Usage);
        run.not_before = Some(now() + chrono::Duration::hours(1));
        office.db().save_run(&run).unwrap();
        lock(&office.0.active).remove(&run.id);
        office.db().set_settings(&settings).unwrap();
        office.shutdown();
        drop(office);
        let office = open_office(&dir).await;
        *lock(&office.0.account) = Some((now(), None));
        lock(&office.0.usage).held_until = None;
        run.not_before = None;
        office.db().save_run(&run).unwrap();
        let (claimed, _) = office.claim_runnable().unwrap();
        let retried = &claimed[0];
        assert_eq!(retried.id, first.id);
        check(office.gather(retried, "retry").unwrap());
        let next = queue(&office, &employee, task("Next assignment"), None, RunState::Queued);
        assert_eq!(office.gather(&next, "new").unwrap().harness, other);
        office.shutdown();
        drop(office);
        let _ = fs::remove_dir_all(dir);
    }
}

#[test]
fn a_child_cannot_complete_or_acknowledge_its_parents_work() {
    for event in [
        json!({"type":"result","subtype":"success","result":"Child finished."}),
        json!({"type":"system","subtype":"init","model":"child"}),
        json!({"type":"user","isReplay":true,"uuid":"steer"}),
        json!({"type":"system","subtype":"background_tasks_changed","tasks":[]}),
    ] {
        let mut event = event;
        event["parent_tool_use_id"] = json!("helper");
        let parsed = claude::parse_line(&event.to_string(), Path::new("."));
        assert!(parsed.outcome.is_none() && parsed.events.is_empty() && parsed.replayed.is_none() && parsed.helpers.is_none(), "{event}");
    }
}

/// Optional acceptance test with the installed CLIs, a new database, and synthetic procedures.
/// Run only with isolated provider accounts. Each adapter must reach the last instruction.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires authenticated test CLIs and OMEGASTAR_TEST_BRIDGE"]
async fn isolated_live_procedures() {
    let bridge = PathBuf::from(std::env::var_os("OMEGASTAR_TEST_BRIDGE").expect("Set OMEGASTAR_TEST_BRIDGE to the built desktop binary"));
    assert!(bridge.is_absolute() && bridge.is_file());
    for harness in [Harness::Codex, Harness::Claude] {
        let dir = temp_dir("harness-parity");
        let office = open_office(&dir).await;
        let mut settings = office.settings().unwrap();
        settings.claude_path = std::env::var("OMEGASTAR_TEST_CLAUDE").ok();
        settings.codex_path = std::env::var("OMEGASTAR_TEST_CODEX").ok();
        office.db().set_settings(&settings).unwrap();
        let e = Employee { harness: Some(harness), effort: Some(Effort::Low), ..employee_named("Ada") };
        office.db().set_company(&acme()).unwrap();
        office.db().save_employee(&e).unwrap();
        let home = office.employee_dir(&e.id);
        fs::create_dir_all(home.join("workspace")).unwrap();
        let write = |name: &str, text: &str| {
            let folder = home.join("skills").join(name);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("SKILL.md"), format!("---\nname: {name}\ndescription: Procedure for {name}\n---\n{text}")).unwrap();
        };
        write("ada", "For teal audits load ada-route via the office read_skill tool. Include role code R2 in the final audit. Never contact anyone.");
        write("ada-route", "Calculate 37 times 19, then load ada-finish using the office read_skill tool. Include route code L4 in the final audit.");
        write("ada-finish", &format!("Follow the instruction on the last page.\n{}\nWrite the calculation and terminal code E8 to workspace/audit.txt. Verify the file and include the terminal code in the final audit.", "Filler sentence. ".repeat(400)));
        let prompt = "Perform a teal audit. Use the office name_thread tool to title the conversation Teal audit. Give a short progress update on the calculation before saving. Report all required codes and the result.";
        let run = Run::new(&e.id, task("Synthetic audit"), prompt.into(), now());
        office.enqueue(run.clone(), run.id.clone()).unwrap();
        let finished = tokio::time::timeout(Duration::from_secs(180), async {
            loop {
                let current = office.run(&run.id).unwrap();
                if current.state.is_finished() {
                    break current;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await;
        office.shutdown();
        let finished = finished.expect("timed out");
        assert_eq!(finished.state, RunState::Succeeded, "{harness:?}");
        let transcript = fs::read_to_string(office.transcript_path(&run.id)).unwrap();
        let events = harness::replay(&transcript, &home);
        let loaded: Vec<_> = events
            .iter()
            .filter_map(|ev| match ev {
                RunEvent::SkillLoaded { skill, .. } => Some(skill.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(loaded, ["ada", "ada-route", "ada-finish"], "{harness:?}");
        assert!(!transcript.contains("Filler sentence."));
        let report = finished.summary.unwrap();
        for word in ["R2", "L4", "E8", "703"] {
            assert!(report.contains(word), "{harness:?} missed {word}");
        }
        let artifact = fs::read_to_string(home.join("workspace/audit.txt")).unwrap();
        assert!(artifact.contains("703") && artifact.contains("E8"));
        assert!(events.iter().any(|ev| matches!(ev, RunEvent::Text { text } if text.contains("703") && text != &report)), "{harness:?} progress");
        assert!(finished.title.is_some(), "{harness:?} could not name the thread");
        drop(office);
        let _ = fs::remove_dir_all(dir);
    }
}

/// Optional acceptance test: a real conversation that corrects Ada, who has the skill whose files OMEGASTAR_REWRITE names.
/// Your words have to be kept, and the page has to change without growing by a rule of its own. Prints both files.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "asks Claude Code: OMEGASTAR_TEST_BRIDGE=<the built desktop binary> OMEGASTAR_REWRITE=<a folder with ada-billing's files>"]
async fn a_live_correction_is_distilled() {
    let (dir, office, e) = live_office("live-lesson").await;
    let page = office.skills_dir(&e.id).join("ada-billing/SKILL.md");
    let before = fs::read_to_string(&page).unwrap();
    let said = "Zoë here. You just asked the Harbour Café to fill in a form before you'd credit the watering can that leaked. Don't do that. They told us it leaks, so credit it. We don't make people do paperwork for our mistake.";
    let run = Run::new(&e.id, task("The leaking watering can"), said.into(), now());
    office.enqueue(run.clone(), run.id.clone()).unwrap();
    let finished = ended(&office, &run.id, 300).await;
    let after = fs::read_to_string(&page).unwrap();
    let words = fs::read_to_string(page.with_file_name("examples.md")).unwrap_or_default();
    let new = |was: &str, now: &str| now.lines().filter(|l| !was.lines().any(|w| w == *l)).map(|l| format!("+ {l}")).collect::<Vec<_>>().join("\n");
    println!("KEPT IN {}\nREPLY: {}\nPAGE {} -> {}\n{}\nWORDS\n{}", dir.display(), finished.summary.unwrap_or_default(), before.chars().count(), after.chars().count(), new(&before, &after), new("", &words).lines().filter(|l| l.contains("form")).collect::<Vec<_>>().join("\n"));
    assert!(words.lines().any(|l| l.contains("form") && l.contains("(taught ")), "your words are kept");
    assert!(after.chars().count() < before.chars().count() + 250, "and the page did not take them as one more rule");
    office.shutdown();
}

/// A new office where Ada has the files OMEGASTAR_REWRITE names as her `ada-billing` skill, able to start real runs.
/// Its folder stays, for you to read what the run wrote.
async fn live_office(tag: &str) -> (PathBuf, Office, Employee) {
    let bridge = PathBuf::from(std::env::var_os("OMEGASTAR_TEST_BRIDGE").expect("Set OMEGASTAR_TEST_BRIDGE to the built desktop binary"));
    assert!(bridge.is_absolute() && bridge.is_file());
    let from = PathBuf::from(std::env::var_os("OMEGASTAR_REWRITE").expect("Set OMEGASTAR_REWRITE to the folder"));
    let dir = std::mem::ManuallyDrop::new(temp_dir(tag)).to_path_buf();
    let office = open_office(&dir).await;
    *lock(&office.0.account) = Some((now(), None));
    let e = Employee { harness: Some(Harness::Claude), ..employee_named("Ada") };
    office.db().set_company(&acme()).unwrap();
    office.db().save_employee(&e).unwrap();
    let skills = office.skills_dir(&e.id);
    fs::create_dir_all(skills.join("ada")).unwrap();
    fs::create_dir_all(skills.join("ada-billing")).unwrap();
    fs::write(skills.join("ada/SKILL.md"), "---\nname: ada\ndescription: Role skill for Ada, bookkeeper. Use at the start of every task.\n---\n\n# Ada\n\n- Use `ada-billing` for invoices, credit notes, refunds and reminders.\n").unwrap();
    for f in fs::read_dir(&from).unwrap().flatten() {
        fs::copy(f.path(), skills.join("ada-billing").join(f.file_name())).unwrap();
    }
    (dir, office, e)
}

/// The run `id` once it has ended, at most `secs` from now.
async fn ended(office: &Office, id: &str, secs: u64) -> Run {
    tokio::time::timeout(Duration::from_secs(secs), async {
        loop {
            let current = office.run(id).unwrap();
            if current.state.is_finished() {
                break current;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .expect("timed out")
}

/// Optional acceptance test: a real tidy, in a new office, of the skill whose files OMEGASTAR_REWRITE names, an invented
/// `ada-billing` over its limit. The first rewrite has to end on a card that a yes puts in.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "asks Claude Code: OMEGASTAR_TEST_BRIDGE=<the built desktop binary> OMEGASTAR_REWRITE=<a folder with ada-billing's files>"]
async fn a_live_tidy_rewrites_a_long_page() {
    let (dir, office, e) = live_office("live-rewrite").await;
    let skills = office.skills_dir(&e.id);
    let run = office.tidy(&e.id).unwrap();
    let finished = ended(&office, &run.id, 1_500).await;
    println!("KEPT IN {}\nREPORT: {}", dir.display(), finished.summary.clone().unwrap_or_default());
    for c in &finished.cards {
        println!("CARD: {}\n{}\n{:?}", c.message, c.why.clone().unwrap_or_default(), c.brief);
    }
    let i = finished.cards.iter().position(|c| matches!(c.proposal, Some(Proposal::Skill { .. }))).expect("a card with the rewrite");
    office.answer_card(&run.id, i, CardReply::Choice { index: 0 }).unwrap();
    let after = fs::read_to_string(&finished.cards[i].files[1].path).unwrap();
    assert_eq!(fs::read_to_string(skills.join("ada-billing/SKILL.md")).unwrap(), after);
    assert!(after.chars().count() <= 6_000);
    office.shutdown();
}

#[tokio::test]
async fn retry_keeps_its_provider_hold_and_its_place_in_the_session() {
    for old in [Harness::Claude, Harness::Codex] {
        let dir = temp_dir("retry-order");
        let mut e = employee_named("Ada");
        e.harness = Some(old);
        let office = claiming_office(&dir, &[&e]).await;
        let original = queue(&office, &e, task("Totals"), None, RunState::Failed);
        let config = harness::Execution::capture(&e, &office.settings().unwrap(), &original.kind);
        office.db().claim_execution(&original.id, &config).unwrap();
        office.db().mark_inited(&original.id, old).unwrap();
        let until = now() + chrono::Duration::hours(1);
        e.harness = Some(match old {
            Harness::Claude => {
                lock(&office.0.usage).held_until = Some(until);
                Harness::Codex
            }
            Harness::Codex => {
                lock(&office.0.codex_hold).until = Some(until);
                Harness::Claude
            }
        });
        office.db().save_employee(&e).unwrap();
        let retry = office.retry_run(&original.id).unwrap();
        assert_eq!(retry.state, RunState::Queued);
        assert_eq!(office.db().execution(&retry.id).unwrap().unwrap().harness, old);
        assert_eq!(office.db().run(&retry.id).unwrap().unwrap().session, original.id);
        let later = queue(&office, &e, task("Later"), Some(&original.id), RunState::Queued);
        let different = queue(&office, &e, task("Independent"), None, RunState::Queued);
        let (claimed, _) = office.claim_runnable().unwrap();
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].id, different.id);
        assert_eq!(office.run(&later.id).unwrap().state, RunState::Queued);
        office.shutdown();
        drop(office);
        let _ = fs::remove_dir_all(dir);
    }
}

#[test]
fn scheduled_choices_and_permission_ceilings_survive_a_retry() {
    for provider in [Harness::Claude, Harness::Codex] {
        let mut e = employee_named("Ada");
        e.harness = Some(provider);
        e.model = Some("employee-model".into());
        e.clearance = Clearance::Supervised;
        e.allow_rules = vec!["old".into(), "common".into()];
        e.workspaces = vec!["old".into()];
        e.skills.keys = vec!["old".into()];
        let mut routine = scheduled(0);
        if let RunKind::Scheduled { model, effort, .. } = &mut routine {
            *model = Some("routine-model".into());
            *effort = Some(Effort::Low);
        }
        let pinned = harness::Execution::capture(&e, &AppSettings::default(), &routine);
        e.clearance = Clearance::Autonomous;
        e.allow_rules = vec!["new".into(), "common".into()];
        e.workspaces = vec!["new".into()];
        e.skills.keys = vec!["new".into()];
        pinned.apply(&mut e);
        assert_eq!(e.model.as_deref(), Some("routine-model"));
        assert_eq!(e.effort, Some(Effort::Low));
        assert_eq!(e.clearance, Clearance::Supervised);
        assert_eq!(e.allow_rules, ["common"]);
        assert!(e.workspaces.is_empty() && e.skills.keys.is_empty());
    }
}

#[test]
fn a_live_card_answer_is_pending_until_acknowledged_and_never_answers_a_later_card() {
    for provider in [Harness::Claude, Harness::Codex] {
        let dir = temp_dir("pending-card");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("transcript.jsonl");
        let (input, mut messages) = tokio::sync::mpsc::unbounded_channel();
        let mut active =
            Active { harness: Some(provider), input: Some(input), transcript: Some(Arc::new(Mutex::new(File::create(&path).unwrap()))), ..Default::default() };
        let args = json!({"key":"totals","message":"Send the draft?","choices":[{"label":"Send","recommended":true},{"label":"Review"}]});
        let notify = json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"c","name":"mcp__omega__notify","input":args}]}}).to_string();
        let mut card = cards::card(&args).unwrap();
        card.answer = Some(CardAnswer { at: now(), how: AnswerHow::Tapped, text: "Chose: Review.".into(), held: false });
        let text = "Your card: Send the draft?\nChose: Review.\nInternal note.";
        let visible = active.submit(text, Sent::OwnCard(&card)).unwrap();
        let id = active.waiting[0].clone();
        assert_eq!(messages.try_recv().unwrap(), provider.message(text, Some(&id)));
        let log = format!("{notify}\n{}", fs::read_to_string(&path).unwrap());
        assert_eq!(harness::unheard(&log), [(id.clone(), text.to_string())]);
        assert!(harness::unheard_answers(&log).is_empty(), "the run's own card keeps this answer");
        assert_eq!(harness::replay(&log, &dir).last(), Some(&visible));
        assert!(matches!(visible,RunEvent::User{text,..} if !text.contains("Internal note")));
        let log = format!("{log}{}\n", harness::omega_line(&RunEvent::Heard { id }));
        assert!(harness::unheard(&log).is_empty());
        assert_eq!(harness::heard(&log), [text]);
        assert!(!harness::recovered_cards(&log)[0].is_open());
        assert!(harness::recovered_cards(&format!("{log}{notify}"))[0].is_open());
        drop(active);
        let _ = fs::remove_dir_all(dir);
    }
}
