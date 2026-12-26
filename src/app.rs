//! Modal state and key handling, independent of the terminal.

use crate::model::{Group, Listing, PrDetails, grouped};
use crate::provider::ProviderError;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// One error for the modal: what failed and the command that fixes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrRow {
    pub message: String,
    /// The CLI's own words, when `message` is our summary of them.
    pub detail: Option<String>,
    pub fix: Option<String>,
}

impl ErrRow {
    pub fn new(message: impl Into<String>, fix: Option<String>) -> Self {
        Self { message: message.into(), detail: None, fix }
    }
}

impl From<ProviderError> for ErrRow {
    fn from(e: ProviderError) -> Self {
        Self { message: e.message, detail: e.detail, fix: e.fix }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Header(Group),
    /// Index into `listing.prs`.
    Pr(usize),
    Blank,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    None,
    Quit,
    Refresh,
    /// Open the worktree for `listing.prs[i]`.
    Open(usize),
    /// Fetch preview details for `listing.prs[i]` (not cached, not in flight).
    Preview(usize),
    /// Refetch preview details for `listing.prs[i]`.
    RefreshDetail(usize),
    /// Start over after a fatal error, config included.
    Restart,
    /// The active tab changed to `tabs[i]`; load it if it never was.
    SwitchTab(usize),
}

/// Which screen the modal shows. The detail view is keyed by PR number, not
/// index, so it survives a list refresh that reorders `listing.prs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum View {
    #[default]
    List,
    Detail {
        number: u64,
        /// First visible body line; the renderer clamps it.
        scroll: usize,
    },
}

/// One repo's listing and everything the user did in it. Each tab keeps
/// its own filter, selection, scroll and view across switches.
#[derive(Debug, Default)]
pub struct Tab {
    /// Repo name shown in the tab bar.
    pub label: String,
    pub root: PathBuf,
    /// Its first load has been started (tabs load on first visit).
    pub started: bool,
    /// `owner/repo`, once resolved.
    pub repo_label: Option<String>,
    pub listing: Option<Listing>,
    /// A fetch is running (first load or refresh).
    pub loading: bool,
    /// Age of the cached listing being shown, if it came from cache.
    pub cached_age: Option<u64>,
    /// Load error with no data to show.
    pub load_error: Option<ErrRow>,
    /// Failed refresh, shown above the list until the next refresh.
    pub banner: Option<ErrRow>,
    /// Failed opens by PR number, each shown on its PR until opened again.
    pub open_errors: HashMap<u64, ErrRow>,
    pub query: String,
    pub filtering: bool,
    /// Position in `selectable()`.
    pub selected: usize,
    /// First visible body line.
    pub scroll: usize,
    /// PR numbers that already have a local worktree.
    pub worktree_prs: HashSet<u64>,
    pub view: View,
    /// Preview details by PR number, for the popup's lifetime only.
    pub details: HashMap<u64, PrDetails>,
    /// PR numbers whose details are being fetched.
    pub details_loading: HashSet<u64>,
}

#[derive(Debug)]
pub struct App {
    /// Never empty: a placeholder tab shows "loading" until discovery ends.
    pub tabs: Vec<Tab>,
    pub active: usize,
    /// First tab shown in the tab bar; the renderer keeps `active` visible.
    pub tab_scroll: usize,
    /// Nothing can be shown (bad config, no repo at all): retry or close.
    pub fatal: Option<ErrRow>,
    /// PR being opened; keys are ignored meanwhile.
    pub busy: Option<String>,
    /// Spinner animation frame, set by the event loop from elapsed time.
    pub spinner: usize,
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    pub fn new() -> Self {
        Self {
            tabs: vec![Tab { loading: true, ..Tab::default() }],
            active: 0,
            tab_scroll: 0,
            fatal: None,
            busy: None,
            spinner: 0,
        }
    }

    /// Replace the placeholder with the discovered tabs. An empty list is
    /// ignored so `tab()` always has something to show.
    pub fn set_tabs(&mut self, tabs: Vec<Tab>, active: usize) {
        if tabs.is_empty() {
            return;
        }
        self.active = active.min(tabs.len() - 1);
        self.tabs = tabs;
        self.tab_scroll = 0;
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    pub fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    pub fn handle_key(&mut self, key: KeyEvent, page: usize) -> Action {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') && self.busy.is_none() {
            return Action::Quit;
        }
        if self.fatal.is_some() {
            return match key.code {
                KeyCode::Char('r') | KeyCode::Enter => Action::Restart,
                KeyCode::Esc | KeyCode::Char('q') => Action::Quit,
                _ => Action::None,
            };
        }
        if self.busy.is_some() {
            return Action::None;
        }
        let n = self.tabs.len();
        let tab = self.tab_mut();
        if matches!(tab.view, View::Detail { .. }) && tab.detail_pr().is_none() {
            // The PR left the listing after a refresh.
            tab.view = View::List;
        }
        if n > 1 && !tab.filtering && tab.view == View::List {
            match key.code {
                KeyCode::Tab => return self.switch_to((self.active + 1) % n),
                KeyCode::BackTab => return self.switch_to((self.active + n - 1) % n),
                KeyCode::Char(c @ '1'..='9') if !ctrl => {
                    let i = c as usize - '1' as usize;
                    return if i < n { self.switch_to(i) } else { Action::None };
                }
                _ => {}
            }
        }
        self.tab_mut().handle_key(key, page)
    }

