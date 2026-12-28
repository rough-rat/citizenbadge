//! Output filters: what makes a mode or persona sound different.

use crate::buf::Buf;
use crate::engine::MAX_REPLY;
use crate::rng::Rng;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    /// UPPERCASE
    Upper,
    /// lowercase
    Lower,
    /// Drop vowels except at the start of a word ("quantised to 4 bits": "qntsd t 4 bts").
    NoVowels,
    /// Replace about a fifth of the letters and digits with noise ("temperature 2.0").
    Garble,
    /// Wrap in `{"response": "…"}`.
    Json,
    /// Repeat some words ("as as a large language model").
    Stutter,
}

impl Filter {
    pub const ALL: [(&'static str, Filter); 6] = [
        ("upper", Filter::Upper),
        ("lower", Filter::Lower),
        ("novowels", Filter::NoVowels),
        ("garble", Filter::Garble),
        ("json", Filter::Json),
        ("stutter", Filter::Stutter),
    ];

    pub fn from_name(name: &str) -> Option<Filter> {
        Self::ALL.iter().find(|(n, _)| *n == name).map(|&(_, f)| f)
    }

    pub fn name(self) -> &'static str {
        Self::ALL.iter().find(|(_, f)| *f == self).map(|&(n, _)| n).unwrap_or("?")
    }

    fn apply(self, text: &str, rng: &mut Rng, out: &mut Buf<MAX_REPLY>) {
        match self {
            Filter::Upper => text.chars().for_each(|c| push_char(out, c.to_ascii_uppercase())),
            Filter::Lower => text.chars().for_each(|c| push_char(out, c.to_ascii_lowercase())),
            Filter::NoVowels => {
                let mut previous = ' ';
                for c in text.chars() {
                    let vowel = matches!(c.to_ascii_lowercase(), 'a' | 'e' | 'i' | 'o' | 'u');
                    if !vowel || !previous.is_alphanumeric() {
                        push_char(out, c);
                    }
                    previous = c;
                }
            }
            Filter::Garble => {
                const NOISE: &[u8] = b"#%&@$?!~*^01";
                for c in text.chars() {
                    if c.is_ascii_alphanumeric() && rng.chance(20) {
                        out.push(NOISE[rng.below(NOISE.len())]);
                    } else {
                        push_char(out, c);
                    }
                }
            }
            Filter::Json => {
                out.push_str("{\"response\": \"");
                for c in text.chars() {
                    match c {
                        '"' => out.push_str("\\\""),
                        '\\' => out.push_str("\\\\"),
                        '\n' => out.push_str("\\n"),
                        c => { push_char(out, c); true }
                    };
                }
                out.push_str("\"}");
            }
            Filter::Stutter => {
                for (i, word) in text.split(' ').enumerate() {
                    if i > 0 {
                        out.push(b' ');
                    }
                    if word.len() > 1 && rng.chance(12) {
                        out.push_str(word);
                        out.push(b' ');
                    }
                    out.push_str(word);
                }
            }
        }
    }
}

fn push_char(out: &mut Buf<MAX_REPLY>, c: char) {
    let mut utf8 = [0; 4];
    out.push_str(c.encode_utf8(&mut utf8));
}

/// Run `text` through `filters` in order.
pub fn apply(filters: &[Filter], text: &str, rng: &mut Rng, out: &mut impl core::fmt::Write) {
    let mut a = Buf::<MAX_REPLY>::new();
    let mut b = Buf::<MAX_REPLY>::new();
    a.push_str(text);
    for filter in filters {
        b.clear();
        filter.apply(a.as_str(), rng, &mut b);
        core::mem::swap(&mut a, &mut b);
    }
    let _ = out.write_str(a.as_str());
}
