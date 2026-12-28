//! Word-level bigram Markov chain for filler text.
//!
//! The table is built offline (or by [`crate::load`] on a PC) from a corpus: every distinct token
//! (punctuation kept, so the output has some) and, for each, the list of tokens that followed it.
//! A successor that followed several times is listed several times, which weights the choice.

use core::fmt::Write;

use crate::rng::Rng;
use crate::text::Words;

#[derive(Clone, Copy)]
pub struct Markov<'a> {
    /// Distinct tokens of the corpus.
    pub words: &'a [&'a str],
    /// Successors of `words[i]` are `next[next_start[i]..next_start[i + 1]]`.
    pub next_start: &'a [u32],
    /// Successor word indices.
    pub next: &'a [u16],
    /// Words that start a sentence in the corpus.
    pub starts: &'a [u16],
    /// Stop at the first sentence end after this many words…
    pub min_words: u8,
    /// …or after this many words in any case.
    pub max_words: u8,
}

impl Markov<'_> {
    pub const EMPTY: Markov<'static> =
        Markov { words: &[], next_start: &[0], next: &[], starts: &[], min_words: 0, max_words: 0 };

    /// Write a run of filler text. If a word of `topic` (min. 4 letters) is in the corpus, the text
    /// starts there, so it seems to be about what the player said.
    pub fn generate(&self, rng: &mut Rng, topic: &Words, out: &mut impl Write) {
        if self.words.is_empty() {
            return;
        }
        let mut current = self.pick_start(rng, topic);
        let mut count = 0;
        loop {
            let word = self.words[current];
            if count > 0 {
                let _ = out.write_char(' ');
            }
            let _ = out.write_str(word);
            count += 1;
            let sentence_end = word.ends_with(['.', '!', '?']);
            if sentence_end && count >= self.min_words {
                return;
            }
            let (a, b) = (self.next_start[current] as usize, self.next_start[current + 1] as usize);
            if count >= self.max_words || a == b {
                if !sentence_end {
                    let _ = out.write_str("...");
                }
                return;
            }
            current = self.next[a + rng.below(b - a)] as usize;
        }
    }

    fn pick_start(&self, rng: &mut Rng, topic: &Words) -> usize {
        // a random input word that the corpus knows, if any
        let mut found = None;
        let mut seen = 0;
        for word in topic.iter().filter(|w| w.len() >= 4) {
            for (i, token) in self.words.iter().enumerate() {
                if same_word(token, word) {
                    seen += 1;
                    if rng.below(seen) == 0 {
                        found = Some(i);
                    }
                    break;
                }
            }
        }
        match found {
            Some(i) => i,
            None if !self.starts.is_empty() => self.starts[rng.below(self.starts.len())] as usize,
            None => rng.below(self.words.len()),
        }
    }
}

/// Corpus token (any case, punctuation) equals a normalised input word.
fn same_word(token: &str, word: &str) -> bool {
    let mut letters = token
        .bytes()
        .filter(|b| b.is_ascii_alphanumeric() || *b >= 0x80)
        .map(|b| b.to_ascii_lowercase());
    word.bytes().all(|w| letters.next() == Some(w)) && letters.next().is_none()
}
