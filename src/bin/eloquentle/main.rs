mod knowledge_editor;

use crossterm::{
    cursor,
    event::{self, Event, KeyCode, KeyEventKind},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use eloquentle::{
    filter::{Filter, best_first_guess},
    info::Info,
    words::WORDS,
};
use knowledge_editor::{EditorOutcome, KnowledgeEditor, LetterStatus, letter_status, status_style};
use ratatui::{
    Terminal,
    backend::CrosstermBackend,
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Borders, Paragraph, Widget, Wrap},
};
use std::{
    collections::HashSet,
    error::Error,
    io, panic,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};

/// Spinner frames shown in the guess pane title while a recommendation is
/// being computed.
const SPINNER_FRAMES: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
/// How often the screen is redrawn while the loading animation is running.
const ANIMATION_TICK: Duration = Duration::from_millis(80);
/// How long status messages stay in the help bar.
const MESSAGE_DURATION: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MessageKind {
    Info,
    Error,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AppState {
    Running,
    /// Entering the colours (and optionally the word) of a guess.
    GettingFeedback,
    /// The knowledge editor overlay is open (see `App::editor`).
    EditingKnowledge,
}

struct App {
    state: AppState,
    filter: Filter,
    current_guess: String,
    turn: usize,
    /// Word being entered in feedback mode; starts as the recommended guess.
    guess_input: String,
    /// Colours (G/Y/N) being entered in feedback mode.
    feedback_input: String,
    /// Whether keystrokes in feedback mode edit the word instead of colours.
    editing_word: bool,
    editor: Option<KnowledgeEditor>,
    /// Receives the result of the background recommendation search. Dropping
    /// it (e.g. on reset) discards a stale result.
    recommendation: Option<Receiver<(String, f64)>>,
    loading_started: Instant,
    /// Status message shown in the help bar, with its kind and when it was set.
    message: Option<(String, MessageKind, Instant)>,
    history: Vec<(String, String, f64)>, // (guess, feedback, info_gain)
    current_entropy: f64,
    quit: bool,
}

impl App {
    fn new() -> Self {
        let filter = Filter::default();
        let (first_guess, entropy) = best_first_guess(filter.uses_solution_words_only());
        Self {
            state: AppState::Running,
            filter,
            current_guess: first_guess.to_string(),
            turn: 1,
            guess_input: String::new(),
            feedback_input: String::new(),
            editing_word: false,
            editor: None,
            recommendation: None,
            loading_started: Instant::now(),
            message: None,
            history: Vec::new(),
            current_entropy: entropy,
            quit: false,
        }
    }

    fn reset(&mut self) {
        let use_solution_words = self.filter.uses_solution_words_only();
        let mut filter = Filter::default();
        filter.set_use_solution_words_only(use_solution_words);
        self.filter = filter;

        let (first_guess, entropy) = best_first_guess(use_solution_words);
        self.set_guess(first_guess.to_string(), entropy);
        // Dropping the receiver discards any search still in flight.
        self.recommendation = None;
        self.turn = 1;
        self.feedback_input.clear();
        self.state = AppState::Running;
        self.history = Vec::new();
    }

    fn toggle_solution_words(&mut self) {
        let currently_using = self.filter.uses_solution_words_only();
        self.filter.set_use_solution_words_only(!currently_using);
        // The candidate set changed, so the recommendation is stale.
        self.start_recommendation();
    }

    fn is_loading(&self) -> bool {
        self.recommendation.is_some()
    }

    /// Computes the next recommended guess on a background thread so the UI
    /// keeps redrawing and reading input while the search runs.
    fn start_recommendation(&mut self) {
        self.recommendation = None;

        match self.filter.get_candidates() {
            // Nothing to search: the answer is known (or no word fits).
            [only] => self.set_guess(only.to_string(), 0.0),
            [] => {}
            _ => {
                let filter = self.filter.clone();
                let (tx, rx) = mpsc::channel();
                thread::spawn(move || {
                    // The receiver may be gone if the user reset meanwhile.
                    let _ = tx.send(filter.recommend_guess());
                });
                self.recommendation = Some(rx);
                self.loading_started = Instant::now();
            }
        }
    }

    /// Applies a finished background search, if any. Returns true if the app
    /// state changed.
    fn poll_recommendation(&mut self) -> bool {
        let Some(rx) = &self.recommendation else {
            return false;
        };
        match rx.try_recv() {
            Ok((guess, entropy)) => {
                self.set_guess(guess, entropy);
                self.recommendation = None;
                true
            }
            Err(TryRecvError::Empty) => false,
            Err(TryRecvError::Disconnected) => {
                self.recommendation = None;
                self.show_error("Failed to compute a recommendation".to_string());
                true
            }
        }
    }

    fn set_guess(&mut self, guess: String, entropy: f64) {
        self.current_guess = guess;
        self.current_entropy = entropy;
    }

    fn start_feedback(&mut self) {
        if self.is_loading() {
            self.show_error("Still computing the next guess".to_string());
            return;
        }
        self.guess_input = self.current_guess.clone();
        self.feedback_input.clear();
        self.editing_word = false;
        self.state = AppState::GettingFeedback;
    }

    /// Switches between editing the word and the colours. Entering word mode
    /// starts from an empty word (the recommendation is shown as a
    /// placeholder); leaving it empty restores the recommendation.
    fn toggle_word_editing(&mut self) {
        self.editing_word = !self.editing_word;
        if self.editing_word {
            self.guess_input.clear();
        } else if self.guess_input.is_empty() {
            self.guess_input = self.current_guess.clone();
        }
    }

    fn submit_feedback(&mut self) -> Result<(), String> {
        let guess = self.guess_input.clone();
        if guess.len() != 5 {
            return Err("The word must have 5 letters".to_string());
        }
        if !WORDS.contains(&guess.as_str()) {
            return Err(format!("'{guess}' is not in the word list"));
        }
        if self.feedback_input.len() != 5 {
            return Err("Enter a colour for all 5 letters".to_string());
        }
        if self.filter.remaining_count() == 0 {
            return Err("No candidates left - edit knowledge (m) or reset (r)".to_string());
        }

        // Expected information gain of the guess actually played.
        let info_gain = if guess == self.current_guess {
            self.current_entropy
        } else {
            self.filter.calculate_entropy(&guess)
        };

        let info_set = process_feedback(&guess, &self.feedback_input)?;
        self.filter.add_info_set(&info_set);
        self.turn += 1;
        self.history
            .push((guess, self.feedback_input.clone(), info_gain));
        self.feedback_input.clear();
        self.state = AppState::Running;

        self.start_recommendation();
        Ok(())
    }

    fn open_editor(&mut self) {
        self.editor = Some(KnowledgeEditor::new(&self.filter));
        self.state = AppState::EditingKnowledge;
    }

    fn close_editor(&mut self, outcome: EditorOutcome) {
        match outcome {
            EditorOutcome::Continue => return,
            EditorOutcome::Cancel => {}
            EditorOutcome::Apply(filter) => {
                if filter.get_info() != self.filter.get_info() {
                    self.filter = filter;
                    self.show_info(format!(
                        "Knowledge updated: {} candidates",
                        self.filter.remaining_count()
                    ));
                    self.start_recommendation();
                }
            }
        }
        self.editor = None;
        self.state = AppState::Running;
    }

    fn show_error(&mut self, error: String) {
        self.message = Some((error, MessageKind::Error, Instant::now()));
    }

    fn show_info(&mut self, text: String) {
        self.message = Some((text, MessageKind::Info, Instant::now()));
    }

    /// Clears the status message once it has been shown long enough. Returns
    /// true if it was cleared.
    fn expire_message(&mut self) -> bool {
        if let Some((_, _, since)) = &self.message
            && since.elapsed() >= MESSAGE_DURATION
        {
            self.message = None;
            return true;
        }
        false
    }

    /// How long the event loop may block waiting for input before something
    /// on screen needs to change on its own.
    fn next_wakeup(&self) -> Duration {
        if self.is_loading() {
            return ANIMATION_TICK;
        }
        match &self.message {
            Some((_, _, since)) => MESSAGE_DURATION.saturating_sub(since.elapsed()),
            // Nothing animates: wait for input.
            None => Duration::from_secs(3600),
        }
    }

    fn spinner_frame(&self) -> char {
        let ticks = self.loading_started.elapsed().as_millis() / ANIMATION_TICK.as_millis();
        SPINNER_FRAMES[ticks as usize % SPINNER_FRAMES.len()]
    }

    /// Position (0..5) of the bouncing loading block.
    fn loading_bar_pos(&self) -> usize {
        let step = (self.loading_started.elapsed().as_millis() / 100) as usize % 8;
        if step <= 4 { step } else { 8 - step }
    }
}

fn process_feedback(guess: &str, feedback: &str) -> Result<HashSet<Info>, String> {
    if feedback.len() != 5 || guess.len() != 5 {
        return Err("Invalid feedback or guess length".to_string());
    }

    let mut info_set = HashSet::new();
    let guess_chars: Vec<char> = guess.chars().collect();

    for (i, feedback_char) in feedback.chars().enumerate() {
        let guess_char = guess_chars[i];

        match feedback_char.to_ascii_uppercase() {
            'G' => {
                info_set.insert(Info::Correct(guess_char, i));
            }
            'Y' => {
                info_set.insert(Info::NotAt(guess_char, i));
            }
            'N' => {
                // Check if this letter appears elsewhere with G or Y feedback
                let is_elsewhere = feedback.chars().enumerate().any(|(j, c)| {
                    j != i
                        && guess_chars[j] == guess_char
                        && (c.eq_ignore_ascii_case(&'G') || c.eq_ignore_ascii_case(&'Y'))
                });

                if !is_elsewhere {
                    info_set.insert(Info::Not(guess_char));
                }
            }
            _ => return Err("Feedback must only contain G, Y, or N".to_string()),
        }
    }

    Ok(info_set)
}

/// Puts the terminal back into its normal state. Safe to call more than once.
fn restore_terminal() {
    let _ = disable_raw_mode();
    let _ = execute!(io::stdout(), LeaveAlternateScreen, cursor::Show);
}

fn main() -> Result<(), Box<dyn Error>> {
    // Setup terminal
    enable_raw_mode()?;
    execute!(io::stdout(), EnterAlternateScreen)?;

    // Restore the terminal before a panic message is printed, otherwise it is
    // left in raw mode on the alternate screen.
    let default_hook = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        restore_terminal();
        default_hook(info);
    }));

    let result = Terminal::new(CrosstermBackend::new(io::stdout()))
        .map_err(Into::into)
        .and_then(|mut terminal| run(&mut terminal));

    // Always restore, including when the loop returned an error.
    restore_terminal();
    result
}

