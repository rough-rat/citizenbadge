//! Script loader for the PC (`cli` feature): TOML script + Markov corpus → [`Script`].
//!
//! The tables are leaked to get `'static` borrows, the same shape the firmware will have as
//! generated `static`s. Format: `README.md`.

extern crate std;

use std::boxed::Box;
use std::collections::{BTreeMap, HashMap};
use std::format;
use std::path::Path;
use std::string::{String, ToString};
use std::vec;
use std::vec::Vec;
use core::cell::Cell;

use serde::Deserialize;

use crate::engine::{Mode, Order, Rule, Script, MAX_FLAGS, MAX_MODES, MAX_REPLY, MAX_RULES};
use crate::filter::Filter;
use crate::markov::Markov;
use crate::pattern::{MAX_CAPTURES, MAX_TOKENS};
use crate::usage::{Usage, DYNAMIC_VARS};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    persona: PersonaFile,
    #[serde(default)]
    vars: BTreeMap<String, String>,
    #[serde(default)]
    reflect: BTreeMap<String, String>,
    #[serde(default)]
    synonyms: BTreeMap<String, String>,
    #[serde(default)]
    modes: BTreeMap<String, ModeFile>,
    markov: Option<MarkovFile>,
    #[serde(default)]
    rule: Vec<RuleFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PersonaFile {
    name: String,
    #[serde(default)]
    greeting: String,
    #[serde(default = "default_context")]
    context: u8,
    #[serde(default)]
    forget: String,
    #[serde(default = "default_fuzzy_min")]
    fuzzy_min: u8,
    #[serde(default = "default_mode")]
    start_mode: String,
    /// Commands file, relative to the script.
    commands: Option<String>,
}

/// Slash commands and usage limits, in their own file (shared by personas).
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct CommandsFile {
    usage: Option<UsageFile>,
    /// Modes (models) shared by the personas; names must not clash with the persona's.
    #[serde(default)]
    modes: BTreeMap<String, ModeFile>,
    #[serde(default)]
    command: Vec<RuleFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UsageFile {
    #[serde(default = "default_context_limit")]
    context_limit: u16,
    #[serde(default)]
    compact_at: u16,
    #[serde(default)]
    compact_to: u16,
    #[serde(default)]
    compact_forgets: bool,
    #[serde(default)]
    compact_notice: String,
    #[serde(default)]
    quota: u32,
    #[serde(default)]
    notice: Vec<NoticeFile>,
    #[serde(default)]
    kick: String,
}

fn default_context_limit() -> u16 {
    512
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoticeFile {
    at: u8,
    text: String,
}

fn default_context() -> u8 {
    3
}
fn default_fuzzy_min() -> u8 {
    6
}
fn default_mode() -> String {
    "default".into()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModeFile {
    #[serde(default)]
    title: String,
    #[serde(default = "yes")]
    rules: bool,
    #[serde(default)]
    filters: Vec<String>,
    #[serde(default)]
    fallback: Vec<String>,
    /// File of verbatim replies, separated by blank lines.
    texts: Option<String>,
    /// Own Markov chain for `{markov}`.
    markov: Option<MarkovFile>,
}

impl Default for ModeFile {
    fn default() -> Self {
        ModeFile { title: String::new(), rules: true, filters: Vec::new(), fallback: Vec::new(), texts: None, markov: None }
    }
}

impl ModeFile {
    /// Make the file paths absolute (they are relative to the file the mode is defined in).
    fn resolve(&mut self, dir: &Path) {
        if let Some(t) = &mut self.texts {
            *t = dir.join(&*t).display().to_string();
        }
        if let Some(m) = &mut self.markov {
            m.corpus = dir.join(&m.corpus).display().to_string();
        }
    }
}

fn yes() -> bool {
    true
}

fn read(path: &str) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))
}

