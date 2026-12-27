//! Which steps a side chat may take. It shares the folder with the chat it
//! came from, so it only reads. Whatever is not known to be harmless is
//! refused.

use serde_json::Value;

const TOOLS: [&str; 15] = [
    "AskUserQuestion",
    "BashOutput",
    "Glob",
    "Grep",
    "LSP",
    "ListMcpResourcesTool",
    "Read",
    "ReadMcpResourceTool",
    "TaskGet",
    "TaskList",
    "TaskOutput",
    "TodoWrite",
    "ToolSearch",
    "WebFetch",
    "WebSearch",
];

/// Programs that cannot write, whatever they are given.
const PROGRAMS: [&str; 25] = [
    "basename", "cat", "cd", "cmp", "column", "comm", "cut", "diff", "dirname", "du", "echo",
    "egrep", "fgrep", "grep", "head", "jq", "ls", "nl", "pwd", "readlink", "realpath", "stat",
    "tail", "tr", "wc",
];

const GIT: [&str; 14] = [
    "blame",
    "cat-file",
    "describe",
    "diff",
    "for-each-ref",
    "grep",
    "log",
    "ls-files",
    "ls-tree",
    "merge-base",
    "rev-list",
    "rev-parse",
    "shortlog",
    "show",
];

/// Why a step is refused, for the agent to read. `None` if it only reads.
pub fn refusal(tool: &str, input: &Value) -> Option<String> {
    let reads = match tool {
        "Bash" => only_reads(input["command"].as_str().unwrap_or_default()),
        tool => TOOLS.contains(&tool),
    };
    (!reads).then(|| {
        "This is a side chat, which only reads. Files cannot be changed, and of the commands \
         only simple ones for reading work, such as cat, grep, find or git log. Answer with \
         what can be read. If the user wants a change, point to the button \"Allow changes\" \
         above the message."
            .into()
    })
}

fn only_reads(command: &str) -> bool {
    commands(command).is_some_and(|commands| {
        let mut commands = commands.iter().filter(|words| !words.is_empty()).peekable();
        commands.peek().is_some() && commands.all(|words| reads(words))
    })
}

fn reads(words: &[String]) -> bool {
    let Some((program, arguments)) = words.split_first() else {
        return true;
    };
    let any = |unwanted: &[&str]| {
        let starts = |argument: &String| unwanted.iter().any(|start| argument.starts_with(start));
        arguments.iter().any(starts)
    };
    // Short options can be written together, such as `-ro file`.
    let short = |option: char| {
        let has = |argument: &String| {
            argument.starts_with('-') && !argument.starts_with("--") && argument.contains(option)
        };
        arguments.iter().any(has)
    };
    match program.as_str() {
        // Long options can be shortened.
        "sort" => !short('o') && !any(&["--o", "--co"]),
        "find" => !any(&["-delete", "-exec", "-ok", "-fprint", "-fls"]),
        "rg" => !any(&["--pre", "--hostname-bin"]),
        "sed" => prints_lines(arguments),
        "git" => git(arguments),
        program => PROGRAMS.contains(&program),
    }
}

/// `sed` can write and run programs from its script, so only line numbers pass.
fn prints_lines(arguments: &[String]) -> bool {
    let [quiet, script, files @ ..] = arguments else {
        return false;
    };
    let simple = |c: char| c.is_ascii_digit() || matches!(c, ',' | '$' | 'p' | ';' | ' ');
    quiet == "-n" && script.chars().all(simple) && files.iter().all(|file| !file.starts_with('-'))
}

fn git(mut arguments: &[String]) -> bool {
    loop {
        match arguments {
            [option, rest @ ..] if option == "--no-pager" => arguments = rest,
            [option, _, rest @ ..] if option == "-C" => arguments = rest,
            _ => break,
        }
    }
    let Some((action, arguments)) = arguments.split_first() else {
        return false;
    };
    let all_in = |known: &[&str]| arguments.iter().all(|a| known.contains(&a.as_str()));
    match action.as_str() {
        "status" => true,
        "branch" => all_in(&["-a", "-r", "-v", "-vv", "--all", "--list", "--show-current"]),
        "remote" => all_in(&["-v"]),
        "stash" => arguments.first().is_some_and(|first| first == "list"),
        action => {
            // These write to a file or start a program.
            let unwanted = ["--ou", "--op", "--ext", "-O"];
            let harmless = |argument: &String| !unwanted.iter().any(|u| argument.starts_with(u));
            GIT.contains(&action) && arguments.iter().all(harmless)
        }
    }
}