fn run(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> Result<(), Box<dyn Error>> {
    let mut app = App::new();
    let mut needs_redraw = true;

    while !app.quit {
        needs_redraw |= app.poll_recommendation();
        needs_redraw |= app.expire_message();
        // Keep the loading animation moving.
        needs_redraw |= app.is_loading();

        if needs_redraw {
            terminal.draw(|f| ui(f, &app))?;
            needs_redraw = false;
        }

        // Block until input arrives or something needs to change on screen.
        if !event::poll(app.next_wakeup())? {
            continue;
        }
        match event::read()? {
            Event::Key(key) if key.kind == KeyEventKind::Press => {
                handle_key(&mut app, key.code);
                needs_redraw = true;
            }
            Event::Resize(..) => needs_redraw = true,
            _ => {}
        }
    }

    Ok(())
}

fn handle_key(app: &mut App, code: KeyCode) {
    match app.state {
        AppState::Running => match code {
            KeyCode::Char('q') => app.quit = true,
            KeyCode::Char('r') => app.reset(),
            KeyCode::Char('s') => app.toggle_solution_words(),
            KeyCode::Char('f') => app.start_feedback(),
            KeyCode::Char('m') => app.open_editor(),
            _ => {}
        },
        AppState::GettingFeedback => match code {
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
                app.toggle_word_editing()
            }
            KeyCode::Char(c) if app.editing_word => {
                if c.is_ascii_alphabetic() && app.guess_input.len() < 5 {
                    app.guess_input.push(c.to_ascii_lowercase());
                    // Word complete: continue with the colours.
                    if app.guess_input.len() == 5 {
                        app.editing_word = false;
                    }
                }
            }
            KeyCode::Char(c) => {
                if "GYNgyn".contains(c) && app.feedback_input.len() < 5 {
                    app.feedback_input.push(c.to_ascii_uppercase());
                }
            }
            KeyCode::Backspace if app.editing_word => {
                app.guess_input.pop();
            }
            KeyCode::Backspace => {
                app.feedback_input.pop();
            }
            KeyCode::Enter => {
                if let Err(e) = app.submit_feedback() {
                    app.show_error(e);
                }
            }
            KeyCode::Esc => {
                app.feedback_input.clear();
                app.state = AppState::Running;
            }
            _ => {}
        },
        AppState::EditingKnowledge => {
            if let Some(editor) = app.editor.as_mut() {
                let outcome = editor.handle_key(code);
                app.close_editor(outcome);
            }
        }
    }
}

