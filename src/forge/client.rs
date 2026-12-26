//! Asking the site, on a background thread: finds a sign-in that works, then
//! lists the merged pull requests and the authors' pictures.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::process::{Command, Stdio};
use std::time::Duration;

use git2::Oid;
use serde_json::Value;
use ureq::config::RedirectAuthHeaders;
use ureq::tls::{RootCerts, TlsConfig};

use super::{Account, Face, Kind, Known, Msg, Pr, Remote, Status, faces};
use crate::review::now_secs;

/// Pages of 100 pull requests read at most, signed in or not (GitHub allows
/// 60 requests an hour without a sign-in).
const PR_PAGES: (usize, usize) = (30, 5);
/// Authors looked up one by one at most.
const LOOKUPS: (usize, usize) = (100, 15);
/// When a picture is fetched again, and an unknown author asked about again.
const WEEK: i64 = 7 * 86_400;

#[derive(Clone, PartialEq)]
enum Auth {
    None,
    Basic(String, String),
    Bearer(String),
}

#[derive(Debug)]
enum Error {
    /// 401, 403, 404: this sign-in can't see it
    Refused,
    /// 403 or 429 with no requests left
    Limited,
    /// no answer, or one that makes no sense
    Other(String),
}

pub struct Job {
    pub remote: Remote,
    pub workdir: PathBuf,
    pub account: Option<Account>,
    /// lower-case emails, each with a commit of theirs, the latest first
    pub authors: Vec<(String, Oid)>,
    pub known: Known,
}

pub struct Client {
    agent: ureq::Agent,
    remote: Remote,
    auth: Auth,
}

impl Job {
    /// Sends what it learns; stops when `send` says nobody listens.
    pub fn run(mut self, send: &dyn Fn(Msg) -> bool) {
        // pictures seen before, without waiting for the network
        let mut shown = HashSet::new();
        for (email, _) in &self.authors {
            if let Some(url) = self.known.faces.get(email).and_then(|f| f.url.as_deref())
                && let Some((picture, fresh)) = cached_picture(url)
            {
                if fresh {
                    shown.insert(email.clone());
                }
                if !send(Msg::Face(email.clone(), picture)) {
                    return;
                }
            }
        }
        let (client, how) = match self.connect() {
            Ok((c, how)) => (Arc::new(c), how),
            Err(status) => {
                send(Msg::Done(status));
                return;
            }
        };
        send(Msg::Client(client.clone()));
        let signed_in = client.signed_in();
        let limit = |(yes, no): (usize, usize)| if signed_in { yes } else { no };
        let result = client.list_prs(&mut self.known, limit(PR_PAGES));
        if !send(Msg::Known(self.known.clone())) {
            return;
        }
        let result = result.and_then(|()| client.find_faces(&mut self.known, &self.authors, limit(LOOKUPS)));
        super::write_known(&self.remote.cache_name(), &self.known);
        for (email, _) in &self.authors {
            if !shown.contains(email)
                && let Some(url) = self.known.faces.get(email).and_then(|f| f.url.as_deref())
                && let Some(picture) = client.picture(url)
                && !send(Msg::Face(email.clone(), picture))
            {
                return;
            }
        }
        send(Msg::Known(self.known));
        send(Msg::Done(match result {
            Ok(()) => Status::Connected(how),
            Err(e) => failed(&self.remote, e),
        }));
    }

    /// The first sign-in the site lets see the repository, and its name.
    fn connect(&self) -> Result<(Client, String), Status> {
        let agent = agent();
        let mut tried: Vec<Auth> = Vec::new();
        for source in [Self::by_settings, Self::by_env, Self::by_gh, Self::by_git, |_: &Self| vec![(Auth::None, "without signing in")]] {
            if self.remote.fake && !tried.is_empty() {
                break;
            }
            let found = if self.remote.fake { vec![(Auth::None, "a test site")] } else { source(self) };
            for (auth, how) in found {
                if tried.contains(&auth) {
                    continue;
                }
                tried.push(auth.clone());
                let client = Client { agent: agent.clone(), remote: self.remote.clone(), auth };
                match client.get(&self.remote.api_repo()) {
                    Ok(_) => return Ok((client, how.to_string())),
                    Err(Error::Refused) => {}
                    Err(e) => return Err(failed(&self.remote, e)),
                }
            }
        }
        Err(failed(&self.remote, Error::Refused))
    }

