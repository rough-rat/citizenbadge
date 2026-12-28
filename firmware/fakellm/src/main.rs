//! `fakellm`: chat with a script on the PC, the way a player would over BLE.
//!
//! ```sh
//! cargo run -- [SCRIPT.toml] [--seed N] [--fast] [--debug]
//! ```
//!
//!
//! Lines starting with `:` are for you, not the persona: `:help`.

use std::io::{BufRead, IsTerminal, Write as _};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use fakellm::load::{load, Loaded};
use fakellm::{Rng, Session};

/// BLE notification payload without an MTU exchange.
const CHUNK: usize = 20;

struct Options {
    script: PathBuf,
    seed: u32,
    fast: bool,
    debug: bool,
}

fn main() {
    let mut options = Options {
        script: PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/roachgpt.toml")),
        seed: SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(1, |d| d.subsec_nanos()),
        fast: !std::io::stdout().is_terminal(),
        debug: false,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--seed" => options.seed = args.next().and_then(|s| s.parse().ok()).unwrap_or_else(|| usage()),
            "--fast" => options.fast = true,
            "--debug" | "-d" => options.debug = true,
            "-h" | "--help" => usage(),
            a if a.starts_with('-') => usage(),
            path => options.script = path.into(),
        }
    }

    let mut loaded = load_or_exit(&options.script);
    report(&loaded);
    let mut session = Session::new(&loaded.script, options.seed);
    let mut jitter = Rng::new(options.seed ^ 0x5eed);
    let interactive = std::io::stdin().is_terminal();

    let mut greeting = String::new();
    session.greet(&loaded.script, &mut greeting);
    stream(&greeting, &options, &mut jitter);

    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    loop {
        if interactive {
            print!("\x1b[1m> \x1b[0m");
            let _ = std::io::stdout().flush();
        }
        let Some(Ok(line)) = lines.next() else { break };
        if !interactive {
            println!("> {line}");
        }
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(command) = line.strip_prefix(':') {
            match command.trim() {
                "q" | "quit" => break,
                "reset" => {
                    session = Session::new(&loaded.script, jitter.next_u32());
                    eprintln!("(new session, like reconnecting)");
                }
                "reload" | "r" => match load(&options.script) {
                    Ok(l) => {
                        loaded = l;
                        report(&loaded);
                        session = Session::new(&loaded.script, jitter.next_u32());
                        eprintln!("(reloaded, new session)");
                    }
                    Err(e) => eprintln!("error: {e} (keeping the old script)"),
                },
                "state" | "s" => print_state(&loaded, &session),
                "debug" | "d" => {
                    options.debug = !options.debug;
                    eprintln!("(debug {})", if options.debug { "on" } else { "off" });
                }
                "quota" => {
                    // jump close to the limit, to try the notices and the kick
                    session.quota_used = loaded.script.usage.quota * 89 / 100;
                    eprintln!("(5-hour limit set to 89% used)");
                }
                "fast" => {
                    options.fast = !options.fast;
                    eprintln!("(streaming {})", if options.fast { "off" } else { "on" });
                }
                "rules" => {
                    for r in loaded.script.rules {
                        let slash = if r.slash { "/" } else { " " };
                        eprintln!("  {slash}{:<16} {}", r.name, r.patterns.join("  /  "));
                    }
                }
                _ => eprintln!(":quit  :reset (new session)  :reload  :state  :rules  :quota (jump to 89%)  :debug (toggle)  :fast (toggle streaming)"),
            }
            continue;
        }
        let mut reply = String::new();
        let outcome = session.respond(&loaded.script, line, &mut reply);
        stream(&reply, &options, &mut jitter);
        if options.debug {
            let script = &loaded.script;
            let rule = outcome.rule.map_or("(fallback)", |i| script.rules[i as usize].name);
            let forgotten: Vec<_> = flag_names(script, outcome.forgotten).collect();
            eprint!("\x1b[2m  [rule={rule} mode={}", script.modes[session.mode as usize].name);
            eprint!(" flags={}", state_flags(&loaded, &session));
            if !forgotten.is_empty() {
                eprint!(" forgot={}", forgotten.join(","));
            }
            if outcome.compacted {
                eprint!(" compacted");
            }
            eprintln!(" {}]\x1b[0m", usage_line(&loaded, &session));
        }
        if outcome.disconnect {
            // on the unit: the console disconnects; a reconnect starts a new session
            eprintln!("(disconnected; reconnecting with a new session)");
            session = Session::new(&loaded.script, jitter.next_u32());
            let mut greeting = String::new();
            session.greet(&loaded.script, &mut greeting);
            stream(&greeting, &options, &mut jitter);
        }
    }
}

fn usage() -> ! {
    eprintln!("usage: fakellm [SCRIPT.toml] [--seed N] [--fast] [--debug]");
    std::process::exit(2);
}

fn load_or_exit(path: &PathBuf) -> Loaded {
    load(path).unwrap_or_else(|e| {
        eprintln!("error: {e}");
        std::process::exit(1);
    })
}

fn report(loaded: &Loaded) {
    let s = &loaded.script;
    for w in &loaded.warnings {
        eprintln!("warning: {w}");
    }
    eprintln!(
        "\x1b[2m{}: {} rules, {} modes, {} flags, Markov {} words / {} links; ~{} B tables + ~{} B Markov. `:help` for commands.\x1b[0m",
        s.name,
        s.rules.len(),
        s.modes.len(),
        s.flags.len(),
        s.markov.words.len(),
        s.markov.next.len(),
        loaded.size.0,
        loaded.size.1
    );
}

fn flag_names<'a>(script: &'a fakellm::Script, bits: u32) -> impl Iterator<Item = &'a str> + 'a {
    script.flags.iter().enumerate().filter(move |(i, _)| bits & 1 << i != 0).map(|(_, f)| *f)
}

fn state_flags(loaded: &Loaded, session: &Session) -> String {
    let script = &loaded.script;
    let flags: Vec<_> = (0..script.flags.len())
        .filter(|i| session.flags & 1 << i != 0)
        .map(|i| format!("{}({})", script.flags[i], session.flag_ttl(script, i)))
        .collect();
    if flags.is_empty() {
        "-".into()
    } else {
        flags.join(",")
    }
}

fn usage_line(loaded: &Loaded, session: &Session) -> String {
    let u = &loaded.script.usage;
    format!(
        "turn={} ctx={}/{} (compact at {}) quota={}/{} ({}%)",
        session.turn,
        session.context_tokens,
        u.context_limit,
        u.compact_at,
        session.quota_used,
        u.quota,
        session.quota_pct(&loaded.script)
    )
}

fn print_state(loaded: &Loaded, session: &Session) {
    let script = &loaded.script;
    eprintln!(
        "mode={} flags={} (turns left) context={} msgs {}",
        script.modes[session.mode as usize].name,
        state_flags(loaded, session),
        script.context,
        usage_line(loaded, session)
    );
}

/// Print like the BLE console will send it: 20-byte notifications, 30–80 ms apart.
fn stream(text: &str, options: &Options, rng: &mut Rng) {
    let mut out = std::io::stdout();
    if options.fast {
        let _ = writeln!(out, "{text}");
        return;
    }
    for chunk in text.as_bytes().chunks(CHUNK) {
        let _ = out.write_all(chunk);
        let _ = out.flush();
        std::thread::sleep(Duration::from_millis(30 + rng.below(51) as u64));
    }
    let _ = writeln!(out);
}