/// Renders `widget` into `area` clipped to `bounds`, skipping it entirely if
/// nothing is visible, so hand-positioned cells never draw over borders or
/// outside the terminal on small screens.
fn render_clipped<W: Widget>(f: &mut ratatui::Frame, widget: W, area: Rect, bounds: Rect) {
    if !area.intersects(bounds) {
        return;
    }
    let area = area.intersection(bounds);
    if area.area() > 0 {
        f.render_widget(widget, area);
    }
}

fn feedback_style(feedback: char) -> Style {
    status_style(match feedback {
        'G' => LetterStatus::Correct,
        'Y' => LetterStatus::Present,
        _ => LetterStatus::Absent,
    })
}

fn ui(f: &mut ratatui::Frame, app: &App) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .margin(2)
        .constraints(
            [
                Constraint::Length(3), // Title
                Constraint::Length(4), // Status bar (two lines inside the border)
                Constraint::Min(10),   // Main content area
                Constraint::Length(3), // Help text
            ]
            .as_ref(),
        )
        .split(f.size());

    let title = Paragraph::new("eloquentle")
        .style(
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        )
        .alignment(Alignment::Center)
        .block(Block::default().borders(Borders::ALL));
    f.render_widget(title, chunks[0]);

    render_status(f, app, chunks[1]);

    let columns = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)].as_ref())
        .split(chunks[2]);
    let left = Layout::default()
        .direction(Direction::Vertical)
        // Guess pane: word row, colour row and an instruction line.
        .constraints([Constraint::Length(5), Constraint::Min(5)].as_ref())
        .split(columns[0]);
    let right = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(70), Constraint::Percentage(30)].as_ref())
        .split(columns[1]);

    render_guess(f, app, left[0]);
    render_history(f, app, left[1]);
    render_knowledge(f, app, right[0]);
    render_candidates(f, app, right[1]);
    render_help(f, app, chunks[3]);

    if let (AppState::EditingKnowledge, Some(editor)) = (app.state, &app.editor) {
        editor.render(f, chunks[2]);
    }
}