    fn by_settings(&self) -> Vec<(Auth, &'static str)> {
        let how = "with your token";
        match &self.account {
            Some(a) if a.user.is_empty() || self.remote.kind == Kind::GitHub => vec![(Auth::Bearer(a.token.clone()), how)],
            Some(a) => vec![(Auth::Basic(a.user.clone(), a.token.clone()), how)],
            None => Vec::new(),
        }
    }

    fn by_env(&self) -> Vec<(Auth, &'static str)> {
        if self.remote.host != "github.com" {
            return Vec::new();
        }
        let token = ["GH_TOKEN", "GITHUB_TOKEN"].iter().find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()));
        token.map(|t| (Auth::Bearer(t), "with the token in your environment")).into_iter().collect()
    }

    fn by_gh(&self) -> Vec<(Auth, &'static str)> {
        if self.remote.kind != Kind::GitHub {
            return Vec::new();
        }
        let out = Command::new("gh").args(["auth", "token", "--hostname", &self.remote.host]).stdin(Stdio::null()).output();
        let token = out.ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
        token.filter(|t| !t.is_empty()).map(|t| (Auth::Bearer(t), "with the GitHub CLI's account")).into_iter().collect()
    }

    /// What git itself would sign in with over HTTPS, if it has it already:
    /// nothing may ask the user.
    fn by_git(&self) -> Vec<(Auth, &'static str)> {
        let how = "with git's saved password";
        let r = &self.remote;
        let Some((scheme, place)) = r.web.split_once("://") else { return Vec::new() };
        let place = place.split('/').next().unwrap_or(place);
        let ask = format!("protocol={scheme}\nhost={place}\npath={}\n\n", r.name());
        let Some((user, password)) = git_credential(&self.workdir, &ask) else { return Vec::new() };
        let bearer = (Auth::Bearer(password.clone()), how);
        match r.kind {
            Kind::GitHub => vec![bearer],
            // a repository's own access token
            _ if user == "x-token-auth" => vec![bearer],
            Kind::BitbucketCloud => vec![(Auth::Basic(user, password), how)],
            Kind::BitbucketServer => vec![(Auth::Basic(user, password), how), bearer],
        }
    }
}

fn git_credential(dir: &Path, ask: &str) -> Option<(String, String)> {
    use std::io::Write;
    let mut child = Command::new("git")
        .args(["-c", "credential.interactive=false", "-c", "core.askPass=", "credential", "fill"])
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .env("GIT_ASKPASS", "")
        .env("SSH_ASKPASS", "")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    child.stdin.take()?.write_all(ask.as_bytes()).ok()?;
    let out = child.wait_with_output().ok().filter(|o| o.status.success())?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let field = |k: &str| text.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).map(str::to_string);
    Some((field("username")?, field("password")?))
}

fn failed(r: &Remote, e: Error) -> Status {
    let site = r.kind.label();
    match e {
        Error::Refused => Status::Refused(format!("{} isn't visible to any sign-in found on this computer. If it's private, add a token below.", r.name())),
        Error::Limited => Status::Failed(format!("{site} allows no more requests for now. It takes up to an hour; signing in raises the limit.")),
        Error::Other(e) => Status::Failed(format!("{} didn't answer: {e}", r.host)),
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent("graphite")
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(20)))
        .redirect_auth_headers(RedirectAuthHeaders::SameHost)
        // the system's certificates: a company's own may be among them
        .tls_config(TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build())
        .build()
        .into()
}

/// "https://host:port" of an address
fn origin(url: &str) -> Option<&str> {
    let start = url.find("://")? + 3;
    Some(&url[..url[start..].find(['/', '?', '#']).map_or(url.len(), |i| start + i)])
}

