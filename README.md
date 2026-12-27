# herdr-pr-modal

Open any pull request in its own worktree, straight from a [Herdr](https://herdr.dev) popup.

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust 2024](https://img.shields.io/badge/rust-2024_edition-orange.svg)](https://www.rust-lang.org)
[![Herdr ≥ 0.9.0](https://img.shields.io/badge/herdr-%E2%89%A5%200.9.0-8a5cf6.svg)](https://herdr.dev)
![Platforms](https://img.shields.io/badge/platform-macOS%20%7C%20Linux-lightgrey.svg)

Press a key in any pane: a popup lists the open pull requests (GitHub) or
merge requests (GitLab) of every repo you have open in Herdr, one tab per
repo, styled like Herdr's own keybinds help. Press Enter on one and it is checked out in its own git worktree and
opened as a Herdr workspace. If that PR already has a worktree, you are
switched to it instead; nothing is created twice.

```
┌──────────────────────────────────────────────────────────────────────────┐
│1 app │ 2 api │ 3 docs                                          esc close │
│ / press / to filter by number, title, branch or author          acme/app │
│                                                                          │
│ mine                                                                     │
│ #412 ● Add OAuth login  you · feat/oauth [CI ✓]                          │
│                                                                          │
│ review requested                                                         │
│ #409   Fix race in queue  sam · fix/queue-race [draft] [CI …]            │
│                                                                          │
│ others                                                                   │
│ #398   Bump deps  renovate · renovate/all [CI ✗]                         │
│                                                                          │
│ search / · move j/k/↑↓ · preview p/→ · open enter · repo tab · close esc │
└──────────────────────────────────────────────────────────────────────────┘
```

`●` = a local worktree already exists for that PR. With a single repo open
the tab bar is replaced by `open PRs · owner/repo`.

## Features

- **GitHub and GitLab**, including GitHub Enterprise and self-hosted GitLab.
- **Repo tabs**: one tab per repo open in Herdr, loaded on first visit.
- **Grouped list**: your PRs, PRs awaiting your review, then everything else.
- **At a glance**: CI status, draft marker, author and branch; live filter with `/`.
- **Preview**: description, labels, reviewers, per-check CI and the latest
  comments, read-only, without checking anything out.
- **One worktree per PR**: same-repo and fork PRs alike, reused on every later open.
- **Safe**: never runs a destructive git command, never touches an existing worktree.
- **No tokens**: all API calls go through `gh` / `glab`, which own authentication.
- **Native look**: colors follow your Herdr theme.

## Requirements

- Herdr ≥ 0.9.0, on macOS 11 or later (arm64 and Intel) or Linux.
- `git` and `curl`.
- GitHub: [`gh`](https://cli.github.com), logged in for the repo's host
  (`gh auth login --hostname <host>`).
- GitLab: [`glab`](https://gitlab.com/gitlab-org/cli), logged in for the
  repo's host (`glab auth login --hostname <host>`).

You only need the CLI for the forge you use.

No Rust toolchain is needed: install downloads a prebuilt binary for macOS
(arm64, x86_64) or Linux (arm64, x86_64). On other platforms, or when the
download fails, it builds from source if `cargo` is installed.

## Install

```sh
herdr plugin install tarektouati/herdr-pr-modal
```

From source:

```sh
git clone https://github.com/tarektouati/herdr-pr-modal
cd herdr-pr-modal
HERDR_PR_MODAL_FROM_SOURCE=1 bash herdr/install.sh   # cargo build → bin/herdr-pr-modal
herdr plugin link "$PWD"
```

Uninstall:

```sh
herdr plugin uninstall tarektouati.pr-modal
```

## Keybinding

Herdr plugin manifests cannot declare keys. Print the snippet:

```sh
"$(herdr plugin list --json | jq -r '.result.plugins[] | select(.plugin_id=="tarektouati.pr-modal") | .plugin_root')/bin/herdr-pr-modal" setup
```

which prints (use `setup --key <key>` for another key):

```toml
# Add to ~/.config/herdr/config.toml, then run: herdr server reload-config
[[keys.command]]
key = "prefix+alt+p"
type = "plugin_action"
command = "tarektouati.pr-modal.open"
description = "open PRs"
```

Paste it into `~/.config/herdr/config.toml` and run `herdr server reload-config`.
`setup` only prints; it never edits your config.

## Keys

| key | action |
|---|---|
| `j` / `k`, `↓` / `↑` | move |
| `pgdn` / `pgup` | move a page |
| `g` / `G` | first / last |
| `/` | filter live by number (`12`, `#12`), title, branch or author |
| `p` / `→` / `l` | preview the PR |
| `enter` | open the PR's worktree workspace |
| `tab` / `shift-tab` | next / previous repo tab (wraps) |
| `1`–`9` | jump to a repo tab (not while filtering) |
| `r` | refresh the current tab (bypasses the cache), or retry after an error |
| `esc` | clear the filter first, then close |

When something fails, the popup says what, why and which key retries it:

| what failed | retry |
|---|---|
| the popup could not start | `r` / `enter` (rereads `config.toml`) |
| the list could not load | `r` / `enter` |
| a refresh, or part of the list (`⚠`) | `r` |
| a preview, or a section of it | `r`, or reopen the preview |
| opening a PR | `enter` on that PR |

In the preview:

| key | action |
|---|---|
| `j` / `k`, `↓` / `↑` | scroll |
| `pgdn` / `pgup` | scroll a page |
| `g` / `G` | top / bottom |
| `[` / `]` | previous / next PR in the (filtered) list |
| `enter` | open the PR's worktree workspace |
| `r` | refetch the preview, or retry after an error |
| `esc` / `←` / `h` | back to the list, selection and filter kept |

The preview shows meta (author, head → base, draft, review decision and
reviewers, labels, +/− lines and files changed, dates), the description with
PR-template comments stripped, one line per CI check or pipeline job
(GitLab: up to 1,000 jobs plus downstream pipeline triggers), and the latest
20 conversation comments (GitLab system notes and inline diff threads are left
out). It is fetched when opened and kept in memory until the popup closes; it
is never written to the cache. GitLab does not report +/− line counts, so only
the number of files changed is shown there.

## What Enter does

1. If a worktree already has the PR's branch checked out (`git worktree list`),
   Herdr focuses its workspace (`herdr worktree open --path … --focus`),
   opening it first if it is closed. Nothing is fetched or changed.
2. Otherwise the PR head is fetched from the remote:
   - same-repo PR: `origin/<branch>` → local `<branch>` with upstream tracking;
   - fork PR: `pull/<n>/head` (GitHub) or `merge-requests/<n>/head` (GitLab) →
     local `pr/<n>-<branch-slug>`.

   A missing local branch is created. A local branch that is behind the PR
   head is fast-forwarded. A local branch with commits the PR lacks is left
   exactly as it is.
3. `herdr worktree create --branch <branch> --focus` creates the checkout
   under Herdr's `[worktrees] directory` (default `~/.herdr/worktrees/<repo>/<branch-slug>`)
   and opens it as a workspace grouped under the repo's workspace.

The plugin never runs a destructive git command, and never modifies or
removes an existing worktree. If the fetch or the checkout fails, the git
error is shown on that PR until you press `enter` on it again, and nothing else
happens.

## Repo tabs

The tabs come from your open Herdr workspaces (`herdr workspace list`): one tab
per repo, in workspace order, with linked worktrees folded into their repo's
tab. Workspaces outside a git repo are skipped. The repo of the pane the key
was pressed in is selected when the popup opens (and added first if no
workspace has it); from a pane outside any repo, the first tab is.

Each tab is loaded the first time you visit it (cache first, like a single
repo) and keeps its own filter, selection, scroll and preview while you switch.
`r` refreshes only the current tab. A repo that cannot be listed (no remote,
unknown forge, CLI not logged in) shows its error in its own tab, where `r` or
`enter` retries it (rereading the config if its remote was the problem); the
others keep working. Enter on a PR in any tab opens that repo's worktree workspace.

If there is only one repo to show (Herdr has one repo open and the pane is in
it or in no repo, or `herdr workspace list` fails), there is no tab bar.

## Config

Optional, at `$(herdr plugin config-dir tarektouati.pr-modal)/config.toml`:

```toml
width = "70%"             # popup outer size: cells (100) or percent ("70%")
height = "70%"
cache_ttl_secs = 60       # reuse a repo's PR list for this long; r refreshes
provider = "auto"         # "github" | "gitlab" to override host detection
remote = "origin"         # remote PRs target and heads are fetched from
# worktree_dir = "~/src/worktrees"     # default: Herdr's [worktrees] directory
# post_create_command = "pnpm install" # typed into new workspaces; off by default
```

The provider is detected from the remote's host name (`github` / `gitlab` in
it). Self-hosted instances with other host names need `provider` set.

The popup's colors come from your Herdr theme (`[theme] name`,
`[theme.custom]`, and the legacy `[ui] accent`), resolved from
`~/.config/herdr/config.toml` (or `$HERDR_CONFIG_PATH`). With
`theme.auto_switch`, the popup uses `theme.name`, because plugins cannot see
the terminal's light/dark state.

## Troubleshooting

- **"gh is not installed" / "not authenticated"**: the modal shows the exact command to
  fix it (install the CLI, or `gh auth login` / `glab auth login` for that host).
- **"rate limit reached"**: the forge is refusing more API calls for now. Wait a
  few minutes, then retry.
- **"had a server error (HTTP 5xx)"**: the problem is on the forge's side and is
  usually temporary. Retry in a moment.
- **"no access to this repo … or it doesn't exist"**: check the remote URL, and
  which account the CLI uses (`gh auth status` / `glab auth status`).
- **`⚠ couldn't load CI status` / `team review requests`**: the list is complete
  except for that part, so CI markers or the "review requested" group may be
  missing. `r` retries. GitLab projects that refuse the pipelines call (403/404,
  e.g. CI disabled) show no CI markers and no warning.
- **Wrong or no forge detected on a self-hosted instance**: set
  `provider = "github"` or `"gitlab"` in the config.
- **Install fails with "download failed" / "cargo is not installed"**: the
  prebuilt binary could not be fetched (offline, proxy, unsupported
  platform). Install Rust with [rustup](https://rustup.rs) so the install can
  build from source, then reinstall.
- **Nothing happens on the key**: check the binding was added and the config
  reloaded (`herdr server reload-config`), then look at
  `herdr plugin log list --plugin tarektouati.pr-modal`.

## Contributing

Issues and pull requests are welcome. For bugs or ideas, please
[open an issue](https://github.com/tarektouati/herdr-pr-modal/issues).

Before opening a PR, make sure these pass:

```sh
cargo test                                  # unit + fixture + real-git tests
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

After changing code, rerun `HERDR_PR_MODAL_FROM_SOURCE=1 bash herdr/install.sh`
so the linked plugin picks up the new binary.

`tests/fixtures/` holds recorded `gh` / GitLab JSON. `tests/manifest.rs` checks
that the ids and commands in `herdr-plugin.toml` match the code.

## Releasing

1. Bump `version` in both `Cargo.toml` and `herdr-plugin.toml` (they must match).
2. Commit, then tag with the bare version and push:
   `git tag 0.1.1 && git push origin main 0.1.1`.

The `release` workflow builds the four binaries, attaches them with checksums
to a draft release, and publishes it once all are attached. `herdr/install.sh`
downloads from the release named after the manifest version.

The release also generates `THIRD-PARTY-LICENSES` from `about.toml` and
`about.hbs`. Dependency updates are picked up, but the notices for the Rust
runtime, musl, LLVM, Zig and Herdr's palettes are fixed text in `about.hbs`:
before a release, check that they still match the versions it builds with.

## License

MIT. See [LICENSE](LICENSE).

Release archives also hold `THIRD-PARTY-LICENSES`, the notices of the code in
the binary. Installing a prebuilt binary puts that file next to it in `bin/`.

## Acknowledgements

- The built-in theme palettes in `src/theme/builtin.rs` are ported from
  [Herdr](https://github.com/herdrdev/herdr) (Apache-2.0).
- The plugin layout was informed by
  [herdr-plugin-loopreview](https://github.com/loopkeep/herdr-plugin-loopreview),
  [herdr-quick-actions](https://github.com/enekos/herdr-quick-actions) and
  [herdr-plugin-picker](https://github.com/purehate/herdr-plugin-picker).
