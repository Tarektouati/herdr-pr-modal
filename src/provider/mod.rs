//! PR providers. All auth goes through the `gh` / `glab` CLIs; this plugin
//! never reads, stores or sends a token.

pub mod github;
pub mod gitlab;

use crate::cmd::{Output, RunError, Runner};
use crate::config::ProviderChoice;
use crate::model::{Listing, Pr, PrDetails, slug};
use std::path::Path;

/// A repository on a forge host, parsed from a git remote URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoRef {
    pub host: String,
    /// `owner/repo`, or `group/sub/repo` on GitLab.
    pub path: String,
}

impl RepoRef {
    /// `host/path`, the `-R` form both CLIs accept for any host.
    pub fn qualified(&self) -> String {
        format!("{}/{}", self.host, self.path)
    }
}

/// Parse `git@host:o/r.git`, `ssh://git@host:22/o/r.git`,
/// `https://host/o/r(.git)` and `git://host/o/r`.
pub fn parse_remote_url(url: &str) -> Option<RepoRef> {
    let url = url.trim();
    let (host, path) = if let Some((scheme, rest)) = url.split_once("://") {
        if !matches!(scheme, "ssh" | "https" | "http" | "git" | "git+ssh" | "ssh+git") {
            return None;
        }
        let (authority, path) = rest.split_once('/')?;
        let host = authority.rsplit('@').next()?;
        let host = host.split(':').next()?;
        (host, path)
    } else {
        // scp-like: [user@]host:path
        let (left, path) = url.split_once(':')?;
        if left.contains('/') {
            return None;
        }
        (left.rsplit('@').next()?, path)
    };
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    if host.is_empty() || path.split('/').filter(|s| !s.is_empty()).count() < 2 {
        return None;
    }
    Some(RepoRef { host: host.to_lowercase(), path: path.to_string() })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKind {
    GitHub,
    GitLab,
}

/// Config override wins; otherwise the host name decides. An unknown
/// self-hosted host needs the override.
pub fn detect(host: &str, choice: ProviderChoice) -> Option<ProviderKind> {
    match choice {
        ProviderChoice::Github => Some(ProviderKind::GitHub),
        ProviderChoice::Gitlab => Some(ProviderKind::GitLab),
        ProviderChoice::Auto if host.contains("gitlab") => Some(ProviderKind::GitLab),
        ProviderChoice::Auto if host.contains("github") => Some(ProviderKind::GitHub),
        ProviderChoice::Auto => None,
    }
}

/// Error for the modal: what went wrong and the command that fixes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderError {
    pub message: String,
    /// The CLI's own words, when `message` is our summary of them.
    pub detail: Option<String>,
    pub fix: Option<String>,
}

impl ProviderError {
    pub fn new(message: impl Into<String>, fix: Option<String>) -> Self {
        Self { message: message.into(), detail: None, fix }
    }

    fn with_detail(mut self, line: String) -> Self {
        self.detail = Some(line);
        self
    }
}

/// Map a failed CLI call to a clear error with its fix.
pub(crate) fn cli_error(cli: &str, host: &str, result: Result<Output, RunError>) -> ProviderError {
    match result {
        Err(RunError::NotFound(_)) => ProviderError::new(
            format!("{cli} is not installed"),
            Some(format!("brew install {cli}   (or see {})", install_url(cli))),
        ),
        Err(RunError::Io(e)) => ProviderError::new(e, None),
        Ok(out) => {
            let line = out.error_line();
            let text = format!("{}\n{}", out.stderr, out.stdout).to_lowercase();
            let has = |needles: &[&str]| needles.iter().any(|n| text.contains(n));
            let status = http_status(&text);
            // A status code or GitHub's "could not resolve to a repository" is
            // the server's answer, so both come before the network phrases:
            // "504 Gateway Timeout" and a repo named `x-timeout` match those.
            if status == Some(429) || has(&["rate limit", "too many requests"]) {
                ProviderError::new(
                    format!("{host} rate limit reached"),
                    Some("wait a few minutes, then retry".into()),
                )
                .with_detail(line)
            } else if let Some(code) = status.filter(|s| *s >= 500) {
                ProviderError::new(
                    format!("{host} had a server error (HTTP {code})"),
                    Some("usually temporary, retry in a moment".into()),
                )
                .with_detail(line)
            } else if matches!(status, Some(403 | 404)) || has(&["could not resolve to a repository"]) {
                ProviderError::new(
                    format!("no access to this repo on {host}, or it doesn't exist"),
                    Some(format!("{cli} auth status --hostname {host}")),
                )
                .with_detail(line)
            } else if status.is_none() && has(NETWORK) {
                ProviderError::new(
                    format!("network error reaching {host}"),
                    Some("check your connection or VPN, then retry".into()),
                )
                .with_detail(line)
            } else if status == Some(401) || has(AUTH) {
                ProviderError::new(
                    format!("{cli} is not authenticated for {host}"),
                    Some(format!("{cli} auth login --hostname {host}")),
                )
                .with_detail(line)
            } else {
                ProviderError::new(format!("{cli}: {line}"), None)
            }
        }
    }
}