impl Client {
    fn send(&self, url: &str) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
        let mut req = self.agent.get(url);
        // the sign-in goes to the API's own host only
        if origin(url).is_some() && origin(url) == origin(&self.remote.api) {
            req = match &self.auth {
                Auth::None => req,
                Auth::Bearer(t) => req.header("Authorization", format!("Bearer {t}")),
                Auth::Basic(u, p) => req.header("Authorization", format!("Basic {}", base64(format!("{u}:{p}").as_bytes()))),
            };
        }
        req.call()
    }

    fn get(&self, url: &str) -> Result<Value, Error> {
        let mut resp = self.send(url).map_err(|e| Error::Other(e.to_string()))?;
        let header = |k: &str| resp.headers().get(k).and_then(|v| v.to_str().ok());
        match resp.status().as_u16() {
            200..300 => resp.body_mut().read_json().map_err(|e| Error::Other(e.to_string())),
            429 => Err(Error::Limited),
            403 if header("x-ratelimit-remaining") == Some("0") || header("retry-after").is_some() => Err(Error::Limited),
            401 | 403 | 404 => Err(Error::Refused),
            n => Err(Error::Other(format!("HTTP status {n}"))),
        }
    }

    pub fn signed_in(&self) -> bool {
        self.auth != Auth::None
    }

    /// The pull request that has this commit, merged ones first: its number
    /// and title. None also when the site can't tell (Bitbucket Cloud only
    /// does with its "Pull Request Commit Links" app).
    pub fn pr_of(&self, id: Oid) -> Option<(u64, String)> {
        let base = self.remote.api_repo();
        let v = match self.remote.kind {
            Kind::GitHub => self.get(&format!("{base}/commits/{id}/pulls")),
            Kind::BitbucketCloud => self.get(&format!("{base}/commit/{id}/pullrequests")),
            Kind::BitbucketServer => self.get(&format!("{base}/commits/{id}/pull-requests")),
        }
        .ok()?;
        let list = v.as_array().or_else(|| v["values"].as_array())?;
        // GitHub also names pull requests of forks
        let here = |p: &&Value| p["base"]["repo"]["full_name"].as_str().is_none_or(|n| n.eq_ignore_ascii_case(&self.remote.name()));
        let merged = |p: &&Value| p["merged_at"].is_string() || p["state"] == "MERGED";
        let p = list.iter().filter(here).find(merged).or_else(|| list.iter().find(here))?;
        let number = if self.remote.kind == Kind::GitHub { &p["number"] } else { &p["id"] };
        Some((number.as_u64()?, p["title"].as_str().unwrap_or_default().to_string()))
    }

    /// Reads the merged pull requests, latest first, until they're all known.
    fn list_prs(&self, known: &mut Known, pages: usize) -> Result<(), Error> {
        let base = self.remote.api_repo();
        let mut url = match self.remote.kind {
            Kind::GitHub => format!("{base}/pulls?state=closed&sort=updated&direction=desc&per_page=100&page=1"),
            Kind::BitbucketCloud => format!("{base}/pullrequests?state=MERGED&sort=-updated_on&pagelen=50"),
            Kind::BitbucketServer => format!("{base}/pull-requests?state=MERGED&order=NEWEST&limit=100&start=0"),
        };
        let mut at: HashMap<u64, usize> = known.prs.iter().enumerate().map(|(i, p)| (p.number, i)).collect();
        for page in 1..=pages {
            let v = self.get(&url)?;
            let (prs, next) = read_prs(self.remote.kind, &v, page);
            let mut news = false;
            let any = !prs.is_empty();
            for p in prs {
                match at.get(&p.number) {
                    Some(&i) => known.prs[i] = p,
                    None => {
                        news = true;
                        at.insert(p.number, known.prs.len());
                        known.prs.push(p);
                    }
                }
            }
            url = match next {
                None => {
                    known.listed = true;
                    known.complete = true;
                    return Ok(());
                }
                Some(Next::Page(n)) => format!("{base}/pulls?state=closed&sort=updated&direction=desc&per_page=100&page={n}"),
                Some(Next::Start(n)) => format!("{base}/pull-requests?state=MERGED&order=NEWEST&limit=100&start={n}"),
                // an address from an answer: only on the same host
                Some(Next::Url(u)) if origin(&u) == origin(&self.remote.api) => u,
                Some(Next::Url(_)) => return Err(Error::Other("its next page is on another host".into())),
            };
            if known.listed && any && !news {
                return Ok(());
            }
        }
        known.listed = true;
        Ok(())
    }

    /// Finds where the authors' pictures are, those not known yet.
    fn find_faces(&self, known: &mut Known, authors: &[(String, Oid)], lookups: usize) -> Result<(), Error> {
        let now = now_secs();
        let missing = |known: &Known| -> Vec<(String, Oid)> { authors.iter().filter(|(e, _)| known.faces.get(e).is_none_or(|f| f.url.is_none() && now - f.asked > WEEK)).cloned().collect() };
        for (email, _) in missing(known) {
            if let Some(url) = self.face_from_email(&email) {
                known.faces.insert(email, Face { url: Some(url), asked: now });
            }
        }
        if missing(known).is_empty() {
            return Ok(());
        }
        // a page of commits names most of them at once
        let base = self.remote.api_repo();
        let list = match self.remote.kind {
            Kind::GitHub => format!("{base}/commits?per_page=100"),
            Kind::BitbucketCloud => format!("{base}/commits?pagelen=100"),
            Kind::BitbucketServer => format!("{base}/commits?limit=100&avatarSize=128"),
        };
        match self.get(&list) {
            Ok(v) => {
                let commits = v.as_array().or_else(|| v["values"].as_array());
                for (email, url) in commits.into_iter().flatten().filter_map(|c| self.read_author(c)) {
                    let old = known.faces.get(&email).and_then(|f| f.url.as_ref());
                    if url.is_some() || old.is_none() {
                        known.faces.insert(email, Face { url, asked: now });
                    }
                }
            }
            // an empty repository, say: the authors are asked about below
            Err(Error::Refused) => {}
            Err(e) => return Err(e),
        }
        for (email, id) in missing(known).into_iter().take(lookups) {
            let url = match self.remote.kind {
                Kind::BitbucketCloud => format!("{base}/commit/{id}"),
                Kind::GitHub => format!("{base}/commits/{id}"),
                Kind::BitbucketServer => format!("{base}/commits/{id}?avatarSize=128"),
            };
            let found = match self.get(&url) {
                Ok(v) => self.read_author(&v).and_then(|(_, url)| url),
                Err(e @ Error::Limited) => return Err(e),
                // not pushed yet: the site can't know it
                Err(_) => continue,
            };
            known.faces.insert(email, Face { url: found, asked: now });
        }
        Ok(())
    }

    /// GitHub's private addresses name the account: "123+ann@users.noreply.github.com".
    fn face_from_email(&self, email: &str) -> Option<String> {
        let pictures = self.remote.pictures.as_ref()?;
        let id = email.strip_suffix("@users.noreply.github.com")?.split_once('+')?.0;
        (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then(|| format!("{pictures}/u/{id}?s=128"))
    }

    /// A commit's author in an answer: the lower-case email, and where the
    /// picture is if there's an account.
    fn read_author(&self, commit: &Value) -> Option<(String, Option<String>)> {
        let (email, url) = match self.remote.kind {
            Kind::GitHub => {
                let url = commit["author"]["avatar_url"].as_str().filter(|u| !u.is_empty());
                (commit["commit"]["author"]["email"].as_str()?, url.map(|u| format!("{u}{}s=128", if u.contains('?') { '&' } else { '?' })))
            }
            Kind::BitbucketCloud => {
                let raw = commit["author"]["raw"].as_str()?;
                let email = raw.rsplit_once('<')?.1.trim_end().strip_suffix('>')?;
                (email, commit["author"]["user"]["links"]["avatar"]["href"].as_str().map(str::to_string))
            }
            Kind::BitbucketServer => (commit["author"]["emailAddress"].as_str()?, commit["author"]["avatarUrl"].as_str().filter(|u| !u.is_empty()).map(|u| self.whole_url(u))),
        };
        Some((email.to_lowercase(), url))
    }

    /// Data Center may give a picture's address without the host.
    fn whole_url(&self, url: &str) -> String {
        match (url.strip_prefix("//"), url.starts_with('/')) {
            (Some(rest), _) => format!("https://{rest}"),
            (None, true) => format!("{}{url}", origin(&self.remote.api).unwrap_or_default()),
            _ => url.to_string(),
        }
    }

    fn picture(&self, url: &str) -> Option<faces::Picture> {
        let mut resp = self.send(url).ok().filter(|r| r.status().is_success())?;
        let data = resp.body_mut().with_config().limit(4 << 20).read_to_vec().ok()?;
        let picture = faces::decode(&data)?;
        if let Some(path) = picture_file(url) {
            super::write_cache(&path, &data);
        }
        Some(picture)
    }
}

