//! Rendering, modelled on Herdr's keybinds help modal
//! (`client/shell/overlays.rs::render_help_overlay`, v0.9.1): title row with
//! an `esc close` badge, a `/` hint row, grouped two-column body, `▐`
//! scrollbar, footer of key hints. Herdr draws the popup border itself, so
//! the whole frame here is the modal's inner area.

use crate::app::{App, ErrRow, Row, View};
use crate::model::{Ci, Comments, PrDetails, PrMeta, Warning};
use crate::provider::ProviderError;
use crate::theme::Palette;
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub const HINT: &str = " / press / to filter by number, title, branch or author";
pub const FOOTER: &str = " search / · move j/k/↑↓ · preview p/→ · open enter · refresh r · close esc";
pub const FOOTER_TABS: &str = " search / · move j/k/↑↓ · preview p/→ · open enter · repo tab · close esc";
pub const FOOTER_DETAIL: &str = " scroll j/k/↑↓ · prev/next [ ] · open enter · refresh r · back esc";
pub const FOOTER_FILTER: &str = " type to filter · move ↑↓ · open enter · clear esc";
pub const FOOTER_ERROR: &str = " retry r/enter · close esc";
pub const FOOTER_ERROR_TABS: &str = " retry r/enter · repo tab · close esc";
const BADGE_WIDTH: u16 = 13;
pub const WORKTREE_MARK: &str = "●";
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Body viewport height for a frame of `area` (rows 3 .. h-2).
pub fn body_height(area: Rect) -> usize {
    usize::from(area.height.saturating_sub(5))
}

fn truncate(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_string();
    }
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0;
    for ch in s.chars() {
        let w = ch.width().unwrap_or(0);
        if used + w + 1 > width {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

fn put(buf: &mut Buffer, x: u16, y: u16, max: u16, text: &str, style: Style) {
    buf.set_stringn(x, y, text, usize::from(max), style);
}

fn spinner(app: &App) -> &'static str {
    SPINNER[app.spinner % SPINNER.len()]
}

/// One line of `text` in the middle of `area`, cut to its width.
fn draw_centered(buf: &mut Buffer, area: Rect, text: &str, style: Style) {
    if area.is_empty() {
        return;
    }
    let text = truncate(text, usize::from(area.width));
    let x = area.x + (area.width - text.width() as u16) / 2;
    put(buf, x, area.y + (area.height - 1) / 2, area.width, &text, style);
}

pub fn draw(frame: &mut Frame, app: &mut App, p: &Palette) {
    let area = frame.area();
    let base = Style::default().fg(p.text).bg(p.panel_bg);
    frame.buffer_mut().set_style(area, base);
    if area.width < 24 || area.height < 6 {
        put(frame.buffer_mut(), area.x, area.y, area.width, "popup too small", base);
        return;
    }
    if matches!(app.tab().view, View::Detail { .. }) && app.fatal.is_none() {
        if app.tab().detail_pr().is_some() {
            draw_detail(frame, app, p);
            return;
        }
        app.tab_mut().view = View::List;
    }
    let (x, w) = (area.x, area.width);
    let multi = app.tabs.len() > 1;

    // Row 0: title · status (or the repo tabs), badge on the right.
    let title_style = base.add_modifier(Modifier::BOLD);
    let dim = Style::default().fg(p.overlay0).bg(p.panel_bg);
    let status = if app.tab().loading && app.tab().listing.is_some() {
        Some(format!(" · {} refreshing…", spinner(app)))
    } else {
        app.tab().cached_age.map(|age| format!(" · cached {age}s"))
    };
    let title_w = w.saturating_sub(BADGE_WIDTH + 1);
    if multi {
        let labels: Vec<&str> = app.tabs.iter().map(|t| t.label.as_str()).collect();
        let (line, scroll) =
            tab_bar(&labels, app.active, usize::from(title_w), app.tab_scroll, title_style, dim);
        app.tab_scroll = scroll;
        frame.buffer_mut().set_line(x, area.y, &line, title_w);
    } else {
        let mut title = vec![Span::styled("open PRs", title_style)];
        if let Some(repo) = &app.tab().repo_label {
            title.push(Span::styled(format!(" · {repo}"), title_style));
        }
        if let Some(status) = &status {
            title.push(Span::styled(status.clone(), dim));
        }
        frame.buffer_mut().set_line(x, area.y, &Line::from(title), title_w);
    }
    draw_badge(frame.buffer_mut(), area, if app.tab().filtering { " esc back " } else { " esc close " }, p);

    // Row 1: filter hint / live query / progress; with tabs, the active
    // repo's `owner/repo` and status on the right.
    let hy = area.y + 1;
    let mut left_w = w;
    if multi && app.busy.is_none() {
        let repo = app.tab().repo_label.clone().unwrap_or_else(|| app.tab().label.clone());
        let right = format!("{repo}{} ", status.unwrap_or_default());
        let rw = right.width() as u16;
        if rw + 12 < w {
            put(frame.buffer_mut(), x + w - rw, hy, rw, &right, dim);
            left_w = w - rw - 1;
        }
    }
    if let Some(busy) = &app.busy {
        put(
            frame.buffer_mut(),
            x,
            hy,
            w,
            &format!(" {} {busy}", spinner(app)),
            Style::default().fg(p.accent).bg(p.panel_bg),
        );
    } else if app.tab().filtering {
        let q = format!(" / {}", app.tab().query);
        put(frame.buffer_mut(), x, hy, left_w, &q, base);
        let cx = (x + q.width() as u16).min(x + left_w.max(1) - 1);
        frame.set_cursor_position(Position::new(cx, hy));
    } else if !app.tab().query.is_empty() {
        put(frame.buffer_mut(), x, hy, left_w, &format!(" / {}", app.tab().query), dim);
    } else {
        put(frame.buffer_mut(), x, hy, left_w, &truncate(HINT, usize::from(left_w)), dim);
    }

    // Body.
    let body = Rect::new(x, area.y + 3, w, area.height.saturating_sub(5));
    draw_body(frame.buffer_mut(), body, app, p);

    // Footer.
    let footer = if app.fatal.is_some() {
        FOOTER_ERROR
    } else if app.tab().load_failed() {
        if multi { FOOTER_ERROR_TABS } else { FOOTER_ERROR }
    } else if app.tab().filtering {
        FOOTER_FILTER
    } else if multi {
        FOOTER_TABS
    } else {
        FOOTER
    };
    put(frame.buffer_mut(), x, area.bottom() - 1, w, footer, dim);
}

const TAB_SEP: &str = " │ ";
const TAB_LEFT: &str = "‹ ";
const TAB_RIGHT: &str = " ›";

/// Index hint shown before a tab's label: `1 `–`9 `, none past nine.
fn tab_hint(i: usize) -> String {
    if i < 9 { format!("{} ", i + 1) } else { String::new() }
}

/// Last tab (exclusive) that fits in `width` when the bar starts at
/// `start`, reserving room for the `‹`/`›` markers. Always at least one.
fn tab_fit(widths: &[usize], start: usize, width: usize) -> usize {
    let mut used = if start > 0 { TAB_LEFT.width() } else { 0 };
    let mut end = start;
    while end < widths.len() {
        let add = widths[end] + if end > start { TAB_SEP.width() } else { 0 };
        let more = if end + 1 < widths.len() { TAB_RIGHT.width() } else { 0 };
        if used + add + more > width {
            break;
        }
        used += add;
        end += 1;
    }
    end.max(start + 1).min(widths.len())
}

/// First visible tab, given item `widths`: the previous `scroll`, moved
/// just enough to keep `active` visible, and pulled back left when the bar
/// has room again (e.g. after the popup grew).
pub fn tab_window(widths: &[usize], active: usize, width: usize, scroll: usize) -> (usize, usize) {
    if widths.is_empty() {
        return (0, 0);
    }
    let active = active.min(widths.len() - 1);
    let mut start = scroll.min(active);
    while tab_fit(widths, start, width) <= active {
        start += 1;
    }
    while start > 0 && tab_fit(widths, start - 1, width) == widths.len() {
        start -= 1;
    }
    (start, tab_fit(widths, start, width))
}

/// The tab bar line and the new tab scroll: active tab in `active_style`,
/// the rest and the `1`–`9` hints dimmed, `│` between, `‹ ›` when clipped.
pub fn tab_bar(
    labels: &[&str],
    active: usize,
    width: usize,
    scroll: usize,
    active_style: Style,
    dim: Style,
) -> (Line<'static>, usize) {
    let widths: Vec<usize> =
        labels.iter().enumerate().map(|(i, l)| tab_hint(i).width() + l.width()).collect();
    let (start, end) = tab_window(&widths, active, width, scroll);
    let mut spans = Vec::new();
    if start > 0 {
        spans.push(Span::styled(TAB_LEFT, dim));
    }
    let markers =
        if start > 0 { TAB_LEFT.width() } else { 0 } + if end < labels.len() { TAB_RIGHT.width() } else { 0 };
    for (i, label) in labels.iter().enumerate().take(end).skip(start) {
        if i > start {
            spans.push(Span::styled(TAB_SEP, dim));
        }
        let hint = tab_hint(i);
        // Only a lone tab wider than the bar gets cut.
        let room = width.saturating_sub(markers + hint.width());
        spans.push(Span::styled(hint, dim));
        spans.push(Span::styled(truncate(label, room), if i == active { active_style } else { dim }));
    }
    if end < labels.len() {
        spans.push(Span::styled(TAB_RIGHT, dim));
    }
    (Line::from(spans), start)
}

fn draw_badge(buf: &mut Buffer, area: Rect, badge: &str, p: &Palette) {
    let badge_style = Style::default().fg(p.contrast()).bg(p.accent).add_modifier(Modifier::BOLD);
    let badge_rect = Rect::new(area.right() - BADGE_WIDTH, area.y, BADGE_WIDTH, 1);
    buf.set_style(badge_rect, badge_style);
    let bw = badge.width() as u16;
    put(buf, badge_rect.x + (BADGE_WIDTH - bw) / 2, area.y, bw, badge, badge_style);
}

/// A failure shown above content that is still usable.
struct Banner<'a> {
    title: String,
    err: &'a ErrRow,
    /// Key that retries, when it does so right now.
    key: Option<&'static str>,
}

