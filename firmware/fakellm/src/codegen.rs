//! [`Script`] → Rust source of a `static`, for the firmware's `build.rs` (`cli` feature).
//!
//! ```ignore
//! let loaded = fakellm::load::load(path)?;
//! std::fs::write(out_dir.join("script.rs"), fakellm::codegen::rust_static("SCRIPT", &loaded.script))?;
//! // firmware: include!(concat!(env!("OUT_DIR"), "/script.rs"));
//! ```
//!
//! The output refers to the types as `fakellm::…`, so the firmware depends on `fakellm` (with
//! `default-features = false`).

extern crate std;

use core::fmt::Write;
use std::string::String;

use crate::engine::{Mode, Rule, Script};
use crate::markov::Markov;
use crate::usage::Usage;

/// `pub static <name>: fakellm::Script<'static> = …;`
pub fn rust_static(name: &str, s: &Script) -> String {
    let mut o = String::new();
    let _ = writeln!(o, "// Generated from a fakellm script by fakellm::codegen. Don't edit.");
    let _ = writeln!(o, "pub static {name}: fakellm::Script<'static> = fakellm::Script {{");
    let _ = writeln!(o, "    name: {:?},", s.name);
    let _ = writeln!(o, "    greeting: {:?},", s.greeting);
    let _ = writeln!(o, "    context: {},", s.context);
    let _ = writeln!(o, "    forget: {:?},", s.forget);
    let _ = writeln!(o, "    fuzzy_min: {},", s.fuzzy_min);
    let _ = writeln!(o, "    vars: {},", pairs(s.vars));
    let _ = writeln!(o, "    reflect: {},", pairs(s.reflect));
    let _ = writeln!(o, "    synonyms: {},", pairs(s.synonyms));
    let _ = writeln!(o, "    flags: &{:?},", s.flags);
    let _ = writeln!(o, "    modes: &[");
    for m in s.modes {
        mode(&mut o, m);
    }
    let _ = writeln!(o, "    ],");
    let _ = writeln!(o, "    start_mode: {},", s.start_mode);
    let _ = writeln!(o, "    rules: &[");
    for r in s.rules {
        rule(&mut o, r);
    }
    let _ = writeln!(o, "    ],");
    let _ = writeln!(o, "    markov: {},", markov(&s.markov));
    let _ = writeln!(o, "    usage: {},", usage(&s.usage));
    let _ = writeln!(o, "}};");
    o
}

fn pairs(p: &[(&str, &str)]) -> String {
    let mut o = String::from("&[");
    for (a, b) in p {
        let _ = write!(o, "({a:?}, {b:?}), ");
    }
    o.push(']');
    o
}

fn mode(o: &mut String, m: &Mode) {
    let filters: std::vec::Vec<String> = m.filters.iter().map(|f| std::format!("fakellm::Filter::{f:?}")).collect();
    let _ = writeln!(o, "        fakellm::Mode {{");
    let _ = writeln!(o, "            name: {:?}, title: {:?}, rules: {},", m.name, m.title, m.rules);
    let _ = writeln!(o, "            filters: &[{}],", filters.join(", "));
    let _ = writeln!(o, "            fallback: &{:?},", m.fallback);
    let _ = writeln!(o, "            texts: &{:?},", m.texts);
    match &m.markov {
        Some(chain) => {
            let _ = writeln!(o, "            markov: Some({}),", markov(chain));
        }
        None => {
            let _ = writeln!(o, "            markov: None,");
        }
    }
    let _ = writeln!(o, "        }},");
}

fn rule(o: &mut String, r: &Rule) {
    let _ = writeln!(o, "        fakellm::Rule {{");
    let _ = writeln!(o, "            name: {:?}, patterns: &{:?},", r.name, r.patterns);
    let _ = writeln!(
        o,
        "            modes: {}, needs: {}, unless: {}, sets: {}, clears: {}, goto: {:?}, reset: {},",
        r.modes, r.needs, r.unless, r.sets, r.clears, r.goto, r.reset
    );
    let _ = writeln!(o, "            order: fakellm::Order::{:?}, replies: &{:?},", r.order, r.replies);
    let _ = writeln!(o, "            slash: {}, compact: {}, help: {:?},", r.slash, r.compact, r.help);
    let _ = writeln!(o, "        }},");
}

fn markov(m: &Markov) -> String {
    std::format!(
        "fakellm::Markov {{ words: &{:?}, next_start: &{:?}, next: &{:?}, starts: &{:?}, min_words: {}, max_words: {} }}",
        m.words, m.next_start, m.next, m.starts, m.min_words, m.max_words
    )
}

fn usage(u: &Usage) -> String {
    std::format!(
        "fakellm::Usage {{ context_limit: {}, compact_at: {}, compact_to: {}, compact_forgets: {}, compact_notice: {:?}, quota: {}, notices: &{:?}, kick: {:?} }}",
        u.context_limit, u.compact_at, u.compact_to, u.compact_forgets, u.compact_notice, u.quota, u.notices, u.kick
    )
}
