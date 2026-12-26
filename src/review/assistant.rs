//! A code assistant (Claude Code, Codex, or any command) that reviews the
//! branch in a chat beside the diff.
//!
//! Each message runs the assistant's command line once, non-interactively,
//! in the repository's working tree, with read-only tools: it reads the
//! diff itself with git. Claude Code keeps the conversation through its
//! session id; other assistants get the conversation so far in each prompt.
//! The assistant answers in Markdown, and leaves inline notes by ending its
//! answer with a `graphite-notes` JSON block, which is taken out of the shown
//! text and put on the diff.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, channel};

use serde::{Deserialize, Serialize};

use super::{Note, NoteKind};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Kind {
    #[default]
    None,
    ClaudeCode,
    Codex,
    /// any command: the prompt on stdin, the answer on stdout
    Custom,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::None => "None",
            Kind::ClaudeCode => "Claude Code",
            Kind::Codex => "Codex",
            Kind::Custom => "Custom command",
        }
    }

    fn program(self) -> Option<&'static str> {
        match self {
            Kind::ClaudeCode => Some("claude"),
            Kind::Codex => Some("codex"),
            _ => None,
        }
    }
}

/// Which assistant is set up in Settings.
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub kind: Kind,
    /// the custom command (run with `sh -c`), or another path to the
    /// `claude` / `codex` program; empty: found on PATH
    pub command: String,
}

/// Whether the assistant can be run, and how it was found.
#[derive(Clone, PartialEq, Debug)]
pub enum Connection {
    Off,
    Ready(String),
    Missing(String),
}

impl Config {
    pub fn connection(&self) -> Connection {
        match self.kind {
            Kind::None => Connection::Off,
            Kind::Custom if self.command.trim().is_empty() => Connection::Missing("Enter the command to run.".into()),
            Kind::Custom => Connection::Ready(format!("Runs `{}`", self.command.trim())),
            k => {
                let program = if self.command.trim().is_empty() { k.program().unwrap_or_default().to_string() } else { self.command.trim().to_string() };
                match find_program(&program) {
                    Some(p) => Connection::Ready(format!("Found {}", p.display())),
                    None => Connection::Missing(format!("`{program}` isn't installed or isn't on PATH.")),
                }
            }
        }
    }

    pub fn ready(&self) -> bool {
        matches!(self.connection(), Connection::Ready(_))
    }
}

fn find_program(name: &str) -> Option<PathBuf> {
    let p = Path::new(name);
    if p.components().count() > 1 {
        return p.is_file().then(|| p.to_path_buf());
    }
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(name)).find(|f| f.is_file())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    You,
    Assistant,
    Error,
}

#[derive(Clone, Debug)]
pub struct Message {
    pub evidence: Vec<super::overview::Location>,
    pub role: Role,
    pub text: String,
    /// the notes it left on the diff: their ids, and whether it called them
    /// something to fix before merging
    pub notes: Vec<(u64, bool)>,
}

/// A note the assistant asked to put on the diff.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Suggested {
    pub path: String,
    pub line: usize,
    #[serde(default = "new_side")]
    pub side: String,
    #[serde(default)]
    pub kind: String,
    pub text: String,
}

fn new_side() -> String {
    "new".into()
}

impl Suggested {
    /// Validate against the exact side before allowing any persisted note.
    pub fn anchor(&self, v: &crate::diff::analysis::Views) -> Option<(String, String)> {
        if !matches!(self.side.as_str(), "old" | "new") || self.text.trim().is_empty() {return None;}
        let mut files = v.files.iter().filter(|f| [f.old_path.as_ref(),f.new_path.as_ref()][self.side()] == Some(&self.path));
        let f = files.next()?;
        if files.next().is_some() {return None;}
        let line = [&f.old_lines,&f.new_lines][self.side()].get(self.line.checked_sub(1)?)?;
        Some((f.new_path.clone().or_else(||f.old_path.clone())?,line.iter().map(|s|s.0.as_str()).collect()))
    }

    pub fn side(&self) -> usize {
        if self.side == "old" { 0 } else { 1 }
    }
    pub fn kind(&self) -> NoteKind {
        if self.kind.eq_ignore_ascii_case("task") { NoteKind::Task } else { NoteKind::Comment }
    }
}

