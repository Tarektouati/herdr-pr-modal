//! The popup's event loop. Slow work runs on worker threads and reports back
//! over a channel, so the modal draws its loading row immediately.

use crate::app::{Action, App, ErrRow, Tab};
use crate::checkout::{self, Opened};
use crate::cmd::SystemRunner;
use crate::config::Config;
use crate::context::Origin;
use crate::herdr;
use crate::model::{Listing, Pr, PrDetails};
use crate::session::{self, RepoInfo, TabSeed};
use crate::{provider, theme, ui};
use crossterm::event::{self, Event, KeyEventKind};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

/// One spinner frame, and the longest wait between two redraws.
const FRAME: Duration = Duration::from_millis(80);

/// Per-repo messages carry their tab index, so results land in the right
/// tab even after the user switched away.
enum Msg {
    Tabs(Result<(Vec<TabSeed>, usize), ErrRow>),
    Resolved(usize, Result<Resolved, ErrRow>),
    Listing(usize, Result<(Listing, Option<u64>), ErrRow>),
    Marks(usize, HashSet<u64>),
    /// Tab and PR number, so a failure shows on the PR it is about.
    Opened(usize, u64, Result<Opened, String>),
    /// Preview details for a PR number. Kept in memory only.
    Details(usize, u64, Box<PrDetails>),
}

struct Env {
    cfg: Config,
    state_dir: Option<PathBuf>,
    config_path: String,
}

/// A tab's repo and the config it was resolved with. Reloading the config to
/// fix one tab must not change the remote under the others.
type Resolved = (RepoInfo, Arc<Env>);

/// Where to read the config from. Kept to read it again on a retry.
struct Dirs {
    config: Option<PathBuf>,
    state: Option<PathBuf>,
}

fn load_env(dirs: &Dirs) -> Result<Arc<Env>, ErrRow> {
    let config_path = dirs
        .config
        .as_deref()
        .map(|d| Config::path(d).display().to_string())
        .unwrap_or_else(|| "the plugin config.toml".into());
    let (cfg, _warnings) = Config::load(dirs.config.as_deref()).map_err(|e| ErrRow {
        message: "invalid config".into(),
        detail: Some(e),
        fix: Some("edit the file, then retry".into()),
    })?;
    Ok(Arc::new(Env { cfg, state_dir: dirs.state.clone(), config_path }))
}

/// Read the config and look for repo tabs, at startup and on a retry after a
/// fatal error. `None` when the config is invalid: `app` shows why.
fn start(app: &mut App, tx: &Sender<Msg>, dirs: &Dirs, cwd: Option<&str>) -> Option<Arc<Env>> {
    let env = load_env(dirs).map_err(|e| app.fatal = Some(e)).ok()?;
    let (tx, cwd) = (tx.clone(), cwd.map(String::from));
    std::thread::spawn(move || {
        let _ = tx.send(Msg::Tabs(session::discover_tabs(&SystemRunner, &herdr::bin(), cwd.as_deref())));
    });
    Some(env)
}

/// Repo and config to refresh tab `idx` with. A tab whose repo never resolved
/// rereads the config, since its fix may be there, and shares it with tabs not
/// resolved yet. `None` when that config is invalid: `app` shows why.
fn refresh_env(
    app: &mut App,
    idx: usize,
    resolved: Option<Resolved>,
    shared: &mut Option<Arc<Env>>,
    dirs: &Dirs,
) -> Option<(Option<RepoInfo>, Arc<Env>)> {
    if let Some((info, env)) = resolved {
        return Some((Some(info), env));
    }
    match load_env(dirs) {
        Ok(env) => {
            *shared = Some(env.clone());
            Some((None, env))
        }
        Err(e) => {
            app.on_resolved(idx, Err(e));
            None
        }
    }
}

/// Load tab `idx`: resolve its remote first if that hasn't succeeded yet,
/// then PRs (cache first unless `force`), then worktree marks.
fn spawn_load(
    tx: &Sender<Msg>,
    env: &Arc<Env>,
    idx: usize,
    root: PathBuf,
    info: Option<RepoInfo>,
    force: bool,
) {
    let (tx, env) = (tx.clone(), env.clone());
    std::thread::spawn(move || {
        let runner = SystemRunner;
        let info = match info {
            Some(info) => info,
            None => {
                let resolved = session::resolve_root(&runner, &root, &env.cfg, &env.config_path);
                let _ = tx.send(Msg::Resolved(idx, resolved.clone().map(|info| (info, env.clone()))));
                match resolved {
                    Ok(info) => info,
                    Err(_) => return,
                }
            }
        };
        let result = session::load(&runner, &info, &env.cfg, env.state_dir.as_deref(), force);
        let listing = result.as_ref().ok().map(|(l, _)| l.clone());
        let _ = tx.send(Msg::Listing(idx, result));
        if let Some(listing) = listing {
            let _ = tx.send(Msg::Marks(idx, session::worktree_marks(&runner, &info, &env.cfg, &listing)));
        }
    });
}