    fn switch_to(&mut self, i: usize) -> Action {
        if i == self.active {
            return Action::None;
        }
        self.active = i;
        Action::SwitchTab(i)
    }

    // Worker results, routed by tab index so a slow load lands in the tab
    // that asked for it even after the user switched away. An unknown index
    // is ignored.

    /// Tab `idx`'s remote resolved to `owner/repo`, or failed. With a single
    /// tab there is nothing else to show, so a failure is fatal as before
    /// tabs; otherwise it stays in that tab.
    pub fn on_resolved(&mut self, idx: usize, result: Result<String, ErrRow>) {
        let single = self.tabs.len() == 1;
        let Some(tab) = self.tabs.get_mut(idx) else { return };
        match result {
            Ok(label) => tab.repo_label = Some(label),
            Err(e) => {
                tab.loading = false;
                if single {
                    self.fatal = Some(e);
                } else {
                    tab.fail_load(e);
                }
            }
        }
    }

    pub fn on_listing(&mut self, idx: usize, result: Result<(Listing, Option<u64>), ErrRow>) {
        let Some(tab) = self.tabs.get_mut(idx) else { return };
        tab.loading = false;
        match result {
            Ok((listing, age)) => tab.set_listing(listing, age),
            Err(e) if tab.listing.is_some() => tab.banner = Some(e),
            Err(e) => tab.fail_load(e),
        }
    }

    pub fn on_marks(&mut self, idx: usize, marks: HashSet<u64>) {
        if let Some(tab) = self.tabs.get_mut(idx) {
            tab.worktree_prs = marks;
        }
    }

    /// Opening PR `number` failed; keys work again.
    pub fn on_open_failed(&mut self, idx: usize, number: u64, e: ErrRow) {
        self.busy = None;
        if let Some(tab) = self.tabs.get_mut(idx) {
            tab.open_errors.insert(number, e);
        }
    }

    pub fn on_detail(&mut self, idx: usize, number: u64, details: PrDetails) {
        if let Some(tab) = self.tabs.get_mut(idx) {
            tab.set_detail(number, details);
        }
    }
}

impl Tab {
    pub fn new(label: impl Into<String>, root: PathBuf) -> Self {
        Self { label: label.into(), root, ..Self::default() }
    }

    /// A refresh (or a retry after a failed resolve) started: drop the old
    /// error so the loading row shows meanwhile.
    pub fn begin_refresh(&mut self) {
        self.loading = true;
        self.load_error = None;
        self.banner = None;
    }

    /// The load failed with nothing to show. Leaves filter mode, so `r`
    /// retries instead of being typed.
    fn fail_load(&mut self, e: ErrRow) {
        self.load_error = Some(e);
        self.filtering = false;
    }

    /// The error panel is on screen instead of a list.
    pub fn load_failed(&self) -> bool {
        self.load_error.is_some() && self.listing.is_none()
    }

    pub fn rows(&self) -> Vec<Row> {
        let Some(listing) = &self.listing else { return Vec::new() };
        let mut rows = Vec::new();
        for (group, items) in grouped(listing, &self.query) {
            if !rows.is_empty() {
                rows.push(Row::Blank);
            }
            rows.push(Row::Header(group));
            rows.extend(items.into_iter().map(Row::Pr));
        }
        rows
    }

    /// PR indexes in display order.
    pub fn selectable(&self) -> Vec<usize> {
        self.rows().into_iter().filter_map(|r| if let Row::Pr(i) = r { Some(i) } else { None }).collect()
    }

    pub fn selected_pr(&self) -> Option<usize> {
        self.selectable().get(self.selected).copied()
    }

    fn move_by(&mut self, delta: isize) {
        let n = self.selectable().len();
        if n == 0 {
            self.selected = 0;
            return;
        }
        self.selected = (self.selected as isize + delta).clamp(0, n as isize - 1) as usize;
    }

    fn query_changed(&mut self) {
        self.selected = 0;
        self.scroll = 0;
    }

    /// Keep the selected line (and its group header when it is the first
    /// item) inside a viewport of `height` lines.
    pub fn ensure_visible(&mut self, height: usize) {
        let rows = self.rows();
        let height = height.max(1);
        let max_scroll = rows.len().saturating_sub(height);
        let Some(pr) = self.selected_pr() else {
            self.scroll = self.scroll.min(max_scroll);
            return;
        };
        let line = rows.iter().position(|r| *r == Row::Pr(pr)).unwrap_or(0);
        let top =
            if height > 1 && line > 0 && matches!(rows[line - 1], Row::Header(_)) { line - 1 } else { line };
        if top < self.scroll {
            self.scroll = top;
        } else if line >= self.scroll + height {
            self.scroll = line + 1 - height;
        }
        self.scroll = self.scroll.min(max_scroll);
    }

