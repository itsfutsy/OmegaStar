//! Whether a shell command an employee ran can have changed a file.

/// Programs that write no file, whatever they are given.
const READERS: [&str; 29] = [
    "[", "basename", "cat", "cd", "cmp", "column", "comm", "cut", "date", "diff", "dirname", "du", "echo", "egrep", "fgrep", "grep", "head", "jq", "ls", "nl", "printf", "pwd", "sleep", "stat",
    "tail", "test", "tr", "true", "wc",
];

/// `command` only reads: each program in it writes no file (`reads`), and its output goes nowhere but `/dev/null`.
/// What this does not follow, such as an open quote, a command inside another, a here-document or a program it does
/// not know, is no read. Pure.
pub(super) fn only_reads(command: &str) -> bool {
    simple_commands(command).is_some_and(|all| all.iter().all(|words| reads(words)))
}

/// `command` holds a word that names a program which removes or moves files. Pure.
pub(super) fn removes(command: &str) -> bool {
    let program = |word: &str| word.rsplit('/').next().is_some_and(|name| ["mv", "rm", "trash", "unlink"].contains(&name));
    command.split(|c: char| c.is_whitespace() || ";|&()`'\"".contains(c)).any(program)
}

/// `command` split into its simple commands, each as its words with the quotes taken off. `None` when it holds
/// something `only_reads` does not follow. Pure.
fn simple_commands(command: &str) -> Option<Vec<Vec<String>>> {
    let mut all: Vec<Vec<String>> = vec![vec![]];
    let (mut word, mut quote): (Option<String>, Option<char>) = (None, None);
    let mut rest = command;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some('\''), _) => word.get_or_insert_default().push(c),
            (_, '`') => return None,
            (_, '$') if rest.starts_with(['(', '\'']) => return None,
            (_, '\\') => {
                let escaped = rest.chars().next()?;
                rest = &rest[escaped.len_utf8()..];
                // Before a line's end it joins the next line on.
                if escaped != '\n' {
                    word.get_or_insert_default().push(escaped);
                }
            }
            (Some(_), _) => word.get_or_insert_default().push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            // A comment, to the end of its line.
            (None, '#') if word.is_none() => rest = rest.find('\n').map_or("", |end| &rest[end..]),
            (None, '<') if rest.starts_with(['<', '(']) => return None,
            (None, '>') => {
                let to = rest.trim_start_matches('>').trim_start_matches(' ');
                let end = |r: &&str| r.is_empty() || r.starts_with(|c: char| c.is_whitespace() || ";|&)".contains(c));
                rest = ["/dev/null", "&1", "&2"].iter().find_map(|t| to.strip_prefix(t)).filter(end)?;
                // The number before it is the output it redirects, not a word.
                all.last_mut()?.extend(word.take().filter(|w| w.parse::<u8>().is_err()));
            }
            (None, _) if c.is_whitespace() || ";|&()".contains(c) => {
                all.last_mut()?.extend(word.take());
                if c == '\n' || !c.is_whitespace() {
                    all.push(vec![]);
                }
            }
            (None, _) => word.get_or_insert_default().push(c),
        }
    }
    all.last_mut()?.extend(word);
    quote.is_none().then_some(all)
}

/// The simple command `words` writes no file. Pure.
fn reads(words: &[String]) -> bool {
    let sets = |w: &str| w.split_once('=').is_some_and(|(name, _)| !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
    let mut words = words.iter().map(String::as_str).skip_while(|w| matches!(*w, "do" | "then" | "else" | "if" | "while" | "until" | "!" | "{") || sets(w));
    let Some(program) = words.next() else { return true };
    let args: Vec<&str> = words.collect();
    match program.rsplit('/').next().unwrap_or(program) {
        "for" | "done" | "fi" | "}" => true,
        // Only options, and none that names a file to write.
        "sort" | "uniq" => args.iter().all(|a| a.starts_with('-') && !a.contains('o')),
        // Only printing lines by number.
        "sed" => matches!(args.as_slice(), ["-n", script, files @ ..] if script.chars().all(|c| c.is_ascii_digit() || ",$p;".contains(c)) && !files.iter().any(|f| f.starts_with('-'))),
        "rg" => !args.iter().any(|a| a.starts_with("--pre")),
        name => READERS.contains(&name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_that_only_reads_is_told_from_one_that_may_write() {
        for read in [
            "cat ../references/forums.md",
            "cd /office && /usr/bin/grep -n \"a > b; rm\" 'it is > here' ../CLAUDE.md 2>/dev/null | head -5",
            "sed -n '1,40p' ../references/forums.md; wc -l ../references/*.md >/dev/null 2>&1",
            "for f in ../references/*.md; do echo \"== $f\"; tail -n 3 \"$f\"; done",
            "# what's there > now\nN=3 ls -la ../references || true # that's all",
            "if [ -f ../CLAUDE.md ]; then cat ../CLAUDE.md; fi",
            "grep -n voice \\\n  ../references/forums.md",
            "rg -n voice ../references | sort -u -k2 2>/dev/null | uniq -c",
        ] {
            assert!(only_reads(read), "{read}");
        }
        for write in [
            "echo '- A line.' >> ../references/forums.md",
            "cat > ../CLAUDE.md <<'EOF'\n- A line.\nEOF",
            "cat notes.md>../CLAUDE.md",
            "echo x &> ../CLAUDE.md",
            "echo x >| ../CLAUDE.md",
            "cat <> ../CLAUDE.md",
            "echo x > /dev/null.md",
            "sed -i '' 's/a/b/' ../references/forums.md",
            "sed -n '1w ../CLAUDE.md' notes.md",
            "sed -n 1p -i ../CLAUDE.md",
            "sed -n 1p \\\n-i ../CLAUDE.md",
            "sort -u notes.md -o ../CLAUDE.md",
            "sort --output=../CLAUDE.md",
            "uniq notes.md ../CLAUDE.md",
            "rm -rf ../references",
            "cat ../CLAUDE.md && rm ../CLAUDE.md",
            "cat ../CLAUDE.md | tee ../references/forums.md",
            "echo $(rm ../CLAUDE.md)",
            "echo \"$(rm ../CLAUDE.md)\"",
            "echo `rm ../CLAUDE.md`",
            "diff <(rm ../CLAUDE.md) notes.md",
            "echo $'\\'' > ../CLAUDE.md; echo $'\\''",
            "# it's old\nrm ../CLAUDE.md # it's gone",
            "cat a#'b' > ../CLAUDE.md",
            "python3 fix.py ../CLAUDE.md",
            "$EDITOR ../CLAUDE.md",
            "for f in ../references/*.md; do mv \"$f\" old/; done",
            "echo 'never closed ../CLAUDE.md",
        ] {
            assert!(!only_reads(write), "{write}");
        }
    }

    #[test]
    fn a_command_that_removes_files_is_told_by_the_program_it_names() {
        for (command, want) in [("rm -f ../references/forums.md", true), ("cd ../references && /bin/mv forums.md old.md", true), ("sh -c 'unlink forums.md'", true), ("echo '- Perform the café form' >> forums.md", false), ("sed -i '' 1d rm.md", false)] {
            assert_eq!(removes(command), want, "{command}");
        }
    }
}
