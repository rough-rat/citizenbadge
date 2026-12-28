//! Scripts, sessions and one conversation turn.

use core::fmt::Write;

use crate::buf::Buf;
use crate::filter::{self, Filter};
use crate::markov::Markov;
use crate::pattern::{matches, Match};
use crate::rng::Rng;
use crate::text::Words;
use crate::usage::Usage;

/// Most rules in a script (per-rule reply counters live in the session).
pub const MAX_RULES: usize = 64;
/// Most distinct flags (a `u32` bit set).
pub const MAX_FLAGS: usize = 32;
/// Most modes (a `u32` bit set in rule conditions).
pub const MAX_MODES: usize = 32;
/// Longest reply (bytes) before filters; the rest is cut off.
pub const MAX_REPLY: usize = 512;
/// How deep `{var}` references inside variables are expanded.
const MAX_VAR_DEPTH: u8 = 3;

/// A persona: everything a device says, as borrowed tables.
pub struct Script<'a> {
    pub name: &'a str,
    /// Sent when a client connects.
    pub greeting: &'a str,
    /// Flags are forgotten this many turns after they were set ("context window").
    pub context: u8,
    /// Shown before the reply when flags were just forgotten (empty: nothing).
    pub forget: &'a str,
    /// Pattern words with at least this many letters also match with one typo.
    pub fuzzy_min: u8,
    /// `{name}` in a template is replaced by the value (expanded recursively).
    pub vars: &'a [(&'a str, &'a str)],
    /// Word swaps for captures (`my` → `your`).
    pub reflect: &'a [(&'a str, &'a str)],
    /// Input word replacements, before matching (`dont` → `do not`, `babcia` → `grandma`).
    pub synonyms: &'a [(&'a str, &'a str)],
    /// Flag names, for debugging; bit `i` of a flag set is `flags[i]`.
    pub flags: &'a [&'a str],
    pub modes: &'a [Mode<'a>],
    /// The mode a session starts in.
    pub start_mode: u8,
    /// Sorted by priority, highest first.
    pub rules: &'a [Rule<'a>],
    pub markov: Markov<'a>,
    /// Fake token accounting (context compaction, 5-hour limit).
    pub usage: Usage<'a>,
}

/// A state of the persona with its own output style and fallback replies.
/// A state of the persona with its own output style and fallback replies; also used for the
/// models of `/model`.
pub struct Mode<'a> {
    pub name: &'a str,
    /// Shown as `{model}`.
    pub title: &'a str,
    /// `false`: the persona's rules are skipped (commands still work), every reply is a fallback.
    pub rules: bool,
    pub filters: &'a [Filter],
    /// Replies when no rule matches; empty: those of the start mode.
    pub fallback: &'a [&'a str],
    /// If not empty, used instead of `fallback`: one at random, verbatim (not expanded).
    pub texts: &'a [&'a str],
    /// Chain for `{markov}` in this mode; `None`: the script's.
    pub markov: Option<Markov<'a>>,
}

pub struct Rule<'a> {
    pub name: &'a str,
    /// Any one of them has to match.
    pub patterns: &'a [&'a str],
    /// Modes the rule applies in (bit set); 0: all.
    pub modes: u32,
    /// Flags that have to be set.
    pub needs: u32,
    /// Flags that must not be set.
    pub unless: u32,
    pub sets: u32,
    pub clears: u32,
    /// Switch to this mode.
    pub goto: Option<u8>,
    /// Start over: start mode, no flags, reply counters cleared.
    pub reset: bool,
    pub order: Order,
    pub replies: &'a [&'a str],
    /// A slash command: only tried for input starting with `/`, and the only rules tried for it.
    pub slash: bool,
    /// Compact the context (see [`Usage`]).
    pub compact: bool,
    /// Line for `{commands}` (slash commands; empty: not listed).
    pub help: &'a str,
}

/// Which reply a rule gives the n-th time it matches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    /// 1, 2, 3, 1, 2, 3, …
    Loop,
    /// 1, 2, 3, 3, 3, … (for "the second try gets half of it")
    Stay,
    /// Any.
    Random,
}

/// Outside knowledge for `{wiki}` (e.g. Wikipedia on the unit's microSD card).
pub trait Knowledge {
    /// Write something about a phrase of `input` (normalised words); `false`: nothing known
    /// (then `{wiki}` becomes `{markov}`).
    fn lookup(&mut self, input: &str, out: &mut dyn Write) -> bool;
}