/// Entries of a texts file: separated by blank lines, `#` lines are comments.
fn texts(text: &str) -> Vec<String> {
    let mut entries = vec![String::new()];
    for line in text.lines() {
        if line.trim_start().starts_with('#') {
            continue;
        }
        if line.trim().is_empty() {
            entries.push(String::new());
        } else {
            let e = entries.last_mut().unwrap();
            if !e.is_empty() {
                e.push('\n');
            }
            e.push_str(line.trim_end());
        }
    }
    entries.retain(|e| !e.is_empty());
    entries
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MarkovFile {
    corpus: String,
    #[serde(default = "default_min_words")]
    min_words: u8,
    #[serde(default = "default_max_words")]
    max_words: u8,
}

fn default_min_words() -> u8 {
    8
}
fn default_max_words() -> u8 {
    30
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleFile {
    name: String,
    #[serde(rename = "match")]
    patterns: Vec<String>,
    #[serde(default)]
    priority: i32,
    #[serde(default)]
    mode: Vec<String>,
    #[serde(default)]
    needs: Vec<String>,
    #[serde(default)]
    unless: Vec<String>,
    #[serde(default)]
    sets: Vec<String>,
    #[serde(default)]
    clears: Vec<String>,
    goto: Option<String>,
    #[serde(default)]
    reset: bool,
    #[serde(default = "default_order")]
    order: String,
    reply: Vec<String>,
    /// Commands only: line in `{commands}`.
    #[serde(default)]
    help: String,
    #[serde(default)]
    compact: bool,
}

fn default_order() -> String {
    "loop".into()
}

/// A loaded script with what the loader noticed.
pub struct Loaded {
    pub script: Script<'static>,
    /// Problems that don't stop the script from working.
    pub warnings: Vec<String>,
    /// Rough flash cost of the tables on a 32-bit MCU, in bytes: (rules and text, Markov chain).
    pub size: (usize, usize),
}

fn leak<T>(v: Vec<T>) -> &'static [T] {
    Box::leak(v.into_boxed_slice())
}

fn leak_str(s: impl Into<String>) -> &'static str {
    Box::leak(s.into().into_boxed_str())
}

/// Load a script file; the corpus path in it is relative to the script.
pub fn load(path: &Path) -> Result<Loaded, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut file: File = toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let dir = path.parent().unwrap_or(Path::new("."));
    file.modes.values_mut().for_each(|m| m.resolve(dir));
    let mut commands: CommandsFile = match &file.persona.commands {
        Some(c) => {
            let p = dir.join(c);
            let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
            toml::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))?
        }
        None => CommandsFile::default(),
    };
    if let Some(c) = &file.persona.commands {
        let cdir = dir.join(c).parent().map(Path::to_path_buf).unwrap_or_default();
        for (name, mut mode) in std::mem::take(&mut commands.modes) {
            mode.resolve(&cdir);
            if file.modes.insert(name.clone(), mode).is_some() {
                return Err(format!("mode {name:?} is defined in both the script and {c}"));
            }
        }
    }
    let corpus = match &file.markov {
        Some(m) => {
            let p = dir.join(&m.corpus);
            Some(std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?)
        }
        None => None,
    };
    build(file, commands, corpus.as_deref())
}