/// Splits a line of shell into commands and their words. `None` if it uses
/// anything that could hide another command or write to a file.
fn commands(line: &str) -> Option<Vec<Vec<String>>> {
    let mut commands = vec![Vec::new()];
    // Quotes can make an empty word, so that is different from none.
    let mut word: Option<String> = None;
    let mut rest = line.trim();
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        let next = rest.chars().next();
        match c {
            '\'' => {
                let (text, after) = rest.split_once('\'')?;
                word.get_or_insert_default().push_str(text);
                rest = after;
            }
            '"' => rest = quoted(rest, word.get_or_insert_default())?,
            '\\' => {
                let next = next?;
                rest = &rest[next.len_utf8()..];
                // Before the end of a line it only joins the two.
                if next != '\n' {
                    word.get_or_insert_default().push(next);
                }
            }
            '>' | '&' if c == '>' || next == Some('>') => {
                let target = rest.strip_prefix('>').filter(|_| c == '&').unwrap_or(rest);
                let targets = ["/dev/null", " /dev/null", "&1", "&2"];
                rest = targets.iter().find_map(|end| target.strip_prefix(end))?;
                let ends = |c: char| c.is_whitespace() || matches!(c, ';' | '|' | '&');
                if !rest.chars().next().is_none_or(ends) {
                    return None;
                }
                // It says which output this is about.
                word = word.filter(|word| !matches!(word.as_str(), "1" | "2"));
            }
            '|' | '&' | ';' | '\n' => {
                if c == '|' || c == '&' {
                    match rest.strip_prefix(c) {
                        Some(after) => rest = after,
                        // Going on without waiting for it.
                        None if c == '&' => return None,
                        None => {}
                    }
                }
                commands.last_mut()?.extend(word.take());
                commands.push(Vec::new());
            }
            '$' if next.is_some_and(hides) || matches!(next, Some('\'' | '"')) => return None,
            '`' | '<' | '(' | ')' | '{' | '}' | '!' => return None,
            // What is a comment is up to the shell, and could hide a command.
            '#' if word.is_none() => return None,
            // Others are part of a word for the shell.
            c if c.is_whitespace() && !matches!(c, ' ' | '\t') => return None,
            ' ' | '\t' => commands.last_mut()?.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    commands.last_mut()?.extend(word);
    Some(commands)
}

/// Whether a `$` before this may run something, or stand for an option.
fn hides(c: char) -> bool {
    matches!(c, '(' | '{' | '[')
}

/// Reads up to the closing quote, and returns what follows it.
fn quoted<'a>(text: &'a str, word: &mut String) -> Option<&'a str> {
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return Some(&text[at + 1..]),
            '`' => return None,
            '$' if chars.peek().is_some_and(|(_, next)| hides(*next)) => return None,
            '\\' => {
                word.push(c);
                // The end of a line would vanish and join what is around it.
                word.push(chars.next().filter(|(_, next)| *next != '\n')?.1);
            }
            c => word.push(c),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn commands_that_read_are_told_from_all_others() {
        let reading = [
            "ls -la",
            "cat a.rs | head -20 && wc -l b.rs",
            "rg -n \"a|b > c\" --glob '*.{rs,toml}' src 2>/dev/null | sort | head",
            "grep -rn 'x; rm y' . 2>&1; echo \"---\"",
            "sed -n '10,20p' a.rs",
            "sed -n 5p a.rs",
            "find . -name \\*.rs -newer a",
            "git log --oneline -5\ngit show HEAD:a.rs",
            "git -C sub --no-pager diff main...HEAD -- a.rs",
            "git status --short && git branch -a",
            "grep \"end$\" a > /dev/null || echo none",
            "git stash list",
            "cat a#b '# c' ''#d",
            "cat a \\\n  b",
        ];
        for command in reading {
            assert!(only_reads(command), "{command}");
        }
        let others = [
            "",
            "rm a",
            "ls; rm a",
            "ls\nrm a",
            "ls & rm a",
            "ls # what's here\nrm a # it's gone",
            "ls \\\n# it's\nrm a # it's",
            "ls \u{a0}# ; rm a",
            "echo x > a",
            "echo x >> a",
            "echo x >/dev/nullx",
            "echo x &> a",
            "ls 2> a",
            "echo $(rm a)",
            "echo \"$(rm a)\"",
            "echo `rm a`",
            "echo \"`rm a`\"",
            "cat <(rm a)",
            "find . -delete",
            "find . -{delete,x}",
            "find . $'\\x2ddelete'",
            "find . -exec rm {} +",
            "find . \"-delete\"",
            "find . -del\\ete",
            "find . \"-del\\\nete\"",
            "sort -uo a a",
            "sort --outp=a a",
            "sed -i s/a/b/ a",
            "sed -n 'w a' b",
            "sed -n 1p a -i",
            "rg --pre ./run x",
            "git commit -m x",
            "git branch new",
            "git diff --output=a",
            "git grep -Orm x",
            "git -c core.pager=x log",
            "git stash",
            "A=1 rm a",
            "/tmp/ls",
            "cargo build",
            "echo 'open",
            "awk 'BEGIN { system(\"rm a\") }'",
            "ls | xargs rm",
        ];
        for command in others {
            assert!(!only_reads(command), "{command}");
        }
    }

    #[test]
    fn tools_that_are_not_known_are_refused() {
        assert_eq!(refusal("Read", &json!({})), None);
        assert_eq!(refusal("Bash", &json!({ "command": "ls" })), None);
        for tool in ["Bash", "Write", "Edit", "Agent", "mcp__mail__send", "New"] {
            assert!(refusal(tool, &json!({})).is_some(), "{tool}");
        }
    }
}
