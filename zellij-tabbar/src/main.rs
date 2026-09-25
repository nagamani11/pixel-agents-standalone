use std::collections::BTreeMap;
use unicode_width::UnicodeWidthStr;
use zellij_tile::prelude::*;

// Lean tab bar: zjstatus-style square index badges, click to switch.
// Deliberately subscribes to nothing but tabs, mode and mouse, and has no
// timer. Zellij 0.45 interprets plugins (Wasmi) and one instance runs per
// tab, so every extra event or periodic redraw is multiplied by the tab count.

type Rgb = (u8, u8, u8);
const BASE: Rgb = (30, 30, 46);
const SURFACE0: Rgb = (49, 50, 68);
const SURFACE1: Rgb = (69, 71, 90);
const SURFACE2: Rgb = (88, 91, 112);
const OVERLAY1: Rgb = (127, 132, 156);
const PEACH: Rgb = (250, 179, 135);
const YELLOW: Rgb = (249, 226, 175);
const RED: Rgb = (243, 139, 168);
const BLUE: Rgb = (137, 180, 250);
const MAUVE: Rgb = (203, 166, 247);

#[derive(Clone, Debug, PartialEq, Eq)]
struct Tab {
    position: usize,
    name: String,
    active: bool,
}

/// One clickable tab: columns [start, end) → tab position.
#[derive(Debug, PartialEq, Eq)]
struct Span {
    start: usize,
    end: usize,
    position: usize,
}

#[derive(Default)]
struct Bar {
    tabs: Vec<Tab>,
    mode: InputMode,
    spans: Vec<Span>,
}

register_plugin!(Bar);

impl ZellijPlugin for Bar {
    fn load(&mut self, _configuration: BTreeMap<String, String>) {
        set_selectable(false);
        request_permission(&[
            PermissionType::ReadApplicationState,
            PermissionType::ChangeApplicationState,
        ]);
        subscribe(&[EventType::TabUpdate, EventType::ModeUpdate, EventType::Mouse]);
    }

    fn update(&mut self, event: Event) -> bool {
        match event {
            Event::TabUpdate(infos) => {
                let tabs: Vec<Tab> = infos
                    .into_iter()
                    .map(|t| Tab { position: t.position, name: t.name, active: t.active })
                    .collect();
                let changed = tabs != self.tabs;
                self.tabs = tabs;
                changed
            }
            Event::ModeUpdate(info) => {
                let changed = info.mode != self.mode;
                self.mode = info.mode;
                changed
            }
            Event::Mouse(Mouse::LeftClick(_, col)) => {
                if let Some(span) = self.spans.iter().find(|s| col >= s.start && col < s.end) {
                    switch_tab_to(span.position as u32 + 1);
                }
                false
            }
            _ => false,
        }
    }

    fn render(&mut self, _rows: usize, cols: usize) {
        let (line, spans) = render_line(&self.tabs, self.mode, cols);
        self.spans = spans;
        print!("{}", line);
    }
}

fn paint(out: &mut String, fg: Rgb, bg: Rgb, bold: bool, text: &str) {
    out.push_str(&format!(
        "\u{1b}[{}38;2;{};{};{};48;2;{};{};{}m{}\u{1b}[0m",
        if bold { "1;" } else { "" },
        fg.0, fg.1, fg.2, bg.0, bg.1, bg.2, text
    ));
}

fn mode_badge(mode: InputMode) -> Option<(&'static str, Rgb)> {
    match mode {
        InputMode::Normal => None,
        InputMode::Locked => Some(("LOCKED", RED)),
        InputMode::Tab => Some(("TAB", YELLOW)),
        InputMode::RenameTab | InputMode::RenamePane => Some(("RENAME", YELLOW)),
        InputMode::Pane | InputMode::Move => Some(("PANE", MAUVE)),
        InputMode::Scroll | InputMode::Search | InputMode::EnterSearch => Some(("SCROLL", PEACH)),
        _ => Some(("MODE", BLUE)),
    }
}

/// Width of a tab cell: " N " badge + " name " (+ rename icon).
fn cell(tab: &Tab, renaming: bool) -> (String, String) {
    let badge = format!(" {} ", tab.position + 1);
    let label = if renaming { format!(" 󰑕 {} ", tab.name) } else { format!(" {} ", tab.name) };
    (badge, label)
}