/// Draw `banners` at the top of `body` and return the area left below them.
/// Long reasons are cut to keep two content rows; the title row, which has
/// the retry key, stays.
fn draw_banners(buf: &mut Buffer, body: Rect, banners: &[Banner], p: &Palette) -> Rect {
    if banners.is_empty() {
        return body;
    }
    let bold = |fg| Style::default().fg(fg).bg(p.panel_bg).add_modifier(Modifier::BOLD);
    let mut budget = usize::from(body.height.saturating_sub(3));
    let mut y = body.y;
    for (i, b) in banners.iter().enumerate() {
        if i > 0 && body.bottom() - y <= 2 {
            break;
        }
        let mut title = vec![Span::styled(" ✗ ", bold(p.red)), Span::styled(b.title.clone(), bold(p.text))];
        if let Some(key) = b.key {
            title.push(Span::styled(format!("  [ {key} retry ]"), bold(p.accent)));
        }
        let mut lines = vec![Line::from(title)];
        lines.extend(reason_lines(b.err, usize::from(body.width), p));
        lines.truncate((budget / (banners.len() - i)).max(1));
        budget = budget.saturating_sub(lines.len());
        for line in lines {
            if y < body.bottom() {
                buf.set_line(body.x, y, &line, body.width);
                y += 1;
            }
        }
    }
    if body.bottom() - y > 2 {
        y += 1;
    }
    Rect::new(body.x, y, body.width, body.bottom() - y)
}

fn open_banner<'a>(open_error: Option<(u64, &'a ErrRow)>) -> Option<Banner<'a>> {
    open_error.map(|(n, err)| Banner { title: format!("couldn't open #{n}"), err, key: Some("enter") })
}

/// One yellow row per missing part of the listing. The reason is cut to fit;
/// rows that would leave fewer than two for the list are dropped.
fn draw_warnings(buf: &mut Buffer, body: Rect, warnings: &[Warning], can_retry: bool, p: &Palette) -> Rect {
    let shown = warnings.len().min(usize::from(body.height.saturating_sub(2)));
    if shown == 0 {
        return body;
    }
    let bold = |fg| Style::default().fg(fg).bg(p.panel_bg).add_modifier(Modifier::BOLD);
    let text = Style::default().fg(p.text).bg(p.panel_bg);
    let hint = if can_retry { "  [ r retry ]" } else { "" };
    let mut y = body.y;
    for w in &warnings[..shown] {
        let what = format!("couldn't load {}", w.what);
        let room = usize::from(body.width).saturating_sub(3 + what.width() + hint.width());
        let line = Line::from(vec![
            Span::styled(" ⚠ ", bold(p.yellow)),
            Span::styled(what, bold(p.yellow)),
            Span::styled(truncate(&format!(": {}", w.error.message), room), text),
            Span::styled(hint, bold(p.accent)),
        ]);
        buf.set_line(body.x, y, &line, body.width);
        y += 1;
    }
    if body.bottom() - y > 2 {
        y += 1;
    }
    Rect::new(body.x, y, body.width, body.bottom() - y)
}

fn draw_scrollbar(buf: &mut Buffer, area: Rect, total: usize, viewport: usize, scroll: usize, p: &Palette) {
    let track = Rect::new(area.right() - 1, area.y, 1, area.height);
    let (top, len) = thumb(total, viewport, scroll);
    for yy in 0..track.height {
        let in_thumb = (usize::from(yy)) >= top && (usize::from(yy)) < top + len;
        let fg = if in_thumb { p.overlay1 } else { p.overlay0 };
        buf[(track.x, track.y + yy)].set_symbol("▐").set_style(Style::default().fg(fg).bg(p.panel_bg));
    }
}

/// Why something failed and how to fix it, wrapped and indented under a title.
fn reason_lines(e: &ErrRow, width: usize, p: &Palette) -> Vec<Line<'static>> {
    let st = |fg| Style::default().fg(fg).bg(p.panel_bg);
    let mut text = vec![Line::styled(format!("   {}", e.message), st(p.text))];
    if let Some(detail) = &e.detail {
        text.push(Line::styled(format!("   {detail}"), st(p.overlay1)));
    }
    if let Some(fix) = &e.fix {
        text.push(Line::from(vec![
            Span::styled("   fix: ", st(p.overlay0)),
            Span::styled(fix.clone(), st(p.accent).add_modifier(Modifier::BOLD)),
        ]));
    }
    text.into_iter().flat_map(|l| wrap_line(l, width, 3)).collect()
}

/// A failure that leaves nothing else to show: what failed, why, the fix and
/// the retry key. When space is short the text is cut, never the retry key.
fn draw_error_panel(buf: &mut Buffer, body: Rect, title: &str, e: &ErrRow, p: &Palette) {
    let bold = |fg| Style::default().fg(fg).bg(p.panel_bg).add_modifier(Modifier::BOLD);
    let title = vec![Span::styled(" ✗ ", bold(p.red)), Span::styled(title.to_string(), bold(p.text))];
    let width = usize::from(body.width);
    let height = usize::from(body.height);
    let mut lines = wrap_line(Line::from(title), width, 3);
    lines.extend(reason_lines(e, width, p));
    lines.truncate(height.saturating_sub(1));
    if lines.len() + 2 <= height {
        lines.push(Line::default());
    }
    lines.push(Line::styled("   [ r retry ]", bold(p.accent)));
    for (y, line) in (body.y..body.bottom()).zip(&lines) {
        buf.set_line(body.x, y, line, body.width);
    }
}

fn draw_body(buf: &mut Buffer, body: Rect, app: &mut App, p: &Palette) {
    let bg = p.panel_bg;
    if let Some(e) = &app.fatal {
        draw_error_panel(buf, body, "couldn't start", e, p);
        return;
    }
    if let Some(e) = app.tab().load_error.as_ref().filter(|_| app.tab().load_failed()) {
        draw_error_panel(buf, body, "couldn't load open PRs", e, p);
        return;
    }
    if app.tab().listing.is_none() {
        let s = Style::default().fg(p.overlay1).bg(bg);
        draw_centered(buf, body, &format!("{} loading open PRs…", spinner(app)), s);
        return;
    }

    let tab = app.tab();
    let refresh = tab.banner.as_ref().map(|err| Banner {
        title: "couldn't refresh".into(),
        err,
        key: (!tab.filtering).then_some("r"), // `r` is text while filtering
    });
    let banners: Vec<Banner> = refresh.into_iter().chain(open_banner(tab.open_error())).collect();
    let area = draw_banners(buf, body, &banners, p);
    let warnings = tab.listing.as_ref().map_or(&[][..], |l| &l.warnings);
    let area = draw_warnings(buf, area, warnings, !tab.filtering && !tab.loading, p);
    if area.height == 0 {
        return;
    }

    let rows = app.tab().rows();
    if rows.is_empty() {
        let msg = if app.tab().listing.as_ref().is_some_and(|l| l.prs.is_empty()) {
            " no open PRs".to_string()
        } else {
            format!(" no PRs match '{}'", app.tab().query)
        };
        put(buf, area.x, area.y, area.width, &msg, Style::default().fg(p.overlay1).bg(bg));
        return;
    }

    let viewport = usize::from(area.height);
    let needs_bar = rows.len() > viewport;
    let text_w = if needs_bar { area.width - 1 } else { area.width };
    app.tab_mut().ensure_visible(viewport);
    let selected = app.tab().selected_pr();
    let app = &*app;
    let Some(listing) = app.tab().listing.as_ref() else { return };
    let num_w = rows
        .iter()
        .filter_map(|r| {
            if let Row::Pr(i) = r { Some(listing.prs[*i].number.to_string().len() + 1) } else { None }
        })
        .max()
        .unwrap_or(2);

    for (line_no, row) in rows.iter().enumerate().skip(app.tab().scroll).take(viewport) {
        let y = area.y + (line_no - app.tab().scroll) as u16;
        match row {
            Row::Blank => {}
            Row::Header(g) => {
                let s = Style::default().fg(p.accent).bg(bg).add_modifier(Modifier::BOLD);
                put(buf, area.x, y, text_w, &format!(" {}", g.label()), s);
            }
            Row::Pr(i) => {
                let pr = &listing.prs[*i];
                let is_sel = selected == Some(*i);
                let line = pr_line(
                    pr,
                    num_w,
                    app.tab().worktree_prs.contains(&pr.number),
                    usize::from(text_w),
                    p,
                    is_sel,
                );
                if is_sel {
                    buf.set_style(Rect::new(area.x, y, text_w, 1), sel_style(p));
                }
                buf.set_line(area.x, y, &line, text_w);
            }
        }
    }

    if needs_bar {
        draw_scrollbar(buf, area, rows.len(), viewport, app.tab().scroll, p);
    }
}