fn picture_file(url: &str) -> Option<PathBuf> {
    let name = Oid::hash_object(git2::ObjectType::Blob, url.as_bytes()).ok()?;
    Some(super::cache_dir()?.join("avatars").join(name.to_string()))
}

/// A picture kept on disk, and whether it's less than a week old.
fn cached_picture(url: &str) -> Option<(faces::Picture, bool)> {
    let path = picture_file(url)?;
    let picture = faces::decode(&std::fs::read(&path).ok()?)?;
    let age = path.metadata().ok()?.modified().ok()?.elapsed().unwrap_or_default();
    Some((picture, age < Duration::from_secs(WEEK as u64)))
}

/// Where the next page of an answer is.
#[derive(Debug, PartialEq)]
enum Next {
    Page(usize),
    Start(u64),
    Url(String),
}

/// The merged pull requests of an answer, and its next page.
fn read_prs(kind: Kind, v: &Value, page: usize) -> (Vec<Pr>, Option<Next>) {
    let empty = Vec::new();
    let list = v.as_array().or_else(|| v["values"].as_array()).unwrap_or(&empty);
    let read = |p: &Value| -> Option<Pr> {
        let (number, commit) = match kind {
            // closed ones too: only merged ones have a date
            Kind::GitHub => (&p["number"], p["merged_at"].as_str().and(p["merge_commit_sha"].as_str())),
            Kind::BitbucketCloud => (&p["id"], p["merge_commit"]["hash"].as_str()),
            Kind::BitbucketServer => (&p["id"], p["properties"]["mergeCommit"]["id"].as_str()),
        };
        Some(Pr { number: number.as_u64()?, title: p["title"].as_str()?.to_string(), commit: commit?.to_string() })
    };
    let next = match kind {
        Kind::GitHub => (list.len() == 100).then_some(Next::Page(page + 1)),
        Kind::BitbucketCloud => v["next"].as_str().map(|u| Next::Url(u.to_string())),
        Kind::BitbucketServer => v["nextPageStart"].as_u64().filter(|_| v["isLastPage"] != true).map(Next::Start),
    };
    (list.iter().filter_map(read).collect(), next)
}

