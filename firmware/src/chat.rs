//! The fake LLM behind the console ([`fakellm`], script compiled in by `build.rs`).
//!
//! Every connection is a new chat. Replies are streamed like an LLM's tokens. When its fake 5-hour
//! limit runs out, the badge disconnects; so it does with a client that sent nothing for
//! [`IDLE_TIMEOUT`], or that one would block the only connection. From the 40c3_ARG firmware.

use core::cell::Cell;
use core::fmt::Write as _;

use ch58x_hal as hal;
use ch58x_rs_kit::ble_periph::nus;
use ch58x_rs_kit::log;
use critical_section::Mutex;
use embassy_time::{Duration, Instant, Timer};

use crate::text::Line;

mod script {
    include!(concat!(env!("OUT_DIR"), "/script.rs"));
}
use script::SCRIPT;

const IDLE_TIMEOUT: Duration = Duration::from_secs(180);

pub struct Chat {
    session: Option<fakellm::Session>,
    seed: u32,
}

impl Chat {
    pub fn new(mac: &[u8; 6]) -> Self {
        Self { session: None, seed: u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]) }
    }

    /// Forget the conversation (new connection).
    pub fn reset(&mut self) {
        self.session = None;
    }

    /// Answer a message. The first answer starts with the greeting.
    pub async fn answer(&mut self, to: nus::Session, message: &str) {
        let mut reply = Line::<1024>::new(); // greeting, reply (up to MAX_REPLY) and notices
        let now = Instant::now().as_ticks() as u32;
        if self.session.is_none() {
            let new = self.session.insert(fakellm::Session::new(&SCRIPT, self.seed ^ now));
            new.greet(&SCRIPT, &mut reply);
            let _ = reply.write_str("\n");
        }
        let Some(session) = &mut self.session else { return };
        session.rng.stir(now);
        let outcome = session.respond(&SCRIPT, message, &mut reply);
        let _ = reply.write_str("\n");
        stream(to, reply.as_bytes(), &mut session.rng).await;
        if outcome.disconnect && to.is_current() {
            log!("Chat limit used up: disconnecting");
            Timer::after_millis(300).await; // let the notice go out
            if let Some((handle, _)) = connection() {
                terminate(handle);
            }
        }
    }
}

/// Send in notification-sized chunks, cut between UTF-8 characters, 30..80 ms apart.
async fn stream(to: nus::Session, mut bytes: &[u8], rng: &mut fakellm::Rng) {
    while !bytes.is_empty() {
        let mut end = bytes.len().min(nus::PACKET_LEN);
        while end < bytes.len() && end > 1 && bytes[end] & 0xC0 == 0x80 {
            end -= 1;
        }
        if let Err(e) = nus::send(to, &bytes[..end]).await {
            log!("NUS: reply not sent ({:?})", e);
            return;
        }
        bytes = &bytes[end..];
        Timer::after_millis(30 + rng.below(51) as u64).await;
    }
}

/// Handle and peer address of the current connection.
fn connection() -> Option<(u16, [u8; 6])> {
    use hal::ble::linkdb::{linkDBItem_t, linkDB_PerformFunc};
    static FOUND: Mutex<Cell<Option<(u16, [u8; 6])>>> = Mutex::new(Cell::new(None));
    unsafe extern "C" fn visit(item: *mut linkDBItem_t) {
        let item = &*item;
        critical_section::with(|cs| FOUND.borrow(cs).set(Some((item.connectionHandle, item.addr))));
    }
    critical_section::with(|cs| FOUND.borrow(cs).set(None));
    unsafe { linkDB_PerformFunc(Some(visit)) };
    critical_section::with(|cs| FOUND.borrow(cs).get())
}

fn terminate(handle: u16) {
    if let Err(e) = unsafe { hal::ble::gap::GAPRole_TerminateLink(handle) } {
        log!("Disconnect failed: {:?}", e);
    }
}

/// Last console input.
static LAST_INPUT: Mutex<Cell<Option<Instant>>> = Mutex::new(Cell::new(None));

pub fn input_received() {
    critical_section::with(|cs| LAST_INPUT.borrow(cs).set(Some(Instant::now())));
}

/// Disconnects a client [`IDLE_TIMEOUT`] after its connection or its last input.
#[embassy_executor::task]
pub async fn idle_task() -> ! {
    let mut current: Option<([u8; 6], Instant)> = None; // peer, connected since
    loop {
        Timer::after_secs(1).await; // short, to notice a reconnect by the same client
        let Some((handle, peer)) = connection() else {
            current = None;
            continue;
        };
        let since = match current {
            Some((p, since)) if p == peer => since,
            _ => Instant::now(),
        };
        current = Some((peer, since));
        let last = critical_section::with(|cs| LAST_INPUT.borrow(cs).get()).map_or(since, |at| at.max(since));
        if last.elapsed() >= IDLE_TIMEOUT {
            log!("Idle for {} s: disconnecting", IDLE_TIMEOUT.as_secs());
            terminate(handle);
            current = None;
        }
    }
}