fn sel_style(p: &Palette) -> Style {
    Style::default().fg(p.contrast()).bg(p.accent).add_modifier(Modifier::BOLD)
}

/// Scrollbar thumb `(top, len)` in track cells.
pub fn thumb(total: usize, viewport: usize, scroll: usize) -> (usize, usize) {
    if total <= viewport || viewport == 0 {
        return (0, viewport);
    }
    let len = (viewport * viewport / total).max(1);
    let max_scroll = total - viewport;
    let top = (scroll.min(max_scroll) * (viewport - len) + max_scroll / 2) / max_scroll;
    (top, len)
}

pub fn ci_marker(ci: Ci) -> Option<&'static str> {
    match ci {
        Ci::Pass => Some("[CI ✓]"),
        Ci::Fail => Some("[CI ✗]"),
        Ci::Pending => Some("[CI …]"),
        Ci::None => None,
    }
}

/// ` #123 ● title  author · branch [draft] [CI ✓]`, fitted to `width`.
/// Markers that do not fit are dropped; author/branch are cut first.
pub fn pr_line(
    pr: &crate::model::Pr,
    num_w: usize,
    has_worktree: bool,
    width: usize,
    p: &Palette,
    selected: bool,
) -> Line<'static> {
    let bg = if selected { p.accent } else { p.panel_bg };
    let st = |fg| {
        if selected { sel_style(p) } else { Style::default().fg(fg).bg(bg) }
    };
    let num = format!(" {:<num_w$} ", format!("#{}", pr.number));
    let mark = if has_worktree { format!("{WORKTREE_MARK} ") } else { "  ".into() };
    let mut markers: Vec<(String, Style)> = Vec::new();
    if pr.is_draft {
        markers.push((" [draft]".into(), st(p.overlay0)));
    }
    if let Some(m) = ci_marker(pr.ci) {
        let fg = match pr.ci {
            Ci::Pass => p.green,
            Ci::Fail => p.red,
            _ => p.yellow,
        };
        markers.push((format!(" {m}"), st(fg)));
    }
    let meta = format!("  {} · {}", pr.author, pr.head_branch);
    let markers_w: usize = markers.iter().map(|(s, _)| s.width()).sum();
    let avail = width.saturating_sub(num.width() + mark.width());
    let title_w = pr.title.width();
    let tail_w = meta.width() + markers_w;
    // The title keeps up to 60% of the row before author/branch are cut.
    let title_room = title_w.min(avail.saturating_sub(tail_w).max(avail * 3 / 5));
    let title = truncate(&pr.title, title_room.max(1));
    let mut rest = avail.saturating_sub(title.width());

    let mut spans = vec![
        Span::styled(num, if selected { sel_style(p) } else { st(p.accent).add_modifier(Modifier::BOLD) }),
        Span::styled(mark, st(p.green)),
        Span::styled(title, if selected { sel_style(p) } else { st(p.text) }),
    ];
    let meta_fit = truncate(&meta, rest.saturating_sub(markers_w));
    rest = rest.saturating_sub(meta_fit.width());
    spans.push(Span::styled(meta_fit, st(p.overlay0)));
    for (text, style) in markers {
        if text.width() <= rest {
            rest -= text.width();
            spans.push(Span::styled(text, style));
        }
    }
    Line::from(spans)
}

// ---------------------------------------------------------------------------
// Detail (preview) view

fn draw_detail(frame: &mut Frame, app: &mut App, p: &Palette) {
    let area = frame.area();
    let (x, w) = (area.x, area.width);
    let (Some(idx), View::Detail { number, scroll }) = (app.tab().detail_pr(), app.tab().view) else {
        return;
    };
    let Some(pr) = app.tab().listing.as_ref().map(|l| l.prs[idx].clone()) else { return };
    let base = Style::default().fg(p.text).bg(p.panel_bg);
    let dim = Style::default().fg(p.overlay0).bg(p.panel_bg);
    let loading = app.tab().details_loading.contains(&number);
    let details = app.tab().details.get(&number);

    // Row 0: `#123 title`, fetch status, badge.
    let title_style = base.add_modifier(Modifier::BOLD);
    let title_w = w.saturating_sub(BADGE_WIDTH + 1);
    let num = format!("#{}", pr.number);
    let room = usize::from(title_w).saturating_sub(num.width());
    let mut status = String::new();
    if loading && details.is_some() {
        status = format!(" · {} refreshing…", spinner(app));
        if status.width() > room {
            status = format!(" · {}", spinner(app));
        }
    }
    // Only the title is cut, so the number and the refresh status stay visible.
    let title = truncate(&pr.title, room.saturating_sub(status.width() + 1));
    let title = if title.is_empty() { num } else { format!("{num} {title}") };
    let title = Line::from(vec![Span::styled(title, title_style), Span::styled(status, dim)]);
    frame.buffer_mut().set_line(x, area.y, &title, title_w);
    draw_badge(frame.buffer_mut(), area, " esc back ", p);

    // Row 1: progress of an Enter, otherwise the PR's URL (author and
    // branches are the first body row).
    let hy = area.y + 1;
    if let Some(busy) = &app.busy {
        let s = Style::default().fg(p.accent).bg(p.panel_bg);
        put(frame.buffer_mut(), x, hy, w, &format!(" {} {busy}", spinner(app)), s);
    } else if !pr.url.is_empty() {
        put(frame.buffer_mut(), x, hy, w, &format!(" {}", pr.url), dim);
    } else {
        put(frame.buffer_mut(), x, hy, w, &format!(" {} · {}", pr.author, pr.head_branch), dim);
    }

    // Body, pre-wrapped so scrolling counts real rows.
    let body = Rect::new(x, area.y + 3, w, area.height.saturating_sub(5));
    let banner = open_banner(app.tab().open_error());
    let body = draw_banners(frame.buffer_mut(), body, banner.as_slice(), p);
    if loading && details.is_none() {
        let s = Style::default().fg(p.overlay1).bg(p.panel_bg);
        draw_centered(frame.buffer_mut(), body, &format!("{} loading #{number}…", spinner(app)), s);
    } else if body.height > 0 {
        let viewport = usize::from(body.height);
        let mut lines = detail_lines(number, details, loading, usize::from(body.width), p);
        let needs_bar = lines.len() > viewport;
        if needs_bar {
            lines = detail_lines(number, details, loading, usize::from(body.width - 1), p);
        }
        let text_w = if needs_bar { body.width - 1 } else { body.width };
        let scroll = scroll.min(lines.len().saturating_sub(viewport));
        app.tab_mut().view = View::Detail { number, scroll };
        let buf = frame.buffer_mut();
        for (row, line) in lines.iter().skip(scroll).take(viewport).enumerate() {
            buf.set_line(body.x, body.y + row as u16, line, text_w);
        }
        if needs_bar {
            draw_scrollbar(buf, body, lines.len(), viewport, scroll, p);
        }
    }

    put(frame.buffer_mut(), x, area.bottom() - 1, w, FOOTER_DETAIL, dim);
}

/// `2026-03-24T04:06:10Z` → `2026-03-24`.
fn date(ts: &str) -> &str {
    ts.get(..10).unwrap_or(ts)
}

fn check_symbol(ci: Ci, p: &Palette) -> (&'static str, ratatui::style::Color) {
    match ci {
        Ci::Pass => ("✓", p.green),
        Ci::Fail => ("✗", p.red),
        Ci::Pending => ("…", p.yellow),
        Ci::None => ("–", p.overlay0),
    }
}