/// Start the first load of the active tab, if it hasn't had one.
fn start_active(app: &mut App, tx: &Sender<Msg>, env: &Arc<Env>) {
    let idx = app.active;
    let tab = app.tab_mut();
    if tab.started {
        return;
    }
    tab.started = true;
    tab.loading = true;
    spawn_load(tx, env, idx, tab.root.clone(), None, false);
}

fn spawn_open(tx: &Sender<Msg>, env: &Arc<Env>, idx: usize, info: RepoInfo, pr: Pr) {
    let (tx, env) = (tx.clone(), env.clone());
    std::thread::spawn(move || {
        let runner = SystemRunner;
        let plan = provider::for_kind(info.kind, &runner).fetch_head(&pr, &env.cfg.remote);
        let bin = herdr::bin();
        let req = checkout::Request {
            runner: &runner,
            herdr_bin: &bin,
            repo_root: &info.root,
            cfg: &env.cfg,
            pr: &pr,
            plan: &plan,
        };
        let _ = tx.send(Msg::Opened(idx, pr.number, checkout::open_pr(&req)));
    });
}

fn spawn_details(tx: &Sender<Msg>, idx: usize, info: RepoInfo, number: u64) {
    let tx = tx.clone();
    std::thread::spawn(move || {
        let runner = SystemRunner;
        let details = provider::for_kind(info.kind, &runner).pr_details(&info.repo, &info.root, number);
        let _ = tx.send(Msg::Details(idx, number, Box::new(details)));
    });
}

/// Spinner frame for the time since the popup opened. Time-based, so extra
/// redraws (a held key) don't speed the animation up.
fn spinner_frame(elapsed: Duration) -> usize {
    (elapsed.as_millis() / FRAME.as_millis()) as usize
}

