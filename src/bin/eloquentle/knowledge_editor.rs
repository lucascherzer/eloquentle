//! Interactive editor for the solver's knowledge (the set of [`Info`] facts).
//!
//! The editor works on a draft copy of the filter so the user can see the
//! effect of an edit on the candidate count before applying it, and can back
//! out with Esc.
//!
//! Interaction is letter-centric:
//! - `a`–`z` (or the arrow keys on the on-screen keyboard) select a letter.
//! - `1`–`5` cycle the selected letter at that position:
//!   unknown → green (correct here) → yellow (in word, not here) → unknown.
//! - `0` toggles gray (not in the word).
//! - Backspace/Delete forgets everything about the selected letter.
//! - Enter applies the draft, Esc discards it.

use crossterm::event::KeyCode;
use eloquentle::{filter::Filter, info::Info};
use ratatui::{
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Padding, Paragraph, Wrap},
};

/// On-screen keyboard layout used for display and arrow-key navigation.
const KEYBOARD_ROWS: [&str; 3] = ["qwertyuiop", "asdfghjkl", "zxcvbnm"];

/// What the editor wants the app to do after a key press.
pub enum EditorOutcome {
    /// Keep editing.
    Continue,
    /// Replace the app's filter with this one.
    Apply(Filter),
    /// Close the editor without changes.
    Cancel,
}

/// Everything known about one letter, summarised for display.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LetterStatus {
    Unknown,
    Absent,
    Present,
    Correct,
}

/// Summarises the facts about `letter`. Green wins over yellow, which wins
/// over gray, matching how Wordle colours its keyboard.
pub fn letter_status(filter: &Filter, letter: char) -> LetterStatus {
    let mut status = LetterStatus::Unknown;
    for info in filter.get_info() {
        match *info {
            Info::Correct(c, _) if c == letter => return LetterStatus::Correct,
            Info::NotAt(c, _) if c == letter => status = LetterStatus::Present,
            Info::Not(c) if c == letter && status == LetterStatus::Unknown => {
                status = LetterStatus::Absent
            }
            _ => {}
        }
    }
    status
}

/// Tile style for a letter in a given state, shared with the main screen.
pub fn status_style(status: LetterStatus) -> Style {
    match status {
        LetterStatus::Correct => Style::default().bg(Color::Green).fg(Color::Black),
        LetterStatus::Present => Style::default().bg(Color::Yellow).fg(Color::Black),
        LetterStatus::Absent => Style::default().bg(Color::DarkGray).fg(Color::Gray),
        LetterStatus::Unknown => Style::default().fg(Color::White),
    }
}

pub struct KnowledgeEditor {
    draft: Filter,
    /// Candidate count when the editor was opened, to show the edit's effect.
    original_count: usize,
    selected: char,
}

impl KnowledgeEditor {
    pub fn new(filter: &Filter) -> Self {
        Self {
            draft: filter.clone(),
            original_count: filter.remaining_count(),
            selected: 'a',
        }
    }

    pub fn handle_key(&mut self, code: KeyCode) -> EditorOutcome {
        match code {
            KeyCode::Esc => return EditorOutcome::Cancel,
            KeyCode::Enter => return EditorOutcome::Apply(self.draft.clone()),
            KeyCode::Char(c) if c.is_ascii_alphabetic() => self.selected = c.to_ascii_lowercase(),
            KeyCode::Char(c @ '1'..='5') => self.cycle_position(c as usize - '1' as usize),
            KeyCode::Char('0') => self.toggle_absent(),
            KeyCode::Backspace | KeyCode::Delete => self.forget_letter(),
            KeyCode::Left => self.move_selection(0, -1),
            KeyCode::Right => self.move_selection(0, 1),
            KeyCode::Up => self.move_selection(-1, 0),
            KeyCode::Down => self.move_selection(1, 0),
            _ => {}
        }
        EditorOutcome::Continue
    }

    /// Cycles the selected letter at `pos`: unknown → green → yellow → unknown.
    fn cycle_position(&mut self, pos: usize) {
        let c = self.selected;
        let info = self.draft.get_info();

        if info.contains(&Info::Correct(c, pos)) {
            self.draft.remove_info(&Info::Correct(c, pos));
            self.draft.add_info(Info::NotAt(c, pos));
        } else if info.contains(&Info::NotAt(c, pos)) {
            self.draft.remove_info(&Info::NotAt(c, pos));
        } else {
            // Only one letter can be green at a position, and a green letter
            // is in the word, so drop facts that would contradict it.
            self.draft.remove_info_where(|i| match *i {
                Info::Correct(_, p) => p == pos,
                Info::Not(other) => other == c,
                _ => false,
            });
            self.draft.add_info(Info::Correct(c, pos));
        }
    }

