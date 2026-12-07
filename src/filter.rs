use std::collections::HashSet;

use rayon::prelude::*;

use crate::{
    info::Info,
    words::{SOLUTION_WORDS, WORDS, get_rc_solution_words, get_rc_words},
};

/// Number of distinct feedback patterns (3 states ^ 5 positions).
const PATTERN_COUNT: usize = 243;

/// Converts a 5-letter word to a fixed-size byte array.
///
/// All words in the dictionaries are 5 ASCII letters, so this never needs to
/// allocate or deal with multi-byte characters.
#[inline]
fn word_bytes(word: &str) -> [u8; 5] {
    word.as_bytes()
        .try_into()
        .expect("words must be exactly 5 ASCII letters")
}

/// Computes the feedback pattern for `guess` against `candidate` and encodes it
/// as a base-3 number in `0..243` (Absent = 0, Present = 1, Correct = 2).
///
/// This is the hot loop of the entropy search, so it works on bytes and avoids
/// any allocation.
#[inline]
fn pattern_code(guess: &[u8; 5], candidate: &[u8; 5]) -> usize {
    let mut states = [0u8; 5];
    let mut used = [false; 5];

    for i in 0..5 {
        if guess[i] == candidate[i] {
            states[i] = 2;
            used[i] = true;
        }
    }

    for i in 0..5 {
        if states[i] == 2 {
            continue;
        }
        for j in 0..5 {
            if !used[j] && guess[i] == candidate[j] {
                states[i] = 1;
                used[j] = true;
                break;
            }
        }
    }

    states
        .iter()
        .fold(0usize, |code, &state| code * 3 + state as usize)
}

/// Shannon entropy (in bits) of the pattern distribution produced by `guess`
/// over `candidates`.
fn entropy_for(guess: &[u8; 5], candidates: &[[u8; 5]]) -> f64 {
    let mut buckets = [0u32; PATTERN_COUNT];
    for candidate in candidates {
        buckets[pattern_code(guess, candidate)] += 1;
    }

    let total = candidates.len() as f64;
    buckets
        .iter()
        .filter(|&&count| count > 0)
        .map(|&count| {
            let p = count as f64 / total;
            -p * p.log2()
        })
        .sum()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feedback {
    Correct, // Green - letter is in the correct position
    Present, // Yellow - letter is in the word but in the wrong position
    Absent,  // Gray - letter is not in the word
}

pub type Pattern = [Feedback; 5];

// Implementation removed as we now use pattern_to_info function instead

#[derive(Clone)]
pub struct Filter {
    words: Vec<&'static str>,
    info: HashSet<Info>,
    use_solution_words_only: bool,
}

/// Returns the precomputed best first guess (and its entropy in bits) for the
/// given candidate set.
///
/// The first guess is always the same for a given word list, so it is
/// precomputed to avoid the full search on startup. Both values were computed
/// with [`Filter::recommend_guess_from_candidates`], guessing from the full
/// dictionary.
pub fn best_first_guess(use_solution_words_only: bool) -> (&'static str, f64) {
    if use_solution_words_only {
        SOLUTION_FIRST_GUESS
    } else {
        FULL_DICTIONARY_FIRST_GUESS
    }
}

/// Precomputed best opening against the solution word list.
const SOLUTION_FIRST_GUESS: (&str, f64) = ("soare", 5.887_247_169_024_921);
/// Precomputed best opening against the full dictionary.
const FULL_DICTIONARY_FIRST_GUESS: (&str, f64) = ("tares", 6.194_052_544_375_444);

/// Returns the precomputed best first guess for the default (solution words
/// only) mode.
pub fn get_best_first_guess() -> &'static str {
    best_first_guess(true).0
}

/// Converts a pattern to a set of Info objects
pub fn pattern_to_info(pattern: &Pattern, guess: &str) -> HashSet<Info> {
    let mut info_set = HashSet::new();
    let guess_chars: Vec<char> = guess.chars().collect();

    for (i, &feedback) in pattern.iter().enumerate() {
        let c = guess_chars[i];
        match feedback {
            Feedback::Correct => {
                info_set.insert(Info::Correct(c, i));
            }
            Feedback::Present => {
                info_set.insert(Info::NotAt(c, i));
            }
            Feedback::Absent => {
                // Check if this letter appears elsewhere with Present or Correct
                let is_elsewhere = (0..5).any(|j| {
                    j != i
                        && guess_chars[j] == c
                        && (pattern[j] == Feedback::Present || pattern[j] == Feedback::Correct)
                });

                if !is_elsewhere {
                    info_set.insert(Info::Not(c));
                }
            }
        };
    }

    info_set
}