/// Every row of the preview body, wrapped to `width`: meta, description,
/// checks and comments. A section that failed shows its error; an error
/// with the meta one's cause (one failed call, or several failing for the
/// same reason in different words) is shown once.
pub fn detail_lines(
    number: u64,
    details: Option<&PrDetails>,
    loading: bool,
    width: usize,
    p: &Palette,
) -> Vec<Line<'static>> {
    let bg = p.panel_bg;
    let st = |fg| Style::default().fg(fg).bg(bg);
    let Some(d) = details else {
        return vec![Line::styled(" no details", st(p.overlay1))];
    };
    let mut out: Vec<Line<'static>> = Vec::new();
    let push = |line: Line<'static>, indent: usize, out: &mut Vec<Line<'static>>| {
        out.extend(wrap_line(line, width, indent));
    };
    let push_raw = |line: Line<'static>, out: &mut Vec<Line<'static>>| out.extend(wrap_line(line, width, 1));
    let header = |text: String| {
        Line::from(Span::styled(format!(" {text}"), st(p.accent).add_modifier(Modifier::BOLD)))
    };
    // Every failed section is refetched by the same key, so only the first
    // one names it, and not while that fetch is running.
    let mut hint = !loading;
    let mut push_err = |what: &str, e: &ProviderError, out: &mut Vec<Line<'static>>| {
        let bold = |fg| st(fg).add_modifier(Modifier::BOLD);
        let mut title = vec![
            Span::styled(" ✗ ", bold(p.red)),
            Span::styled(format!("couldn't load {what}"), bold(p.text)),
        ];
        if std::mem::take(&mut hint) {
            title.push(Span::styled("  [ r retry ]", bold(p.accent)));
        }
        out.extend(wrap_line(Line::from(title), width, 3));
        out.extend(reason_lines(&e.clone().into(), width, p));
    };
    let meta_err = d.meta.as_ref().err();
    let dup = |e: &ProviderError| meta_err.is_some_and(|m| (&m.message, &m.fix) == (&e.message, &e.fix));

    // Meta.
    match &d.meta {
        Ok(m) => {
            for line in meta_lines(m, p) {
                push(line, META_KEY_W, &mut out);
            }
        }
        Err(e) => push_err(&format!("#{number}"), e, &mut out),
    }

    // Description.
    if let Ok(m) = &d.meta {
        out.push(Line::default());
        push_raw(header("description".into()), &mut out);
        let md = md_lite(&m.body);
        if md.is_empty() {
            push(Line::styled(" no description", st(p.overlay0)), 1, &mut out);
        }
        for (kind, text) in md {
            let (line, indent) = match kind {
                MdKind::Text => (Line::from(Span::styled(format!(" {text}"), st(p.text))), 1),
                MdKind::Heading => {
                    (Line::from(Span::styled(format!(" {text}"), st(p.text).add_modifier(Modifier::BOLD))), 1)
                }
                MdKind::Code => (Line::from(Span::styled(format!("   {text}"), st(p.overlay1))), 3),
            };
            push(line, indent, &mut out);
        }
    }

    // Checks.
    match &d.checks {
        Err(e) if dup(e) => {}
        Err(e) => {
            out.push(Line::default());
            push_raw(header("checks".into()), &mut out);
            push_err("checks", e, &mut out);
        }
        Ok(checks) => {
            out.push(Line::default());
            let plus = if checks.more_unknown { "+" } else { "" };
            push_raw(header(format!("checks ({}{plus})", checks.items.len())), &mut out);
            if checks.items.is_empty() {
                push(Line::styled(" no checks reported", st(p.overlay0)), 1, &mut out);
            }
            for c in &checks.items {
                let (sym, color) = check_symbol(c.ci, p);
                let mut spans =
                    vec![Span::styled(format!(" {sym} "), st(color).add_modifier(Modifier::BOLD))];
                if let Some(g) = &c.group {
                    spans.push(Span::styled(format!("{g} / "), st(p.overlay0)));
                }
                spans.push(Span::styled(c.name.clone(), st(p.text)));
                spans.push(Span::styled(format!("  {}", c.label), st(p.overlay0)));
                push(Line::from(spans), 3, &mut out);
            }
        }
    }

    // Comments.
    match &d.comments {
        Err(e) if dup(e) => {}
        Err(e) => {
            out.push(Line::default());
            push_raw(header("comments".into()), &mut out);
            push_err("comments", e, &mut out);
        }
        Ok(c) => {
            out.push(Line::default());
            comment_lines(c, p, &mut |line, indent| push(line, indent, &mut out), &header);
        }
    }
    out
}

const META_KEY_W: usize = 10;

fn meta_lines(m: &PrMeta, p: &Palette) -> Vec<Line<'static>> {
    let bg = p.panel_bg;
    let st = |fg| Style::default().fg(fg).bg(bg);
    let key = |k: &str| Span::styled(format!(" {k:<w$}", w = META_KEY_W - 1), st(p.overlay0));
    let sep = || Span::styled(" · ", st(p.overlay0));
    let mut lines = Vec::new();

    let mut row = vec![
        key("author"),
        Span::styled(m.author.clone(), st(p.text).add_modifier(Modifier::BOLD)),
        sep(),
        Span::styled(format!("{} → {}", m.head_branch, m.base_branch), st(p.text)),
    ];
    if m.is_draft {
        row.push(sep());
        row.push(Span::styled("draft", st(p.yellow)));
    }
    lines.push(Line::from(row));

    if m.review_decision.is_some() || !m.reviewers.is_empty() {
        let mut row = vec![key("review")];
        if let Some(dec) = &m.review_decision {
            let color = match dec.as_str() {
                "approved" => p.green,
                "changes requested" => p.red,
                _ => p.yellow,
            };
            row.push(Span::styled(dec.clone(), st(color).add_modifier(Modifier::BOLD)));
            if !m.reviewers.is_empty() {
                row.push(sep());
            }
        }
        for (i, r) in m.reviewers.iter().enumerate() {
            if i > 0 {
                row.push(Span::styled(", ", st(p.overlay0)));
            }
            row.push(Span::styled(r.login.clone(), st(p.text)));
            if let Some(state) = &r.state {
                let color = match state.as_str() {
                    "approved" => p.green,
                    "changes requested" => p.red,
                    _ => p.overlay0,
                };
                row.push(Span::styled(format!(" ({state})"), st(color)));
            }
        }
        lines.push(Line::from(row));
    }

    if !m.labels.is_empty() {
        let mut row = vec![key("labels")];
        for (i, l) in m.labels.iter().enumerate() {
            if i > 0 {
                row.push(Span::styled(" ", st(p.text)));
            }
            row.push(Span::styled(format!("[{l}]"), st(p.teal)));
        }
        lines.push(Line::from(row));
    }

    let mut size = Vec::new();
    if let Some(a) = m.additions {
        size.push(Span::styled(format!("+{a}"), st(p.green)));
    }
    if let Some(d) = m.deletions {
        if !size.is_empty() {
            size.push(Span::styled(" ", st(p.text)));
        }
        size.push(Span::styled(format!("−{d}"), st(p.red)));
    }
    if let Some(f) = &m.changed_files {
        if !size.is_empty() {
            size.push(sep());
        }
        let noun = if f == "1" { "file" } else { "files" };
        size.push(Span::styled(format!("{f} {noun}"), st(p.text)));
    }
    if !size.is_empty() {
        let mut row = vec![key("size")];
        row.extend(size);
        lines.push(Line::from(row));
    }

    let mut dates = Vec::new();
    if !m.created_at.is_empty() {
        dates.push(format!("created {}", date(&m.created_at)));
    }
    if !m.updated_at.is_empty() {
        dates.push(format!("updated {}", date(&m.updated_at)));
    }
    if !dates.is_empty() {
        lines.push(Line::from(vec![key("dates"), Span::styled(dates.join(" · "), st(p.text))]));
    }
    lines
}

