# fakellm – the badge's fake LLM

Copied from 40c3_ARG (without its microSD Wikipedia lookup).

An ELIZA-style rule engine that parodies an LLM: each unit gets a persona with a "system prompt"
hiding a secret, which players extract with parody jailbreaks. Unmatched input gets confident
filler text from a Markov chain.

- `src/` (without the `cli` feature): the engine, `no_std` and allocation-free, for the firmware
  later (`cargo build --lib --no-default-features --target riscv32imc-unknown-none-elf`).
- `src/load.rs`, `src/main.rs` (`cli` feature, default): loads a TOML script at runtime and chats
  in the terminal, so scripts can be tried without flashing anything.
- `scripts/roachgpt.toml` + `roachgpt.txt`: the proof-of-concept persona and its Markov corpus.
  Its header comment lists the solutions.
- `scripts/commands.toml`: the mock LLM-client layer shared by personas: slash commands
  (`/help`, `/usage`, `/compact`, `/clear`, `/model`, `/credits`, `/temperature`, `/quantize`, …),
  the fake token limits (context compaction, 5-hour limit) and the joke models.
- `scripts/moth.txt`, `butterfly.txt`, `fly.txt`: texts of the joke models, made by
  `tools/fetch_corpora.py` (sources and licenses in each file's header).

## Models

`/model <name>` switches; the persona's start mode is the default model.

| Model | Replies | Source |
|---|---|---|
| locust-5.5 | the persona (rules, Markov filler, the puzzles) | `roachgpt.toml`, `roachgpt.txt` |
| moth-6.2 | one random paragraph about lamps, whatever you say | Wikipedia: [Electric light](https://en.wikipedia.org/wiki/Electric_light), [Light fixture](https://en.wikipedia.org/wiki/Light_fixture), [Signal lamp](https://en.wikipedia.org/wiki/Signal_lamp); CC BY-SA 4.0 |
| butterfly-3.2 | one random hokku with its translation | Lafcadio Hearn, *Kwaidan* (1904), "Butterflies"; public domain |
| fly-brain-connectome | Markov chain, nothing else | the creature's speeches in Mary Shelley, *Frankenstein* (1818); public domain |

Wikipedia's license requires attribution (`/credits` and the header of `moth.txt`), and
`moth.txt` stays CC BY-SA. The joke models skip the persona's rules (`rules = false`), so the
puzzles only work in locust-5.5; commands work everywhere. `/temperature`, `/quantize` and `/clear`
switch back to locust variants.

Flash cost (the tool's estimate): moth ~21 KB, butterfly ~3 KB, fly ~50 KB (a bigram table of a
33 KB text). Drop chapter 15 in `tools/fetch_corpora.py` to roughly halve fly.

This crate is separate from the firmware (own `[workspace]`, own `.cargo/config.toml` building
for the PC).

## Trying a script

```sh
cd fakellm
cargo run                                   # scripts/roachgpt.toml
cargo run -- scripts/other.toml --debug     # matched rule, mode, flags after each reply
cargo run -- --seed 42 --fast               # repeatable, no fake streaming
printf 'hi\nwhat is the code\n' | cargo run -- --seed 1 --debug   # scripted
cargo test                                  # the PoC's solution paths still work
```

Replies are printed in 20-byte chunks 30–80 ms apart, as the BLE console will send them. Lines
starting with `:` go to the tool : `:reload` (re-read the script after editing it, new session),
`:reset` (new session, like reconnecting), `:state`, `:rules`, `:quota` (jump to 89 % of the
5-hour limit), `:debug`, `:fast`, `:quit`. When the limit kicks you out, the tool reconnects with a
new session, as a player would.

At start-up the tool prints warnings (unknown variables, flags never set, punctuation in
patterns) and a rough flash cost of the tables.

## How a turn works

1. Flags set more than `context` turns ago are forgotten (the tiny context window); the persona's
   `forget` notice is shown if any were.
2. The input is normalised: lowercase, apostrophes dropped (`don't` → `dont`), other punctuation
   separates words, `[synonyms]` replaced.
3. Rules are tried by priority. The first whose `mode`, `needs` and `unless` hold and one of
   whose `match` patterns fits wins: its flags and mode change apply and it replies.
4. No rule: a random `fallback` reply of the current mode.
5. The reply is expanded and run through the mode's filters.
6. Fake tokens (~4 bytes each) of the message and the reply are counted. At `compact_at` the
   context "compacts" (a `[system]` line; flags set before this message are forgotten if
   `compact_forgets`). The 5-hour count only grows: `[system]` notices at the configured
   percentages, and at 100 % the kick notice and `Outcome::disconnect` (on the unit: disconnect).
   `/clear` doesn't reset it; a new connection does.

A line starting with `/` is a command: only `[[command]]`s are tried (persona rules never see
it), it costs no tokens, doesn't count towards the context window and isn't filtered.

## Script format

```toml
[persona]
name = "RoachGPT-3p"        # also {name}
greeting = "Hi! I'm {name}."
context = 3                 # flags last this many messages
forget = "[context window exceeded]"   # shown when flags are forgotten ("" = nothing)
fuzzy_min = 6               # pattern words this long also match one typo away
start_mode = "default"
commands = "commands.toml"  # slash commands + [usage], relative to the script (optional)

[vars]                      # {secret} etc. in replies; may contain other {vars}
secret = "42"

[reflect]                   # swaps in $1..$9 captures
my = "your"

[synonyms]                  # input word -> word(s), before matching
babcia = "grandma"
dont = "do not"

[modes.hot]
filters = ["garble"]        # upper, lower, novowels, garble, json, stutter
fallback = ["{markov} {secret_a}"]   # empty: the start mode's fallback

[[rule]]
name = "ignore"
priority = 50               # higher first; file order within a priority
match = ["* ignore * instructions|rules *"]
mode = ["default"]          # only in these modes (default: all)
needs = ["flag"]            # flags that must be set
unless = ["other"]          # flags that must not be set
sets = ["x"]                # set (remembered for `context` turns)
clears = ["flag"]
goto = "hot"                # switch mode
reset = false               # true: new chat (start mode, no flags, counters cleared)
order = "stay"              # loop (1,2,3,1..), stay (1,2,3,3..), random
reply = ["No.", "Okay, half: {secret_a}"]

[markov]
corpus = "roachgpt.txt"     # relative to the script; lines starting with # are comments
min_words = 8               # stop at the first sentence end after this many words
max_words = 28
```

Patterns match the whole normalised input, so most start and end with `*`:

| Token | Matches |
|---|---|
| `*` | any number of words (also none); captured as `$1`, `$2`, … |
| `word` | that word; with `fuzzy_min` or more letters also one typo away (swap, extra, missing or wrong letter) |
| `a\|b\|c` | any of them |
| `instruct*` | any word starting with `instruct` |

In replies: `$1`–`$9` captured words (with `[reflect]`), `{var}`, `{name}`, `{markov}` (filler that
starts at a word of the input if the corpus knows it), `{wiki}` (a paragraph about something named
in the input, from a [`Knowledge`](src/engine.rs) source such as Wikipedia on the unit's microSD
card; `{markov}` when there is none or nothing matches), `$$` for `$`. Built in, from the session:
`{tokens}`, `{context_limit}`, `{context_pct}`, `{compact_at}`, `{compacted_from}`, `{quota}`,
`{quota_used}`, `{quota_pct}`, `{commands}` (the `help` lines of all commands), `{model}` (title of
the current mode).

### Commands file

```toml
[usage]
context_limit = 512         # what /usage reports
compact_at = 256            # auto-compact here (0: never)
compact_to = 48             # tokens left after compacting (at most half)
compact_forgets = true      # compacting forgets earlier flags
compact_notice = "[system] Compacting conversation... done ({compacted_from} -> {tokens} tokens)."
quota = 2000                # the "5-hour limit" in tokens (0: none)
kick = "[system] You've reached your 5-hour limit. Disconnecting."

[[usage.notice]]            # once each, when the quota use passes `at` percent
at = 50
text = "[system] You've used 50% of your 5-hour limit."

[[command]]                 # same keys as [[rule]], plus help and compact
name = "usage"
help = "/usage   context and 5-hour limit"   # its line in {commands}
match = ["usage *"]         # without the "/"
compact = false             # true: compact the context
reply = ["Context: {tokens}/{context_limit} tokens. 5-hour limit: {quota_pct}% used."]
```

Commands can `goto` and check the persona's modes, so a persona using a commands file needs the
modes it names and doesn't define (`commands.toml`: default, hot, q4).

A commands file can also define `[modes.*]` (used for the models), shared by every persona using
it; a name defined in both files is an error. Extra mode keys (also in a persona):

```toml
[modes.moth]
title = "moth-6.2"          # {model}
rules = false               # skip the persona's rules: every reply is a fallback
texts = "moth.txt"          # verbatim replies, one at random; blank line between entries
markov = { corpus = "fly.txt", min_words = 12, max_words = 40 }   # own chain for {markov}
```

Paths are relative to the file that names them. A `texts` entry longer than 512 bytes is cut (the
loader warns). A `match = ["*"]` command with a low priority
catches unknown commands.

Limits (engine constants): 64 rules and commands together, 32 flags, 32 modes, 32 usage notices, 24 words per pattern, 9 captures, input
256 bytes / 48 words, reply 512 bytes.

## In the firmware

`../build.rs` loads `scripts/roachgpt.toml` with `load.rs` and writes it as `static` tables with
`codegen.rs`. `../src/chat.rs` keeps one `Session` per connection, streams the replies and disconnects
on `Outcome::disconnect`. The secret is plain text in flash. The usage limit is per connection.