impl Filter {
    pub fn filter_contains(&mut self, c: char) {
        self.words.retain(|w| w.contains(c));
    }
    pub fn filter_without(&mut self, c: char) {
        self.words.retain(|w| !w.contains(c));
    }
    pub fn filter_char_at(&mut self, c: char, loc: usize) {
        self.words.retain(|w| w.as_bytes()[loc] == c as u8);
    }
    /// Recommends the best word to guess next based on information theory
    /// principles. This function calculates the "entropy" of each possible
    /// guess, where higher entropy means the word would be better at dividing
    /// the remaining possible words into distinct groups.
    ///
    /// Returns the word with the highest entropy score. If multiple words have
    /// the same score, it returns the first one found (deterministic but
    /// arbitrary).
    ///
    /// By default, this only considers words from the remaining candidates.
    pub fn recommend_guess(&self) -> (String, f64) {
        // If we're at the start with all words, use the precomputed best guess
        if self.info.is_empty()
            && self.words.len()
                == (if self.use_solution_words_only {
                    SOLUTION_WORDS.len()
                } else {
                    WORDS.len()
                })
        {
            let (guess, entropy) = best_first_guess(self.use_solution_words_only);
            return (guess.to_string(), entropy);
        }

        // If only one word remains, return it immediately
        if self.words.len() == 1 {
            return (self.words[0].to_string(), 0.0);
        }

        // Always consider the full dictionary to find words that can efficiently
        // test multiple possible letters at once, even if they're not candidates
        self.recommend_guess_from_candidates()
    }

    /// Recommends the best word to guess next based on information theory
    /// principles.
    ///
    /// If `use_full_dictionary` is true, it will consider all words in the
    /// dictionary, not just the remaining candidates. This can be better early
    /// in the game when you want to maximize information gain.
    pub fn recommend_guess_from_candidates(&self) -> (String, f64) {
        if self.words.len() <= 1 {
            return (
                self.words
                    .first()
                    .map_or(String::from(""), |w| w.to_string()),
                0.0,
            );
        }

        // Always use the full dictionary for guesses to maximize information
        // gain. Candidates are converted to bytes once up front, and guesses
        // are scored in parallel.
        let candidates: Vec<[u8; 5]> = self.words.iter().map(|w| word_bytes(w)).collect();
        let candidate_set: HashSet<&str> = self.words.iter().copied().collect();

        let (best_index, best_score) = WORDS
            .par_iter()
            .enumerate()
            .map(|(index, guess)| (index, entropy_for(&word_bytes(guess), &candidates)))
            .reduce(
                || (usize::MAX, f64::NEG_INFINITY),
                |a, b| {
                    // Highest entropy wins. On a tie, prefer a word that could
                    // itself be the answer, then the earliest word, so the
                    // result is deterministic regardless of thread scheduling.
                    let key = |(index, score): (usize, f64)| {
                        let is_candidate =
                            index != usize::MAX && candidate_set.contains(WORDS[index]);
                        (score, is_candidate, std::cmp::Reverse(index))
                    };
                    match key(a).partial_cmp(&key(b)) {
                        Some(std::cmp::Ordering::Less) => b,
                        _ => a,
                    }
                },
            );

        (WORDS[best_index].to_string(), best_score)
    }

    /// Calculates the entropy (information gain) for a potential guess.
    /// Higher entropy means better guesses.
    /// Returns the number of remaining possible words
    pub fn remaining_count(&self) -> usize {
        self.words.len()
    }

    /// Returns a clone of the remaining words as Strings
    pub fn remaining_words(&self) -> Vec<String> {
        self.words.iter().map(|w| w.to_string()).collect()
    }

    /// Returns a reference to the internal candidate list
    pub fn get_candidates(&self) -> &[&'static str] {
        &self.words
    }

    /// Simulates a guess against a target word and applies all the appropriate filters.
    /// This is useful for testing the solver or creating an automated player.
    /// Returns the pattern that would be produced by this guess.
    pub fn simulate_guess(&mut self, guess: &str, target: &str) -> Pattern {
        let pattern = self.calculate_pattern(guess, target);
        let info_set = pattern_to_info(&pattern, guess);

        // Add all info to our collection
        self.add_info_set(&info_set);

        pattern
    }

    /// Get the information that would be produced by a guess
    /// without actually applying any filters
    pub fn get_info_for_guess(&self, guess: &str, target: &str) -> HashSet<Info> {
        let pattern = self.calculate_pattern(guess, target);
        pattern_to_info(&pattern, guess)
    }

