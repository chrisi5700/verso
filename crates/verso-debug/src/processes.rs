//! What runs on this computer, to attach to.

use verso_core::background_command;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Process {
    pub id: u32,
    pub name: String,
    /// With its arguments, where the system tells them.
    pub command: String,
}

/// The newest ones first, without this one.
pub fn processes() -> Vec<Process> {
    let mut all = match cfg!(windows) {
        true => {
            let output = run("tasklist", &["/fo", "csv", "/nh"]);
            output.lines().filter_map(windows).collect()
        }
        false => {
            let output = run("ps", &["-axww", "-o", "pid=,comm=,args="]);
            // The names can have spaces, so their column is found by the
            // arguments, which start with the program.
            output.lines().filter_map(unix).collect::<Vec<_>>()
        }
    };
    all.retain(|process| process.id != std::process::id());
    all.sort_by_key(|process| std::cmp::Reverse(process.id));
    all
}

fn run(program: &str, args: &[&str]) -> String {
    let output = background_command(program).args(args).output();
    let output = output.map(|output| String::from_utf8_lossy(&output.stdout).into_owned());
    output.unwrap_or_default()
}

fn unix(line: &str) -> Option<Process> {
    let (id, rest) = line.trim_start().split_once(' ')?;
    let rest = rest.trim_start();
    let (name, command) = rest.split_once(' ').unwrap_or((rest, ""));
    let command = command.trim_start();
    // Threads of the kernel have no program.
    if command.is_empty() || command.starts_with('[') {
        return None;
    }
    Some(Process {
        id: id.parse().ok()?,
        name: name.rsplit('/').next().unwrap_or(name).to_owned(),
        command: command.to_owned(),
    })
}

fn windows(line: &str) -> Option<Process> {
    let mut fields = line.trim().trim_matches('"').split("\",\"");
    let name = fields.next()?.to_owned();
    Some(Process {
        id: fields.next()?.parse().ok()?,
        command: name.clone(),
        name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn processes_are_listed() {
        let of = |id, name: &str, command: &str| {
            let (name, command) = (name.to_owned(), command.to_owned());
            Some(Process { id, name, command })
        };
        let line = "  154 cat             /usr/bin/cat a b";
        assert_eq!(unix(line), of(154, "cat", "/usr/bin/cat a b"));
        assert_eq!(unix("    2 kthreadd        [kthreadd]"), None);
        let line = "\"cmd.exe\",\"12\",\"Console\",\"1\",\"5,000 K\"";
        assert_eq!(windows(line), of(12, "cmd.exe", "cmd.exe"));
        let all = processes();
        assert!(all.iter().all(|process| process.id != std::process::id()));
        assert!(!all.is_empty());
    }
}