fn base64(data: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = u32::from(c[0]) << 16 | u32::from(*c.get(1).unwrap_or(&0)) << 8 | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            out.push(if i <= c.len() { DIGITS[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{BufRead, BufReader, Write};
    use std::sync::{Arc, Mutex};

    #[test]
    fn encodes_base64() {
        for (text, want) in [("", ""), ("a", "YQ=="), ("ab", "YWI="), ("abc", "YWJj"), ("me@x.org:tok~?", "bWVAeC5vcmc6dG9rfj8=")] {
            assert_eq!(base64(text.as_bytes()), want);
        }
    }

    /// A site that answers from a table of (path with query, answer), and
    /// 404 for the rest. Returns its address and the requests it got: the
    /// path, and the Authorization header.
    fn site(answers: Vec<(&'static str, Value)>) -> (String, Arc<Mutex<Vec<(String, String)>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (log, me) = (seen.clone(), at.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines().map_while(Result::ok);
                let path = lines.next().unwrap().split(' ').nth(1).unwrap().to_string();
                let auth = lines.take_while(|l| !l.is_empty()).find_map(|l| l.to_lowercase().starts_with("authorization:").then(|| l[14..].trim().to_string()));
                log.lock().unwrap().push((path.clone(), auth.unwrap_or_default()));
                let (code, body) = match answers.iter().find(|(p, _)| *p == path) {
                    Some((_, v)) => ("200 OK", v.to_string().replace("SITE", &me)),
                    None => ("404 Not Found", "{}".to_string()),
                };
                let _ = write!(stream, "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        (at, seen)
    }

    fn client(url: &str, at: &str, auth: Auth) -> Client {
        let mut remote = Remote::parse(url).unwrap();
        remote.redirect(at);
        Client { agent: agent(), remote, auth }
    }

    fn numbers(k: &Known) -> Vec<(u64, &str)> {
        k.prs.iter().map(|p| (p.number, p.commit.as_str())).collect()
    }

    fn id(c: char) -> Oid {
        Oid::from_str(&c.to_string().repeat(40)).unwrap()
    }

    #[test]
    fn github() {
        let mut page: Vec<Value> = (0..98).map(|n| json!({"number": 1000 + n, "title": "closed", "merged_at": null, "merge_commit_sha": "f"})).collect();
        page.push(json!({"number": 7, "title": "Seven", "merged_at": "2026-01-01", "merge_commit_sha": "a7"}));
        page.push(json!({"number": 6, "title": "Six", "merged_at": "2026-01-01", "merge_commit_sha": "a6"}));
        let (at, seen) = site(vec![
            ("/repos/o/r/pulls?state=closed&sort=updated&direction=desc&per_page=100&page=1", Value::Array(page)),
            ("/repos/o/r/pulls?state=closed&sort=updated&direction=desc&per_page=100&page=2", json!([{"number": 1, "title": "One", "merged_at": "x", "merge_commit_sha": "a1"}])),
            ("/repos/o/r/commits?per_page=100", json!([{"commit": {"author": {"email": "Ann@x"}}, "author": {"avatar_url": "SITE/u/1?v=4"}}, {"commit": {"author": {"email": "bot@x"}}, "author": null}])),
            (Box::leak(format!("/repos/o/r/commits/{}", id('c')).into_boxed_str()), json!({"commit": {"author": {"email": "cy@x"}}, "author": {"avatar_url": "SITE/u/3"}})),
        ]);
        let c = client("git@github.com:o/r.git", &at, Auth::Bearer("t".into()));
        let mut known = Known::default();
        c.list_prs(&mut known, 5).unwrap();
        assert_eq!(numbers(&known), [(7, "a7"), (6, "a6"), (1, "a1")]);
        assert!(known.complete);
        // all known: the first page is enough
        c.list_prs(&mut known, 5).unwrap();
        assert_eq!(seen.lock().unwrap().len(), 3);
        assert!(seen.lock().unwrap().iter().all(|(_, a)| a == "Bearer t"));

        let authors = [("12+dee@users.noreply.github.com", 'd'), ("ann@x", 'a'), ("bot@x", 'b'), ("cy@x", 'c'), ("local@x", 'e')].map(|(e, i)| (e.to_string(), id(i)));
        c.find_faces(&mut known, &authors, 10).unwrap();
        let face = |e: &str| known.faces.get(e).map(|f| f.url.clone());
        assert_eq!(face("ann@x"), Some(Some(format!("{at}/u/1?v=4&s=128"))));
        assert_eq!(face("cy@x"), Some(Some(format!("{at}/u/3?s=128"))));
        assert_eq!(face("12+dee@users.noreply.github.com"), Some(Some(format!("{at}/pictures/u/12?s=128"))));
        assert_eq!(face("bot@x"), Some(None)); // no account: not asked again for a week
        assert_eq!(face("local@x"), None); // not pushed: asked again next time
    }

    #[test]
    fn one_commit() {
        let (a, b) = (id('a'), id('b'));
        let path = |p: String| -> &'static str { Box::leak(p.into_boxed_str()) };
        let pr = |n: u64, repo: &str, merged: Value| json!({"number": n, "title": format!("T{n}"), "merged_at": merged, "base": {"repo": {"full_name": repo}}});
        let (at, _) = site(vec![
            (path(format!("/repos/o/r/commits/{a}/pulls")), json!([pr(1, "fork/r", json!("x")), pr(2, "O/r", Value::Null), pr(3, "O/r", json!("x"))])),
            (path(format!("/repos/o/r/commits/{b}/pulls")), json!([])),
            (path(format!("/repositories/o/r/commit/{a}/pullrequests")), json!({"values": [{"id": 4, "title": "T4"}]})),
            (path(format!("/projects/K/repos/r/commits/{a}/pull-requests")), json!({"values": [{"id": 5, "title": "T5", "state": "DECLINED"}, {"id": 6, "title": "T6", "state": "MERGED"}]})),
        ]);
        let ask = |url: &str, id: Oid| client(url, &at, Auth::None).pr_of(id).map(|(n, _)| n);
        assert_eq!(ask("git@github.com:o/r.git", a), Some(3));
        assert_eq!(ask("git@github.com:o/r.git", b), None);
        assert_eq!(ask("git@github.com:o/r.git", id('c')), None);
        assert_eq!(ask("git@bitbucket.org:o/r.git", a), Some(4));
        assert_eq!(ask("ssh://git@git.corp.com:7999/K/r.git", a), Some(6));
    }

    #[test]
    fn bitbucket_cloud() {
        let (at, seen) = site(vec![
            ("/repositories/w/r/pullrequests?state=MERGED&sort=-updated_on&pagelen=50", json!({"values": [{"id": 12, "title": "Twelve", "merge_commit": {"hash": "abcdefabcdef"}}], "next": "SITE/more?page=2"})),
            ("/more?page=2", json!({"values": [{"id": 3, "title": "Three", "merge_commit": {"hash": "123456123456"}}]})),
            ("/repositories/w/r/commits?pagelen=100", json!({"values": [{"author": {"raw": "Ann <Ann@x>", "user": {"links": {"avatar": {"href": "SITE/ann.png"}}}}}, {"author": {"raw": "Bob <bob@x>"}}]})),
        ]);
        let c = client("git@bitbucket.org:w/r.git", &at, Auth::Basic("me@x".into(), "t".into()));
        let mut known = Known::default();
        c.list_prs(&mut known, 5).unwrap();
        assert_eq!(numbers(&known), [(12, "abcdefabcdef"), (3, "123456123456")]);
        c.find_faces(&mut known, &[("ann@x".into(), id('a')), ("bob@x".into(), id('b'))], 10).unwrap();
        assert_eq!(known.faces["ann@x"].url, Some(format!("{at}/ann.png")));
        assert_eq!(known.faces["bob@x"].url, None);
        assert!(seen.lock().unwrap().iter().all(|(_, a)| *a == format!("Basic {}", base64(b"me@x:t"))));
    }

    #[test]
    fn bitbucket_data_center() {
        let pr = |n: u64| json!({"id": n, "title": "T", "properties": {"mergeCommit": {"id": format!("{n:040}"), "displayId": "0"}}});
        let (at, _) = site(vec![
            ("/projects/KEY/repos/r/pull-requests?state=MERGED&order=NEWEST&limit=100&start=0", json!({"values": [pr(9)], "isLastPage": false, "nextPageStart": 40})),
            ("/projects/KEY/repos/r/pull-requests?state=MERGED&order=NEWEST&limit=100&start=40", json!({"values": [pr(2)], "isLastPage": true, "nextPageStart": null})),
            ("/projects/KEY/repos/r/commits?limit=100&avatarSize=128", json!({"values": [{"author": {"name": "ann", "emailAddress": "ann@x", "avatarUrl": "/users/ann/avatar.png?s=128"}}]})),
        ]);
        let c = client("ssh://git@git.corp.com:7999/KEY/r.git", &at, Auth::Bearer("t".into()));
        let mut known = Known::default();
        c.list_prs(&mut known, 5).unwrap();
        assert_eq!(known.prs.iter().map(|p| p.number).collect::<Vec<_>>(), [9, 2]);
        c.find_faces(&mut known, &[("ann@x".into(), id('a'))], 10).unwrap();
        assert_eq!(known.faces["ann@x"].url, Some(format!("{at}/users/ann/avatar.png?s=128")));
    }

    #[test]
    fn the_sign_in_stays_on_the_api_host() {
        let (api, _) = site(vec![]);
        let (other, seen) = site(vec![("/face.png", json!({}))]);
        let c = client("git@github.com:o/r.git", &api, Auth::Bearer("secret".into()));
        assert!(c.picture(&format!("{other}/face.png")).is_none());
        assert_eq!(*seen.lock().unwrap(), [("/face.png".to_string(), String::new())]);
        assert!(matches!(c.get(&format!("{api}/nothing")), Err(Error::Refused)));
        assert_eq!(origin("https://a.b:1/c"), Some("https://a.b:1"));
        assert_eq!(origin("https://a.b@evil.org/c"), Some("https://a.b@evil.org"));
    }
}