struct Answer {
    text: String,
    session: Option<String>,
}

#[derive(Default)]
pub struct Chat {
    pub evidence: Vec<super::overview::Location>,
    pub suggestions: Vec<Suggested>,
    pub messages: Vec<Message>,
    pub input: String,
    /// Claude Code's session, to continue the conversation
    session: Option<String>,
    running: Option<Receiver<Result<Answer, String>>>,
}

/// What the review is about, for the prompt.
pub struct Context<'a> {
    pub branch: &'a str,
    pub target: &'a str,
    pub base: String,
    pub head: String,
    pub files: Vec<String>,
    pub notes: &'a [Note],
}

const NOTES_FENCE: &str = "graphite-notes";

/// The prompt that starts a review (the first message).
pub const REVIEW_REQUEST: &str = "Review these changes. Leave every finding (bugs, risky spots, anything unclear) as an inline note on its line, and write a short Markdown report: what the branch does, then the findings in order of importance.";

impl Chat {
    pub fn busy(&self) -> bool {
        self.running.is_some()
    }

    /// Sends `text` to the assistant (in the background).
    pub fn send(&mut self, config: &Config, workdir: PathBuf, text: String, ctx: &Context, repaint: impl Fn() + Send + 'static) {
        if self.busy() || text.trim().is_empty() {
            return;
        }
        let prompt = if config.kind == Kind::ClaudeCode && self.session.is_some() {
            // the session remembers the rest; notes may have changed
            format!("{}\n\n{}", notes_section(ctx.notes), text.trim())
        } else {
            let mut p = context_prompt(ctx);
            if !self.messages.is_empty() {
                p.push_str("\n## Conversation so far\n");
                for m in self.messages.iter().filter(|m| m.role != Role::Error) {
                    let who = if m.role == Role::You { "Reviewer" } else { "You" };
                    p.push_str(&format!("\n{who}: {}\n", m.text));
                }
            }
            p.push_str(&format!("\n## Reviewer's message\n\n{}\n", text.trim()));
            p
        };
        self.messages.push(Message { evidence: vec![], role: Role::You, text: text.trim().to_string(), notes: vec![] });
        let (tx, rx) = channel();
        let (config, session) = (config.clone(), self.session.clone());
        std::thread::spawn(move || {
            let _ = tx.send(run(&config, &workdir, &prompt, session.as_deref()));
            repaint();
        });
        self.running = Some(rx);
    }

    /// Picks up a finished answer: the notes it suggests, if any.
    pub fn poll(&mut self) -> Vec<Suggested> {
        let Some(rx) = &self.running else { return Vec::new() };
        let Ok(result) = rx.try_recv() else { return Vec::new() };
        self.running = None;
        match result {
            Ok(a) => {
                if a.session.is_some() {
                    self.session = a.session;
                }
                let (text, notes) = split_notes(&a.text);
                self.messages.push(Message { evidence: std::mem::take(&mut self.evidence), role: Role::Assistant, text, notes: vec![] });
                notes
            }
            Err(e) => {
                self.evidence.clear();
                self.messages.push(Message { evidence: vec![], role: Role::Error, text: e, notes: vec![] });
                Vec::new()
            }
        }
    }

    pub fn clear(&mut self) {
        if !self.busy() {
            *self = Chat::default();
        }
    }
}

fn notes_section(notes: &[Note]) -> String {
    if notes.is_empty() {
        return "## Reviewer's inline notes\n\nNone yet.\n".into();
    }
    let mut s = String::from("## Reviewer's inline notes\n\nTake these into account. Tasks are things the reviewer wants done before merging; say whether the code already handles each open one.\n\n");
    for n in notes {
        let kind = match (n.kind, n.resolved) {
            (NoteKind::Task, true) => "task, resolved",
            (NoteKind::Task, false) => "task, open",
            (NoteKind::Comment, true) => "comment, resolved",
            (NoteKind::Comment, false) => "comment",
        };
        let who = if n.author == super::Author::You { "reviewer" } else { "you, earlier" };
        let side = if n.side == 0 { "old" } else { "new" };
        s.push_str(&format!("- {}:{} ({side} side, {kind}, by {who}): {}\n", n.path, n.line + 1, n.text.replace('\n', " ")));
        if !n.line_text.is_empty() {
            s.push_str(&format!("  line: `{}`\n", n.line_text.trim()));
        }
    }
    s
}

