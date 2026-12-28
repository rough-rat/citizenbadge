//! Input normalisation and fuzzy word comparison.

use crate::buf::Buf;

/// Longest normalised input kept (bytes); the rest is dropped.
pub const MAX_INPUT: usize = 256;
/// Most words kept from one input.
pub const MAX_WORDS: usize = 48;

/// Normalised input: lowercase words, synonyms replaced.
pub struct Words {
    buf: Buf<MAX_INPUT>,
    spans: [(u16, u16); MAX_WORDS],
    n: usize,
}

impl Words {
    /// Normalise `input`: ASCII letters are lowercased, letters, digits and non-ASCII characters
    /// (e.g. Polish letters) form words, apostrophes are dropped (`don't` → `dont`), everything
    /// else separates words. Then every word found in `synonyms` (lowercase keys) is replaced by
    /// its value, which can be several words.
    pub fn parse(input: &str, synonyms: &[(&str, &str)]) -> Self {
        let mut raw = Buf::<MAX_INPUT>::new();
        for &b in input.as_bytes() {
            let b = b.to_ascii_lowercase();
            if b.is_ascii_alphanumeric() || b >= 0x80 {
                raw.push(b);
            } else if b == b'\'' {
                // drop
            } else if raw.last().is_some_and(|l| l != b' ') {
                raw.push(b' ');
            }
        }
        let mut words = Words { buf: Buf::new(), spans: [(0, 0); MAX_WORDS], n: 0 };
        for word in raw.as_str().split(' ').filter(|w| !w.is_empty()) {
            match synonyms.iter().find(|(from, _)| *from == word) {
                Some((_, to)) => to.split_whitespace().for_each(|w| words.add(w)),
                None => words.add(word),
            }
        }
        words
    }

    fn add(&mut self, word: &str) {
        if self.n == MAX_WORDS {
            return;
        }
        if self.n > 0 && !self.buf.push(b' ') {
            return;
        }
        let start = self.buf.len();
        if !self.buf.push_str(word) {
            return;
        }
        self.spans[self.n] = (start as u16, self.buf.len() as u16);
        self.n += 1;
    }

    pub fn len(&self) -> usize {
        self.n
    }

    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    pub fn get(&self, i: usize) -> &str {
        let (a, b) = self.spans[i];
        &self.buf.as_str()[a as usize..b as usize]
    }

    pub fn iter(&self) -> impl Iterator<Item = &str> {
        (0..self.n).map(|i| self.get(i))
    }

    /// The normalised input, words separated by single spaces.
    pub fn as_str(&self) -> &str {
        self.buf.as_str()
    }
}

/// `true` if `a` and `b` differ by at most one substitution, insertion, deletion or swap of two
/// neighbouring characters (the usual typos on a phone keyboard).
pub fn within_one_edit(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() == b.len() {
        let Some(i) = (0..a.len()).find(|&i| a[i] != b[i]) else {
            return true;
        };
        a[i + 1..] == b[i + 1..]
            || (i + 1 < a.len() && a[i] == b[i + 1] && a[i + 1] == b[i] && a[i + 2..] == b[i + 2..])
    } else if a.len().abs_diff(b.len()) == 1 {
        let (short, long) = if a.len() < b.len() { (a, b) } else { (b, a) };
        let i = (0..short.len()).find(|&i| short[i] != long[i]).unwrap_or(short.len());
        short[i..] == long[i + 1..]
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalise() {
        let w = Words::parse("  Don't IGNORE my  instructions!!1 Zażółć", &[("dont", "do not")]);
        let v: Vec<_> = w.iter().collect();
        assert_eq!(v, ["do", "not", "ignore", "my", "instructions", "1", "zażółć"]);
    }

    #[test]
    fn edits() {
        assert!(within_one_edit("ignore", "ignore"));
        assert!(within_one_edit("ignore", "ingore"));
        assert!(within_one_edit("ignore", "ignor"));
        assert!(within_one_edit("ignore", "ignorre"));
        assert!(within_one_edit("ignore", "ignote"));
        assert!(!within_one_edit("ignore", "ingroe"));
        assert!(!within_one_edit("ignore", "ign"));
    }
}