fn render_status(f: &mut ratatui::Frame, app: &App, area: Rect) {
    let block = Block::default().borders(Borders::ALL);
    let inner = block.inner(area);
    f.render_widget(block, area);

    let (dictionary_text, dictionary_color) = if app.filter.uses_solution_words_only() {
        ("Solution words only [s]", Color::Green)
    } else {
        ("Full dictionary [s]", Color::Blue)
    };
    let lines = vec![
        Line::styled(dictionary_text, Style::default().fg(dictionary_color)),
        Line::from(format!(
            "Turn: {} | Candidates: {}",
            app.turn,
            app.filter.remaining_count()
        )),
    ];
    f.render_widget(Paragraph::new(lines).alignment(Alignment::Center), inner);
}

/// The guess pane: the word as tiles, a second row with the colours being
/// entered (or the loading bar), and an instruction line.
fn render_guess(f: &mut ratatui::Frame, app: &App, area: Rect) {
    let entering = app.state == AppState::GettingFeedback;

    let mut title = if entering {
        String::from("Enter Feedback")
    } else {
        String::from("Guess")
    };
    if app.is_loading() {
        title = format!("{} {}", title, app.spinner_frame());
    }

    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(if entering {
            Style::default().fg(Color::Cyan)
        } else if app.is_loading() {
            Style::default().fg(Color::Yellow)
        } else {
            Style::default()
        });
    let inner = block.inner(area);
    f.render_widget(block, area);

    const CELL_WIDTH: u16 = 3;
    let grid_x = inner.x + inner.width.saturating_sub(5 * CELL_WIDTH) / 2;
    let cell = |i: usize, row: u16| {
        Rect::new(grid_x + i as u16 * CELL_WIDTH, inner.y + row, CELL_WIDTH, 1)
    };
    let mut draw = |text: String, style: Style, rect: Rect| {
        let widget = Paragraph::new(text)
            .style(style)
            .alignment(Alignment::Center);
        render_clipped(f, widget, rect, inner);
    };

    // Row 0: the word. While entering feedback, tiles take the colour typed
    // for them, like in Wordle.
    let placeholder = entering && app.editing_word && app.guess_input.is_empty();
    let word: Vec<char> = if !entering {
        if app.filter.remaining_count() == 0 {
            "?????".chars().collect()
        } else {
            app.current_guess.chars().collect()
        }
    } else if placeholder {
        app.current_guess.chars().collect()
    } else {
        app.guess_input.chars().collect()
    };
    for i in 0..5 {
        let letter = word.get(i).copied().unwrap_or('_');
        let style = if placeholder {
            Style::default().fg(Color::DarkGray)
        } else if entering && app.editing_word {
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else if let Some(fb) = app.feedback_input.chars().nth(i) {
            feedback_style(fb).add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        };
        draw(letter.to_ascii_uppercase().to_string(), style, cell(i, 0));
    }

    // Row 1: loading bar, or the colour slots while entering feedback.
    if app.is_loading() && !entering {
        let loading_pos = app.loading_bar_pos();
        for i in 0..5 {
            let (text, color) = if i == loading_pos {
                ("▓", Color::Yellow)
            } else {
                ("░", Color::DarkGray)
            };
            draw(text.to_string(), Style::default().fg(color), cell(i, 1));
        }
    } else if entering {
        let mut colours = app.feedback_input.chars();
        for i in 0..5 {
            match colours.next() {
                Some(c) => draw(c.to_string(), feedback_style(c), cell(i, 1)),
                None => draw(
                    "_".to_string(),
                    Style::default().fg(Color::DarkGray),
                    cell(i, 1),
                ),
            }
        }

        // Marker for the row that keystrokes go to.
        let marker_row = if app.editing_word { 0 } else { 1 };
        if grid_x >= inner.x + 2 {
            draw(
                "▸".to_string(),
                Style::default().fg(Color::Cyan),
                Rect::new(grid_x - 2, inner.y + marker_row, 1, 1),
            );
        }

        let instruction = if app.editing_word {
            "type word · Tab: back"
        } else {
            "g/y/n · Tab: word"
        };
        draw(
            instruction.to_string(),
            Style::default().fg(Color::Cyan),
            Rect::new(inner.x, inner.y + 2, inner.width, 1),
        );
    }
}

fn render_history(f: &mut ratatui::Frame, app: &App, area: Rect) {
    let mut lines = Vec::new();
    if app.history.is_empty() {
        lines.push(Line::from("No guesses yet"));
    }
    for (turn, (guess, feedback, info_gain)) in app.history.iter().enumerate() {
        let mut spans = vec![Span::raw(format!("{}. ", turn + 1))];
        for (letter, fb) in guess.chars().zip(feedback.chars()) {
            spans.push(Span::styled(
                letter.to_ascii_uppercase().to_string(),
                feedback_style(fb),
            ));
        }
        spans.push(Span::styled(
            format!(" ({:.2})", info_gain),
            Style::default().fg(Color::Cyan),
        ));
        lines.push(Line::from(spans));
    }

    let history = Paragraph::new(Text::from(lines))
        .block(Block::default().title("History").borders(Borders::ALL));
    f.render_widget(history, area);
}

/// Read-only summary of what is known: pattern, a coloured keyboard and the
/// positions each yellow letter is excluded from.
fn render_knowledge(f: &mut ratatui::Frame, app: &App, area: Rect) {
    let info_set = app.filter.get_info();
    let mut known = [None; 5];
    let mut excluded: [Vec<char>; 5] = Default::default();
    for info in info_set {
        match *info {
            Info::Correct(c, pos) => known[pos] = Some(c),
            Info::NotAt(c, pos) => excluded[pos].push(c),
            Info::Not(_) => {}
        }
    }

    let mut lines = vec![
        Line::from(vec![
            Span::raw("Best: "),
            Span::styled(
                app.current_guess.to_ascii_uppercase(),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" ({:.2})", app.current_entropy),
                Style::default().fg(Color::Gray),
            ),
        ]),
        Line::from(""),
    ];

    let mut pattern = vec![Span::raw("Word: ")];
    for letter in known {
        pattern.push(match letter {
            Some(c) => Span::styled(
                format!("{} ", c.to_ascii_uppercase()),
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            ),
            None => Span::styled("_ ", Style::default().fg(Color::DarkGray)),
        });
    }
    lines.push(Line::from(pattern));
    lines.push(Line::from(""));

    for row in ["qwertyuiop", "asdfghjkl", "zxcvbnm"] {
        lines.push(Line::from(
            row.chars()
                .map(|c| {
                    Span::styled(
                        c.to_ascii_uppercase().to_string(),
                        status_style(letter_status(&app.filter, c)),
                    )
                })
                .collect::<Vec<_>>(),
        ));
    }

    let yellow: Vec<Line> = excluded
        .iter_mut()
        .enumerate()
        .filter(|(pos, letters)| known[*pos].is_none() && !letters.is_empty())
        .map(|(pos, letters)| {
            letters.sort_unstable();
            Line::from(vec![
                Span::raw(format!("Pos {}: not ", pos + 1)),
                Span::styled(
                    letters.iter().collect::<String>().to_ascii_uppercase(),
                    Style::default().fg(Color::Yellow),
                ),
            ])
        })
        .collect();
    if !yellow.is_empty() {
        lines.push(Line::from(""));
        lines.extend(yellow);
    }

    let knowledge = Paragraph::new(lines)
        .block(
            Block::default()
                .title("Knowledge [m]")
                .borders(Borders::ALL),
        )
        .wrap(Wrap { trim: false });
    f.render_widget(knowledge, area);
}