pub fn run_modal() -> std::io::Result<()> {
    let get = |k: &str| std::env::var(k).ok();
    let origin = Origin::from_popup_env(get);
    let dirs = Dirs {
        config: get("HERDR_PLUGIN_CONFIG_DIR").map(PathBuf::from),
        state: get("HERDR_PLUGIN_STATE_DIR").map(PathBuf::from),
    };
    let mut app = App::new();
    let palette = theme::load();
    let (tx, rx) = mpsc::channel::<Msg>();
    // Resolved repo per tab; `None` until its first load resolves it.
    let mut infos: Vec<Option<Resolved>> = Vec::new();
    // Config for tabs not resolved yet; `None` only while `app.fatal` is set.
    let mut env = start(&mut app, &tx, &dirs, origin.cwd.as_deref());

    let mut terminal = ratatui::init();
    let started = Instant::now();
    let result = (|| -> std::io::Result<()> {
        loop {
            app.spinner = spinner_frame(started.elapsed());
            terminal.draw(|f| ui::draw(f, &mut app, &palette))?;
            let page = ui::body_height(terminal.size()?.into());

            if event::poll(FRAME)?
                && let Event::Key(key) = event::read()?
                && key.kind == KeyEventKind::Press
            {
                let idx = app.active;
                let resolved = infos.get(idx).cloned().flatten();
                match app.handle_key(key, page) {
                    Action::Quit => return Ok(()),
                    Action::None => {}
                    Action::Restart => {
                        app = App::new();
                        infos.clear();
                        env = start(&mut app, &tx, &dirs, origin.cwd.as_deref());
                    }
                    Action::SwitchTab(_) => {
                        if let Some(env) = &env {
                            start_active(&mut app, &tx, env);
                        }
                    }
                    // Also retries a tab whose remote failed to resolve.
                    Action::Refresh => {
                        if idx < infos.len()
                            && let Some((info, tab_env)) =
                                refresh_env(&mut app, idx, resolved, &mut env, &dirs)
                        {
                            let tab = app.tab_mut();
                            tab.begin_refresh();
                            spawn_load(&tx, &tab_env, idx, tab.root.clone(), info, true);
                        }
                    }
                    Action::Open(i) => {
                        if let (Some((info, env)), Some(listing)) = (resolved, &app.tab().listing) {
                            let pr = listing.prs[i].clone();
                            app.busy = Some(format!("opening #{} · fetching {}…", pr.number, pr.head_branch));
                            spawn_open(&tx, &env, idx, info, pr);
                        }
                    }
                    // `App` already marked the PR as loading.
                    Action::Preview(i) | Action::RefreshDetail(i) => {
                        if let (Some((info, _)), Some(listing)) = (resolved, &app.tab().listing) {
                            spawn_details(&tx, idx, info, listing.prs[i].number);
                        }
                    }
                }
            }

            while let Ok(msg) = rx.try_recv() {
                match msg {
                    Msg::Tabs(Ok((seeds, active))) => {
                        infos = vec![None; seeds.len()];
                        let tabs = seeds.into_iter().map(|s| Tab::new(s.label, s.root)).collect();
                        app.set_tabs(tabs, active);
                        if let Some(env) = &env {
                            start_active(&mut app, &tx, env);
                        }
                    }
                    Msg::Tabs(Err(e)) => {
                        app.tab_mut().loading = false;
                        app.fatal = Some(e);
                    }
                    Msg::Resolved(idx, result) => {
                        let label =
                            result.as_ref().map(|(info, _)| info.repo.path.clone()).map_err(Clone::clone);
                        if let (Some(slot), Ok(info)) = (infos.get_mut(idx), result) {
                            *slot = Some(info);
                        }
                        app.on_resolved(idx, label);
                    }
                    Msg::Listing(idx, result) => app.on_listing(idx, result),
                    Msg::Marks(idx, marks) => app.on_marks(idx, marks),
                    // Herdr already focused the PR workspace; closing the
                    // popup reveals it.
                    Msg::Opened(_, _, Ok(_)) => return Ok(()),
                    Msg::Opened(idx, number, Err(e)) => {
                        app.on_open_failed(idx, number, ErrRow::new(e, None));
                    }
                    Msg::Details(idx, number, details) => app.on_detail(idx, number, *details),
                }
            }
        }
    })();
    ratatui::restore();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spinner_advances_one_frame_every_80_ms() {
        let frame = |ms| spinner_frame(Duration::from_millis(ms));
        assert_eq!([0, 79, 80, 159, 160, 800].map(frame), [0, 0, 1, 1, 2, 10]);
    }

    #[test]
    fn a_retry_reads_the_fixed_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let dirs = Dirs { config: Some(dir.path().into()), state: None };
        std::fs::write(&path, "remote = 3").unwrap();
        let mut app = App::new();
        let (tx, _rx) = mpsc::channel();
        assert!(start(&mut app, &tx, &dirs, None).is_none());
        let e = app.fatal.expect("the config error is shown");
        assert_eq!(e.message, "invalid config");
        assert!(e.detail.unwrap().contains("config.toml"), "names the file to fix");

        std::fs::write(&path, "remote = \"upstream\"").unwrap();
        let env = load_env(&dirs).unwrap();
        assert_eq!(env.cfg.remote, "upstream");
        assert_eq!(env.config_path, path.display().to_string());
    }

    /// Two tabs, and a config on disk that changed since `shared` was read.
    fn refresh_setup(on_disk: &str) -> (tempfile::TempDir, Dirs, App, Arc<Env>) {
        let dir = tempfile::tempdir().unwrap();
        let dirs = Dirs { config: Some(dir.path().into()), state: None };
        let shared = load_env(&dirs).unwrap();
        std::fs::write(dir.path().join("config.toml"), on_disk).unwrap();
        let mut app = App::new();
        app.set_tabs(vec![Tab::new("one", "/one".into()), Tab::new("two", "/two".into())], 0);
        (dir, dirs, app, shared)
    }

    #[test]
    fn refreshing_a_resolved_tab_keeps_its_own_config() {
        let (_dir, dirs, mut app, old) = refresh_setup("remote = \"upstream\"");
        let own = load_env(&Dirs { config: None, state: None }).unwrap();
        let info = RepoInfo {
            root: "/one".into(),
            repo: provider::RepoRef { host: "github.com".into(), path: "a/one".into() },
            kind: provider::ProviderKind::GitHub,
        };
        let mut shared = Some(old.clone());
        let (got, env) =
            refresh_env(&mut app, 0, Some((info.clone(), own.clone())), &mut shared, &dirs).unwrap();
        assert_eq!(got, Some(info));
        assert!(Arc::ptr_eq(&env, &own));
        assert!(Arc::ptr_eq(&shared.unwrap(), &old), "config not reread");
    }

    #[test]
    fn refreshing_an_unresolved_tab_rereads_and_shares_the_config() {
        let (_dir, dirs, mut app, old) = refresh_setup("remote = \"upstream\"");
        let mut shared = Some(old);
        let (info, env) = refresh_env(&mut app, 0, None, &mut shared, &dirs).unwrap();
        assert_eq!(info, None);
        assert_eq!(env.cfg.remote, "upstream");
        assert!(Arc::ptr_eq(&shared.unwrap(), &env));
    }

    #[test]
    fn refreshing_with_a_broken_config_shows_it_on_that_tab_only() {
        let (_dir, dirs, mut app, old) = refresh_setup("remote = 3");
        let mut shared = Some(old.clone());
        assert!(refresh_env(&mut app, 1, None, &mut shared, &dirs).is_none());
        assert_eq!(app.tabs[1].load_error.as_ref().unwrap().message, "invalid config");
        assert!(app.fatal.is_none() && app.tabs[0].load_error.is_none());
        assert!(Arc::ptr_eq(&shared.unwrap(), &old), "the last good config stays");
    }
}