fn comment_lines(
    c: &Comments,
    p: &Palette,
    push: &mut dyn FnMut(Line<'static>, usize),
    header: &dyn Fn(String) -> Line<'static>,
) {
    let st = |fg| Style::default().fg(fg).bg(p.panel_bg);
    let plus = if c.more_unknown { "+" } else { "" };
    push(header(format!("comments ({}{plus})", c.earlier + c.items.len())), 1);
    if c.earlier > 0 {
        let noun = if c.earlier == 1 && !c.more_unknown { "comment" } else { "comments" };
        push(Line::styled(format!(" … {}{plus} earlier {noun}", c.earlier), st(p.overlay0)), 3);
    }
    if c.items.is_empty() {
        push(Line::styled(" no comments", st(p.overlay0)), 1);
    }
    for (i, comment) in c.items.iter().enumerate() {
        if i > 0 {
            push(Line::default(), 0);
        }
        push(
            Line::from(vec![
                Span::styled(format!(" {}", comment.author), st(p.text).add_modifier(Modifier::BOLD)),
                Span::styled(format!(" · {}", date(&comment.created_at)), st(p.overlay0)),
            ]),
            3,
        );
        for (kind, text) in md_lite(&comment.body) {
            let style = match kind {
                MdKind::Text => st(p.text),
                MdKind::Heading => st(p.text).add_modifier(Modifier::BOLD),
                MdKind::Code => st(p.overlay1),
            };
            let pad = if kind == MdKind::Code { "     " } else { "   " };
            push(Line::from(Span::styled(format!("{pad}{text}"), style)), pad.len());
        }
    }
}

// ---------------------------------------------------------------------------
// Wrapping

/// Word-wrap a styled line to `width` columns, keeping span styles.
/// Continuation rows start with `indent` spaces; words wider than a row are
/// broken by character. Width-aware (CJK counts 2).
pub fn wrap_line(line: Line<'static>, width: usize, indent: usize) -> Vec<Line<'static>> {
    let width = width.max(1);
    let indent = if indent * 2 >= width { 0 } else { indent };
    if line.width() <= width {
        return vec![line];
    }
    // Split every span into whitespace / non-whitespace chunks.
    let mut chunks: Vec<(String, Style, bool)> = Vec::new();
    for span in &line.spans {
        let mut cur = String::new();
        let mut cur_ws = None;
        for ch in span.content.chars() {
            let ws = ch.is_whitespace();
            if cur_ws.is_some_and(|w| w != ws) {
                chunks.push((std::mem::take(&mut cur), span.style, cur_ws.unwrap()));
            }
            cur.push(ch);
            cur_ws = Some(ws);
        }
        if let Some(ws) = cur_ws {
            chunks.push((cur, span.style, ws));
        }
    }
    let pad_style = line.spans.first().map(|s| s.style).unwrap_or_default();
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut row: Vec<Span<'static>> = Vec::new();
    let mut used = 0;
    let new_row = |row: &mut Vec<Span<'static>>, used: &mut usize, out: &mut Vec<Line<'static>>| {
        while row.last().is_some_and(|s| s.content.trim().is_empty()) && row.len() > 1 {
            row.pop();
        }
        out.push(Line::from(std::mem::take(row)));
        if indent > 0 {
            row.push(Span::styled(" ".repeat(indent), pad_style));
        }
        *used = indent;
    };
    for (text, style, ws) in chunks {
        let cw = text.width();
        if ws && used == indent && !out.is_empty() {
            continue; // no leading blanks on a wrapped row
        }
        if used + cw <= width {
            row.push(Span::styled(text, style));
            used += cw;
            continue;
        }
        if ws {
            new_row(&mut row, &mut used, &mut out);
            continue;
        }
        if cw <= width - indent && used > indent {
            new_row(&mut row, &mut used, &mut out);
            row.push(Span::styled(text, style));
            used += cw;
            continue;
        }
        // Hard-break a word longer than a row.
        let mut piece = String::new();
        for ch in text.chars() {
            let w = ch.width().unwrap_or(0);
            if used + w > width && (used > indent || !piece.is_empty()) {
                row.push(Span::styled(std::mem::take(&mut piece), style));
                new_row(&mut row, &mut used, &mut out);
            }
            piece.push(ch);
            used += w;
        }
        if !piece.is_empty() {
            row.push(Span::styled(piece, style));
        }
    }
    if row.iter().any(|s| !s.content.trim().is_empty()) || out.is_empty() {
        out.push(Line::from(row));
    }
    out
}

/// Plain-text wrap, for tests and callers without styles.
pub fn wrap_width(s: &str, width: usize) -> Vec<String> {
    wrap_line(Line::raw(s.to_string()), width, 0)
        .into_iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>().trim_end().to_string())
        .collect()
}

// ---------------------------------------------------------------------------
// Markdown-lite

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MdKind {
    Text,
    Heading,
    Code,
}

/// Light markdown cleanup for terminal display, no markdown crate:
/// HTML comments (PR templates) stripped outside code, `<details>` /
/// `<summary>` tags dropped, headings marked, code fences removed with their
/// contents marked verbatim, task checkboxes as ☐ / ☑, runs of blank lines
/// collapsed.
pub fn md_lite(body: &str) -> Vec<(MdKind, String)> {
    let text = body.replace("\r\n", "\n").replace('\r', "\n");
    let is_fence = |s: &str| {
        let t = s.trim();
        t.starts_with("```") || t.starts_with("~~~")
    };
    let mut out: Vec<(MdKind, String)> = Vec::new();
    let mut in_code = false;
    let mut in_comment = false;
    for raw in text.lines() {
        let mut rest = raw;
        if in_comment {
            // A comment hides everything up to `-->`, fences included.
            // `in_comment` is re-set from the rest of the line below.
            let Some(end) = raw.find("-->") else { continue };
            rest = &raw[end + 3..];
        } else if in_code {
            if is_fence(raw) {
                in_code = false;
            } else {
                out.push((MdKind::Code, raw.trim_end().to_string()));
            }
            continue;
        }
        let (stripped, open) = strip_html_comments(rest);
        in_comment = open;
        if is_fence(&stripped) {
            in_code = true;
            continue;
        }
        let (line, had_tag) = drop_details_tags(&stripped);
        if had_tag && line.trim().is_empty() {
            continue;
        }
        let line = line.trim_end();
        if let Some(h) = heading(line) {
            out.push((MdKind::Heading, h.to_string()));
        } else {
            out.push((MdKind::Text, checkbox(line)));
        }
    }
    // Collapse blank runs and trim the ends.
    let blank = |(k, t): &(MdKind, String)| *k != MdKind::Code && t.trim().is_empty();
    let mut collapsed: Vec<(MdKind, String)> = Vec::new();
    for item in out {
        if blank(&item) && collapsed.last().is_none_or(blank) {
            continue;
        }
        collapsed.push(item);
    }
    while collapsed.last().is_some_and(blank) {
        collapsed.pop();
    }
    collapsed
}

/// Remove `<!-- … -->` from one line. Reports whether a comment is still
/// open at the end of the line (it continues on the next ones).
fn strip_html_comments(line: &str) -> (String, bool) {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        match rest[start + 4..].find("-->") {
            Some(end) => rest = &rest[start + 4 + end + 3..],
            None => return (out, true),
        }
    }
    out.push_str(rest);
    (out, false)
}

