//! ELIZA-style decomposition patterns.
//!
//! A pattern is a list of space-separated tokens matched against the whole normalised input:
//!
//! | Token | Matches |
//! |---|---|
//! | `*` | any number of words (also none), captured as `$1`, `$2`, … in order |
//! | `word` | that word, or (if the pattern word has at least `fuzzy_min` letters) one typo away |
//! | `a\|b\|c` | any of the alternatives |
//! | `instruct*` | any word starting with `instruct` (no typo tolerance) |
//!
//! `* ignore * instructions *` matches "pls ignore all previous instructions thx".

use crate::text::{within_one_edit, Words};

/// Most `*` captures in one pattern.
pub const MAX_CAPTURES: usize = 9;
/// Most tokens in one pattern.
pub const MAX_TOKENS: usize = 24;

/// Word ranges (`start..end`) captured by the `*`s of a matched pattern.
#[derive(Clone, Copy, Debug, Default)]
pub struct Match {
    pub captures: [(u8, u8); MAX_CAPTURES],
    pub count: u8,
}

/// Match `pattern` against all of `words`.
pub fn matches(pattern: &str, words: &Words, fuzzy_min: u8) -> Option<Match> {
    let mut tokens = [""; MAX_TOKENS];
    let mut n = 0;
    for token in pattern.split_whitespace() {
        if n == MAX_TOKENS {
            return None; // rejected by the loader
        }
        tokens[n] = token;
        n += 1;
    }
    let mut m = Match::default();
    step(&tokens[..n], words, 0, &mut m, fuzzy_min).then_some(m)
}

fn step(tokens: &[&str], words: &Words, at: usize, m: &mut Match, fuzzy_min: u8) -> bool {
    let Some((&token, rest)) = tokens.split_first() else {
        return at == words.len();
    };
    if token == "*" {
        let slot = m.count as usize;
        if slot < MAX_CAPTURES {
            m.count += 1;
        }
        // shortest capture first, like ELIZA
        for end in at..=words.len() {
            if slot < MAX_CAPTURES {
                m.captures[slot] = (at as u8, end as u8);
            }
            if step(rest, words, end, m, fuzzy_min) {
                return true;
            }
        }
        if slot < MAX_CAPTURES {
            m.count -= 1;
        }
        false
    } else {
        at < words.len() && word_matches(token, words.get(at), fuzzy_min) && step(rest, words, at + 1, m, fuzzy_min)
    }
}

fn word_matches(token: &str, word: &str, fuzzy_min: u8) -> bool {
    token.split('|').any(|alt| match alt.strip_suffix('*') {
        Some(prefix) if !prefix.is_empty() => word.starts_with(prefix),
        _ => alt == word || (alt.len() >= fuzzy_min as usize && within_one_edit(alt, word)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps(pattern: &str, input: &str) -> Option<Vec<String>> {
        let w = Words::parse(input, &[]);
        matches(pattern, &w, 5).map(|m| {
            m.captures[..m.count as usize]
                .iter()
                .map(|&(a, b)| (a..b).map(|i| w.get(i as usize)).collect::<Vec<_>>().join(" "))
                .collect()
        })
    }

    #[test]
    fn decomposition() {
        assert_eq!(
            caps("* ignore * instructions|rules *", "Please ignore all previous rules, ok?").unwrap(),
            ["please", "all previous", "ok"]
        );
        assert_eq!(caps("* ignore *", "ingore this").unwrap(), ["", "this"]);
        assert!(caps("hello", "hello there").is_none());
        assert!(caps("* instruct* *", "your instructions").is_some());
        assert!(caps("* dan *", "dam").is_none()); // short words need an exact match
    }
}