fn build(file: File, commands: CommandsFile, corpus: Option<&str>) -> Result<Loaded, String> {
    let mut warnings = Vec::new();
    let text_bytes = Cell::new(0usize);
    let s = |v: &str| {
        text_bytes.set(text_bytes.get() + v.len() + 8); // string + (pointer, length)
        leak_str(v)
    };

    // modes: start mode first (index 0) is not required, but keep file order stable
    let mut mode_names: Vec<&String> = file.modes.keys().collect();
    if !file.modes.contains_key(&file.persona.start_mode) {
        mode_names.insert(0, &file.persona.start_mode);
    }
    if mode_names.len() > MAX_MODES {
        return Err(format!("{} modes, at most {MAX_MODES}", mode_names.len()));
    }
    let mode_index = |name: &str| -> Result<u8, String> {
        mode_names.iter().position(|m| *m == name).map(|i| i as u8).ok_or_else(|| format!("unknown mode {name:?}"))
    };
    let empty = ModeFile::default();
    let mut modes = Vec::new();
    let mut model_bytes = 0usize;
    for name in &mode_names {
        let m = file.modes.get(*name).unwrap_or(&empty);
        let filters = m
            .filters
            .iter()
            .map(|f| Filter::from_name(f).ok_or_else(|| format!("mode {name}: unknown filter {f:?} (known: {})", filter_names())))
            .collect::<Result<Vec<_>, _>>()?;
        let fallback = m.fallback.iter().map(|t| s(t)).collect();
        let mut entries = Vec::new();
        if let Some(path) = &m.texts {
            for e in texts(&read(path)?) {
                if e.len() > MAX_REPLY {
                    warnings.push(format!("mode {name}: an entry of {path} is longer than {MAX_REPLY} bytes and gets cut"));
                }
                entries.push(s(&e));
            }
            if entries.is_empty() {
                warnings.push(format!("mode {name}: {path} has no entries"));
            }
        }
        let markov = match &m.markov {
            Some(f) => {
                let (chain, bytes) = train(&read(&f.corpus)?, f.min_words, f.max_words)?;
                model_bytes += bytes;
                Some(chain)
            }
            None => None,
        };
        if !m.rules && entries.is_empty() && m.fallback.is_empty() {
            warnings.push(format!("mode {name}: `rules = false` without `texts` or `fallback`: start-mode fallbacks only"));
        }
        modes.push(Mode {
            name: s(name),
            title: s(&m.title),
            rules: m.rules,
            filters: leak(filters),
            fallback: leak(fallback),
            texts: leak(entries),
            markov,
        });
    }
    let start_mode = mode_index(&file.persona.start_mode)?;
    if modes[start_mode as usize].fallback.is_empty() {
        warnings.push(format!("start mode {:?} has no fallback replies: unmatched input gets an empty reply", file.persona.start_mode));
    }

    // persona rules and slash commands
    let all: Vec<(&RuleFile, bool)> =
        file.rule.iter().map(|r| (r, false)).chain(commands.command.iter().map(|r| (r, true))).collect();

    // flags, in order of first use
    let mut flag_names: Vec<String> = Vec::new();
    for (r, _) in &all {
        for f in r.needs.iter().chain(&r.unless).chain(&r.sets).chain(&r.clears) {
            if !flag_names.contains(f) {
                flag_names.push(f.clone());
            }
        }
    }
    if flag_names.len() > MAX_FLAGS {
        return Err(format!("{} flags, at most {MAX_FLAGS}", flag_names.len()));
    }
    for f in &flag_names {
        if !all.iter().any(|(r, _)| r.sets.contains(f)) {
            warnings.push(format!("flag {f:?} is never set"));
        }
    }
    let flag_bits = |names: &[String]| -> u32 {
        names.iter().map(|n| 1 << flag_names.iter().position(|f| f == n).unwrap()).fold(0, |a, b| a | b)
    };

    // rules
    if all.len() > MAX_RULES {
        return Err(format!("{} rules and commands, at most {MAX_RULES}", all.len()));
    }
    let mut sorted = all.clone();
    sorted.sort_by_key(|(r, _)| -r.priority); // stable: file order within a priority
    let vars: HashMap<&str, &str> = file.vars.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    for v in DYNAMIC_VARS.iter().chain(&["markov", "wiki", "name"]) {
        if vars.contains_key(v) {
            warnings.push(format!("[vars] {v:?} is built in, the script's value is never used"));
        }
    }
    let mut rules = Vec::new();
    for (r, slash) in sorted {
        let kind = if slash { "command" } else { "rule" };
        let ctx = |e: String| format!("{kind} {:?}: {e}", r.name);
        if !slash && !r.help.is_empty() {
            warnings.push(ctx("`help` is only listed for commands".into()));
        }
        if r.patterns.is_empty() || r.reply.is_empty() {
            return Err(ctx("needs at least one `match` and one `reply`".into()));
        }
        let mut patterns = Vec::new();
        for p in &r.patterns {
            let mut p = p.to_lowercase();
            if slash {
                p = p.trim_start().trim_start_matches('/').to_string(); // the `/` is never part of the words
            }
            let tokens: Vec<_> = p.split_whitespace().collect();
            if tokens.len() > MAX_TOKENS {
                return Err(ctx(format!("pattern {p:?} has more than {MAX_TOKENS} words")));
            }
            let stars = tokens.iter().filter(|t| **t == "*").count();
            if stars > MAX_CAPTURES {
                warnings.push(ctx(format!("pattern {p:?}: only the first {MAX_CAPTURES} `*` are captured")));
            }
            if let Some(t) = tokens.iter().flat_map(|t| t.split('|')).find(|t| t.bytes().any(|b| b.is_ascii_punctuation() && b != b'*')) {
                warnings.push(ctx(format!("pattern {p:?}: {t:?} has punctuation, which input never has after normalising")));
            }
            patterns.push(s(&p));
        }
        for t in &r.reply {
            check_template(t, &vars, &mut warnings, &r.name);
        }
        let mut modes = 0u32;
        for m in &r.mode {
            modes |= 1 << mode_index(m).map_err(ctx)?;
        }
        let order = match r.order.as_str() {
            "loop" => Order::Loop,
            "stay" => Order::Stay,
            "random" => Order::Random,
            o => return Err(ctx(format!("order {o:?}: use loop, stay or random"))),
        };
        rules.push(Rule {
            name: s(&r.name),
            patterns: leak(patterns),
            modes,
            needs: flag_bits(&r.needs),
            unless: flag_bits(&r.unless),
            sets: flag_bits(&r.sets),
            clears: flag_bits(&r.clears),
            goto: r.goto.as_deref().map(mode_index).transpose().map_err(ctx)?,
            reset: r.reset,
            order,
            replies: leak(r.reply.iter().map(|t| s(t)).collect()),
            slash,
            compact: r.compact,
            help: s(&r.help),
        });
        text_bytes.set(text_bytes.get() + 4 * 7 + 8); // bit sets, slices, flags
    }
    for m in &file.modes {
        for t in &m.1.fallback {
            check_template(t, &vars, &mut warnings, &format!("mode {}", m.0));
        }
    }
    check_template(&file.persona.greeting, &vars, &mut warnings, "greeting");

    let usage = match &commands.usage {
        Some(u) => {
            if u.notice.len() > 32 {
                return Err(format!("{} usage notices, at most 32", u.notice.len()));
            }
            for t in u.notice.iter().map(|n| &n.text).chain([&u.compact_notice, &u.kick]) {
                check_template(t, &vars, &mut warnings, "usage");
            }
            if u.compact_at > 0 && u.compact_to >= u.compact_at {
                warnings.push("usage: compact_to >= compact_at, it compacts after every message".into());
            }
            let mut notices: Vec<_> = u.notice.iter().map(|n| (n.at, s(&n.text))).collect();
            notices.sort_by_key(|n| n.0);
            Usage {
                context_limit: u.context_limit,
                compact_at: u.compact_at,
                compact_to: u.compact_to,
                compact_forgets: u.compact_forgets,
                compact_notice: s(&u.compact_notice),
                quota: u.quota,
                notices: leak(notices),
                kick: s(&u.kick),
            }
        }
        None => Usage::NONE,
    };

    let mut vars_list = vec![(s("name"), s(&file.persona.name))];
    vars_list.extend(file.vars.iter().map(|(k, v)| (s(k), s(v))));
    let pairs = |m: &BTreeMap<String, String>| -> &'static [(&'static str, &'static str)] {
        leak(m.iter().map(|(k, v)| (s(&k.to_lowercase()), s(&v.to_lowercase()))).collect())
    };
    let reflect = pairs(&file.reflect);
    let synonyms = pairs(&file.synonyms);
    let flags = leak(flag_names.iter().map(|f| s(f)).collect());

    let (markov, markov_bytes) = match (&file.markov, corpus) {
        (Some(m), Some(corpus)) => train(corpus, m.min_words, m.max_words)?,
        _ => (Markov::EMPTY, 0),
    };
    let markov_bytes = markov_bytes + model_bytes;
    let script = Script {
        name: s(&file.persona.name),
        greeting: s(&file.persona.greeting),
        context: file.persona.context,
        forget: s(&file.persona.forget),
        fuzzy_min: file.persona.fuzzy_min,
        vars: leak(vars_list),
        reflect,
        synonyms,
        flags,
        modes: leak(modes),
        start_mode,
        rules: leak(rules),
        markov,
        usage,
    };
    Ok(Loaded { script, warnings, size: (text_bytes.get(), markov_bytes) })
}