fn context_prompt(ctx: &Context) -> String {
    let mut p = format!(
        "You are reviewing a local git branch before it is pushed, like a pull request review.\n\n\
         Branch `{branch}` would be merged into `{target}`. The changes are what `git diff {base}...{head}` shows \
         (from the merge base {base} to the branch head {head}); the commits are `git log {base}..{head}`. \
         Run those git commands yourself to read the changes. Do not change any files or run commands that change the repository.\n\n\
         Files changed:\n",
        branch = ctx.branch,
        target = ctx.target,
        base = ctx.base,
        head = ctx.head,
    );
    for f in &ctx.files {
        p.push_str(&format!("- {f}\n"));
    }
    p.push('\n');
    p.push_str(&notes_section(ctx.notes));
    p.push_str(&format!(
        "\n## Format of your answers\n\nWrite your answer as a Markdown report: it is shown rendered, in a narrow panel. Use headings, short bullet lists, \
         `code` for names and fenced blocks for code; keep tables to two or three narrow columns.\n\n\
         ## Leaving inline notes\n\nBy default, put every remark about specific code on its line as an inline note, without being asked and without asking first: \
         the notes you give are added to the diff right away. The report then only sums them up. To leave notes, end your answer with one fenced block \
         tagged `{NOTES_FENCE}` holding a JSON array, for example:\n\n```{NOTES_FENCE}\n\
         [{{\"path\": \"src/main.rs\", \"line\": 42, \"side\": \"new\", \"kind\": \"task\", \"text\": \"`unwrap()` panics on empty input.\"}}]\n```\n\n\
         `line` is the 1-based line number in the file on that side (`new`: the branch, `old`: the merge base); check it against the file, not the diff. \
         `kind` is `task` for something that must be fixed before merging, or `comment` for a remark. `text` is Markdown. Don't repeat a note that is already there. \
         Leave the block out if you have no line-specific notes.\n"
    ));
    p
}

/// Splits the answer into the text to show and the notes block.
pub fn split_notes(answer: &str) -> (String, Vec<Suggested>) {
    let open = format!("```{NOTES_FENCE}");
    let Some(start) = answer.find(&open) else { return (answer.trim().to_string(), Vec::new()) };
    let after = &answer[start + open.len()..];
    // read the array itself, not up to the next fence: a note can hold one
    let mut json = serde_json::Deserializer::from_str(after).into_iter::<Vec<Suggested>>();
    let Some(Ok(notes)) = json.next() else { return (answer.trim().to_string(), Vec::new()) };
    let rest = after[json.byte_offset()..].trim_start();
    let rest = rest.strip_prefix("```").unwrap_or(rest);
    let text = format!("{}{}", &answer[..start], rest).trim().to_string();
    (text, notes)
}

fn run(config: &Config, workdir: &Path, prompt: &str, session: Option<&str>) -> Result<Answer, String> {
    use std::io::Write;
    let custom = |cmd: &str| {
        let mut c = Command::new("sh");
        c.arg("-c").arg(cmd);
        c
    };
    let program = |default: &str| if config.command.trim().is_empty() { default.to_string() } else { config.command.trim().to_string() };
    let last_message = std::env::temp_dir().join(format!("graphite-codex-{}-{}.txt", std::process::id(), super::now_secs()));
    let mut cmd = match config.kind {
        Kind::None => return Err("No code assistant is set up (Settings → AI Review).".into()),
        Kind::ClaudeCode => {
            let mut c = Command::new(program("claude"));
            // reads only: git diff / log / show are read-only commands it runs without asking
            c.args(["-p", "--output-format", "json", "--allowedTools", "Read,Grep,Glob"]);
            if let Some(id) = session {
                c.args(["--resume", id]);
            }
            c
        }
        Kind::Codex => {
            let mut c = Command::new(program("codex"));
            c.args(["exec", "--sandbox", "read-only", "--skip-git-repo-check", "--output-last-message"]).arg(&last_message).arg("-");
            c
        }
        Kind::Custom => custom(&config.command),
    };
    let mut child = cmd
        .current_dir(workdir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("couldn't start {}: {e}", config.kind.label()))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(prompt.as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| format!("{} failed: {e}", config.kind.label()))?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let msg = err.lines().chain(stdout.lines()).map(str::trim).rfind(|l| !l.is_empty()).unwrap_or("no output").to_string();
        let _ = std::fs::remove_file(&last_message);
        return Err(format!("{} stopped ({}): {msg}", config.kind.label(), out.status));
    }
    match config.kind {
        Kind::ClaudeCode => parse_claude(&stdout),
        Kind::Codex => {
            let text = std::fs::read_to_string(&last_message).unwrap_or(stdout);
            let _ = std::fs::remove_file(&last_message);
            Ok(Answer { text, session: None })
        }
        _ => Ok(Answer { text: stdout, session: None }),
    }
}

