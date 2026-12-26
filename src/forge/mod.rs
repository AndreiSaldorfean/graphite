//! The site a repository is hosted on: GitHub (also Enterprise), Bitbucket
//! Cloud and Bitbucket Data Center. It gives commits the pull request they
//! came in with, and authors their pictures.
//!
//! Which pull request a merge or squash commit belongs to is known in two
//! ways: from the message the site wrote ("Merge pull request #12 from…",
//! "Title (#12)"), which works offline, and from the site's list of merged
//! pull requests, which also knows commits whose message was edited, and the
//! pull request's title. Everything asked over the network is read only, runs
//! on one background thread, and is kept under `~/.cache/graphite`.

mod client;
pub mod faces;
mod remote;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use eframe::egui;
use git2::Oid;
use serde::{Deserialize, Serialize};

pub use remote::{Kind, Remote};

/// How long new commits wait before the site is asked again.
const PAUSE: Duration = Duration::from_secs(60);

/// The start of a commit's hash that pull requests are looked up by:
/// Bitbucket Cloud names merge commits by their first 12 digits.
type Prefix = [u8; 6];

fn prefix(id: Oid) -> Prefix {
    id.as_bytes()[..6].try_into().expect("a hash is longer than its prefix")
}

/// A merged pull request, as the site lists it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pr {
    pub number: u64,
    pub title: String,
    /// the commit it was merged as: a merge commit, the squashed commit, or
    /// the last of the rebased ones (at least its first 12 digits)
    pub commit: String,
}

/// The pull request behind a commit.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub number: u64,
    /// None until the site was asked
    pub title: Option<String>,
    pub url: String,
    pub site: &'static str,
}

impl Link {
    pub fn hover_text(&self) -> String {
        let title = self.title.as_ref().map_or(String::new(), |t| format!(": {t}"));
        format!("Pull request #{}{title}\nClick to open it on {}", self.number, self.site)
    }

    pub fn open(&self, ctx: &egui::Context) {
        ctx.open_url(egui::OpenUrl::new_tab(&self.url));
    }
}

/// What was learned about a repository, kept on disk.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Known {
    prs: Vec<Pr>,
    /// the list was once read to its end or its limit: only news is asked for
    listed: bool,
    /// it was read to its end, so a number not in it is no merged pull request
    complete: bool,
    /// where each author's picture is, by lower-case email
    faces: HashMap<String, Face>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Face {
    /// None: the site knows no account with this email
    url: Option<String>,
    /// when it was asked, seconds since the epoch
    asked: i64,
}

/// The connection, for Settings.
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// not asked yet
    Idle,
    Busy,
    /// connected; how it signed in
    Connected(String),
    /// the site turned it down: asking again needs another token
    Refused(String),
    /// no network, too many requests…: worth another try later
    Failed(String),
}

enum Msg {
    Known(Known),
    Face(String, faces::Picture),
    Done(Status),
}

/// A sign-in the user typed in Settings.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Account {
    /// the Atlassian email for Bitbucket Cloud; may be empty (a bearer token)
    pub user: String,
    pub token: String,
}

const ACCOUNTS: &str = "accounts.json";

pub struct Forge {
    pub remote: Option<Remote>,
    pub status: Status,
    /// the sign-in for this host, as typed in Settings so far
    pub account: Account,
    /// and as saved
    saved: Account,
    workdir: PathBuf,
    known: Known,
    /// indices into `known.prs`
    by_commit: HashMap<Prefix, usize>,
    by_number: HashMap<u64, usize>,
    rx: Option<Receiver<Msg>>,
    /// the history (its newest commit and length) last asked about, and when
    asked: Option<((Option<Oid>, usize), Instant)>,
    again: bool,
}