    /// Toggles "not in the word" for the selected letter. Marking a letter
    /// gray replaces any green/yellow facts about it.
    fn toggle_absent(&mut self) {
        let c = self.selected;
        if !self.draft.remove_info(&Info::Not(c)) {
            self.draft.remove_info_where(|i| letter_of(i) == c);
            self.draft.add_info(Info::Not(c));
        }
    }

    fn forget_letter(&mut self) {
        let c = self.selected;
        self.draft.remove_info_where(|i| letter_of(i) == c);
    }

    /// Moves the selection on the on-screen keyboard, clamping at the edges.
    fn move_selection(&mut self, d_row: isize, d_col: isize) {
        let (row, col) = keyboard_position(self.selected);
        let new_row = row
            .saturating_add_signed(d_row)
            .min(KEYBOARD_ROWS.len() - 1);
        let keys = KEYBOARD_ROWS[new_row].as_bytes();
        let new_col = col.saturating_add_signed(d_col).min(keys.len() - 1);
        self.selected = keys[new_col] as char;
    }

    /// Draws the editor over `area`: a workspace with the interactive parts
    /// and a separate help panel. The help sits to the right when there is
    /// room, otherwise below in a compact form.
    pub fn render(&self, f: &mut ratatui::Frame, area: Rect) {
        let mut lines = vec![Line::from("")];
        lines.extend(self.keyboard_lines());
        lines.push(Line::from(""));
        lines.extend(self.selected_letter_lines());
        lines.push(Line::from(""));
        lines.extend(self.summary_lines());

        let side_by_side = area.width >= SIDEBAR_WIDTH + MIN_WORKSPACE_WIDTH;
        let help = help_lines(!side_by_side);
        let chunks = if side_by_side {
            Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Min(0), Constraint::Length(SIDEBAR_WIDTH)])
                .split(area)
        } else {
            // Workspace sized to its content so the help sits right below it.
            Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(lines.len() as u16 + 3),
                    Constraint::Length(help.len() as u16 + 2),
                    Constraint::Min(0),
                ])
                .split(area)
        };

        let workspace = Paragraph::new(lines)
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: false })
            .block(
                Block::default()
                    .title(" Edit knowledge ")
                    .title_style(Style::default().add_modifier(Modifier::BOLD))
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(Color::Yellow)),
            );

        let sidebar = Paragraph::new(help).wrap(Wrap { trim: false }).block(
            Block::default()
                .title(" Help ")
                .padding(Padding::horizontal(1))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::DarkGray)),
        );

        f.render_widget(Clear, area);
        f.render_widget(workspace, chunks[0]);
        f.render_widget(sidebar, chunks[1]);
    }

    /// QWERTY keyboard coloured by what is known, with the selection marked.
    fn keyboard_lines(&self) -> Vec<Line<'static>> {
        KEYBOARD_ROWS
            .iter()
            .map(|row| {
                let spans = row.chars().map(|c| {
                    let mut style = status_style(letter_status(&self.draft, c));
                    let label = if c == self.selected {
                        style = style.add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
                        format!("[{}]", c.to_ascii_uppercase())
                    } else {
                        format!(" {} ", c.to_ascii_uppercase())
                    };
                    Span::styled(label, style)
                });
                Line::from(spans.collect::<Vec<_>>())
            })
            .collect()
    }

    /// The selected letter's facts as a row of 5 position tiles.
    fn selected_letter_lines(&self) -> Vec<Line<'static>> {
        let c = self.selected;
        let info = self.draft.get_info();
        let upper = c.to_ascii_uppercase();

        let description = match letter_status(&self.draft, c) {
            LetterStatus::Correct | LetterStatus::Present => "in the word",
            LetterStatus::Absent => "not in the word",
            LetterStatus::Unknown => "nothing known",
        };

        let header = Line::from(vec![
            Span::styled(
                format!("Letter {upper}"),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(": {description}"), Style::default().fg(Color::Gray)),
        ]);

        let numbers = Line::from(
            (1..=5)
                .map(|n| Span::styled(format!(" {n}  "), Style::default().fg(Color::DarkGray)))
                .collect::<Vec<_>>(),
        );

        let tiles = Line::from(
            (0..5)
                .flat_map(|pos| {
                    let tile = if info.contains(&Info::Correct(c, pos)) {
                        Span::styled(format!(" {upper} "), status_style(LetterStatus::Correct))
                    } else if info.contains(&Info::NotAt(c, pos)) {
                        Span::styled(" ✗ ", status_style(LetterStatus::Present))
                    } else if let Some(other) = green_at(&self.draft, pos) {
                        // Another letter owns this position.
                        Span::styled(
                            format!(" {} ", other.to_ascii_uppercase()),
                            Style::default().fg(Color::Green),
                        )
                    } else {
                        Span::styled(" · ", Style::default().fg(Color::DarkGray))
                    };
                    [tile, Span::raw(" ")]
                })
                .collect::<Vec<_>>(),
        );

        vec![header, numbers, tiles]
    }

    /// Known pattern and the effect of the edit on the candidate count.
    fn summary_lines(&self) -> Vec<Line<'static>> {
        let pattern: Vec<Span> = (0..5)
            .map(|pos| match green_at(&self.draft, pos) {
                Some(c) => Span::styled(
                    format!("{} ", c.to_ascii_uppercase()),
                    Style::default()
                        .fg(Color::Green)
                        .add_modifier(Modifier::BOLD),
                ),
                None => Span::styled("_ ", Style::default().fg(Color::DarkGray)),
            })
            .collect();

        let count = self.draft.remaining_count();
        let count_style = if count == 0 {
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        };
        let mut candidates = vec![Span::raw("Candidates: ")];
        if count != self.original_count {
            candidates.push(Span::styled(
                format!("{} → ", self.original_count),
                Style::default().fg(Color::DarkGray),
            ));
        }
        candidates.push(Span::styled(count.to_string(), count_style));
        if count == 0 {
            candidates.push(Span::styled(
                " (no word fits)",
                Style::default().fg(Color::Red),
            ));
        }

        let mut pattern_line = vec![Span::raw("Pattern: ")];
        pattern_line.extend(pattern);
        vec![Line::from(pattern_line), Line::from(candidates)]
    }
}