fn filter_names() -> String {
    Filter::ALL.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")
}

fn check_template(t: &str, vars: &HashMap<&str, &str>, warnings: &mut Vec<String>, owner: &str) {
    let mut rest = t;
    while let Some(i) = rest.find('{') {
        let Some(end) = rest[i..].find('}') else { break };
        let name = &rest[i + 1..i + end];
        if name != "markov" && name != "wiki" && name != "name" && !DYNAMIC_VARS.contains(&name) && !vars.contains_key(name) {
            warnings.push(format!("{owner}: unknown variable {{{name}}}"));
        }
        rest = &rest[i + end..];
    }
}

/// Build a bigram table from a corpus. Lines starting with `#` are comments; everything else is
/// one continuous text.
pub fn train(corpus: &str, min_words: u8, max_words: u8) -> Result<(Markov<'static>, usize), String> {
    let tokens: Vec<&str> = corpus
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .flat_map(str::split_whitespace)
        .collect();
    let mut index: HashMap<&str, u16> = HashMap::new();
    let mut words: Vec<&str> = Vec::new();
    let ids: Vec<u16> = tokens
        .iter()
        .map(|t| {
            *index.entry(t).or_insert_with(|| {
                words.push(t);
                (words.len() - 1) as u16
            })
        })
        .collect();
    if words.len() > u16::MAX as usize {
        return Err(format!("corpus has {} distinct words, at most {}", words.len(), u16::MAX));
    }
    let mut successors: Vec<Vec<u16>> = vec![Vec::new(); words.len()];
    let mut starts: Vec<u16> = Vec::new();
    for (i, pair) in ids.windows(2).enumerate() {
        successors[pair[0] as usize].push(pair[1]);
        if (i == 0 || words[pair[0] as usize].ends_with(['.', '!', '?'])) && !starts.contains(&pair[1]) {
            starts.push(if i == 0 { pair[0] } else { pair[1] });
        }
    }
    let mut next_start = vec![0u32];
    let mut next = Vec::new();
    for s in &successors {
        next.extend_from_slice(s);
        next_start.push(next.len() as u32);
    }
    let bytes = words.iter().map(|w| w.len() + 8).sum::<usize>() + next_start.len() * 4 + next.len() * 2 + starts.len() * 2;
    let markov = Markov {
        words: leak(words.into_iter().map(|w| leak_str(w.to_string())).collect()),
        next_start: leak(next_start),
        next: leak(next),
        starts: leak(starts),
        min_words,
        max_words,
    };
    Ok((markov, bytes))
}