    /// Keys for this tab, once `App` has handled quit, busy and tab switches.
    fn handle_key(&mut self, key: KeyEvent, page: usize) -> Action {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let page = page.max(1) as isize;
        if matches!(self.view, View::Detail { .. }) {
            return self.handle_detail_key(key, page);
        }

        if self.load_failed() && !self.loading {
            match key.code {
                KeyCode::Char('r') | KeyCode::Enter => return Action::Refresh,
                KeyCode::Char('/') => return Action::None, // nothing to filter
                _ => {}
            }
        }

        if self.filtering {
            match key.code {
                KeyCode::Esc => {
                    self.filtering = false;
                    if !self.query.is_empty() {
                        self.query.clear();
                        self.query_changed();
                    }
                }
                KeyCode::Enter => return self.open_selected(),
                KeyCode::Backspace => {
                    if self.query.pop().is_some() {
                        self.query_changed();
                    }
                }
                KeyCode::Char('u') if ctrl => {
                    self.query.clear();
                    self.query_changed();
                }
                KeyCode::Up => self.move_by(-1),
                KeyCode::Down => self.move_by(1),
                KeyCode::PageUp => self.move_by(-page),
                KeyCode::PageDown => self.move_by(page),
                KeyCode::Char(c) if !ctrl => {
                    self.query.push(c);
                    self.query_changed();
                }
                _ => {}
            }
            return Action::None;
        }

        match key.code {
            KeyCode::Esc => {
                if self.query.is_empty() {
                    return Action::Quit;
                }
                self.query.clear();
                self.query_changed();
            }
            KeyCode::Char('/') => self.filtering = true,
            KeyCode::Char('j') | KeyCode::Down => self.move_by(1),
            KeyCode::Char('k') | KeyCode::Up => self.move_by(-1),
            KeyCode::PageDown => self.move_by(page),
            KeyCode::PageUp => self.move_by(-page),
            KeyCode::Char('g') | KeyCode::Home => self.selected = 0,
            KeyCode::Char('G') | KeyCode::End => self.move_by(isize::MAX / 2),
            KeyCode::Char('r') if !self.loading => return Action::Refresh,
            KeyCode::Enter => return self.open_selected(),
            KeyCode::Char('p') | KeyCode::Char('l') | KeyCode::Right => return self.preview_selected(),
            _ => {}
        }
        Action::None
    }

