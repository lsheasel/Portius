//! Commands typed in the terminal, kept in the vault to suggest them again.

use crate::model::{Id, VaultData};
use serde::{Deserialize, Serialize};

pub const MAX_COMMANDS: usize = 1000;
/// Longer lines are pasted scripts, nobody wants them suggested.
const MAX_LEN: usize = 400;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    pub text: String,
    /// Where it was typed (`None`: local terminal)
    #[serde(default)]
    pub host: Option<Id>,
}

/// Lines that look like they carry a password or token. A guess: it keeps the
/// usual cases out, and a space in front of a command always does.
fn looks_secret(text: &str) -> bool {
    let t = text.to_lowercase();
    const WORDS: [&str; 11] = [
        "password",
        "passwd=",
        "passphrase",
        "secret",
        "token",
        "apikey",
        "api_key",
        "api-key",
        "bearer ",
        "sshpass",
        "pwd=",
    ];
    // user:password@host in an address
    let in_url = t.split("://").skip(1).any(|rest| {
        let host = rest.split(['/', ' ', '"', '\'']).next().unwrap_or_default();
        host.rsplit_once('@').is_some_and(|(u, _)| u.contains(':'))
    });
    // -pPASSWORD and the like
    let words: Vec<&str> = t.split_whitespace().collect();
    let runs = |names: &[&str]| words.iter().any(|w| names.contains(w));
    let attached = |flag: &str| words.iter().any(|w| w.len() > 2 && w.starts_with(flag));
    let glued = runs(&["mysql", "mysqldump", "mysqladmin", "mariadb", "7z"]) && attached("-p");
    let apart = (runs(&["redis-cli"]) && words.contains(&"-a"))
        || (runs(&["login"]) && words.contains(&"-p"))
        || (runs(&["curl", "wget"]) && (words.contains(&"-u") || words.contains(&"--user")));
    WORDS.iter().any(|w| t.contains(w)) || in_url || glued || apart
}

impl VaultData {
    /// Takes note of a command. Returns `false` if it is not kept.
    pub fn remember_command(&mut self, text: &str, host: Option<Id>) -> bool {
        // As in most shells: a space in front means "do not keep this"
        if text.starts_with(' ') {
            return false;
        }
        let text = text.trim_end();
        if text.chars().count() < 2
            || text.len() > MAX_LEN
            || text.ends_with('\\')
            || text.chars().any(char::is_control)
            || looks_secret(text)
        {
            return false;
        }
        self.commands.retain(|c| c.text != text || c.host != host);
        let text = text.to_owned();
        self.commands.insert(0, Command { text, host });
        self.commands.truncate(MAX_COMMANDS);
        true
    }

    pub fn forget_command(&mut self, text: &str) {
        self.commands.retain(|c| c.text != text);
    }

    /// Commands and one-line snippets that go with what is typed. First those
    /// that start with it, then those that contain it; this host before others,
    /// the newest first.
    pub fn suggest_commands(&self, typed: &str, host: Option<&Id>, max: usize) -> Vec<&str> {
        let here = |c: &&Command| c.host.as_ref() == host;
        let ours = self.commands.iter().filter(here);
        let others = self.commands.iter().filter(|c| !here(c));
        let snippets = self.snippets.iter().map(|s| s.script.trim());
        let snippets = snippets
            .filter(|s| !s.is_empty() && !s.contains("{{") && !s.chars().any(char::is_control));
        let all: Vec<&str> = ours
            .chain(others)
            .map(|c| c.text.as_str())
            .chain(snippets)
            .filter(|t| *t != typed)
            .collect();
        let starts = all.iter().filter(|t| t.starts_with(typed));
        let contains = all
            .iter()
            .filter(|t| !t.starts_with(typed) && t.contains(typed));
        let mut out: Vec<&str> = Vec::new();
        for t in starts.chain(contains) {
            if out.len() == max {
                break;
            }
            if !out.contains(t) {
                out.push(t);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Snippet;

    #[test]
    fn suggestions_come_in_a_useful_order() {
        let (a, b) = (Id::new(), Id::new());
        let mut v = VaultData::default();
        v.snippets.push(Snippet {
            id: Id::new(),
            label: "Pull".into(),
            script: "git pull\n".into(),
            package: String::new(),
            targets: Vec::new(),
        });
        for (t, host) in [
            ("git status", &a),
            ("git log", &b),
            ("git push", &a),
            ("sudo git gc", &a),
            ("git status", &b),
        ] {
            assert!(v.remember_command(t, Some(host.clone())));
        }
        assert_eq!(
            v.suggest_commands("git", Some(&a), 9),
            [
                "git push",
                "git status",
                "git log",
                "git pull",
                "sudo git gc"
            ]
        );
        assert_eq!(
            v.suggest_commands("", Some(&b), 2),
            ["git status", "git log"]
        );
        assert_eq!(v.suggest_commands("git push", None, 9), [""; 0]);
        v.forget_command("git status");
        assert!(!v.commands.iter().any(|c| c.text == "git status"));
    }

    #[test]
    fn secrets_and_noise_are_not_kept() {
        let mut v = VaultData::default();
        for t in [
            " ls -la",
            "y",
            "",
            "echo a \\",
            "echo \u{7}",
            "export DB_PASSWORD=x",
            "mysql -u root -phunter2",
            "curl -H 'Authorization: Bearer abc'",
            "curl -u me:pw https://example.com",
            "git clone https://me:pw@example.com/x.git",
            "docker login -u me -p pw",
            "sshpass -f file ssh x",
            &"x".repeat(401),
        ] {
            assert!(!v.remember_command(t, None), "{t}");
        }
        for t in [
            "mkdir -p /srv/www",
            "ssh root@host",
            "curl https://example.com/a@b:c",
            "passwd root",
            "mysql -u root -p",
        ] {
            assert!(v.remember_command(t, None), "{t}");
        }
    }

    #[test]
    fn the_list_stays_short_and_without_doubles() {
        let mut v = VaultData::default();
        for i in 0..MAX_COMMANDS + 5 {
            v.remember_command(&format!("echo {i}"), None);
        }
        assert_eq!(v.commands.len(), MAX_COMMANDS);
        v.remember_command("echo 500", None);
        assert_eq!(v.commands.len(), MAX_COMMANDS);
        assert_eq!(v.commands[0].text, "echo 500");
    }
}
