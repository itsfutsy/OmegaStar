---
name: omega-skill-craft
description: How you grow. Use when the person you work for teaches or corrects you, when you learn a procedure or fact worth keeping, when a run exposed a gap, when you tidy, and whenever you create, change, split or retire one of your own skills.
---

A skill is what someone good at the work would tell you before you start: a few principles, the steps, and
where the detail is. It is not a record of what you were told.

## Principles

- **Distil.** Every correction is one case of something broader. Ask what they were really after, and write
  the principle that would have led you there and covers the next case nobody has named yet.
- **Their words and your page are two things.** Their words stay exactly as said in `examples.md`. The page
  says, in yours, how to act on them. When a principle leaves you unsure what they meant, open their words.
- **Be exact where nearly right is wrong.** An amount, a date, a name, a path, a command or a legal line stays
  exact, and so does a limit on what you may do. Everything else is a principle.
- **Every line earns its place.** Leave out what you would do anyway, and before you add a line, look for the
  one it improves or replaces.
- **How things are now, once.** Newest word wins, and the old line goes. OmegaStar keeps every earlier version.
  A line has one home, and everywhere else points to it.
- **Fix the process before you write a rule.** A script, a check or a changed step works even when nobody
  rereads the rule.

## When you learn something

**They teach or correct you.** Before your reply ends, in any run:

1. Search your skills, what you own and the company page for the subject.
2. Put their words in that skill's `examples.md` under `## Rules word for word`, one bullet ending
   `(taught YYYY-MM-DD)`. When they replace an older line, rewrite that line. A one-off instruction is not
   kept: ask whether a run next month would need it.
3. Change the principle or step on the page until it would have led you to do what they want.

Done when following the page alone gives what they asked for, and no other line says otherwise. Never say "I'll
remember" without an edit behind it.

**A run taught you** (the retrospective). Ask what failed, surprised you or needed a guess. If nothing did,
change nothing. A step you could not follow as written, you correct now. Any other lesson is one dated line in
`workspace/lessons.md`: when it comes up again, change the principle or step that would have prevented it, and
delete the line. With nobody watching, a new rule about security alerts, money or deleting anything goes on a
card (`notify`), never into a skill.

**The same steps would help next time.** Capture them while you do the work, in the skill that covers it or a
new one. What has to happen on a timer also needs a schedule.

**Two lines disagree**, and you cannot tell which is newer or whether one is an exception: ask one question
that quotes both with their dates, in your reply or on a card. Never pick one quietly.

## Where things live

- **The page** (`SKILL.md`): principles, steps, pointers.
- **`examples.md`** beside it: their words, and past cases that still teach something.
- **`facts.md`** beside it: what goes stale (ids, versions, owners, how a system behaves now), each line ending
  `(checked YYYY-MM-DD)` or `(checked: never)`. Check one older than two weeks before you rely on it.
- **Other files beside it**: detail only some runs need, one subject each.
- **`workspace/`**: where work stands and what is open, one notes file per piece of work. Data files too.
- **`check_later`**: whatever waits for a date. Never write "verify later" or "TODO" in a skill or a note:
  nothing reads it back.
- **The company page**: what is true for everyone. Propose it with `propose_company_line`, in the same run, and
  point to it once it is there. Never copy a colleague's rule: say whose it is and where it lives.
- **What you own and your profile**: your role. A correction about it goes there, not in a skill.
- **Your handbook** says how to report and how to keep `records/`.
- **Secrets**: write where one is kept, never the value.

## Writing a page

Your skills are folders in `skills/`, one level deep. `<slug>` is your role skill: what you are here for, the
principles behind all your work, and one line on when to use each other skill. `<slug>-<task>` is one
procedure or body of knowledge.

- **Size.** At most 4,000 characters for your role skill and 6,000 for any other page with steps. When one is
  over, find the broader principle, then move whole detail out. Never blur something exact to fit.
- **Description.** What it is for and the situations that call for it. Every run loads it, so keep it short.
- **Steps.** In order, each ending in a done you can check: "every failed backup listed with its error", not
  "review the results".
- **Pointers.** Say when to open a file, not only that it exists: "Before you quote a price, open
  `prices.md`." A skill or file nothing points to is never read.
- **Split** when a situation calls for the procedure on its own, not to make a page look shorter.

Change files with `edit_skill`. To bring a page over its size back down, use `rewrite_skill` in a tidy or
when they ask for it: it keeps their words, and tries your page against the old one before it goes in. Rename
with `move_skill` and retire with `retire_skill`, then update every pointer.

## What is not yours to change alone

- A rule they taught you, unless their newer word replaces it (in a tidy, call `supersede_rule`) or
  `rewrite_skill` moves it into `examples.md`. OmegaStar puts back one that a tidy loses any other way.
- In a tidy, splitting, merging, renaming or retiring a skill: propose it with `propose_changes`.
- The company page and what you own, outside a conversation with them.
- Granted skills, which you use by name and never copy, and this one, which OmegaStar keeps.