impl Forge {
    /// Reads what was kept about the repository; asks nothing yet.
    pub fn new(remotes: &[(String, String)], workdir: PathBuf) -> Self {
        let mut remote = remote::pick(remotes);
        // screenshots and tests: ask this address instead of the real site
        if let (Some(r), Ok(at)) = (&mut remote, std::env::var("GRAPHITE_FORGE"))
            && at.starts_with("http")
        {
            r.redirect(&at);
        }
        let known = remote.as_ref().and_then(|r| read_known(&r.cache_name())).unwrap_or_default();
        let account = remote.as_ref().and_then(|r| accounts().remove(&r.host)).unwrap_or_default();
        let mut f = Self { remote, status: Status::Idle, saved: account.clone(), account, workdir, known: Known::default(), by_commit: HashMap::new(), by_number: HashMap::new(), rx: None, asked: None, again: false };
        f.learn(known);
        f
    }

    fn learn(&mut self, known: Known) {
        self.by_commit = known.prs.iter().enumerate().filter_map(|(i, p)| Some((prefix(Oid::from_str(&p.commit).ok()?), i))).collect();
        self.by_number = known.prs.iter().enumerate().map(|(i, p)| (p.number, i)).collect();
        self.known = known;
    }

    /// The pull request a commit was merged or squashed from.
    pub fn link(&self, id: Oid, summary: &str) -> Option<Link> {
        let remote = self.remote.as_ref()?;
        let link = |number: u64, title: Option<String>| Link { number, title, url: remote.pr_url(number), site: remote.kind.label() };
        if let Some(&i) = self.by_commit.get(&prefix(id)) {
            let p = &self.known.prs[i];
            return Some(link(p.number, Some(p.title.clone())));
        }
        let (number, sure) = remote.kind.number_in(summary)?;
        let title = self.by_number.get(&number).map(|&i| self.known.prs[i].title.clone());
        // "(#12)" may name an issue: it does when the site's list is whole,
        // goes past 12 and has no 12
        let past = || self.known.prs.iter().any(|p| p.number > number);
        if title.is_none() && !sure && self.known.complete && past() {
            return None;
        }
        Some(link(number, title))
    }

    pub fn busy(&self) -> bool {
        self.rx.is_some()
    }

    /// Ask the site again, even if nothing changed here.
    pub fn refresh(&mut self) {
        self.again = true;
    }

    /// Takes in what arrived, and asks the site when the history changed.
    /// `on`: the user lets graphite connect.
    pub fn update(&mut self, ctx: &egui::Context, on: bool, commits: &[crate::repo::Commit]) {
        if !on {
            if self.asked.take().is_some() {
                self.rx = None;
                self.status = Status::Idle;
                faces::clear(ctx);
            }
            return;
        }
        self.poll(ctx);
        let Some(remote) = &self.remote else { return };
        if self.rx.is_some() || commits.is_empty() {
            return;
        }
        let key = (commits.first().map(|c| c.id), commits.len());
        let due = match &self.asked {
            None => true,
            Some((k, at)) => *k != key && at.elapsed() > PAUSE && !matches!(self.status, Status::Refused(_)),
        };
        if !due && !std::mem::take(&mut self.again) {
            return;
        }
        self.again = false;
        self.asked = Some((key, Instant::now()));
        self.status = Status::Busy;
        // each author's oldest commit: the likeliest to be on the site
        let mut authors: Vec<(String, Oid)> = Vec::new();
        let mut at: HashMap<String, usize> = HashMap::new();
        for c in commits.iter().filter(|c| !c.email.is_empty()) {
            let email = c.email.to_lowercase();
            match at.get(&email) {
                Some(&i) => authors[i].1 = c.id,
                None => {
                    at.insert(email.clone(), authors.len());
                    authors.push((email, c.id));
                }
            }
        }
        let job = client::Job { remote: remote.clone(), workdir: self.workdir.clone(), account: Some(self.saved.clone()).filter(|a| !a.token.is_empty()), authors, known: self.known.clone() };
        let (tx, rx) = channel();
        self.rx = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            // false: nobody listens any more (another repository, turned off)
            let send = |m: Msg| {
                let ok = tx.send(m).is_ok();
                ctx.request_repaint();
                ok
            };
            job.run(&send);
        });
    }

    fn poll(&mut self, ctx: &egui::Context) {
        while let Some(rx) = &self.rx {
            match rx.try_recv() {
                Ok(Msg::Known(k)) => self.learn(k),
                Ok(Msg::Face(email, picture)) => faces::add(ctx, email, picture),
                Ok(Msg::Done(s)) => {
                    self.status = s;
                    self.rx = None;
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    self.status = Status::Failed("The connection stopped unexpectedly".into());
                    self.rx = None;
                }
            }
        }
    }

    /// Keeps the sign-in typed in Settings (or forgets it, when the token is
    /// empty) and connects with it.
    pub fn save_account(&mut self) {
        let Some(r) = &self.remote else { return };
        let mut all = accounts();
        self.account = Account { user: self.account.user.trim().to_string(), token: self.account.token.trim().to_string() };
        if self.account.token.is_empty() {
            all.remove(&r.host);
        } else {
            all.insert(r.host.clone(), self.account.clone());
        }
        if let Err(e) = crate::settings::save_private(ACCOUNTS, &all) {
            self.status = Status::Failed(format!("The token could not be saved: {e}"));
            return;
        }
        self.saved = self.account.clone();
        // whatever is running still uses the old one
        self.rx = None;
        self.again = true;
    }

    /// What Settings has is not what's saved.
    pub fn account_changed(&self) -> bool {
        self.saved != self.account
    }
}