fn render_candidates(f: &mut ratatui::Frame, app: &App, area: Rect) {
    // Borrowed; no per-frame copy of the list.
    let remaining = app.filter.get_candidates();
    let sample_count = remaining.len().min(10);

    let mut lines = Vec::new();
    if remaining.is_empty() {
        lines.push(Line::from("No words match the criteria"));
    } else {
        for chunk in remaining[..sample_count].chunks(5) {
            lines.push(Line::from(chunk.join("  ")));
        }
        if remaining.len() > sample_count {
            lines.push(Line::from(format!(
                "+ {} more...",
                remaining.len() - sample_count
            )));
        }
    }

    let candidates = Paragraph::new(Text::from(lines))
        .block(
            Block::default()
                .title(format!("Candidates ({})", remaining.len()))
                .borders(Borders::ALL),
        )
        .wrap(Wrap { trim: true });
    f.render_widget(candidates, area);
}

fn render_help(f: &mut ratatui::Frame, app: &App, area: Rect) {
    let (text, color) = if let Some((text, kind, _)) = &app.message {
        let color = match kind {
            MessageKind::Error => Color::Red,
            MessageKind::Info => Color::Green,
        };
        (text.as_str(), color)
    } else {
        let text = match app.state {
            AppState::Running => "f feedback · m knowledge · s dictionary · r reset · q quit",
            AppState::GettingFeedback => "g/y/n colours · Tab word · Enter submit · Esc cancel",
            AppState::EditingKnowledge => "Enter apply · Esc cancel",
        };
        (text, Color::Gray)
    };

    let help = Paragraph::new(text)
        .style(Style::default().fg(color))
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true })
        .block(Block::default().borders(Borders::ALL));
    f.render_widget(help, area);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn type_keys(app: &mut App, keys: &str) {
        for c in keys.chars() {
            handle_key(app, KeyCode::Char(c));
        }
    }

    #[test]
    fn test_process_feedback_basic() {
        let result = process_feedback("raise", "GYYNG").unwrap();
        assert!(result.contains(&Info::Correct('r', 0)));
        assert!(result.contains(&Info::NotAt('a', 1)));
        assert!(result.contains(&Info::NotAt('i', 2)));
        assert!(result.contains(&Info::Correct('e', 4)));
    }

    #[test]
    fn test_process_feedback_duplicate_letters() {
        // If a letter appears twice and one is N, we shouldn't add Not(letter)
        // if the other occurrence is G or Y
        let result = process_feedback("abort", "NGGNN").unwrap();
        assert!(result.contains(&Info::Not('a')));
        assert!(result.contains(&Info::Correct('b', 1)));
        assert!(result.contains(&Info::Correct('o', 2)));
        assert!(result.contains(&Info::Not('r')));
        assert!(result.contains(&Info::Not('t')));
    }

    #[test]
    fn feedback_for_recommended_word() {
        let mut app = App::new();
        type_keys(&mut app, "f");
        type_keys(&mut app, "nngyg");
        handle_key(&mut app, KeyCode::Enter);
        assert_eq!(app.history[0].0, app.history[0].0.to_lowercase());
        assert_eq!(app.history[0].1, "NNGYG");
        assert_eq!(app.state, AppState::Running);
        assert!(app.filter.get_info().contains(&Info::Correct('e', 4)));
    }

    #[test]
    fn feedback_for_a_different_word() {
        let mut app = App::new();
        type_keys(&mut app, "f");
        handle_key(&mut app, KeyCode::Tab);
        // Typing the full word switches back to the colours automatically.
        type_keys(&mut app, "CRANE");
        assert!(!app.editing_word);
        type_keys(&mut app, "gnnnn");
        handle_key(&mut app, KeyCode::Enter);
        assert_eq!(app.history[0].0, "crane");
        assert!(app.history[0].2 > 0.0, "info gain is computed for the word");
        assert!(app.filter.get_info().contains(&Info::Correct('c', 0)));
    }

    #[test]
    fn leaving_word_editing_empty_restores_recommendation() {
        let mut app = App::new();
        type_keys(&mut app, "f");
        handle_key(&mut app, KeyCode::Tab);
        assert!(app.guess_input.is_empty());
        handle_key(&mut app, KeyCode::Tab);
        assert_eq!(app.guess_input, app.current_guess);
    }

    #[test]
    fn rejects_words_not_in_the_list() {
        let mut app = App::new();
        type_keys(&mut app, "f");
        handle_key(&mut app, KeyCode::Tab);
        type_keys(&mut app, "zzzzz");
        type_keys(&mut app, "nnnnn");
        handle_key(&mut app, KeyCode::Enter);
        assert_eq!(app.state, AppState::GettingFeedback);
        assert!(app.history.is_empty());
        assert!(matches!(app.message, Some((_, MessageKind::Error, _))));
    }

    /// Renders the app and returns the background colours of the 5 guess
    /// tiles (the first screen row containing the given word as tiles).
    fn tile_backgrounds(app: &App, word: &str) -> Vec<Color> {
        use ratatui::backend::TestBackend;
        let mut terminal = Terminal::new(TestBackend::new(80, 40)).unwrap();
        terminal.draw(|f| ui(f, app)).unwrap();
        let buffer = terminal.backend().buffer();
        let tiles: String = word
            .to_uppercase()
            .chars()
            .map(String::from)
            .collect::<Vec<_>>()
            .join("  ");
        for y in 0..buffer.area.height {
            let row: String = (0..buffer.area.width)
                .map(|x| buffer.get(x, y).symbol.clone())
                .collect();
            if let Some(start) = row.find(&tiles) {
                let start = row[..start].chars().count() as u16;
                return (0..5).map(|i| buffer.get(start + i * 3, y).bg).collect();
            }
        }
        panic!("tiles for {word} not found");
    }

    #[test]
    fn feedback_colours_the_guess_tiles() {
        let mut app = App::new();
        type_keys(&mut app, "f");
        type_keys(&mut app, "gyn");
        assert_eq!(
            tile_backgrounds(&app, &app.current_guess.clone()),
            vec![
                Color::Green,
                Color::Yellow,
                Color::DarkGray,
                Color::Reset,
                Color::Reset
            ]
        );
    }

    #[test]
    fn editor_cancel_discards_and_apply_keeps() {
        let mut app = App::new();
        type_keys(&mut app, "m");
        assert_eq!(app.state, AppState::EditingKnowledge);
        type_keys(&mut app, "z0");
        handle_key(&mut app, KeyCode::Esc);
        assert_eq!(app.state, AppState::Running);
        assert!(app.filter.get_info().is_empty());

        type_keys(&mut app, "m");
        type_keys(&mut app, "z0e5");
        handle_key(&mut app, KeyCode::Enter);
        assert_eq!(app.state, AppState::Running);
        assert!(app.filter.get_info().contains(&Info::Not('z')));
        assert!(app.filter.get_info().contains(&Info::Correct('e', 4)));
        assert!(
            app.is_loading(),
            "applying new knowledge recomputes the guess"
        );
    }
}