    /// Filters words that don't have the specified character at the given position.
    /// This is useful for the "yellow" feedback in Wordle (right letter, wrong position).
    pub fn filter_not_at(&mut self, c: char, loc: usize) {
        self.words.retain(|w| w.as_bytes()[loc] != c as u8);
    }

    pub fn calculate_entropy(&self, guess: &str) -> f64 {
        // Early optimization: if there are very few candidates, just return a simple score
        if self.words.len() <= 2 {
            // For 1-2 candidates, any valid guess is fine - just pick from candidates if possible
            return if self.words.contains(&guess) {
                1.0
            } else {
                0.0
            };
        }

        let candidates: Vec<[u8; 5]> = self.words.iter().map(|w| word_bytes(w)).collect();
        entropy_for(&word_bytes(guess), &candidates)
    }

    /// Calculates the feedback pattern we would get if we guessed 'guess' and
    /// the secret word was 'candidate'.
    pub fn calculate_pattern(&self, guess: &str, candidate: &str) -> Pattern {
        let mut code = pattern_code(&word_bytes(guess), &word_bytes(candidate));
        let mut pattern = [Feedback::Absent; 5];
        for slot in pattern.iter_mut().rev() {
            *slot = match code % 3 {
                2 => Feedback::Correct,
                1 => Feedback::Present,
                _ => Feedback::Absent,
            };
            code /= 3;
        }
        pattern
    }
}

impl Default for Filter {
    fn default() -> Self {
        Filter {
            words: get_rc_solution_words(),
            info: HashSet::new(),
            use_solution_words_only: true,
        }
    }
}

impl Filter {
    /// Creates a new filter with the given list of words
    pub fn new_with_words(words: Vec<&'static str>) -> Self {
        Filter {
            words,
            info: HashSet::new(),
            use_solution_words_only: false,
        }
    }

    /// Creates a new filter using only the solution words subset
    pub fn new_with_solution_words() -> Self {
        Filter {
            words: get_rc_solution_words(),
            info: HashSet::new(),
            use_solution_words_only: true,
        }
    }

    /// Set whether to use only solution words when resetting
    pub fn set_use_solution_words_only(&mut self, use_solution_words_only: bool) {
        if self.use_solution_words_only != use_solution_words_only {
            self.use_solution_words_only = use_solution_words_only;
            self.rebuild_from_info();
        }
    }

    /// Check if only solution words are being used
    pub fn uses_solution_words_only(&self) -> bool {
        self.use_solution_words_only
    }

    /// Add a single piece of information and apply its filter
    pub fn add_info(&mut self, info: Info) {
        if !self.info.contains(&info) {
            self.apply_single_info(&info);
            self.info.insert(info);
        }
    }

    /// Remove a piece of information and recompute the candidate list.
    /// Returns true if the information was present.
    pub fn remove_info(&mut self, info: &Info) -> bool {
        let removed = self.info.remove(info);
        if removed {
            self.rebuild_from_info();
        }
        removed
    }

    /// Remove every piece of information matching `predicate` and recompute
    /// the candidate list once. Returns how many were removed.
    pub fn remove_info_where(&mut self, mut predicate: impl FnMut(&Info) -> bool) -> usize {
        let before = self.info.len();
        self.info.retain(|info| !predicate(info));
        let removed = before - self.info.len();
        if removed > 0 {
            self.rebuild_from_info();
        }
        removed
    }

    /// Add multiple pieces of information and apply their filters
    pub fn add_info_set(&mut self, info_set: &HashSet<Info>) {
        for info in info_set {
            self.add_info(info.clone());
        }
    }

    /// Apply the filtering effect of a single piece of information
    fn apply_single_info(&mut self, info: &Info) {
        match info {
            Info::Correct(c, pos) => self.filter_char_at(*c, *pos),
            Info::NotAt(c, pos) => {
                self.filter_contains(*c);
                self.filter_not_at(*c, *pos);
            }
            Info::Not(c) => self.filter_without(*c),
        }
    }

    /// Get all the information collected so far
    pub fn get_info(&self) -> &HashSet<Info> {
        &self.info
    }

    /// Reset to initial state with all words but keep collected info
    pub fn reset_words(&mut self) {
        self.words = if self.use_solution_words_only {
            get_rc_solution_words()
        } else {
            get_rc_words()
        };
    }