fn parse_claude(stdout: &str) -> Result<Answer, String> {
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).map_err(|_| format!("Claude Code answered in an unexpected format: {}", stdout.trim()))?;
    let session = v.get("session_id").and_then(|s| s.as_str()).map(str::to_string);
    if v.get("is_error").and_then(|b| b.as_bool()) == Some(true) {
        return Err(v.get("result").and_then(|r| r.as_str()).unwrap_or("Claude Code reported an error").to_string());
    }
    let text = v.get("result").and_then(|r| r.as_str()).unwrap_or_default().to_string();
    Ok(Answer { text, session })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_the_notes_block_out() {
        let answer = "Looks fine.\n\n```graphite-notes\n[{\"path\":\"a.rs\",\"line\":3,\"kind\":\"task\",\"text\":\"fix\"}]\n```\nDone.";
        let (text, notes) = split_notes(answer);
        assert_eq!(text, "Looks fine.\n\n\nDone.");
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].side(), 1);
        assert_eq!(notes[0].kind(), NoteKind::Task);
        assert_eq!(notes[0].line, 3);
    }

    #[test]
    fn notes_can_hold_code_blocks() {
        let answer = "Report.\n```graphite-notes\n[{\"path\":\"a.c\",\"line\":1,\"text\":\"Use\\n```c\\nf();\\n```\"}]\n```\nEnd.";
        let (text, notes) = split_notes(answer);
        assert_eq!(text, "Report.\n\nEnd.");
        assert_eq!(notes[0].text, "Use\n```c\nf();\n```");
    }

    #[test]
    fn answers_without_notes_are_kept() {
        let (text, notes) = split_notes("  just text  ");
        assert_eq!(text, "just text");
        assert!(notes.is_empty());
    }

    #[test]
    fn reads_claude_json() {
        let a = parse_claude(r#"{"type":"result","is_error":false,"result":"hi","session_id":"abc"}"#).unwrap();
        assert_eq!(a.text, "hi");
        assert_eq!(a.session.as_deref(), Some("abc"));
        assert!(parse_claude(r#"{"is_error":true,"result":"nope"}"#).is_err());
    }

    #[test]
    fn custom_command_round_trip() {
        let config = Config { kind: Kind::Custom, command: "cat >/dev/null; echo reviewed".into() };
        let a = run(&config, &std::env::temp_dir(), "prompt", None).unwrap();
        assert_eq!(a.text.trim(), "reviewed");
    }
}

#[cfg(test)]
mod anchor_tests {
    use super::*;
    use crate::diff::analysis::tests::views_of;

    #[test]
    fn anchors_require_exact_side_and_positive_line() {
        let v = views_of(&[("old.rs", "fn thing() {}\n")], &[("new.rs", "fn thing() {}\n")]);
        let mut s = Suggested { path: "old.rs".into(), line: 1, side: "old".into(), kind: "task".into(), text: "Check".into() };
        assert_eq!(s.anchor(&v), Some(("new.rs".into(), "fn thing() {}".into())));
        for (path, side, line) in [("old.rs","new",1),("new.rs","bad",1),("new.rs","new",0),("new.rs","new",2),("rs","new",1)] {
            s.path = path.into();
            s.side = side.into();
            s.line = line;
            assert!(s.anchor(&v).is_none());
        }
    }

    #[test]
    fn malformed_suggestions_remain_in_chat() {
        let text = "findings\n```graphite-notes\n[broken]\n```";
        assert_eq!(split_notes(text), (text.into(), vec![]));
    }
}