const NETWORK: &[&str] = &[
    "could not resolve host",
    "no such host",
    "error connecting to",
    "dial tcp",
    "timeout",
    "timed out",
    "connection refused",
    "network is unreachable",
    "tls handshake",
];

const AUTH: &[&str] =
    &["auth login", "not logged in", "authentication", "unauthorized", "bad credentials", "no token found"];

/// HTTP error status in lowercased CLI output. `gh` and `glab api` print
/// `http 404`; other `glab` commands print `404 not found` on its own or
/// after the URL (`get https://…: 401 {message: …}`).
pub(crate) fn http_status(text: &str) -> Option<u16> {
    fn code(s: &str) -> Option<u16> {
        if s.as_bytes().get(3).is_some_and(u8::is_ascii_digit) {
            return None;
        }
        s.get(..3)?.parse().ok().filter(|c| (400..600).contains(c))
    }
    text.split("http ").skip(1).find_map(code).or_else(|| {
        text.lines().flat_map(|l| l.trim().split(": ")).filter(|s| s.get(3..4) == Some(" ")).find_map(code)
    })
}

/// The server refused the call or has nothing there, so repeating it cannot
/// help.
pub(crate) fn refused(out: &Output) -> bool {
    let text = format!("{}\n{}", out.stderr, out.stdout).to_lowercase();
    !out.success && matches!(http_status(&text), Some(403 | 404))
}

fn install_url(cli: &str) -> &'static str {
    if cli == "glab" { "https://gitlab.com/gitlab-org/cli" } else { "https://cli.github.com" }
}

/// How to bring a PR head into a local branch. Pure, so branch resolution is
/// testable without git.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchPlan {
    pub remote: String,
    /// Ref on the remote to fetch.
    pub source_ref: String,
    /// Local branch the worktree checks out.
    pub local_branch: String,
    /// Same-repo heads also update `refs/remotes/<remote>/<branch>` and get
    /// upstream tracking; fork heads have no upstream on this remote.
    pub tracking: Option<String>,
}

impl FetchPlan {
    /// Branches that count as "this PR already has a worktree": the planned
    /// local branch, plus any `pr/<n>-…` branch from an earlier run (the head
    /// branch may have been renamed since).
    pub fn is_pr_branch(&self, pr_number: u64, branch: &str) -> bool {
        if branch == self.local_branch {
            return true;
        }
        self.tracking.is_none()
            && (branch == format!("pr/{pr_number}") || branch.starts_with(&format!("pr/{pr_number}-")))
    }
}

pub(crate) fn plan_for(pr: &Pr, remote: &str, fork_ref: String) -> FetchPlan {
    if pr.is_fork {
        FetchPlan {
            remote: remote.to_string(),
            source_ref: fork_ref,
            local_branch: format!("pr/{}-{}", pr.number, slug(&pr.head_branch, 40)),
            tracking: None,
        }
    } else {
        FetchPlan {
            remote: remote.to_string(),
            source_ref: format!("refs/heads/{}", pr.head_branch),
            local_branch: pr.head_branch.clone(),
            tracking: Some(format!("refs/remotes/{remote}/{}", pr.head_branch)),
        }
    }
}

