Eloquentle

A command-line Wordle solver and assistant built in Rust. Eloquentle helps you solve Wordle puzzles efficiently through advanced filtering and word recommendation algorithms.

## Features

- **Interactive TUI**: Clean, responsive terminal user interface built with Ratatui
- **Smart Word Suggestions**: Get optimal guesses based on information theory principles
- **Game Simulation**: Test strategies against the built-in Wordle game engine
- **Detailed Feedback**: See why words are recommended and how they narrow down possibilities
- **Word Bank**: Includes comprehensive dictionary of valid Wordle words

## Installation

### Prerequisites
- Rust and Cargo (latest stable version recommended)

### Building from Source
```
git clone https://github.com/yourusername/eloquentle.git
cd eloquentle
cargo build --release
```

The built executable will be located at `target/release/eloquentle`.

## Usage

### Starting the Solver
```
./target/release/eloquentle
```

### How to Use
1. Play the recommended guess in Wordle.
2. Press `f` and type the colours Wordle showed: `g` green, `y` yellow,
   `n` gray, then `Enter`. Played a different word? Press `Tab`, type it,
   and continue with the colours.
3. The next best guess is computed in the background. Repeat until solved.

Keys on the main screen: `f` feedback · `m` knowledge · `s` toggle solution
words / full dictionary · `r` reset · `q` quit.

### Editing knowledge
Press `m` to open the knowledge editor, e.g. to enter facts from a game you
started elsewhere or to fix a mistake. Changes go into a draft; the
candidate count updates live.

| Key | Action |
|---|---|
| `a`–`z`, arrows | select a letter on the keyboard |
| `1`–`5` | cycle the letter at that position: green → yellow → clear |
| `0` | toggle gray (not in the word) |
| `Backspace` | forget everything about the letter |
| `Enter` / `Esc` | apply / discard the draft |

## Project Structure

- `src/` - Core library functionality
  - `filter.rs` - Word filtering based on feedback
  - `game.rs` - Wordle game logic
  - `info.rs` - Information representation
  - `ranking.rs` - Word ranking strategies
  - `words.rs` - Word list management
- `bin/eloquentle/` - Terminal UI application (`knowledge_editor.rs` holds the knowledge editor)
- `word-bank.csv` - Complete dictionary of valid words
- `valid-words.csv` - Possible solution words

## Development

### Running Tests
```
cargo test
```

### Building Documentation
```
cargo doc --open
```

## How It Works

Eloquentle uses information theory to calculate which guesses will eliminate the most possibilities. After each guess, it filters the remaining word list based on the feedback, then recommends the most efficient next guess.

The core algorithm evaluates each candidate word based on how well it would partition the remaining solution space, regardless of whether the word itself is a likely solution.
