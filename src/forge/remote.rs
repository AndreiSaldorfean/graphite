//! Which site a git remote's address points at, and the addresses of its
//! pages and API.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// github.com or GitHub Enterprise
    GitHub,
    BitbucketCloud,
    /// Bitbucket Data Center (Server), on a company's own host
    BitbucketServer,
}

impl Kind {
    pub fn label(self) -> &'static str {
        if self == Kind::GitHub { "GitHub" } else { "Bitbucket" }
    }

    /// The pull request the site named in the first line of a commit it made,
    /// and whether it can't be anything else (GitHub's "(#12)" may also be an
    /// issue someone mentioned).
    pub fn number_in(self, summary: &str) -> Option<(u64, bool)> {
        let s = summary.trim();
        // the digits after `at`, and what follows them
        let digits = |at: &str| -> Option<(u64, String)> {
            let end = at.find(|c: char| !c.is_ascii_digit()).unwrap_or(at.len());
            Some((at[..end].parse().ok()?, at[end..].to_string()))
        };
        let merge = || {
            let (n, rest) = digits(s.strip_prefix("Merge pull request #")?)?;
            (rest.is_empty() || rest.starts_with(' ')).then_some((n, true))
        };
        // "… (#12)", at the end
        let suffix = |open: &str| {
            let (n, rest) = digits(&s[s.rfind(open)? + open.len()..])?;
            (rest == ")").then_some(n)
        };
        match self {
            Kind::GitHub => merge().or_else(|| Some((suffix("(#")?, false))),
            // "Merged in branch (pull request #12)", also for squashes
            Kind::BitbucketCloud => Some((suffix("(pull request #")?, true)),
            // "Merge pull request #12 in KEY/repo from…", "Pull request #12: Title"
            Kind::BitbucketServer => merge().or_else(|| {
                let (n, rest) = digits(s.strip_prefix("Pull request #")?)?;
                rest.starts_with(':').then_some((n, true))
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Remote {
    pub kind: Kind,
    /// lower case, without a port
    pub host: String,
    /// the owner, workspace, or project key ("~name" for a personal one)
    pub owner: String,
    pub repo: String,
    /// the site's address, without a slash at the end
    pub web: String,
    /// the API's address, without a slash at the end
    pub api: String,
    /// where GitHub keeps pictures by account number, if it's github.com
    pub pictures: Option<String>,
    /// not the real site: never send it a sign-in
    pub fake: bool,
}

impl Remote {
    /// None for a site graphite doesn't know (or a folder).
    pub fn parse(url: &str) -> Option<Self> {
        let url = url.trim();
        // (http or https, else ssh), authority, path
        let (scheme, authority, path) = match url.split_once("://") {
            Some((s @ ("http" | "https" | "ssh" | "git" | "git+ssh"), rest)) => {
                let (a, p) = rest.split_once('/')?;
                (s, a, p)
            }
            Some(_) => return None,
            // git@host:owner/repo
            None => {
                let (a, p) = url.split_once(':')?;
                if a.contains('/') {
                    return None;
                }
                ("ssh", a, p)
            }
        };
        let place = authority.rsplit('@').next()?;
        let (host, port) = place.split_once(':').map_or((place, None), |(h, p)| (h, Some(p)));
        let mut host = host.to_ascii_lowercase();
        // an alias of ~/.ssh/config, like "github-work"
        if scheme == "ssh" && !host.contains('.') {
            for (word, real) in [("github", "github.com"), ("bitbucket", "bitbucket.org")] {
                if host.starts_with(word) {
                    host = real.into();
                }
            }
        }
        match host.as_str() {
            "ssh.github.com" | "www.github.com" => host = "github.com".into(),
            "altssh.bitbucket.org" | "www.bitbucket.org" => host = "bitbucket.org".into(),
            _ => {}
        }
        if host.is_empty() || host.starts_with(['-', '.']) || !host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-')) || port.is_some_and(|p| p.parse::<u16>().is_err()) {
            return None;
        }

        let path = path.trim_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        let [before @ .., owner, repo] = parts.as_slice() else { return None };
        let plain = |s: &&str| *s != "." && *s != ".." && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '~'));
        if !parts.iter().all(plain) {
            return None;
        }
        let web_scheme = if scheme == "http" { "http" } else { "https" };
        // the port in an ssh address isn't the web site's
        let place = match port {
            Some(p) if scheme.starts_with("http") => format!("{host}:{p}"),
            _ => host.clone(),
        };

        let server = host != "github.com" && host != "bitbucket.org" && (host.contains("bitbucket") || before.last() == Some(&"scm") || (scheme == "ssh" && port == Some("7999")));
        let (kind, web, api) = if host == "bitbucket.org" {
            (Kind::BitbucketCloud, "https://bitbucket.org".to_string(), "https://api.bitbucket.org/2.0".to_string())
        } else if host == "github.com" {
            (Kind::GitHub, "https://github.com".to_string(), "https://api.github.com".to_string())
        } else if server {
            // it may live under a path: https://host/bitbucket/scm/KEY/repo.git
            let under = if scheme == "ssh" { &[][..] } else { before.strip_suffix(&["scm"]).unwrap_or(before) };
            let web = std::iter::once(format!("{web_scheme}://{place}")).chain(under.iter().map(|s| s.to_string())).collect::<Vec<_>>().join("/");
            let api = format!("{web}/rest/api/latest");
            (Kind::BitbucketServer, web, api)
        } else if host.contains("github") {
            let web = format!("{web_scheme}://{place}");
            let api = format!("{web}/api/v3");
            (Kind::GitHub, web, api)
        } else {
            return None;
        };
        if kind != Kind::BitbucketServer && !before.is_empty() {
            return None;
        }
        let pictures = (host == "github.com").then(|| "https://avatars.githubusercontent.com".to_string());
        Some(Self { kind, host, owner: owner.to_string(), repo: repo.to_string(), web, api, pictures, fake: false })
    }

    /// Asks `at` instead of the real site (tests, screenshots).
    pub fn redirect(&mut self, at: &str) {
        self.api = at.trim_end_matches('/').to_string();
        self.pictures = self.pictures.as_ref().map(|_| format!("{}/pictures", self.api));
        self.fake = true;
    }

    /// "owner/repo"
    pub fn name(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }

    /// The repository in the API.
    pub fn api_repo(&self) -> String {
        let (api, owner, repo) = (&self.api, &self.owner, &self.repo);
        match self.kind {
            Kind::GitHub => format!("{api}/repos/{owner}/{repo}"),
            Kind::BitbucketCloud => format!("{api}/repositories/{owner}/{repo}"),
            Kind::BitbucketServer => format!("{api}/projects/{owner}/repos/{repo}"),
        }
    }

    pub fn pr_url(&self, number: u64) -> String {
        let (web, owner, repo) = (&self.web, &self.owner, &self.repo);
        match self.kind {
            Kind::GitHub => format!("{web}/{owner}/{repo}/pull/{number}"),
            Kind::BitbucketCloud => format!("{web}/{owner}/{repo}/pull-requests/{number}"),
            Kind::BitbucketServer => match owner.strip_prefix('~') {
                Some(user) => format!("{web}/users/{user}/repos/{repo}/pull-requests/{number}/overview"),
                None => format!("{web}/projects/{owner}/repos/{repo}/pull-requests/{number}/overview"),
            },
        }
    }

    /// The file its answers are kept in.
    pub fn cache_name(&self) -> String {
        let name = format!("{}_{}_{}", self.host, self.owner, self.repo).to_lowercase();
        format!("{}{name}.json", if self.fake { "fake_" } else { "" })
    }
}

/// The remote whose pull requests the history names: `upstream` in a fork,
/// else `origin`, else the first one on a known site. `(name, address)` each.
pub fn pick(remotes: &[(String, String)]) -> Option<Remote> {
    let of = |name: &str| remotes.iter().find(|(n, _)| n == name).and_then(|(_, url)| Remote::parse(url));
    of("upstream").or_else(|| of("origin")).or_else(|| remotes.iter().find_map(|(_, url)| Remote::parse(url)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let web = |url: &str| Remote::parse(url).map(|r| (r.kind, r.pr_url(5), r.api_repo()));
        let gh = Some((Kind::GitHub, "https://github.com/o/r.x/pull/5".to_string(), "https://api.github.com/repos/o/r.x".to_string()));
        for url in ["git@github.com:o/r.x.git", "https://github.com/o/r.x", "https://user:secret@github.com/o/r.x.git/", "ssh://git@ssh.github.com:443/o/r.x.git", "github-work:o/r.x.git", "git@GitHub.com:/o/r.x.git"] {
            assert_eq!(web(url), gh, "{url}");
        }
        let cloud = Some((Kind::BitbucketCloud, "https://bitbucket.org/w/r/pull-requests/5".to_string(), "https://api.bitbucket.org/2.0/repositories/w/r".to_string()));
        for url in ["git@bitbucket.org:w/r.git", "https://me@bitbucket.org/w/r.git"] {
            assert_eq!(web(url), cloud, "{url}");
        }
        let server = |base: &str| Some((Kind::BitbucketServer, format!("{base}/projects/KEY/repos/r/pull-requests/5/overview"), format!("{base}/rest/api/latest/projects/KEY/repos/r")));
        assert_eq!(web("ssh://git@git.corp.com:7999/KEY/r.git"), server("https://git.corp.com"));
        assert_eq!(web("https://git.corp.com/scm/KEY/r.git"), server("https://git.corp.com"));
        assert_eq!(web("http://bitbucket.corp.com:7990/code/scm/KEY/r.git"), server("http://bitbucket.corp.com:7990/code"));
        assert_eq!(web("ssh://git@git.corp.com:7999/~ann/r.git").unwrap().1, "https://git.corp.com/users/ann/repos/r/pull-requests/5/overview");
        assert_eq!(web("git@github.corp.com:o/r.git"), Some((Kind::GitHub, "https://github.corp.com/o/r/pull/5".into(), "https://github.corp.com/api/v3/repos/o/r".into())));
        for url in ["/srv/git/r.git", "../r", "file:///srv/github/r.git", "git@gitlab.com:o/r.git", "https://github.com/r", "https://-github.com/o/r", "https://github.com/o/r?x=y", "https://github.com/../r", "C:/github/r"] {
            assert_eq!(web(url), None, "{url}");
        }
    }

    #[test]
    fn a_fork_uses_upstream() {
        let r = |n: &str, u: &str| (n.to_string(), u.to_string());
        let (mine, theirs) = (r("origin", "git@github.com:me/r.git"), r("upstream", "git@github.com:they/r.git"));
        assert_eq!(pick(&[mine.clone(), theirs]).unwrap().owner, "they");
        assert_eq!(pick(&[r("backup", "/srv/r.git"), mine]).unwrap().owner, "me");
        assert_eq!(pick(&[r("work", "git@bitbucket.org:w/r.git")]).unwrap().owner, "w");
        assert_eq!(pick(&[]), None);
    }

    #[test]
    fn numbers_in_messages() {
        use Kind::*;
        for (kind, text, want) in [
            (GitHub, "Merge pull request #32 from o/branch", Some((32, true))),
            (GitHub, "Release v0.6.0 (#28)", Some((28, false))),
            (GitHub, "Revert \"Add a thing (#8)\" (#9)", Some((9, false))),
            (GitHub, "Revert \"Add a thing (#8)\"", None),
            (GitHub, "Fix (#8) properly", None),
            (GitHub, "Merge branch 'main'", None),
            (GitHub, "Fix #12", None),
            (BitbucketCloud, "Merged in feature/x (pull request #12)", Some((12, true))),
            (BitbucketCloud, "Fix it (#12)", None),
            (BitbucketServer, "Merge pull request #12 in KEY/r from x to develop", Some((12, true))),
            (BitbucketServer, "Pull request #12: Add a thing", Some((12, true))),
            (BitbucketServer, "Pull request #12 was wrong", None),
        ] {
            assert_eq!(kind.number_in(text), want, "{text}");
        }
    }
}