    fn handle_detail_key(&mut self, key: KeyEvent, page: isize) -> Action {
        let View::Detail { number, scroll } = &mut self.view else { return Action::None };
        let number = *number;
        let page = page as usize;
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => *scroll = scroll.saturating_add(1),
            KeyCode::Char('k') | KeyCode::Up => *scroll = scroll.saturating_sub(1),
            KeyCode::PageDown => *scroll = scroll.saturating_add(page),
            KeyCode::PageUp => *scroll = scroll.saturating_sub(page),
            KeyCode::Char('g') | KeyCode::Home => *scroll = 0,
            KeyCode::Char('G') | KeyCode::End => *scroll = usize::MAX,
            KeyCode::Char('[') => return self.step_detail(-1),
            KeyCode::Char(']') => return self.step_detail(1),
            KeyCode::Enter => return self.open(self.detail_pr()),
            KeyCode::Char('r') if !self.details_loading.contains(&number) => {
                if let Some(i) = self.detail_pr() {
                    self.details_loading.insert(number);
                    return Action::RefreshDetail(i);
                }
            }
            KeyCode::Esc | KeyCode::Left | KeyCode::Char('h') => self.view = View::List,
            _ => {}
        }
        Action::None
    }

    /// Index into `listing.prs` of the PR shown in the detail view.
    pub fn detail_pr(&self) -> Option<usize> {
        let View::Detail { number, .. } = self.view else { return None };
        self.listing.as_ref()?.prs.iter().position(|p| p.number == number)
    }

    fn preview_selected(&mut self) -> Action {
        let Some(i) = self.selected_pr() else { return Action::None };
        self.show_detail(i)
    }

    /// Previous / next PR in the current (filtered) list order. The list
    /// selection follows, so going back lands on the PR last viewed.
    fn step_detail(&mut self, delta: isize) -> Action {
        self.move_by(delta);
        match self.selected_pr() {
            Some(i) if Some(i) != self.detail_pr() => self.show_detail(i),
            _ => Action::None,
        }
    }

    fn show_detail(&mut self, i: usize) -> Action {
        let Some(number) = self.listing.as_ref().map(|l| l.prs[i].number) else { return Action::None };
        self.view = View::Detail { number, scroll: 0 };
        let loaded = self.details.get(&number).is_some_and(|d| !d.has_error());
        if loaded || !self.details_loading.insert(number) {
            return Action::None;
        }
        Action::Preview(i)
    }

    /// Store fetched details; reopening this PR's preview reuses them
    /// unless a section failed.
    pub fn set_detail(&mut self, number: u64, details: PrDetails) {
        self.details_loading.remove(&number);
        self.details.insert(number, details);
    }

    fn open_selected(&mut self) -> Action {
        self.open(self.selected_pr())
    }

    /// Open `listing.prs[i]`, dropping the error of an earlier try.
    fn open(&mut self, i: Option<usize>) -> Action {
        let Some(i) = i else { return Action::None };
        if let Some(l) = &self.listing {
            self.open_errors.remove(&l.prs[i].number);
        }
        Action::Open(i)
    }

    /// Why the PR on screen (previewed, else selected) failed to open.
    pub fn open_error(&self) -> Option<(u64, &ErrRow)> {
        let number = match self.view {
            View::Detail { number, .. } => number,
            View::List => self.listing.as_ref()?.prs[self.selected_pr()?].number,
        };
        self.open_errors.get(&number).map(|e| (number, e))
    }

    /// A fresh listing replaces the old one; keep the selection on the same
    /// PR number when it is still listed.
    pub fn set_listing(&mut self, listing: Listing, cached_age: Option<u64>) {
        let keep = self.selected_pr().and_then(|i| self.listing.as_ref().map(|l| l.prs[i].number));
        self.listing = Some(listing);
        self.cached_age = cached_age;
        self.load_error = None;
        self.banner = None;
        self.selected = 0;
        if let (Some(number), Some(l)) = (keep, &self.listing) {
            let order = self.selectable();
            if let Some(pos) = order.iter().position(|&i| l.prs[i].number == number) {
                self.selected = pos;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Ci, Pr};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn pr(number: u64, author: &str, title: &str) -> Pr {
        Pr {
            number,
            title: title.into(),
            author: author.into(),
            head_branch: format!("b{number}"),
            is_fork: false,
            is_draft: false,
            ci: Ci::None,
            review_requested: false,
            url: String::new(),
        }
    }

    fn app() -> App {
        let mut a = App::new();
        a.tab_mut().loading = false;
        a.tab_mut().set_listing(
            Listing {
                viewer: "me".into(),
                prs: vec![pr(1, "x", "alpha"), pr(2, "me", "beta"), pr(3, "y", "gamma")],
                warnings: vec![],
            },
            None,
        );
        a
    }

    #[test]
    fn rows_group_with_blank_separators() {
        let a = app();
        assert_eq!(
            a.tab().rows(),
            vec![
                Row::Header(Group::Mine),
                Row::Pr(1),
                Row::Blank,
                Row::Header(Group::Others),
                Row::Pr(0),
                Row::Pr(2)
            ]
        );
        assert_eq!(a.tab().selectable(), vec![1, 0, 2]);
    }

    #[test]
    fn navigation_is_clamped() {
        let mut a = app();
        a.handle_key(key(KeyCode::Char('k')), 10);
        assert_eq!(a.tab().selected, 0);
        a.handle_key(key(KeyCode::PageDown), 10);
        assert_eq!(a.tab().selected, 2);
        assert_eq!(a.handle_key(key(KeyCode::Enter), 10), Action::Open(2));
    }

    #[test]
    fn filter_is_live_and_esc_clears_before_closing() {
        let mut a = app();
        a.handle_key(key(KeyCode::Char('/')), 10);
        for c in "gam".chars() {
            a.handle_key(key(KeyCode::Char(c)), 10);
        }
        assert_eq!(a.tab().selectable(), vec![2]);
        // j is text while filtering, not movement.
        a.handle_key(key(KeyCode::Char('j')), 10);
        assert_eq!(a.tab().query, "gamj");
        assert!(a.tab().selectable().is_empty());
        assert_eq!(a.handle_key(key(KeyCode::Esc), 10), Action::None);
        assert!(!a.tab().filtering);
        assert!(a.tab().query.is_empty());
        assert_eq!(a.handle_key(key(KeyCode::Esc), 10), Action::Quit);
    }

    #[test]
    fn enter_in_filter_opens_match() {
        let mut a = app();
        a.handle_key(key(KeyCode::Char('/')), 10);
        a.handle_key(key(KeyCode::Char('#')), 10);
        a.handle_key(key(KeyCode::Char('3')), 10);
        assert_eq!(a.handle_key(key(KeyCode::Enter), 10), Action::Open(2));
    }

    #[test]
    fn busy_ignores_keys_and_fatal_retries_or_closes() {
        let mut a = app();
        a.busy = Some("opening".into());
        assert_eq!(a.handle_key(key(KeyCode::Esc), 10), Action::None);
        let mut f = App::new();
        f.fatal = Some(ErrRow::new("not a git repository", None));
        assert_eq!(f.handle_key(key(KeyCode::Char('j')), 10), Action::None);
        for (code, want) in [
            (KeyCode::Char('r'), Action::Restart),
            (KeyCode::Enter, Action::Restart),
            (KeyCode::Char('q'), Action::Quit),
            (KeyCode::Esc, Action::Quit),
        ] {
            assert_eq!(f.handle_key(key(code), 10), want, "{code:?}");
        }
    }

    #[test]
    fn refresh_keeps_selection_on_same_pr() {
        let mut a = app();
        a.handle_key(key(KeyCode::Char('j')), 10); // → #1
        assert_eq!(a.handle_key(key(KeyCode::Char('r')), 10), Action::Refresh);
        a.tab_mut().set_listing(
            Listing {
                viewer: "me".into(),
                prs: vec![pr(9, "z", "new"), pr(1, "x", "alpha")],
                warnings: vec![],
            },
            None,
        );
        assert_eq!(a.tab().selected_pr().map(|i| a.tab().listing.as_ref().unwrap().prs[i].number), Some(1));
    }

    #[test]
    fn scroll_follows_selection_and_shows_group_header() {
        let mut a = app();
        a.tab_mut().selected = 2; // #3, line 5
        a.tab_mut().ensure_visible(3);
        assert_eq!(a.tab().scroll, 3);
        a.tab_mut().selected = 1; // #1, first in "others", header on line 3
        a.tab_mut().ensure_visible(3);
        assert_eq!(a.tab().scroll, 3);
        a.tab_mut().selected = 0; // #2 under "mine"
        a.tab_mut().ensure_visible(3);
        assert_eq!(a.tab().scroll, 0);
        // One row left: the PR wins over its header, on every redraw.
        for _ in 0..2 {
            a.tab_mut().ensure_visible(1);
            assert_eq!(a.tab().scroll, 1);
        }
    }

    // --- Detail view -------------------------------------------------------

    fn details() -> PrDetails {
        PrDetails {
            meta: Ok(Default::default()),
            checks: Ok(Default::default()),
            comments: Ok(Default::default()),
        }
    }

    fn boom() -> crate::provider::ProviderError {
        crate::provider::ProviderError::new("boom", None)
    }

    fn number_shown(a: &App) -> Option<u64> {
        if let View::Detail { number, .. } = a.tab().view { Some(number) } else { None }
    }

    #[test]
    fn preview_keys_open_detail_and_fetch_once() {
        for code in [KeyCode::Char('p'), KeyCode::Char('l'), KeyCode::Right] {
            let mut a = app();
            assert_eq!(a.handle_key(key(code), 10), Action::Preview(1), "{code:?}"); // #2, first under "mine"
            assert_eq!(number_shown(&a), Some(2));
            assert!(a.tab().details_loading.contains(&2));
            // Back and in again while in flight: no second fetch.
            a.handle_key(key(KeyCode::Esc), 10);
            assert_eq!(a.handle_key(key(code), 10), Action::None);
            // Once loaded, reopening uses the in-memory result.
            a.tab_mut().set_detail(2, details());
            a.handle_key(key(KeyCode::Esc), 10);
            assert_eq!(a.handle_key(key(code), 10), Action::None);
            assert!(a.tab().details.contains_key(&2) && a.tab().details_loading.is_empty());
        }
    }

    #[test]
    fn reopening_a_failed_preview_refetches_it() {
        let partial = PrDetails { comments: Err(boom()), ..details() };
        for failed in [PrDetails::failed(boom()), partial] {
            let mut a = app();
            a.handle_key(key(KeyCode::Char('p')), 10); // #2
            a.tab_mut().set_detail(2, failed.clone());
            a.handle_key(key(KeyCode::Esc), 10);
            assert_eq!(a.handle_key(key(KeyCode::Char('p')), 10), Action::Preview(1));
            assert_eq!(a.handle_key(key(KeyCode::Char('r')), 10), Action::None, "one fetch at a time");
            a.tab_mut().set_detail(2, failed);
            // Stepping away and back counts as reopening.
            a.handle_key(key(KeyCode::Char(']')), 10);
            assert_eq!(a.handle_key(key(KeyCode::Char('[')), 10), Action::Preview(1));
            a.tab_mut().set_detail(2, details());
            a.handle_key(key(KeyCode::Char(']')), 10);
            assert_eq!(a.handle_key(key(KeyCode::Char('[')), 10), Action::None, "loaded at last");
        }
    }

    #[test]
    fn detail_scroll_keys() {
        let mut a = app();
        a.handle_key(key(KeyCode::Char('p')), 10);
        let scroll = |a: &App| if let View::Detail { scroll, .. } = a.tab().view { scroll } else { panic!() };
        a.handle_key(key(KeyCode::Char('j')), 10);
        a.handle_key(key(KeyCode::Down), 10);
        assert_eq!(scroll(&a), 2);
        a.handle_key(key(KeyCode::Char('k')), 10);
        a.handle_key(key(KeyCode::Up), 10);
        a.handle_key(key(KeyCode::Up), 10);
        assert_eq!(scroll(&a), 0);
        a.handle_key(key(KeyCode::PageDown), 10);
        assert_eq!(scroll(&a), 10);
        a.handle_key(key(KeyCode::PageUp), 10);
        assert_eq!(scroll(&a), 0);
        a.handle_key(key(KeyCode::Char('G')), 10);
        assert_eq!(scroll(&a), usize::MAX); // clamped by the renderer
        a.handle_key(key(KeyCode::Char('g')), 10);
        assert_eq!(scroll(&a), 0);
    }

    #[test]
    fn brackets_walk_the_filtered_list_and_back_keeps_selection() {
        let mut a = app();
        a.tab_mut().query = "m".into(); // #2 (author "me") and #3 ("gamma")
        assert_eq!(a.tab().selectable(), vec![1, 2]);
        a.handle_key(key(KeyCode::Char('p')), 10);
        a.handle_key(key(KeyCode::Char('j')), 10);
        assert_eq!(a.handle_key(key(KeyCode::Char(']')), 10), Action::Preview(2));
        assert_eq!(number_shown(&a), Some(3));
        assert_eq!(a.tab().view, View::Detail { number: 3, scroll: 0 }, "scroll resets");
        assert_eq!(a.handle_key(key(KeyCode::Char(']')), 10), Action::None, "clamped at the end");
        assert_eq!(number_shown(&a), Some(3));
        assert_eq!(a.handle_key(key(KeyCode::Char('[')), 10), Action::None, "#2 already in flight");
        assert_eq!(number_shown(&a), Some(2));
        a.handle_key(key(KeyCode::Char(']')), 10);
        for back in [KeyCode::Esc, KeyCode::Left, KeyCode::Char('h')] {
            a.tab_mut().view = View::Detail { number: 3, scroll: 0 };
            assert_eq!(a.handle_key(key(back), 10), Action::None, "{back:?}");
            assert_eq!(a.tab().view, View::List);
            assert_eq!(a.tab().query, "m");
            assert_eq!(a.tab().selected_pr(), Some(2), "selection stays on the PR last viewed");
        }
    }

    #[test]
    fn enter_opens_and_r_refetches_in_detail() {
        let mut a = app();
        a.handle_key(key(KeyCode::Char('p')), 10);
        assert_eq!(a.handle_key(key(KeyCode::Char('r')), 10), Action::None, "already fetching");
        a.tab_mut().set_detail(2, PrDetails::failed(boom()));
        assert_eq!(a.handle_key(key(KeyCode::Enter), 10), Action::Open(1));
        assert_eq!(a.handle_key(key(KeyCode::Char('r')), 10), Action::RefreshDetail(1));
        assert_eq!(a.handle_key(key(KeyCode::Char('r')), 10), Action::None);
        // `r` in the detail view never refreshes the list.
        assert!(a.tab().details_loading.contains(&2));
    }

    #[test]
    fn preview_keys_are_text_while_filtering() {
        let mut a = app();
        a.handle_key(key(KeyCode::Char('/')), 10);
        a.handle_key(key(KeyCode::Char('l')), 10);
        a.handle_key(key(KeyCode::Char('p')), 10);
        assert_eq!(a.tab().query, "lp");
        assert_eq!(a.tab().view, View::List);
    }

    #[test]
    fn detail_survives_listing_refresh() {
        let mut a = app();
        a.handle_key(key(KeyCode::Char('p')), 10); // #2
        a.tab_mut().set_listing(
            Listing {
                viewer: "me".into(),
                prs: vec![pr(9, "z", "new"), pr(3, "y", "gamma"), pr(2, "me", "beta")],
                warnings: vec![],
            },
            None,
        );
        assert_eq!(a.tab().detail_pr(), Some(2));
        assert_eq!(a.handle_key(key(KeyCode::Enter), 10), Action::Open(2));
        // The PR was closed upstream: the next key falls back to the list.
        a.tab_mut().set_listing(
            Listing { viewer: "me".into(), prs: vec![pr(9, "z", "new")], warnings: vec![] },
            None,
        );
        assert_eq!(a.tab().detail_pr(), None);
        a.handle_key(key(KeyCode::Char('j')), 10);
        assert_eq!(a.tab().view, View::List);
    }

    // --- Repo tabs ---------------------------------------------------------

    fn tabs(n: usize) -> App {
        let mut a = App::new();
        let tabs = (0..n)
            .map(|i| {
                let mut t = Tab::new(format!("repo{i}"), PathBuf::from(format!("/r{i}")));
                t.set_listing(app().tabs.remove(0).listing.unwrap(), None);
                t
            })
            .collect();
        a.set_tabs(tabs, 0);
        a
    }

    fn back_tab() -> KeyEvent {
        KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)
    }

    #[test]
    fn tab_keys_wrap_and_number_keys_jump() {
        let mut a = tabs(3);
        assert_eq!(a.handle_key(key(KeyCode::Tab), 10), Action::SwitchTab(1));
        assert_eq!(a.handle_key(key(KeyCode::Tab), 10), Action::SwitchTab(2));
        assert_eq!(a.handle_key(key(KeyCode::Tab), 10), Action::SwitchTab(0));
        assert_eq!(a.handle_key(back_tab(), 10), Action::SwitchTab(2));
        assert_eq!(a.handle_key(key(KeyCode::Char('1')), 10), Action::SwitchTab(0));
        assert_eq!(a.handle_key(key(KeyCode::Char('1')), 10), Action::None, "already there");
        assert_eq!(a.handle_key(key(KeyCode::Char('9')), 10), Action::None, "no such tab");
        assert_eq!(a.active, 0);
    }

    #[test]
    fn switching_keeps_each_tabs_query_selection_and_scroll() {
        let mut a = tabs(2);
        a.handle_key(key(KeyCode::Char('/')), 10);
        a.handle_key(key(KeyCode::Char('a')), 10);
        a.handle_key(key(KeyCode::Enter), 10); // opens, leaves filter mode on
        a.tab_mut().filtering = false;
        a.handle_key(key(KeyCode::Char('j')), 10);
        a.tab_mut().scroll = 2;
        let (q, sel) = (a.tab().query.clone(), a.tab().selected);
        a.handle_key(key(KeyCode::Tab), 10);
        assert_eq!((a.tab().query.as_str(), a.tab().selected, a.tab().scroll), ("", 0, 0));
        a.handle_key(key(KeyCode::Char('j')), 10);
        a.handle_key(key(KeyCode::Char('j')), 10);
        a.handle_key(key(KeyCode::Char('1')), 10);
        assert_eq!((a.tab().query.clone(), a.tab().selected, a.tab().scroll), (q, sel, 2));
        a.handle_key(key(KeyCode::Char('2')), 10);
        assert_eq!(a.tab().selected, 2);
    }

    #[test]
    fn switch_keys_are_ignored_while_filtering_and_in_detail() {
        let mut a = tabs(2);
        a.handle_key(key(KeyCode::Char('/')), 10);
        assert_eq!(a.handle_key(key(KeyCode::Char('2')), 10), Action::None);
        assert_eq!(a.handle_key(key(KeyCode::Tab), 10), Action::None);
        assert_eq!((a.active, a.tab().query.as_str()), (0, "2"));
        a.handle_key(key(KeyCode::Esc), 10);
        a.handle_key(key(KeyCode::Char('p')), 10);
        assert_eq!(a.handle_key(key(KeyCode::Char('2')), 10), Action::None);
        assert_eq!(a.handle_key(key(KeyCode::Tab), 10), Action::None);
        assert_eq!(a.active, 0);
        a.handle_key(key(KeyCode::Esc), 10);
        a.busy = Some("opening".into());
        assert_eq!(a.handle_key(key(KeyCode::Tab), 10), Action::None, "busy");
    }

    #[test]
    fn a_single_tab_ignores_switch_keys() {
        let mut a = tabs(1);
        assert_eq!(a.handle_key(key(KeyCode::Tab), 10), Action::None);
        assert_eq!(a.handle_key(back_tab(), 10), Action::None);
        assert_eq!(a.handle_key(key(KeyCode::Char('1')), 10), Action::None);
        assert_eq!(a.active, 0);
    }

    fn other_listing() -> Listing {
        Listing { viewer: "me".into(), prs: vec![pr(7, "z", "other")], warnings: vec![] }
    }

    fn fresh_tabs(n: usize) -> App {
        let mut a = App::new();
        a.set_tabs((0..n).map(|i| Tab::new(format!("r{i}"), PathBuf::from("/r"))).collect(), 0);
        for t in &mut a.tabs {
            t.loading = true;
        }
        a
    }

    #[test]
    fn a_listing_for_a_tab_switched_away_from_lands_there() {
        let mut a = fresh_tabs(2);
        a.handle_key(key(KeyCode::Tab), 10);
        a.on_listing(0, Ok((other_listing(), Some(3))));
        assert_eq!(a.tabs[0].listing, Some(other_listing()));
        assert_eq!(a.tabs[0].cached_age, Some(3));
        assert!(!a.tabs[0].loading);
        let active = a.tab();
        assert!(active.loading && active.listing.is_none(), "the active tab is untouched");
    }

    #[test]
    fn a_failed_load_in_a_background_tab_stays_there() {
        let mut a = tabs(3);
        a.tabs[2] = Tab::new("r2", PathBuf::from("/r"));
        a.on_listing(1, Err(ErrRow::new("rate limited", None)));
        a.on_listing(2, Err(ErrRow::new("not logged in", None)));
        assert_eq!(a.tabs[1].banner.as_ref().map(|e| e.message.as_str()), Some("rate limited"));
        assert!(a.tabs[1].load_error.is_none(), "has data: banner, not error row");
        assert_eq!(a.tabs[2].load_error.as_ref().map(|e| e.message.as_str()), Some("not logged in"));
        assert!(a.tab().banner.is_none() && a.tab().load_error.is_none());
    }

    #[test]
    fn marks_and_details_land_in_their_tab() {
        let mut a = tabs(2);
        a.on_marks(1, HashSet::from([3]));
        a.tabs[1].details_loading.insert(3);
        a.on_detail(1, 3, details());
        assert_eq!(a.tabs[1].worktree_prs, HashSet::from([3]));
        assert!(a.tabs[1].details.contains_key(&3) && a.tabs[1].details_loading.is_empty());
        assert!(a.tab().worktree_prs.is_empty() && a.tab().details.is_empty());
    }

    #[test]
    fn a_resolve_failure_is_fatal_only_with_one_tab() {
        let mut one = fresh_tabs(1);
        one.on_resolved(0, Err(ErrRow::new("no 'origin' remote", None)));
        assert_eq!(one.fatal.as_ref().map(|e| e.message.as_str()), Some("no 'origin' remote"));
        assert!(!one.tab().loading);

        let mut two = fresh_tabs(2);
        two.on_resolved(1, Ok("acme/web".into()));
        two.on_resolved(0, Err(ErrRow::new("no 'origin' remote", None)));
        assert!(two.fatal.is_none());
        assert_eq!(two.tabs[0].load_error.as_ref().map(|e| e.message.as_str()), Some("no 'origin' remote"));
        assert!(!two.tabs[0].loading);
        assert_eq!(two.tabs[1].repo_label.as_deref(), Some("acme/web"));
        assert!(two.tabs[1].load_error.is_none() && two.tabs[1].loading);
    }

    #[test]
    fn results_for_an_unknown_tab_are_ignored() {
        let mut a = tabs(2);
        a.on_resolved(5, Err(ErrRow::new("x", None)));
        a.on_listing(5, Ok((other_listing(), None)));
        a.on_marks(5, HashSet::from([1]));
        a.on_detail(5, 1, details());
        assert!(a.fatal.is_none());
        assert!(a.tabs.iter().all(|t| t.load_error.is_none() && t.worktree_prs.is_empty()));
    }

    #[test]
    fn r_and_enter_retry_a_failed_load() {
        for code in [KeyCode::Char('r'), KeyCode::Enter] {
            let mut a = fresh_tabs(1);
            a.on_listing(0, Err(ErrRow::new("boom", None)));
            assert_eq!(a.handle_key(key(code), 10), Action::Refresh, "{code:?}");
            a.tab_mut().begin_refresh();
            assert_eq!(a.handle_key(key(code), 10), Action::None, "{code:?}: already retrying");
            a.on_listing(0, Ok((other_listing(), None)));
            assert!(!a.tab().load_failed());
        }
    }

    #[test]
    fn a_failed_load_leaves_filter_mode_so_r_retries() {
        let mut a = fresh_tabs(1);
        a.handle_key(key(KeyCode::Char('/')), 10);
        a.on_listing(0, Err(ErrRow::new("boom", None)));
        assert!(!a.tab().filtering);
        a.handle_key(key(KeyCode::Char('/')), 10);
        assert!(!a.tab().filtering, "nothing to filter");
        assert_eq!(a.handle_key(key(KeyCode::Char('r')), 10), Action::Refresh);
        assert_eq!(a.handle_key(key(KeyCode::Esc), 10), Action::Quit);
    }

    #[test]
    fn a_failed_tab_can_be_left_and_retried_later() {
        let mut a = fresh_tabs(2);
        a.on_resolved(0, Err(ErrRow::new("no 'origin' remote", None)));
        assert_eq!(a.handle_key(key(KeyCode::Tab), 10), Action::SwitchTab(1));
        assert_eq!(a.handle_key(key(KeyCode::Char('1')), 10), Action::SwitchTab(0));
        assert_eq!(a.handle_key(key(KeyCode::Enter), 10), Action::Refresh);
    }

    #[test]
    fn a_failed_refresh_keeps_its_banner_until_retried() {
        let mut a = app();
        a.on_listing(0, Err(ErrRow::new("rate limited", None)));
        for code in [KeyCode::Char('j'), KeyCode::Char('p'), KeyCode::Esc, KeyCode::Char('/'), KeyCode::Esc] {
            a.handle_key(key(code), 10);
            assert!(a.tab().banner.is_some(), "{code:?}");
        }
        assert_eq!(a.handle_key(key(KeyCode::Char('r')), 10), Action::Refresh);
        a.tab_mut().begin_refresh();
        assert!(a.tab().banner.is_none());
    }

    #[test]
    fn a_failed_open_stays_on_its_pr_until_retried() {
        let mut a = app();
        a.busy = Some("opening #2".into());
        a.on_open_failed(0, 2, ErrRow::new("fetch failed", None));
        assert!(a.busy.is_none());
        let shown = |a: &App| a.tab().open_error().map(|(n, _)| n);
        assert_eq!(shown(&a), Some(2));
        a.handle_key(key(KeyCode::Char('j')), 10); // #1
        assert_eq!(shown(&a), None);
        a.handle_key(key(KeyCode::Char('k')), 10);
        assert_eq!(shown(&a), Some(2));
        a.handle_key(key(KeyCode::Char('p')), 10);
        assert_eq!(shown(&a), Some(2), "in its preview too");
        a.handle_key(key(KeyCode::Char(']')), 10);
        assert_eq!(shown(&a), None);
        a.handle_key(key(KeyCode::Char('[')), 10);
        assert_eq!(a.handle_key(key(KeyCode::Enter), 10), Action::Open(1));
        assert_eq!(shown(&a), None);

        a.on_open_failed(0, 2, ErrRow::new("fetch failed", None));
        a.handle_key(key(KeyCode::Esc), 10);
        assert_eq!(a.handle_key(key(KeyCode::Enter), 10), Action::Open(1), "from the list");
        assert_eq!(shown(&a), None);
        a.on_open_failed(5, 2, ErrRow::new("x", None)); // unknown tab: ignored
    }

    #[test]
    fn begin_refresh_clears_the_old_error() {
        let mut t = Tab::new("r", PathBuf::from("/r"));
        t.load_error = Some(ErrRow::new("no 'origin' remote", None));
        t.begin_refresh();
        assert!(t.loading && t.load_error.is_none());
    }
}