fn accounts() -> HashMap<String, Account> {
    crate::settings::load_json(ACCOUNTS).unwrap_or_default()
}

/// `~/.cache/graphite`
fn cache_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?;
    Some(base.join("graphite"))
}

fn read_known(name: &str) -> Option<Known> {
    serde_json::from_slice(&std::fs::read(cache_dir()?.join("sites").join(name)).ok()?).ok()
}

fn write_known(name: &str, known: &Known) {
    if let (Some(dir), Ok(text)) = (cache_dir(), serde_json::to_vec(known)) {
        write_cache(&dir.join("sites").join(name), &text);
    }
}

/// Writes a cache file whole or not at all; a cache that can't be written is
/// only slower.
fn write_cache(path: &std::path::Path, data: &[u8]) {
    let Some(dir) = path.parent() else { return };
    let part = path.with_extension(format!("part{}", std::process::id()));
    if std::fs::create_dir_all(dir).is_ok() && std::fs::write(&part, data).is_ok() {
        let _ = std::fs::rename(&part, path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forge(url: &str, known: Known) -> Forge {
        let mut f = Forge { remote: Remote::parse(url), status: Status::Idle, account: Account::default(), saved: Account::default(), workdir: PathBuf::new(), known: Known::default(), by_commit: HashMap::new(), by_number: HashMap::new(), rx: None, asked: None, again: false };
        assert!(f.remote.is_some());
        f.learn(known);
        f
    }

    fn pr(number: u64, commit: &str) -> Pr {
        Pr { number, title: format!("Title {number}"), commit: commit.into() }
    }

    #[test]
    fn links_commits() {
        let (a, b) = (Oid::from_str(&"a".repeat(40)).unwrap(), Oid::from_str(&"b".repeat(40)).unwrap());
        // offline: from the message alone
        let f = forge("git@github.com:o/r.git", Known::default());
        let l = f.link(a, "Merge pull request #7 from o/x").unwrap();
        assert_eq!((l.number, l.title.as_deref(), l.url.as_str()), (7, None, "https://github.com/o/r/pull/7"));
        assert_eq!(f.link(a, "Add a thing (#8)").unwrap().number, 8);
        assert_eq!(f.link(a, "Add a thing"), None);

        // the site's list wins over the message, and tells issues apart
        let known = Known { prs: vec![pr(9, &"b".repeat(12)), pr(3, &"c".repeat(40))], listed: true, complete: true, ..Default::default() };
        let f = forge("git@github.com:o/r.git", known);
        assert_eq!(f.link(b, "Reworded").unwrap().title.as_deref(), Some("Title 9"));
        assert_eq!(f.link(a, "Fix it (#3)").unwrap().title.as_deref(), Some("Title 3"));
        assert_eq!(f.link(a, "Fix it (#4)"), None);
        assert_eq!(f.link(a, "Merge pull request #4 from o/x").unwrap().number, 4);
        // newer than the list
        assert_eq!(f.link(a, "Fix it (#10)").unwrap().number, 10);
    }
}