/// Width of the help sidebar, including its border and padding.
const SIDEBAR_WIDTH: u16 = 30;
/// Narrowest workspace that fits the on-screen keyboard, including border.
const MIN_WORKSPACE_WIDTH: u16 = 34;

/// Explanation shown next to (or, if `compact`, below) the workspace.
fn help_lines(compact: bool) -> Vec<Line<'static>> {
    let key = |k: &'static str| Span::styled(k, Style::default().fg(Color::Cyan));
    let text = |t: &'static str| Span::styled(t, Style::default().fg(Color::Gray));
    let heading = |t: &'static str| {
        Line::styled(
            t,
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )
    };
    let tile = |label: &'static str, status| Span::styled(label, status_style(status));

    if compact {
        return vec![
            Line::from(text("Pick a letter, then mark its spots.")),
            Line::from(vec![
                key("a-z"),
                text(" letter  "),
                key("1-5"),
                text(" green→yellow→off"),
            ]),
            Line::from(vec![
                key("0"),
                text(" not in word  "),
                key("⌫"),
                text(" forget letter"),
            ]),
            Line::from(vec![
                tile(" R ", LetterStatus::Correct),
                text(" right spot  "),
                tile(" ✗ ", LetterStatus::Present),
                text(" wrong spot"),
            ]),
            Line::from(vec![
                key("Enter"),
                text(" apply  "),
                key("Esc"),
                text(" cancel"),
            ]),
        ];
    }

    vec![
        heading("How it works"),
        Line::from(text("Pick a letter, then mark")),
        Line::from(text("where it is (or isn't).")),
        Line::from(text("Changes apply on Enter.")),
        Line::from(""),
        heading("Keys"),
        Line::from(vec![key("a-z  "), text(" pick a letter")]),
        Line::from(vec![key("1-5  "), text(" cycle a position:")]),
        Line::from(text("       green→yellow→off")),
        Line::from(vec![key("0    "), text(" not in word")]),
        Line::from(vec![key("⌫    "), text(" forget letter")]),
        Line::from(vec![key("Enter"), text(" apply")]),
        Line::from(vec![key("Esc  "), text(" cancel")]),
        Line::from(""),
        heading("Legend"),
        Line::from(vec![
            tile(" R ", LetterStatus::Correct),
            text(" right spot"),
        ]),
        Line::from(vec![
            tile(" ✗ ", LetterStatus::Present),
            text(" in word, not here"),
        ]),
        Line::from(vec![
            tile(" S ", LetterStatus::Absent),
            text(" not in word"),
        ]),
        Line::from(vec![
            Span::styled(" · ", Style::default().fg(Color::DarkGray)),
            text(" unknown"),
        ]),
    ]
}