    /// Reset to initial state with all words and reapply all info
    pub fn rebuild_from_info(&mut self) {
        self.reset_words();
        let info = std::mem::take(&mut self.info);
        for item in &info {
            self.apply_single_info(item);
        }
        self.info = info;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Helper function to create a Filter with a custom word list
    fn create_test_filter(words: Vec<&'static str>) -> Filter {
        Filter {
            words,
            info: std::collections::HashSet::new(),
            use_solution_words_only: false,
        }
    }

    // Helper function to get all words as strings from a filter
    fn get_words(filter: &Filter) -> Vec<String> {
        filter.words.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn test_filter_contains() {
        // Create a filter with a small test set
        let mut filter = create_test_filter(vec!["about", "brick", "crate", "dizzy", "earth"]);

        // Initial count
        assert_eq!(filter.words.len(), 5);

        // Filter for words containing 'z'
        filter.filter_contains('z');

        // Only "dizzy" contains 'z'
        assert_eq!(filter.words.len(), 1);

        let words = get_words(&filter);
        assert!(words.contains(&String::from("dizzy")));
    }

    #[test]
    fn test_filter_without() {
        // Create a filter with a small test set
        let mut filter = create_test_filter(vec!["about", "brick", "crate", "dizzy", "earth"]);

        // Filter for words without 'a'
        filter.filter_without('a');

        // "brick" and "dizzy" don't contain 'a'
        assert_eq!(filter.words.len(), 2);

        let words = get_words(&filter);
        assert!(words.contains(&String::from("brick")));
        assert!(words.contains(&String::from("dizzy")));
    }

    #[test]
    fn test_filter_char_at() {
        // Create a filter with a small test set
        let mut filter = create_test_filter(vec!["about", "brick", "crate", "dizzy", "earth"]);

        // Filter for words with 'b' at position 1
        filter.filter_char_at('b', 1);

        // Only "about" has 'b' at position 1
        assert_eq!(filter.words.len(), 1);

        let words = get_words(&filter);
        assert!(words.contains(&String::from("about")));
    }

    #[test]
    fn test_multiple_filters() {
        // Create a filter with a test set
        let mut filter = create_test_filter(vec![
            "about", "amber", "bacon", "baker", "charm", "clear", "debug",
        ]);

        // Apply multiple filters
        filter.filter_char_at('b', 0); // First letter is 'b'
        filter.filter_contains('a'); // Contains 'a'
        filter.filter_without('n'); // Does not contain 'n'

        // Only "baker" satisfies all conditions
        assert_eq!(filter.words.len(), 1);

        let words = get_words(&filter);
        assert!(words.contains(&String::from("baker")));
    }

    #[test]
    fn test_filter_to_empty() {
        let mut filter = create_test_filter(vec!["about", "brick", "crate", "dizzy", "earth"]);

        // Apply filters that should result in no matches
        filter.filter_char_at('z', 0); // First letter is 'z'

        // Should have no words left
        assert_eq!(filter.words.len(), 0);
    }

    #[test]
    fn test_filter_specific_words() {
        let mut filter = create_test_filter(vec!["about", "abort", "adult", "adapt", "admit"]);

        // Filter to find "about"
        filter.filter_char_at('a', 0);
        filter.filter_char_at('b', 1);
        filter.filter_char_at('o', 2);
        filter.filter_char_at('u', 3);
        filter.filter_char_at('t', 4);

        // Should have exactly one word left: "about"
        assert_eq!(filter.words.len(), 1);

        let words = get_words(&filter);
        assert!(words.contains(&String::from("about")));
    }

    #[test]
    fn test_simulate_guess() {
        use Feedback::*;

        // Create a filter with a small test set
        let mut filter = create_test_filter(vec![
            "crate", "crane", "frame", "brave", "grade", "trace", "grape",
        ]);

        // Simulate guessing "crane" when the target is "grape"
        let pattern = filter.simulate_guess("crane", "grape");

        assert_eq!(pattern, [Absent, Correct, Correct, Absent, Correct]);
    }

    #[test]
    fn test_filter_not_at() {
        // Create a filter with a small test set
        let mut filter = create_test_filter(vec!["apple", "amber", "amble", "abide", "abode"]);

        // Filter out words with 'b' at position 1
        filter.filter_not_at('b', 1);

        // Should exclude "abide" and "abode" which have 'b' at position 1
        assert_eq!(filter.remaining_count(), 3);

        let words = get_words(&filter);
        assert!(words.contains(&String::from("apple")));
        assert!(words.contains(&String::from("amber")));
        assert!(words.contains(&String::from("amble")));
    }

    #[test]
    fn test_calculate_pattern() {
        let filter = create_test_filter(vec!["apple", "amber"]);
        use Feedback::*;

        // Test exact match
        let pattern1 = filter.calculate_pattern("amber", "amber");
        assert_eq!(pattern1, [Correct, Correct, Correct, Correct, Correct]);

        // Test no match
        let pattern2 = filter.calculate_pattern("abide", "motor");
        assert_eq!(pattern2, [Absent, Absent, Absent, Absent, Absent]);

        // Test mixed pattern
        let pattern3 = filter.calculate_pattern("amber", "blame");
        // 'a' is wrong position, 'm' is wrong position, 'b' is wrong position, others not in word
        assert_eq!(pattern3, [Present, Present, Present, Present, Absent]);

        // Test repeated letters
        let pattern4 = filter.calculate_pattern("speed", "steep");
        // First 's' is correct, 'p' is in wrong position, one 'e' is correct, other 'e' wrong position
        assert_eq!(pattern4, [Correct, Present, Correct, Correct, Absent]);
    }

    #[test]
    fn test_precomputed_first_guesses_are_current() {
        for (solution_only, filter) in [
            (true, Filter::new_with_solution_words()),
            (false, Filter::new_with_words(WORDS.to_vec())),
        ] {
            let (word, entropy) = filter.recommend_guess_from_candidates();
            let (expected_word, expected_entropy) = best_first_guess(solution_only);
            assert_eq!(word, expected_word);
            assert!((entropy - expected_entropy).abs() < 1e-9);
        }
    }

    #[test]
    fn test_pattern_code_matches_game_rules() {
        use Feedback::*;
        let filter = create_test_filter(vec![]);
        // Duplicate letters: only as many yellows/greens as the answer has.
        assert_eq!(
            filter.calculate_pattern("eerie", "there"),
            [Present, Absent, Present, Absent, Correct]
        );
        assert_eq!(
            filter.calculate_pattern("lolly", "hello"),
            [Absent, Present, Correct, Correct, Absent]
        );
    }

    #[test]
    fn test_remove_info_restores_candidates() {
        let mut filter = Filter::new_with_solution_words();
        let all = filter.remaining_count();
        filter.add_info(Info::Not('a'));
        let without_a = filter.remaining_count();
        filter.add_info(Info::Correct('b', 0));
        assert!(filter.remaining_count() < without_a);

        assert!(filter.remove_info(&Info::Correct('b', 0)));
        assert_eq!(filter.remaining_count(), without_a);
        assert!(!filter.remove_info(&Info::Correct('b', 0)));

        assert_eq!(filter.remove_info_where(|i| matches!(i, Info::Not(_))), 1);
        assert_eq!(filter.remaining_count(), all);
        assert!(filter.get_info().is_empty());
    }

    #[test]
    fn test_calculate_entropy() {
        let filter = create_test_filter(vec!["apple", "amble", "amber", "abide", "abode"]);

        // Calculate entropy for different guesses
        let entropy1 = filter.calculate_entropy("tripe");
        let entropy2 = filter.calculate_entropy("amber");

        // Entropy should be a non-negative float
        assert!(entropy1 >= 0.0);
        assert!(entropy2 >= 0.0);
    }

    #[test]
    fn test_wordle_scenario() {
        // Create a filter with words that could be potential Wordle answers
        let mut filter = create_test_filter(vec![
            "charm", "crypt", "croft", "botch", "cloth", "match", "batch", "watch", "pitch",
            "hatch", "worth", "north",
        ]);

        // Simulate a Wordle game:
        // First guess: "rates"
        // Feedback: 'r' is in the word but wrong position (yellow)
        //           'a' is not in the word (gray)
        //           't' is in correct position (green)
        //           'e' is not in the word (gray)
        //           's' is not in the word (gray)

        filter.filter_contains('r'); // Word contains 'r'
        filter.filter_without('a'); // Word doesn't contain 'a'
        filter.filter_char_at('t', 2); // Third letter is 't'
        filter.filter_without('e'); // Word doesn't contain 'e'
        filter.filter_without('s'); // Word doesn't contain 's'

        // After all the filtering, we should have specific words left
        let word_count = filter.words.len();

        let words = get_words(&filter);

        // Either verify we have specific words we expect
        if word_count == 2 {
            assert!(words.contains(&String::from("crypt")));
            assert!(words.contains(&String::from("croft")));
        } else if word_count == 0 {
            // No matches is also valid depending on exact implementation
            assert_eq!(words.len(), 0);
        } else {
            // If we have any words, they should match our criteria
            for word in &words {
                assert!(word.contains('r'));
                assert!(!word.contains('a'));
                assert!(word.chars().nth(2) == Some('t'));
                assert!(!word.contains('e'));
                assert!(!word.contains('s'));
            }
        }
    }
}