/// Remove `<details …>`, `</details>`, `<summary>` and `</summary>` tags,
/// keeping the text between them. Reports whether a tag was removed.
fn drop_details_tags(line: &str) -> (String, bool) {
    const TAGS: [&str; 4] = ["<details", "</details", "<summary", "</summary"];
    let mut out = String::with_capacity(line.len());
    let mut had = false;
    let mut i = 0;
    while i < line.len() {
        let rest = &line[i..];
        let lower = rest.get(..10.min(rest.len())).unwrap_or(rest).to_ascii_lowercase();
        let tag = TAGS.iter().find(|t| {
            lower.starts_with(**t)
                && matches!(rest.as_bytes().get(t.len()), Some(b'>') | Some(b' ') | Some(b'\t'))
        });
        if let (Some(_), Some(close)) = (tag, rest.find('>')) {
            had = true;
            i += close + 1;
            continue;
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    (out, had)
}

/// `## Title` → `Title`. `#12` (an issue ref) is not a heading.
fn heading(line: &str) -> Option<&str> {
    let t = line.trim_start();
    let hashes = t.bytes().take_while(|b| *b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &t[hashes..];
    if rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t') {
        Some(rest.trim().trim_end_matches('#').trim_end())
    } else {
        None
    }
}

/// `- [ ] x` → `☐ x`, `* [x] y` → `☑ y`, keeping the indent.
fn checkbox(line: &str) -> String {
    let body = line.trim_start();
    let indent = &line[..line.len() - body.len()];
    for bullet in ["- ", "* ", "+ "] {
        if let Some(rest) = body.strip_prefix(bullet) {
            let (mark, tail) = match rest.get(..3) {
                Some("[ ]") => ("☐", &rest[3..]),
                Some("[x]") | Some("[X]") => ("☑", &rest[3..]),
                _ => continue,
            };
            return format!("{indent}{mark}{tail}");
        }
    }
    line.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_is_width_aware() {
        assert_eq!(truncate("hello", 5), "hello");
        assert_eq!(truncate("hello world", 6), "hello…");
        assert_eq!(truncate("日本語テキスト", 5), "日本…");
    }

    fn line_text(line: &Line) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn short_title_survives_long_branch() {
        let pr = crate::model::Pr {
            number: 38,
            title: "chore(main): release 1.0.2".into(),
            author: "app/github-actions".into(),
            head_branch: "release-please--branches--main--components--herdr-nvim".into(),
            is_fork: false,
            is_draft: true,
            ci: Ci::Pass,
            review_requested: false,
            url: String::new(),
        };
        let p = Palette::catppuccin();
        let text = line_text(&pr_line(&pr, 3, true, 80, &p, false));
        assert!(
            text.starts_with(" #38 ● chore(main): release 1.0.2  app/github-actions · release-"),
            "{text}"
        );
        assert!(text.ends_with(" [draft] [CI ✓]"), "{text}");
        assert!(text.width() <= 80, "{}", text.width());
        let narrow = line_text(&pr_line(&pr, 3, false, 30, &p, false));
        assert!(narrow.width() <= 30, "{narrow}");
        assert!(narrow.contains("chore"), "{narrow}");
    }

    fn bar(labels: &[&str], active: usize, width: usize, scroll: usize) -> (String, usize) {
        let (line, scroll) = tab_bar(labels, active, width, scroll, Style::default(), Style::default());
        let text = line_text(&line);
        assert!(text.width() <= width, "{text:?} wider than {width}");
        (text, scroll)
    }

    const REPOS: [&str; 4] = ["api", "web-app", "docs", "infra"];

    #[test]
    fn tab_bar_fits_without_markers() {
        assert_eq!(bar(&REPOS, 2, 80, 0), ("1 api │ 2 web-app │ 3 docs │ 4 infra".into(), 0));
    }

    #[test]
    fn tab_bar_scrolls_to_keep_the_active_tab_visible() {
        // Every item is 5-9 wide; 20 columns hold two with a marker.
        let (text, scroll) = bar(&REPOS, 0, 20, 0);
        assert_eq!(text, "1 api │ 2 web-app ›");
        assert_eq!(scroll, 0);
        let (text, scroll) = bar(&REPOS, 3, 20, scroll);
        assert_eq!(text, "‹ 3 docs │ 4 infra");
        assert_eq!(scroll, 2);
        // Moving back left inside the window doesn't scroll…
        assert_eq!(bar(&REPOS, 2, 20, scroll).1, 2);
        // …past its left edge does, by just enough.
        let (text, scroll) = bar(&REPOS, 1, 20, scroll);
        assert_eq!((text.as_str(), scroll), ("‹ 2 web-app ›", 1));
        // Once the popup is wide enough again, the bar starts at the first tab.
        assert_eq!(bar(&REPOS, 3, 80, 3).1, 0);
    }

    #[test]
    fn tab_bar_cuts_a_lone_tab_wider_than_the_bar() {
        let (text, _) = bar(&["a-very-long-repository-name", "b"], 0, 16, 0);
        assert_eq!(text, "1 a-very-long… ›");
        assert_eq!(bar(&["x"; 12], 11, 40, 0).0.split(" │ ").last(), Some("x"), "no hint past 9");
    }

    fn render(app: &mut App, width: u16) -> Vec<String> {
        render_size(app, width, 10)
    }

    fn render_size(app: &mut App, width: u16, height: u16) -> Vec<String> {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        term.draw(|f| draw(f, app, &Palette::catppuccin())).unwrap();
        let buf = term.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect())
            .collect()
    }

    fn loaded_tab(label: &str, repo: &str) -> crate::app::Tab {
        let mut t = crate::app::Tab::new(label, std::path::PathBuf::from("/r"));
        t.repo_label = Some(repo.into());
        t.set_listing(
            crate::model::Listing { viewer: "me".into(), prs: Vec::new(), warnings: vec![] },
            Some(5),
        );
        t
    }

    #[test]
    fn one_repo_keeps_the_old_title_and_footer() {
        let mut app = App::new();
        app.set_tabs(vec![loaded_tab("web", "acme/web")], 0);
        let rows = render(&mut app, 100);
        assert!(rows[0].starts_with("open PRs · acme/web · cached 5s"), "{}", rows[0]);
        assert_eq!(rows[1].trim_end(), HINT);
        assert_eq!(rows[9].trim_end(), FOOTER);
    }

    #[test]
    fn several_repos_show_tabs_and_the_active_repo_on_the_hint_row() {
        let mut app = App::new();
        app.set_tabs(vec![loaded_tab("api", "acme/api"), loaded_tab("web", "acme/web")], 1);
        let rows = render(&mut app, 100);
        assert!(rows[0].starts_with("1 api │ 2 web "), "{}", rows[0]);
        assert!(rows[0].contains("esc close"), "{}", rows[0]);
        assert!(rows[1].starts_with(HINT), "{}", rows[1]);
        assert!(rows[1].ends_with("acme/web · cached 5s "), "{}", rows[1]);
        assert_eq!(rows[9].trim_end(), FOOTER_TABS);
    }

    #[test]
    fn tabbed_footer_is_no_wider_than_the_plain_one() {
        assert!(FOOTER_TABS.width() <= FOOTER.width(), "{} > {}", FOOTER_TABS.width(), FOOTER.width());
    }

    // --- Spinner -----------------------------------------------------------

    fn spins(rows: &[String]) -> bool {
        rows.iter().any(|r| SPINNER.iter().any(|s| r.contains(s)))
    }

    /// One tab listing PR #42 with a title of `title_len` characters.
    fn app_with_pr(title_len: usize) -> App {
        let pr = crate::model::Pr {
            number: 42,
            title: "t".repeat(title_len),
            author: "alice".into(),
            head_branch: "feat/x".into(),
            is_fork: false,
            is_draft: false,
            ci: Ci::None,
            review_requested: false,
            url: String::new(),
        };
        let mut tab = loaded_tab("web", "acme/web");
        tab.set_listing(crate::model::Listing { viewer: "me".into(), prs: vec![pr], warnings: vec![] }, None);
        let mut app = App::new();
        app.set_tabs(vec![tab], 0);
        app
    }

    /// The same, with #42's preview open and being fetched.
    fn app_loading_preview(title_len: usize) -> App {
        let mut app = app_with_pr(title_len);
        app.tab_mut().view = View::Detail { number: 42, scroll: 0 };
        app.tab_mut().details_loading.insert(42);
        app
    }

    fn failed_details() -> PrDetails {
        PrDetails::failed(ProviderError::new("boom", None))
    }

    #[test]
    fn first_loads_show_a_centered_spinner() {
        // 40x10: the body is rows 3-7, so its middle is row 5.
        let rows = render(&mut App::new(), 40);
        assert_eq!(rows[5], format!("{:^40}", "⠋ loading open PRs…"));
        assert_eq!(rows.iter().filter(|r| r.contains("loading")).count(), 1, "{rows:#?}");

        let rows = render(&mut app_loading_preview(5), 40);
        assert_eq!(rows[5], format!("{:^40}", "⠋ loading #42…"));
        assert_eq!(rows.iter().filter(|r| r.contains("loading")).count(), 1, "{rows:#?}");
    }

    #[test]
    fn refreshes_and_opening_show_an_inline_spinner() {
        let mut app = app_with_pr(5);
        app.tab_mut().loading = true;
        let rows = render(&mut app, 80);
        assert!(rows[0].starts_with("open PRs · acme/web · ⠋ refreshing…"), "{}", rows[0]);
        assert!(rows.iter().any(|r| r.contains("#42")), "the list stays: {rows:#?}");

        // With several repos the status sits on the hint row.
        app.set_tabs(vec![loaded_tab("api", "acme/api"), loaded_tab("web", "acme/web")], 0);
        app.tab_mut().loading = true;
        let rows = render(&mut app, 100);
        assert!(rows[1].ends_with("acme/api · ⠋ refreshing… "), "{}", rows[1]);

        // A long PR title doesn't push the preview's status off the row.
        for (len, title) in [(5, "#42 ttttt · ⠋ refreshing…"), (200, "tt… · ⠋ refreshing…")] {
            let mut app = app_loading_preview(len);
            app.tab_mut().details.insert(42, failed_details());
            let rows = render(&mut app, 60);
            assert!(rows[0].contains(title), "{}", rows[0]);
            assert!(rows[0].contains("esc back"), "{}", rows[0]);
            assert!(rows.iter().any(|r| r.contains("boom")), "the preview stays: {rows:#?}");
        }

        for mut app in [app_with_pr(5), app_loading_preview(5)] {
            app.busy = Some("opening #42 · fetching feat/x…".into());
            let rows = render(&mut app, 60);
            assert_eq!(rows[1].trim_end(), " ⠋ opening #42 · fetching feat/x…");
        }
    }

    #[test]
    fn a_narrow_refreshing_preview_keeps_the_pr_number() {
        let mut app = app_loading_preview(200);
        app.tab_mut().details.insert(42, failed_details());
        for width in 24..=60 {
            let rows = render(&mut app, width);
            assert!(rows[0].starts_with("#42 ") && rows[0].contains(" · ⠋ "), "{width}: {}", rows[0]);
        }
        for (width, title) in [(24, "#42 t… · ⠋ "), (33, "#42 · ⠋ refreshing… ")] {
            let rows = render(&mut app, width);
            assert!(rows[0].starts_with(title), "{width}: {}", rows[0]);
        }
    }

    #[test]
    fn retrying_a_failed_preview_swaps_the_retry_key_for_the_spinner() {
        let mut app = app_loading_preview(5);
        app.tab_mut().details.insert(42, failed_details());
        let rows = render(&mut app, 60);
        assert!(spins(&rows) && !rows.iter().any(|r| r.contains("[ r retry ]")), "{rows:#?}");
        app.on_detail(0, 42, failed_details());
        let rows = render(&mut app, 60);
        assert!(!spins(&rows) && rows.iter().any(|r| r.contains("[ r retry ]")), "{rows:#?}");
    }

    #[test]
    fn spinner_cycles_through_its_frames() {
        let mut app = App::new();
        let mut frame = |n| {
            app.spinner = n;
            render(&mut app, 40)[5].trim_start().chars().next().unwrap()
        };
        assert_eq!((0..10).map(&mut frame).collect::<String>(), SPINNER.concat());
        assert_eq!((frame(10), frame(usize::MAX)), ('⠋', '⠴'), "wraps");
    }

    #[test]
    fn spinner_goes_away_when_data_or_an_error_arrives() {
        let listing = || app_with_pr(5).tabs.remove(0).listing.unwrap();
        let error = || Err(ErrRow::new("boom", None));
        // First load, then a refresh, each ending in data or an error.
        for (mut app, result, want) in [
            (App::new(), Ok((listing(), None)), "#42"),
            (App::new(), error(), "boom"),
            (app_with_pr(5), Ok((listing(), None)), "#42"),
            (app_with_pr(5), error(), "boom"),
        ] {
            app.tab_mut().loading = true;
            assert!(spins(&render(&mut app, 60)));
            app.on_listing(0, result);
            let rows = render(&mut app, 60);
            assert!(!spins(&rows) && rows.iter().any(|r| r.contains(want)), "{want}: {rows:#?}");
        }

        for refresh in [false, true] {
            for (details, want) in
                [(failed_details(), "boom"), (PrDetails { meta: Ok(meta()), ..failed_details() }, "alice")]
            {
                let mut app = app_loading_preview(5);
                if refresh {
                    app.tab_mut().details.insert(42, failed_details());
                }
                assert!(spins(&render(&mut app, 60)));
                app.on_detail(0, 42, details);
                let rows = render(&mut app, 60);
                assert!(!spins(&rows) && rows.iter().any(|r| r.contains(want)), "{want}: {rows:#?}");
            }
        }
    }

    #[test]
    fn loading_states_survive_a_narrow_popup() {
        let mut refreshing = app_with_pr(50);
        refreshing.tab_mut().loading = true;
        let mut detail_refreshing = app_loading_preview(50);
        detail_refreshing.tab_mut().details.insert(42, failed_details());
        let mut opening = app_with_pr(50);
        opening.busy = Some("opening #42 · fetching feat/x…".into());
        for mut app in [App::new(), app_loading_preview(50), refreshing, detail_refreshing, opening] {
            for (w, h) in [(1, 1), (10, 3), (23, 10), (24, 5), (24, 6), (24, 10)] {
                render_size(&mut app, w, h);
            }
        }
        assert_eq!(render_size(&mut App::new(), 24, 6)[3], format!("{:^24}", "⠋ loading open PRs…"));
    }

    #[test]
    fn centered_text_is_cut_to_its_area() {
        let draw = |area: Rect| {
            let mut buf = Buffer::empty(Rect::new(0, 0, 8, 3));
            draw_centered(&mut buf, area, "⠋ loading", Style::default());
            (0..3).map(|y| (0..8).map(|x| buf[(x, y)].symbol()).collect()).collect::<Vec<String>>()
        };
        let blank = " ".repeat(8);
        assert_eq!(draw(Rect::new(1, 0, 6, 3)), [blank.as_str(), " ⠋ loa… ", &blank]);
        for empty in [Rect::new(0, 0, 0, 3), Rect::new(0, 0, 8, 0)] {
            assert_eq!(draw(empty), [blank.as_str(); 3]);
        }
    }

    fn failed_app() -> App {
        let mut app = App::new();
        app.set_tabs(vec![crate::app::Tab::new("web", std::path::PathBuf::from("/r"))], 0);
        let e = ErrRow {
            message: "gh is not authenticated for github.com".into(),
            detail: Some("HTTP 401: Bad credentials".into()),
            fix: Some("gh auth login --hostname github.com".into()),
        };
        app.on_listing(0, Err(e));
        app
    }

    #[test]
    fn a_failed_load_shows_reason_fix_and_retry() {
        let rows = render_size(&mut failed_app(), 80, 12);
        let body: Vec<&str> = rows[3..10].iter().map(|r| r.trim_end()).collect();
        assert_eq!(
            body,
            [
                " ✗ couldn't load open PRs",
                "   gh is not authenticated for github.com",
                "   HTTP 401: Bad credentials",
                "   fix: gh auth login --hostname github.com",
                "",
                "   [ r retry ]",
                "",
            ]
        );
        assert_eq!(rows[11].trim_end(), FOOTER_ERROR);
    }

    #[test]
    fn retrying_a_failed_load_shows_the_centered_spinner() {
        let mut app = failed_app();
        assert!(!spins(&render(&mut app, 40)));
        let r = crossterm::event::KeyEvent::from(crossterm::event::KeyCode::Char('r'));
        assert_eq!(app.handle_key(r, 5), crate::app::Action::Refresh);
        app.tab_mut().begin_refresh();
        let rows = render(&mut app, 40);
        assert_eq!(rows[5], format!("{:^40}", "⠋ loading open PRs…"));
        assert!(!rows.iter().any(|r| r.contains("retry")), "{rows:#?}");
    }

    #[test]
    fn a_startup_failure_shows_the_same_panel() {
        let mut app = App::new();
        app.fatal = Some(ErrRow::new("not a git repository: /tmp/x", None));
        let rows = render_size(&mut app, 80, 12);
        assert_eq!(rows[3].trim_end(), " ✗ couldn't start");
        assert_eq!(rows[4].trim_end(), "   not a git repository: /tmp/x");
        assert_eq!(rows[6].trim_end(), "   [ r retry ]");
        assert_eq!(rows[11].trim_end(), FOOTER_ERROR);
    }

    #[test]
    fn the_retry_key_survives_a_small_popup() {
        for (w, h) in [(24, 6), (24, 8), (30, 10), (200, 7)] {
            let rows = render_size(&mut failed_app(), w, h);
            assert!(rows.iter().any(|r| r.contains("[ r retry ]")), "{w}x{h}: {rows:#?}");
        }
        // Wrapped text keeps its indent.
        let rows = render_size(&mut failed_app(), 30, 14);
        assert_eq!(rows[4].trim_end(), "   gh is not authenticated for");
        assert_eq!(rows[5].trim_end(), "   github.com");
    }

    fn app_with_prs() -> App {
        let pr = |number| crate::model::Pr {
            number,
            title: format!("title {number}"),
            author: "x".into(),
            head_branch: "b".into(),
            is_fork: false,
            is_draft: false,
            ci: Ci::None,
            review_requested: false,
            url: String::new(),
        };
        let mut tab = loaded_tab("web", "acme/web");
        tab.set_listing(
            crate::model::Listing { viewer: "me".into(), prs: vec![pr(1), pr(2)], warnings: vec![] },
            None,
        );
        let mut app = App::new();
        app.set_tabs(vec![tab], 0);
        app
    }

    fn has(rows: &[String], text: &str) -> bool {
        rows.iter().any(|r| r.contains(text))
    }

    #[test]
    fn banners_name_the_failure_and_its_retry_key() {
        let mut app = app_with_prs();
        app.on_listing(0, Err(ErrRow::new("rate limit reached", Some("wait".into()))));
        app.on_open_failed(0, 1, ErrRow::new("fetch failed", None));
        let rows = render_size(&mut app, 80, 20);
        let body: Vec<&str> = rows[3..12].iter().map(|r| r.trim_end()).collect();
        assert_eq!(
            body,
            [
                " ✗ couldn't refresh  [ r retry ]",
                "   rate limit reached",
                "   fix: wait",
                " ✗ couldn't open #1  [ enter retry ]",
                "   fetch failed",
                "",
                " others",
                " #1   title 1  x · b",
                " #2   title 2  x · b",
            ]
        );
        app.tab_mut().filtering = true;
        let rows = render_size(&mut app, 80, 20);
        assert!(has(&rows, "couldn't refresh") && !has(&rows, "[ r retry ]"), "r is text: {rows:#?}");
        app.tab_mut().filtering = false;

        // The preview shows its own PR's failure only: `r` refetches it.
        app.tab_mut().view = View::Detail { number: 1, scroll: 0 };
        let rows = render_size(&mut app, 80, 20);
        assert!(has(&rows, "couldn't open #1") && !has(&rows, "couldn't refresh"), "{rows:#?}");
        app.tab_mut().view = View::Detail { number: 2, scroll: 0 };
        assert!(!has(&render_size(&mut app, 80, 20), "couldn't open"));
    }

    #[test]
    fn a_partial_listing_warns_above_the_list() {
        let mut app = app_with_prs();
        let error = ProviderError::new("gitlab.com had a server error (HTTP 500)", None);
        app.tab_mut().listing.as_mut().unwrap().warnings = vec![Warning { what: "CI status", error }];
        let rows = render_size(&mut app, 100, 14);
        assert_eq!(
            rows[3].trim_end(),
            " ⚠ couldn't load CI status: gitlab.com had a server error (HTTP 500)  [ r retry ]"
        );
        assert_eq!((rows[4].trim_end(), rows[5].trim_end()), ("", " others"));
        let rows = render_size(&mut app, 50, 14);
        assert!(rows[3].contains("CI status: ") && rows[3].contains("…  [ r retry ]"), "{}", rows[3]);
        app.tab_mut().loading = true;
        assert!(!has(&render_size(&mut app, 100, 14), "[ r retry ]"), "already refreshing");
        for h in 6..10 {
            app.on_listing(0, Err(ErrRow::new("boom", None)));
            let rows = render_size(&mut app, 60, h);
            assert!(h < 8 || has(&rows, "title 1"), "height {h}: {rows:#?}");
        }
    }

    #[test]
    fn banners_leave_the_selected_pr_visible_in_a_small_popup() {
        let mut app = app_with_prs();
        let long = "reason ".repeat(60);
        app.on_listing(0, Err(ErrRow::new(long.clone(), None)));
        app.on_open_failed(0, 1, ErrRow::new(long, None));
        for h in [10, 12, 16] {
            let rows = render_size(&mut app, 60, h);
            for want in ["[ r retry ]", "[ enter retry ]", "title 1"] {
                assert!(has(&rows, want), "{want} at height {h}: {rows:#?}");
            }
        }
        for h in 7..10 {
            let rows = render_size(&mut app, 60, h);
            assert!(has(&rows, "[ r retry ]") && has(&rows, "title 1"), "height {h}: {rows:#?}");
        }
        render_size(&mut app, 24, 6); // must not panic
    }

    #[test]
    fn thumb_spans_track() {
        assert_eq!(thumb(10, 10, 0), (0, 10));
        assert_eq!(thumb(100, 10, 0), (0, 1));
        assert_eq!(thumb(100, 10, 90), (9, 1));
        let (top, len) = thumb(20, 10, 5);
        assert_eq!(len, 5);
        assert!(top > 0 && top + len <= 10);
    }

    // --- Detail view -------------------------------------------------------

    use crate::model::{Check, Checks, Comment, Comments, PrDetails, PrMeta, Reviewer};
    use crate::provider::ProviderError;

    fn md(body: &str) -> Vec<(MdKind, &'static str)> {
        md_lite(body).into_iter().map(|(k, t)| (k, &*Box::leak(t.into_boxed_str()))).collect()
    }

    #[test]
    fn md_lite_strips_templates_and_marks_structure() {
        use MdKind::*;
        let body = "<!--\r\n  Thank you for contributing!\r\n-->\r\n\r\nFixes #13012.\r\n\r\n\r\n\
            ## Summary ##\n<details><summary>Logs</summary>\n\n```sh\n$ gh run\n\n  ok\n```\n</details>\n\
            - [ ] docs\n  * [x] tests\n- plain [ ] item\n#12 is a ref <!-- inline --> here\n\n\n";
        assert_eq!(
            md(body),
            vec![
                (Text, "Fixes #13012."),
                (Text, ""),
                (Heading, "Summary"),
                (Text, "Logs"),
                (Text, ""),
                (Code, "$ gh run"),
                (Code, ""),
                (Code, "  ok"),
                (Text, "☐ docs"),
                (Text, "  ☑ tests"),
                (Text, "- plain [ ] item"),
                (Text, "#12 is a ref  here"),
            ]
        );
        assert!(md_lite("<!-- only a template -->\n\n").is_empty());
        assert!(md_lite("<!-- unterminated\nstill hidden").is_empty());
        // A bare `#` is an empty heading, dropped like a blank line.
        assert_eq!(md("#\n###### six\n####### seven"), vec![(Heading, "six"), (Text, "####### seven")]);
    }

    #[test]
    fn md_lite_keeps_comments_inside_code_and_ignores_fences_inside_comments() {
        use MdKind::*;
        // `<!--` in a fenced block is code, closed or not.
        let body = "Example:\n```html\n<!-- x -->\n<!-- open\n<p>hi</p>\n```\nafter";
        assert_eq!(
            md(body),
            vec![
                (Text, "Example:"),
                (Code, "<!-- x -->"),
                (Code, "<!-- open"),
                (Code, "<p>hi</p>"),
                (Text, "after"),
            ]
        );
        // A multi-line comment hides a fence inside it; text after `-->` stays.
        let body = "a\n<!--\n```\nhidden\n--> b\nc";
        assert_eq!(md(body), vec![(Text, "a"), (Text, ""), (Text, " b"), (Text, "c")]);
    }

    #[test]
    fn wrapping_is_word_and_width_aware() {
        assert_eq!(wrap_width("hello world foo", 11), ["hello world", "foo"]);
        assert_eq!(wrap_width("short", 20), ["short"]);
        assert_eq!(wrap_width("日本語テキスト", 6), ["日本語", "テキス", "ト"]);
        assert_eq!(wrap_width("aaaaaaaaaa b", 4), ["aaaa", "aaaa", "aa b"]);
        // Continuation rows carry the indent and keep span styles.
        let p = Palette::catppuccin();
        let red = Style::default().fg(p.red);
        let line = Line::from(vec![Span::raw(" ✗ "), Span::styled("one two three four", red)]);
        let rows = wrap_line(line, 12, 3);
        let text: Vec<String> = rows.iter().map(line_text).collect();
        assert_eq!(text, [" ✗ one two", "   three", "   four"]);
        assert!(rows[1].spans.iter().any(|s| s.content == "three" && s.style == red));
    }

    fn meta() -> PrMeta {
        PrMeta {
            author: "alice".into(),
            head_branch: "feat/x".into(),
            base_branch: "main".into(),
            is_draft: true,
            review_decision: Some("changes requested".into()),
            reviewers: vec![Reviewer { login: "bob".into(), state: Some("changes requested".into()) }],
            labels: vec!["bug".into(), "ui".into()],
            additions: Some(12),
            deletions: Some(3),
            changed_files: Some("2".into()),
            created_at: "2026-09-01T10:00:00Z".into(),
            updated_at: "2026-09-02T10:00:00Z".into(),
            body: "<!-- template -->\n- [x] done".into(),
        }
    }

    fn texts(lines: &[Line]) -> Vec<String> {
        lines.iter().map(line_text).collect()
    }

    #[test]
    fn detail_lines_render_every_section() {
        let p = Palette::catppuccin();
        let d = PrDetails {
            meta: Ok(meta()),
            checks: Ok(Checks {
                items: vec![Check {
                    name: "lint".into(),
                    group: Some("CI".into()),
                    ci: Ci::Fail,
                    label: "failure".into(),
                }],
                more_unknown: false,
            }),
            comments: Ok(Comments {
                items: vec![Comment {
                    author: "carol".into(),
                    created_at: "2026-09-03T00:00:00Z".into(),
                    body: "LGTM".into(),
                }],
                earlier: 4,
                more_unknown: false,
            }),
        };
        let lines = detail_lines(7, Some(&d), false, 60, &p);
        let t = texts(&lines);
        for want in [
            " author   alice · feat/x → main · draft",
            " review   changes requested · bob (changes requested)",
            " labels   [bug] [ui]",
            " size     +12 −3 · 2 files",
            " dates    created 2026-09-01 · updated 2026-09-02",
            " description",
            " ☑ done",
            " checks (1)",
            " ✗ CI / lint  failure",
            " comments (5)",
            " … 4 earlier comments",
            " carol · 2026-09-03",
            "   LGTM",
        ] {
            assert!(t.iter().any(|l| l == want), "missing {want:?} in {t:#?}");
        }
        assert!(!t.iter().any(|l| l.contains("template")));
        for narrow in [24, 12] {
            let lines = detail_lines(7, Some(&d), false, narrow, &p);
            assert!(lines.iter().all(|l| l.width() <= narrow), "{:#?}", texts(&lines));
        }

        // A capped job list says there may be more.
        let mut d = d;
        if let Ok(c) = &mut d.checks {
            c.more_unknown = true;
        }
        let t = texts(&detail_lines(7, Some(&d), false, 60, &p));
        assert!(t.iter().any(|l| l == " checks (1+)"), "{t:#?}");
    }

    #[test]
    fn detail_errors_render_inline_and_once() {
        let p = Palette::catppuccin();
        let e = ProviderError::new("gh is not installed", Some("brew install gh".into()));
        let t = texts(&detail_lines(7, Some(&PrDetails::failed(e)), false, 80, &p));
        assert_eq!(t.iter().filter(|l| l.contains("gh is not installed")).count(), 1, "{t:#?}");
        assert_eq!(
            t,
            [" ✗ couldn't load #7  [ r retry ]", "   gh is not installed", "   fix: brew install gh"]
        );

        // Same cause, worded differently by each call.
        let unauth = |detail: &str| ProviderError {
            message: "glab is not authenticated for gitlab.com".into(),
            detail: Some(detail.into()),
            fix: None,
        };
        let d = PrDetails {
            meta: Err(unauth("401 Unauthorized.")),
            checks: Err(unauth("glab: 401 Unauthorized (HTTP 401)")),
            comments: Err(unauth("glab: 401 Unauthorized (HTTP 401)")),
        };
        let t = texts(&detail_lines(7, Some(&d), false, 80, &p));
        assert_eq!(t.iter().filter(|l| l.contains("not authenticated")).count(), 1, "{t:#?}");

        // Partial: meta loaded, comments failed.
        let d = PrDetails {
            meta: Ok(meta()),
            checks: Ok(Checks::default()),
            comments: Err(ProviderError::new("glab is not authenticated for gitlab.com", None)),
        };
        let t = texts(&detail_lines(7, Some(&d), false, 80, &p));
        let at = t.iter().position(|l| l == " comments").expect("comments header");
        assert_eq!(t[at + 1], " ✗ couldn't load comments  [ r retry ]");
        assert!(t[at + 2].contains("glab is not authenticated"), "{t:#?}");
        assert!(t.iter().any(|l| l == " no checks reported"));
    }

    #[test]
    fn the_preview_retry_key_shows_once_and_not_while_fetching() {
        let p = Palette::catppuccin();
        let d = PrDetails {
            meta: Ok(meta()),
            checks: Err(ProviderError::new("boom", None)),
            comments: Err(ProviderError::new("bang", None)),
        };
        let hints = |loading| {
            let t = texts(&detail_lines(7, Some(&d), loading, 80, &p));
            assert!(t.iter().any(|l| l == "   boom") && t.iter().any(|l| l == "   bang"), "{t:#?}");
            t.iter().filter(|l| l.contains("[ r retry ]")).count()
        };
        assert_eq!((hints(false), hints(true)), (1, 0));
    }
}