/// What happened in a turn, for debugging and logs.
#[derive(Clone, Copy, Debug, Default)]
pub struct Outcome {
    /// Index of the rule that matched, or `None` for a fallback.
    pub rule: Option<u8>,
    /// Flags forgotten at the start of the turn.
    pub forgotten: u32,
    /// `{wiki}` found something.
    pub wiki: bool,
    /// The context was compacted after the reply.
    pub compacted: bool,
    /// The 5-hour limit is used up: end the session (on the unit: disconnect).
    pub disconnect: bool,
}

/// One conversation's state.
#[derive(Clone)]
pub struct Session {
    pub mode: u8,
    pub flags: u32,
    /// Turn in which each flag was set.
    pub(crate) flag_turn: [u16; MAX_FLAGS],
    pub turn: u16,
    /// How often each rule matched.
    hits: [u8; MAX_RULES],
    pub rng: Rng,
    /// Fake tokens in the context window.
    pub context_tokens: u16,
    /// Fake tokens used of the 5-hour limit.
    pub quota_used: u32,
    /// Quota notices already shown (bit per notice).
    pub(crate) notices: u32,
    /// Context tokens before the last compaction.
    pub(crate) compacted_from: u16,
    /// The quota ran out; every further input only gets the kick notice.
    pub kicked: bool,
    /// `{wiki}` found something this turn.
    wiki_hit: bool,
}

impl Session {
    pub fn new(script: &Script, seed: u32) -> Self {
        Session {
            mode: script.start_mode,
            flags: 0,
            flag_turn: [0; MAX_FLAGS],
            turn: 0,
            hits: [0; MAX_RULES],
            rng: Rng::new(seed),
            context_tokens: 0,
            quota_used: 0,
            notices: 0,
            compacted_from: 0,
            kicked: false,
            wiki_hit: false,
        }
    }

    /// New chat: mode, flags, reply counters and context back to the start. The 5-hour limit and
    /// the random generator carry on.
    pub fn reset(&mut self, script: &Script) {
        *self = Session {
            rng: self.rng,
            quota_used: self.quota_used,
            notices: self.notices,
            kicked: self.kicked,
            ..Session::new(script, 1)
        };
    }

    /// Turns left before a flag is forgotten.
    pub fn flag_ttl(&self, script: &Script, flag: usize) -> u16 {
        (self.flag_turn[flag] + script.context as u16).saturating_sub(self.turn)
    }

    /// The greeting, through the start mode's filters.
    pub fn greet(&mut self, script: &Script, out: &mut impl Write) {
        let mut text = Buf::<MAX_REPLY>::new();
        self.expand(script, script.greeting, &Words::parse("", &[]), None, &mut text, 0, &mut None);
        filter::apply(script.modes[self.mode as usize].filters, text.as_str(), &mut self.rng, out);
    }

    /// Answer one line of input. Slash commands (`/…`) only go to rules with `slash`, aren't
    /// counted as tokens, don't advance the context window and skip the mode's filters.
    pub fn respond(&mut self, script: &Script, input: &str, out: &mut impl Write) -> Outcome {
        self.respond_with(script, input, out, None)
    }

