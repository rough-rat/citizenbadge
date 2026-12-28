//! Fake token accounting: the context window that "compacts" and the 5-hour limit that kicks the
//! client out.
//!
//! Every non-command message and its reply cost [`tokens`] of their text. The context count drops
//! to `compact_to` when it reaches `compact_at` (or on a rule with `compact`); the quota count only
//! grows. Notices about both are "system" lines after the reply, without the mode's filters.

use core::fmt::Write;

use crate::buf::Buf;
use crate::engine::{Outcome, Script, Session, MAX_FLAGS, MAX_REPLY};
use crate::text::Words;

/// Limits and notices; all zero/empty: no accounting.
pub struct Usage<'a> {
    /// The context size `/usage` reports.
    pub context_limit: u16,
    /// Compact when the context reaches this many tokens (0: never).
    pub compact_at: u16,
    /// Tokens left after compacting (at most half of what there was).
    pub compact_to: u16,
    /// Compacting forgets flags set before the current message.
    pub compact_forgets: bool,
    pub compact_notice: &'a str,
    /// Tokens in the 5-hour limit (0: none). At 100 % the session ends.
    pub quota: u32,
    /// (percent, text): shown once when the quota use passes the percentage.
    pub notices: &'a [(u8, &'a str)],
    /// Shown when the quota is used up.
    pub kick: &'a str,
}

impl Usage<'_> {
    pub const NONE: Usage<'static> = Usage {
        context_limit: 0,
        compact_at: 0,
        compact_to: 0,
        compact_forgets: false,
        compact_notice: "",
        quota: 0,
        notices: &[],
        kick: "",
    };
}

/// Template variables filled in from the session.
pub const DYNAMIC_VARS: &[&str] = &[
    "tokens",
    "context_limit",
    "context_pct",
    "compact_at",
    "compacted_from",
    "quota",
    "quota_used",
    "quota_pct",
    "commands",
    "model",
];

/// Fake token count: about 4 bytes per token.
pub fn tokens(text: &str) -> u16 {
    text.len().div_ceil(4).min(u16::MAX as usize) as u16
}

impl Session {
    /// Share of the 5-hour limit used, in percent (0 without a limit).
    pub fn quota_pct(&self, script: &Script) -> u32 {
        match script.usage.quota {
            0 => 0,
            q => (self.quota_used as u64 * 100 / q as u64) as u32,
        }
    }

    /// Count a message and its reply.
    pub(crate) fn count(&mut self, input: &str, reply: &str) {
        let n = tokens(input).saturating_add(tokens(reply));
        self.context_tokens = self.context_tokens.saturating_add(n);
        self.quota_used = self.quota_used.saturating_add(n as u32);
    }

    /// After a reply: compact if due, show quota notices, kick if the quota is used up. `slash`:
    /// the input was a command (which isn't a message, so no flag counts as set "now").
    pub(crate) fn after_reply(&mut self, script: &Script, compact: bool, slash: bool, outcome: &mut Outcome, out: &mut impl Write) {
        let usage = &script.usage;
        if compact || (usage.compact_at > 0 && self.context_tokens >= usage.compact_at) {
            self.compacted_from = self.context_tokens;
            // the "summary": compact_to, or half of a context that is already small
            self.context_tokens = (self.context_tokens / 2).min(usage.compact_to);
            if usage.compact_forgets {
                for flag in 0..MAX_FLAGS {
                    if slash || self.flag_turn[flag] < self.turn {
                        self.flags &= !(1 << flag);
                    }
                }
            }
            outcome.compacted = true;
            self.system(script, usage.compact_notice, out);
        }
        if usage.quota == 0 {
            return;
        }
        let pct = self.quota_pct(script);
        let mut newest = None;
        for (i, &(at, text)) in usage.notices.iter().enumerate().take(32) {
            if pct >= at as u32 && self.notices & 1 << i == 0 {
                self.notices |= 1 << i;
                newest = Some(text);
            }
        }
        if pct >= 100 {
            self.kicked = true;
            outcome.disconnect = true;
            self.system(script, usage.kick, out);
        } else if let Some(text) = newest {
            self.system(script, text, out);
        }
    }

    /// A "system" line after the reply: expanded, unfiltered.
    pub(crate) fn system(&mut self, script: &Script, template: &str, out: &mut impl Write) {
        if template.is_empty() {
            return;
        }
        let mut text = Buf::<MAX_REPLY>::new();
        self.expand(script, template, &Words::parse("", &[]), None, &mut text, 0, &mut None);
        let _ = out.write_char('\n');
        let _ = out.write_str(text.as_str());
    }

    /// Write a [`DYNAMIC_VARS`] value; `false` if `name` isn't one.
    pub(crate) fn dynamic_var(&self, script: &Script, name: &str, out: &mut Buf<MAX_REPLY>) -> bool {
        let u = &script.usage;
        let _ = match name {
            "tokens" => write!(out, "{}", self.context_tokens),
            "context_limit" => write!(out, "{}", u.context_limit),
            "context_pct" => write!(out, "{}", self.context_tokens as u32 * 100 / (u.context_limit as u32).max(1)),
            "compact_at" => write!(out, "{}", u.compact_at),
            "compacted_from" => write!(out, "{}", self.compacted_from),
            "quota" => write!(out, "{}", u.quota),
            "quota_used" => write!(out, "{}", self.quota_used),
            "quota_pct" => write!(out, "{}", self.quota_pct(script)),
            "model" => {
                let mode = &script.modes[self.mode as usize];
                out.push_str(if mode.title.is_empty() { mode.name } else { mode.title });
                Ok(())
            }
            "commands" => {
                let mut first = true;
                for rule in script.rules.iter().filter(|r| r.slash && !r.help.is_empty()) {
                    if !first {
                        out.push(b'\n');
                    }
                    first = false;
                    out.push_str(rule.help);
                }
                Ok(())
            }
            _ => return false,
        };
        true
    }
}