fn letter_of(info: &Info) -> char {
    match *info {
        Info::Correct(c, _) | Info::NotAt(c, _) | Info::Not(c) => c,
    }
}

/// The letter known to be at `pos`, if any.
fn green_at(filter: &Filter, pos: usize) -> Option<char> {
    filter.get_info().iter().find_map(|info| match *info {
        Info::Correct(c, p) if p == pos => Some(c),
        _ => None,
    })
}

fn keyboard_position(letter: char) -> (usize, usize) {
    KEYBOARD_ROWS
        .iter()
        .enumerate()
        .find_map(|(row, keys)| keys.find(letter).map(|col| (row, col)))
        .unwrap_or((0, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor() -> KnowledgeEditor {
        KnowledgeEditor::new(&Filter::default())
    }

    fn press(editor: &mut KnowledgeEditor, keys: &str) {
        for c in keys.chars() {
            editor.handle_key(KeyCode::Char(c));
        }
    }

    fn facts(editor: &KnowledgeEditor) -> Vec<Info> {
        let mut facts: Vec<Info> = editor.draft.get_info().iter().cloned().collect();
        facts.sort_by_key(|i| format!("{i:?}"));
        facts
    }

    #[test]
    fn digit_cycles_green_yellow_clear() {
        let mut e = editor();
        press(&mut e, "r2");
        assert_eq!(facts(&e), vec![Info::Correct('r', 1)]);
        press(&mut e, "2");
        assert_eq!(facts(&e), vec![Info::NotAt('r', 1)]);
        press(&mut e, "2");
        assert!(facts(&e).is_empty());
    }

    #[test]
    fn green_replaces_other_green_and_gray() {
        let mut e = editor();
        press(&mut e, "a3");
        press(&mut e, "r0r3");
        assert_eq!(facts(&e), vec![Info::Correct('r', 2)]);
    }

    #[test]
    fn gray_replaces_letter_facts_and_toggles_off() {
        let mut e = editor();
        press(&mut e, "s1s22");
        press(&mut e, "s0");
        assert_eq!(facts(&e), vec![Info::Not('s')]);
        press(&mut e, "0");
        assert!(facts(&e).is_empty());
    }

    #[test]
    fn backspace_forgets_only_selected_letter() {
        let mut e = editor();
        press(&mut e, "a1t0e55");
        e.handle_key(KeyCode::Backspace);
        assert_eq!(facts(&e), vec![Info::Correct('a', 0), Info::Not('t')]);
    }

    #[test]
    fn draft_changes_candidates_and_apply_returns_it() {
        let mut e = editor();
        let before = e.draft.remaining_count();
        press(&mut e, "z0");
        assert!(e.draft.remaining_count() < before);
        assert_eq!(e.original_count, before);
        match e.handle_key(KeyCode::Enter) {
            EditorOutcome::Apply(filter) => assert!(filter.get_info().contains(&Info::Not('z'))),
            _ => panic!("Enter should apply"),
        }
    }

    #[test]
    fn arrows_move_on_keyboard_and_clamp() {
        let mut e = editor();
        press(&mut e, "q");
        e.handle_key(KeyCode::Left);
        assert_eq!(e.selected, 'q');
        e.handle_key(KeyCode::Down);
        assert_eq!(e.selected, 'a');
        press(&mut e, "p");
        e.handle_key(KeyCode::Down);
        e.handle_key(KeyCode::Down);
        assert_eq!(e.selected, 'm');
    }

    #[test]
    fn letter_status_priority() {
        let mut filter = Filter::default();
        filter.add_info(Info::NotAt('e', 0));
        assert_eq!(letter_status(&filter, 'e'), LetterStatus::Present);
        filter.add_info(Info::Correct('e', 4));
        assert_eq!(letter_status(&filter, 'e'), LetterStatus::Correct);
        filter.add_info(Info::Not('x'));
        assert_eq!(letter_status(&filter, 'x'), LetterStatus::Absent);
        assert_eq!(letter_status(&filter, 'q'), LetterStatus::Unknown);
    }
}