    /// [`Session::respond`] with a source for `{wiki}`.
    pub fn respond_with(&mut self, script: &Script, input: &str, out: &mut impl Write, knowledge: Option<&mut dyn Knowledge>) -> Outcome {
        let mut knowledge = knowledge;
        self.wiki_hit = false;
        let mut outcome = Outcome::default();
        if self.kicked {
            self.system(script, script.usage.kick, out);
            outcome.disconnect = true;
            return outcome;
        }
        let slash = input.trim_start().starts_with('/');
        if !slash {
            self.turn = self.turn.saturating_add(1);
            for flag in 0..MAX_FLAGS {
                if self.flags & 1 << flag != 0 && self.turn - self.flag_turn[flag] > script.context as u16 {
                    self.flags &= !(1 << flag);
                    outcome.forgotten |= 1 << flag;
                }
            }
        }

        let words = Words::parse(input, script.synonyms);
        let model_rules = script.modes[self.mode as usize].rules;
        let found = script.rules.iter().enumerate().find_map(|(i, rule)| {
            let applies = rule.slash == slash
                && (slash || model_rules)
                && (rule.modes == 0 || rule.modes & 1 << self.mode != 0)
                && self.flags & rule.needs == rule.needs
                && self.flags & rule.unless == 0;
            if !applies {
                return None;
            }
            rule.patterns.iter().find_map(|p| matches(p, &words, script.fuzzy_min)).map(|m| (i, m))
        });

        let mut text = Buf::<MAX_REPLY>::new();
        let mut compact = false;
        if outcome.forgotten != 0 && !script.forget.is_empty() {
            text.push_str(script.forget);
            text.push(b'\n');
        }
        match found {
            Some((i, m)) => {
                outcome.rule = Some(i as u8);
                let rule = &script.rules[i];
                let hits = self.hits[i] as usize;
                self.hits[i] = self.hits[i].saturating_add(1);
                let reply = match rule.order {
                    Order::Loop => hits % rule.replies.len(),
                    Order::Stay => hits.min(rule.replies.len() - 1),
                    Order::Random => self.rng.below(rule.replies.len()),
                };
                if rule.reset {
                    self.reset(script);
                }
                self.flags &= !rule.clears;
                self.flags |= rule.sets;
                for flag in 0..MAX_FLAGS {
                    if rule.sets & 1 << flag != 0 {
                        self.flag_turn[flag] = self.turn;
                    }
                }
                if let Some(mode) = rule.goto {
                    self.mode = mode;
                }
                compact = rule.compact;
                self.expand(script, rule.replies[reply], &words, Some(&m), &mut text, 0, &mut knowledge);
            }
            None if slash => {
                text.push_str("Unknown command.");
            }
            None => {
                let mode = &script.modes[self.mode as usize];
                if !mode.texts.is_empty() {
                    text.push_str(mode.texts[self.rng.below(mode.texts.len())]);
                }
                let fallback = match mode.fallback {
                    _ if !mode.texts.is_empty() => &[][..],
                    [] => script.modes[script.start_mode as usize].fallback,
                    f => f,
                };
                if !fallback.is_empty() {
                    let t = fallback[self.rng.below(fallback.len())];
                    self.expand(script, t, &words, None, &mut text, 0, &mut knowledge);
                }
            }
        }
        let filters = if slash { &[][..] } else { script.modes[self.mode as usize].filters };
        filter::apply(filters, text.as_str(), &mut self.rng, out);
        if !slash {
            self.count(input, text.as_str());
        }
        self.after_reply(script, compact, slash, &mut outcome, out);
        outcome.wiki = self.wiki_hit;
        outcome
    }

    /// Expand a reply template: `$1`…`$9` (captures, reflected), `{markov}` (filler text), `{wiki}`
    /// ([`Knowledge`] about the input, else `{markov}`),
    /// `{var}` (script variables, [`crate::DYNAMIC_VARS`]), `$$` (a dollar sign).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn expand(
        &mut self,
        script: &Script,
        template: &str,
        words: &Words,
        m: Option<&Match>,
        out: &mut Buf<MAX_REPLY>,
        depth: u8,
        knowledge: &mut Option<&mut dyn Knowledge>,
    ) {
        let mut rest = template;
        while let Some(i) = rest.find(['$', '{']) {
            out.push_str(&rest[..i]);
            rest = &rest[i..];
            let b = rest.as_bytes();
            if b[0] == b'$' {
                match b.get(1) {
                    Some(d @ b'1'..=b'9') => {
                        if let Some(m) = m {
                            let n = (d - b'1') as usize;
                            if n < m.count as usize {
                                let (start, end) = m.captures[n];
                                for (k, w) in (start..end).enumerate() {
                                    if k > 0 {
                                        out.push(b' ');
                                    }
                                    let w = words.get(w as usize);
                                    let r = script.reflect.iter().find(|(from, _)| *from == w);
                                    out.push_str(r.map_or(w, |(_, to)| to));
                                }
                            }
                        }
                        rest = &rest[2..];
                    }
                    Some(b'$') => {
                        out.push(b'$');
                        rest = &rest[2..];
                    }
                    _ => {
                        out.push(b'$');
                        rest = &rest[1..];
                    }
                }
            } else {
                let Some(end) = rest.find('}') else { break };
                let name = &rest[1..end];
                let wiki = name == "wiki"
                    && match knowledge.as_deref_mut() {
                        Some(k) => k.lookup(words.as_str(), out),
                        None => false,
                    };
                if wiki {
                    self.wiki_hit = true;
                } else if name == "markov" || name == "wiki" {
                    let markov = script.modes[self.mode as usize].markov.unwrap_or(script.markov);
                    markov.generate(&mut self.rng, words, out);
                } else if self.dynamic_var(script, name, out) {
                    // filled in
                } else if let Some((_, value)) = script.vars.iter().find(|(n, _)| *n == name) {
                    if depth < MAX_VAR_DEPTH {
                        self.expand(script, value, words, None, out, depth + 1, knowledge);
                    } else {
                        out.push_str(value);
                    }
                } else {
                    out.push_str(&rest[..=end]);
                }
                rest = &rest[end + 1..];
            }
        }
        out.push_str(rest);
    }
}
