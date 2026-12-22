//! Follows the command line of the shell, to suggest commands and to remember
//! them. What counts is the text on the screen, not the keys: a password is
//! never shown, so it is never taken for a command.

use eframe::egui::{Key, Modifiers};

/// What is on the command line right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// No prompt, or somewhere we cannot follow (editor, search, cursor moved)
    Unknown,
    /// Keys are on their way, the screen is not there yet
    Pending,
    Text(String),
}

#[derive(Default)]
pub struct Tracker {
    /// Text in front of the command, from the first key on
    prompt: Option<String>,
    /// Typed text, as long as only plain keys were used
    typed: Option<String>,
    /// The cursor may be in the middle of the line
    moved: bool,
    /// Output came since the last key
    echoed: bool,
}

/// Does the line end like the prompt of a shell? Questions ("Username:",
/// "[y/N]") and continued lines (">") do not count.
fn is_prompt(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() || t.chars().all(|c| c == '>') {
        return false;
    }
    t.ends_with(['$', '#', '%', '>', '❯', '➜', 'λ', '»']) || t.contains(['❯', '➜'])
}

impl Tracker {
    fn begin(&mut self, line: impl FnOnce() -> String) {
        self.echoed = false;
        if self.prompt.is_none() {
            self.prompt = Some(line());
            self.typed = Some(String::new());
        }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// `line` is the text up to the cursor before this input.
    pub fn text(&mut self, text: &str, line: impl FnOnce() -> String) {
        self.begin(line);
        if let Some(t) = &mut self.typed {
            t.push_str(text);
        }
    }

    /// Any key but Enter that goes to the server.
    pub fn key(&mut self, key: Key, m: Modifiers, line: impl FnOnce() -> String) {
        if m.ctrl && matches!(key, Key::C | Key::D | Key::Z) {
            return self.reset();
        }
        self.begin(line);
        let plain = !m.ctrl && !m.alt;
        if key == Key::Backspace && plain {
            if let Some(t) = &mut self.typed {
                t.pop();
            }
            return;
        }
        // From here on only the screen knows the line
        self.typed = None;
        let to_end = key == Key::End || (m.ctrl && key == Key::E);
        self.moved = !to_end
            && (self.moved
                || matches!(key, Key::ArrowLeft | Key::Home)
                || m.alt
                || (m.ctrl && matches!(key, Key::A | Key::B)));
    }

    pub fn output(&mut self) {
        self.echoed = true;
    }

    pub fn line(&self, now: &str) -> Line {
        let Some(prompt) = &self.prompt else {
            return if is_prompt(now) {
                Line::Text(String::new())
            } else {
                Line::Unknown
            };
        };
        if !is_prompt(prompt) || self.moved {
            return Line::Unknown;
        }
        let shown = now.strip_prefix(prompt.as_str());
        match (&self.typed, shown) {
            (Some(t), Some(s)) if t == s => Line::Text(t.clone()),
            (Some(t), Some(s)) if t.starts_with(s) || s.starts_with(t.as_str()) => Line::Pending,
            (None, _) if !self.echoed => Line::Pending,
            (None, Some(s)) => Line::Text(s.to_owned()),
            _ => Line::Unknown,
        }
    }

    /// Enter: the command that runs now, if we are sure about it.
    pub fn submit(&mut self, now: &str) -> Option<String> {
        let line = self.line(now);
        let was = std::mem::take(self);
        match line {
            Line::Text(t) => Some(t),
            // Typed faster than the echo comes back: what is there has to fit
            Line::Pending => {
                let shown = now.strip_prefix(was.prompt?.as_str())?;
                was.typed
                    .filter(|t| !shown.is_empty() && t.starts_with(shown))
            }
            Line::Unknown => None,
        }
        .filter(|t| !t.is_empty())
    }

    /// Replaces what is typed by `command`. Returns the keys for it.
    pub fn complete(&mut self, command: &str, now: &str) -> Option<Vec<u8>> {
        let Line::Text(line) = self.line(now) else {
            return None;
        };
        self.begin(|| now.to_owned());
        self.typed = Some(command.to_owned());
        Some(match command.strip_prefix(line.as_str()) {
            Some(rest) => rest.as_bytes().to_vec(),
            None => {
                let mut keys = vec![0x7f; line.chars().count()];
                keys.extend_from_slice(command.as_bytes());
                keys
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROMPT: &str = "me@web:~$ ";

    fn typed(t: &mut Tracker, text: &str) {
        for c in text.chars() {
            t.text(&c.to_string(), || PROMPT.into());
        }
    }

    #[test]
    fn a_typed_line_is_followed_and_submitted() {
        let mut t = Tracker::default();
        assert_eq!(t.line(PROMPT), Line::Text(String::new()));
        typed(&mut t, "git sx");
        assert_eq!(t.line("me@web:~$ git"), Line::Pending);
        t.key(Key::Backspace, Modifiers::NONE, String::new);
        assert_eq!(t.line("me@web:~$ git sx"), Line::Pending);
        assert_eq!(t.line("me@web:~$ git s"), Line::Text("git s".into()));
        assert_eq!(t.submit("me@web:~$ git s"), Some("git s".into()));
        // Echo still on its way
        typed(&mut t, "uptime");
        assert_eq!(t.submit("me@web:~$ upt"), Some("uptime".into()));
    }

    #[test]
    fn passwords_and_answers_are_never_commands() {
        let mut t = Tracker::default();
        // No echo at all, even where the line looks like a prompt
        typed(&mut t, "hunter2");
        assert_eq!(t.submit(PROMPT), None);
        for ask in [
            "[sudo] password for me: ",
            "Login: ",
            "Go on? [y/N] ",
            "> ",
            "",
        ] {
            t.text("yes", || ask.into());
            assert_eq!(t.line(&format!("{ask}yes")), Line::Unknown);
            assert_eq!(t.submit(&format!("{ask}yes")), None, "{ask}");
        }
        // Stars instead of the text
        typed(&mut t, "hunter2");
        assert_eq!(t.submit("me@web:~$ *******"), None);
    }

    #[test]
    fn completion_by_the_shell_is_read_from_the_screen() {
        let mut t = Tracker::default();
        typed(&mut t, "cat READ");
        t.key(Key::Tab, Modifiers::NONE, String::new);
        assert_eq!(t.line("me@web:~$ cat READ"), Line::Pending);
        t.output();
        assert_eq!(
            t.submit("me@web:~$ cat README.md"),
            Some("cat README.md".into())
        );
        // In the middle of the line nothing is sure
        typed(&mut t, "ls -la");
        t.key(Key::ArrowLeft, Modifiers::NONE, String::new);
        t.output();
        assert_eq!(t.line("me@web:~$ ls -l"), Line::Unknown);
        t.key(Key::End, Modifiers::NONE, String::new);
        t.output();
        assert_eq!(t.line("me@web:~$ ls -la"), Line::Text("ls -la".into()));
        // Ctrl+R shows its own line
        t.key(Key::R, Modifiers::CTRL, String::new);
        t.output();
        assert_eq!(t.line("(reverse-i-search)`': "), Line::Unknown);
    }

    #[test]
    fn completing_sends_only_what_is_missing() {
        let mut t = Tracker::default();
        typed(&mut t, "git");
        assert_eq!(t.complete("git push", PROMPT), None, "echo not there yet");
        let keys = t.complete("git push", "me@web:~$ git");
        assert_eq!(keys.unwrap(), b" push");
        assert_eq!(t.line("me@web:~$ git"), Line::Pending);
        assert_eq!(t.submit("me@web:~$ git push"), Some("git push".into()));

        typed(&mut t, "gc");
        let keys = t.complete("git gc", "me@web:~$ gc");
        assert_eq!(keys.unwrap(), b"\x7f\x7fgit gc");
        t.reset();
        assert_eq!(t.complete("ls", PROMPT).unwrap(), b"ls");
    }
}