/// Builds the bar and the click map. Shows every tab when it fits; otherwise a
/// window around the active tab with ‹/› counts for what's hidden.
fn render_line(tabs: &[Tab], mode: InputMode, cols: usize) -> (String, Vec<Span>) {
    let mut out = String::new();
    let mut spans = Vec::new();
    let mut col = 0;
    paint(&mut out, BASE, BASE, false, " ");
    col += 1;
    if let Some((label, color)) = mode_badge(mode) {
        let text = format!(" {} ", label);
        paint(&mut out, BASE, color, true, &text);
        paint(&mut out, BASE, BASE, false, " ");
        col += text.width() + 1;
    }

    let renaming = mode == InputMode::RenameTab;
    let widths: Vec<usize> = tabs
        .iter()
        .map(|t| {
            let (b, l) = cell(t, renaming && t.active);
            b.width() + l.width() + 1 // trailing separator
        })
        .collect();
    let budget = cols.saturating_sub(col);
    let (first, last) = visible_window(&widths, tabs.iter().position(|t| t.active), budget);

    if first > 0 {
        let text = format!("‹{} ", first);
        paint(&mut out, OVERLAY1, BASE, false, &text);
        col += text.width();
    }
    for tab in &tabs[first..last] {
        let (badge, label) = cell(tab, renaming && tab.active);
        let start = col;
        let (badge_bg, label_fg, label_bg) = match (tab.active, renaming) {
            (true, true) => (YELLOW, YELLOW, SURFACE1),
            (true, false) => (PEACH, PEACH, SURFACE1),
            _ => (SURFACE2, OVERLAY1, SURFACE0),
        };
        paint(&mut out, BASE, badge_bg, tab.active, &badge);
        paint(&mut out, label_fg, label_bg, tab.active, &label);
        col += badge.width() + label.width();
        spans.push(Span { start, end: col, position: tab.position });
        paint(&mut out, BASE, BASE, false, " ");
        col += 1;
    }
    if last < tabs.len() {
        let text = format!("{}›", tabs.len() - last);
        paint(&mut out, OVERLAY1, BASE, false, &text);
        col += text.width();
    }
    if col < cols {
        paint(&mut out, BASE, BASE, false, &" ".repeat(cols - col));
    }
    (out, spans)
}

/// Largest run of tabs around `active` that fits `budget` columns, reserving
/// room for the ‹N / N› overflow markers when tabs are hidden.
fn visible_window(widths: &[usize], active: Option<usize>, budget: usize) -> (usize, usize) {
    let total: usize = widths.iter().sum();
    if total <= budget || widths.is_empty() {
        return (0, widths.len());
    }
    let budget = budget.saturating_sub(8); // room for "‹12 " and " 12›"
    let active = active.unwrap_or(0).min(widths.len() - 1);
    let (mut first, mut last) = (active, active + 1);
    let mut used = widths[active];
    loop {
        let mut grew = false;
        if last < widths.len() && used + widths[last] <= budget {
            used += widths[last];
            last += 1;
            grew = true;
        }
        if first > 0 && used + widths[first - 1] <= budget {
            first -= 1;
            used += widths[first];
            grew = true;
        }
        if !grew {
            return (first, last);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tabs(names: &[&str], active: usize) -> Vec<Tab> {
        names
            .iter()
            .enumerate()
            .map(|(i, n)| Tab { position: i, name: n.to_string(), active: i == active })
            .collect()
    }

    fn strip_ansi(s: &str) -> String {
        let mut out = String::new();
        let mut in_esc = false;
        for c in s.chars() {
            match (in_esc, c) {
                (false, '\u{1b}') => in_esc = true,
                (true, 'm') => in_esc = false,
                (true, _) => {}
                (false, c) => out.push(c),
            }
        }
        out
    }

    #[test]
    fn renders_square_badges_without_session_or_mode_text() {
        let (line, spans) = render_line(&tabs(&["NorthStar", "PMF Map ●"], 1), InputMode::Normal, 60);
        let plain = strip_ansi(&line);
        assert!(plain.starts_with("  1  NorthStar   2  PMF Map ● "), "{plain:?}");
        assert!(!plain.contains("Zellij") && !plain.contains("NORMAL"));
        assert_eq!(plain.width(), 60);
        assert_eq!(spans[0], Span { start: 1, end: 15, position: 0 });
        assert_eq!(spans[1].position, 1);
    }

    #[test]
    fn click_columns_match_rendered_tabs() {
        let (line, spans) = render_line(&tabs(&["a", "bb", "ccc"], 0), InputMode::Normal, 80);
        let plain: Vec<char> = strip_ansi(&line).chars().collect();
        for s in &spans {
            let text: String = plain[s.start..s.end].iter().collect();
            assert!(text.contains(&(s.position + 1).to_string()), "{text:?}");
        }
    }

    #[test]
    fn overflow_keeps_the_active_tab_visible_and_fits_the_width() {
        let names: Vec<String> = (0..20).map(|i| format!("tab-number-{i}")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let (line, spans) = render_line(&tabs(&refs, 17), InputMode::Normal, 100);
        assert_eq!(strip_ansi(&line).width(), 100);
        assert!(spans.iter().any(|s| s.position == 17));
        assert!(strip_ansi(&line).contains('‹'));
    }

    #[test]
    fn non_normal_modes_show_a_badge() {
        let (line, _) = render_line(&tabs(&["a"], 0), InputMode::Locked, 40);
        assert!(strip_ansi(&line).contains("LOCKED"));
    }
}
