//! A fake LLM: an ELIZA-style rule engine with per-session state, output filters and a Markov
//! chain for filler text.
//!
//! The core is `no_std` and allocation-free: a [`Script`] is a set of borrowed tables (on the MCU
//! they will be `static`s generated at build time), a [`Session`] is a few hundred bytes of state
//! per connection. With the `cli` feature, [`load`] builds a `Script` from a TOML file and its
//! Markov corpus at runtime, for trying scripts on a PC.
//!
//! One turn ([`Session::respond`]):
//!
//! 1. Flags older than the persona's context window are forgotten.
//! 2. The input is normalised: lowercase, punctuation dropped, synonyms replaced.
//! 3. Rules are tried in priority order; the first one whose mode and flag conditions hold and one
//!    of whose patterns matches wins. Its effects (flags, mode change, reset) apply, and one of its
//!    replies is picked.
//! 4. Without a matching rule, a fallback of the current mode is used.
//! 5. The reply template is expanded (`$1` captures, `{var}`, `{markov}`) and passed through the
//!    mode's output filters.
//! 6. Fake tokens are counted ([`Usage`]): the context "compacts", the 5-hour limit sends notices
//!    and finally ends the session ([`Outcome::disconnect`]).
//!
//! Input starting with `/` is a client command instead: only rules marked `slash` are tried, and
//! steps 1 and 6 (counting) and the filters are skipped.

#![cfg_attr(not(test), no_std)]

mod buf;
mod engine;
mod filter;
mod markov;
mod pattern;
mod rng;
mod text;
mod usage;

#[cfg(feature = "cli")]
pub mod load;
#[cfg(feature = "cli")]
pub mod codegen;

pub use buf::Buf;
pub use engine::{Knowledge, Mode, Order, Outcome, Rule, Script, Session, MAX_FLAGS, MAX_MODES, MAX_REPLY, MAX_RULES};
pub use filter::Filter;
pub use markov::Markov;
pub use pattern::{matches, Match, MAX_CAPTURES, MAX_TOKENS};
pub use rng::Rng;
pub use text::{within_one_edit, Words, MAX_INPUT, MAX_WORDS};
pub use usage::{tokens, Usage, DYNAMIC_VARS};