pub trait Provider: Send + Sync {
    fn kind(&self) -> ProviderKind;
    fn cli(&self) -> &'static str;
    fn list_open_prs(&self, repo: &RepoRef, cwd: &Path) -> Result<Listing, ProviderError>;
    fn fetch_head(&self, pr: &Pr, remote: &str) -> FetchPlan;
    /// Read-only details for the preview. Sections fail independently.
    fn pr_details(&self, repo: &RepoRef, cwd: &Path, number: u64) -> PrDetails;
}

pub fn for_kind<'a>(kind: ProviderKind, runner: &'a dyn Runner) -> Box<dyn Provider + 'a> {
    match kind {
        ProviderKind::GitHub => Box::new(github::GitHub { runner }),
        ProviderKind::GitLab => Box::new(gitlab::GitLab { runner }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Ci;

    #[test]
    fn remote_url_forms() {
        let cases = [
            ("git@github.com:cli/cli.git", "github.com", "cli/cli"),
            ("https://github.com/cli/cli", "github.com", "cli/cli"),
            ("https://github.com/cli/cli.git/", "github.com", "cli/cli"),
            ("ssh://git@ghe.corp.example:2222/team/app.git", "ghe.corp.example", "team/app"),
            ("https://user:pw@gitlab.com/group/sub/repo.git", "gitlab.com", "group/sub/repo"),
            ("git@GitLab.Example.com:a/b", "gitlab.example.com", "a/b"),
        ];
        for (url, host, path) in cases {
            let r = parse_remote_url(url).unwrap_or_else(|| panic!("{url}"));
            assert_eq!((r.host.as_str(), r.path.as_str()), (host, path), "{url}");
        }
        for bad in ["/local/path/repo", "file:///x/y", "github.com", "git@host:repo"] {
            assert_eq!(parse_remote_url(bad), None, "{bad}");
        }
    }

    #[test]
    fn detection_and_override() {
        assert_eq!(detect("github.com", ProviderChoice::Auto), Some(ProviderKind::GitHub));
        assert_eq!(detect("gitlab.corp.io", ProviderChoice::Auto), Some(ProviderKind::GitLab));
        assert_eq!(detect("code.corp.io", ProviderChoice::Auto), None);
        assert_eq!(detect("code.corp.io", ProviderChoice::Gitlab), Some(ProviderKind::GitLab));
        assert_eq!(detect("github.com", ProviderChoice::Gitlab), Some(ProviderKind::GitLab));
    }

    fn pr(fork: bool) -> Pr {
        Pr {
            number: 42,
            title: "t".into(),
            author: "a".into(),
            head_branch: "Feat/Login Page".into(),
            is_fork: fork,
            is_draft: false,
            ci: Ci::None,
            review_requested: false,
            url: String::new(),
        }
    }

    #[test]
    fn same_repo_plan_tracks_remote_branch() {
        let plan = plan_for(&pr(false), "origin", "unused".into());
        assert_eq!(plan.source_ref, "refs/heads/Feat/Login Page");
        assert_eq!(plan.local_branch, "Feat/Login Page");
        assert_eq!(plan.tracking.as_deref(), Some("refs/remotes/origin/Feat/Login Page"));
        assert!(!plan.is_pr_branch(42, "pr/42-other"));
    }

    #[test]
    fn fork_plan_uses_pr_branch_and_matches_earlier_slugs() {
        let plan = plan_for(&pr(true), "origin", "refs/pull/42/head".into());
        assert_eq!(plan.local_branch, "pr/42-feat-login-page");
        assert_eq!(plan.tracking, None);
        assert!(plan.is_pr_branch(42, "pr/42-feat-login-page"));
        assert!(plan.is_pr_branch(42, "pr/42-renamed"));
        assert!(plan.is_pr_branch(42, "pr/42"));
        assert!(!plan.is_pr_branch(42, "pr/421-x"));
        assert!(!plan.is_pr_branch(42, "Feat/Login Page"));
    }

    #[test]
    fn cli_errors_carry_fix_commands() {
        let e = cli_error("gh", "ghe.io", Err(RunError::NotFound("gh".into())));
        assert_eq!(e.message, "gh is not installed");
        assert!(e.fix.unwrap().contains("brew install gh"));

        let e = cli_error(
            "gh",
            "ghe.io",
            Ok(Output::fail("To get started with GitHub CLI, please run:  gh auth login")),
        );
        assert_eq!(e.fix.as_deref(), Some("gh auth login --hostname ghe.io"));

        let e = cli_error(
            "glab",
            "gitlab.com",
            Ok(Output::fail("GET https://gitlab.com/api/v4/user: 401 {message: 401 Unauthorized}")),
        );
        assert_eq!(e.fix.as_deref(), Some("glab auth login --hostname gitlab.com"));

        let e = cli_error(
            "gh",
            "github.com",
            Ok(Output::fail(
                "error connecting to api.github.com: dial tcp: lookup api.github.com: no such host",
            )),
        );
        assert!(e.message.starts_with("network error reaching github.com"));

        let e = cli_error("gh", "github.com", Ok(Output::fail("\nGraphQL: Something odd\n")));
        assert_eq!(e.message, "gh: GraphQL: Something odd");
        assert_eq!((e.detail, e.fix), (None, None));
    }

    /// Output recorded from gh 2.108 and glab 1.128, except the rate limit and
    /// 5xx rows, which follow the same shapes.
    #[test]
    fn cli_errors_name_the_cause_and_keep_the_cli_text() {
        const RATE: &str = "forge.io rate limit reached";
        const NET: &str = "network error reaching forge.io";
        const ACCESS: &str = "no access to this repo on forge.io, or it doesn't exist";
        let cases = [
            ("HTTP 403: API rate limit exceeded for user ID 1. (https://api.github.com/graphql)", RATE),
            ("gh: You have exceeded a secondary rate limit (HTTP 403)", RATE),
            ("glab: 429 Too Many Requests (HTTP 429)", RATE),
            (
                "HTTP 502: Bad Gateway (https://api.github.com/graphql)",
                "forge.io had a server error (HTTP 502)",
            ),
            ("glab: 504 Gateway Timeout (HTTP 504)", "forge.io had a server error (HTTP 504)"),
            ("GET https://gitlab.com/api/v4/x: 500 {error: boom}", "forge.io had a server error (HTTP 500)"),
            ("error connecting to nohost.invalid\ncheck your internet connection", NET),
            ("   ERROR  \n\n  Get \"https://x/api/v4/user\": dial tcp: lookup x: no such host.", NET),
            (
                "HTTP 401: Bad credentials (https://api.github.com/graphql)",
                "gh is not authenticated for forge.io",
            ),
            ("glab: 401 Unauthorized (HTTP 401)", "gh is not authenticated for forge.io"),
            ("GraphQL: Could not resolve to a Repository with the name 'cli/x'. (repository)", ACCESS),
            ("glab: 404 Project Not Found (HTTP 404)", ACCESS),
            ("   ERROR  \n\n  404 Not Found.  \n", ACCESS),
            ("fatal: unable to access 'https://forge.io/a/b/': Could not resolve host: forge.io", NET),
            // A repo called `timeout` that is missing is still missing.
            (
                "GraphQL: Could not resolve to a Repository with the name 'acme/socket-timeout'. (repository)",
                ACCESS,
            ),
            ("GET https://gitlab.com/api/v4/projects/a%2Ftimeout: 404 {message: 404 Not Found}", ACCESS),
        ];
        for (text, want) in cases {
            let e = cli_error("gh", "forge.io", Ok(Output::fail(text)));
            assert_eq!(e.message, want, "{text}");
            assert_eq!(e.detail, Some(Output::fail(text).error_line()), "{text}");
            assert!(e.fix.is_some(), "{text}");
        }
    }

    #[test]
    fn only_error_statuses_count_as_one() {
        assert_eq!(http_status("graphql: could not resolve to a pullrequest with the number of 401."), None);
        assert_eq!(http_status("http 4010"), None);
        assert_eq!(http_status("http 200 then http 503"), Some(503));
        assert_eq!(http_status("fatal: 日本語"), None);
        let e = cli_error("gh", "h", Ok(Output::fail("GraphQL: no PullRequest with the number of 401.")));
        assert_eq!(e.message, "gh: GraphQL: no PullRequest with the number of 401.");
    }
}
