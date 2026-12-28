//! Small deterministic random number generator (xorshift32).

#[derive(Clone, Copy, Debug)]
pub struct Rng(u32);

impl Rng {
    pub const fn new(seed: u32) -> Self {
        Self(if seed == 0 { 0x2137_beef } else { seed })
    }

    pub fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    /// Uniform-ish in `0..n` (`n > 0`).
    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u32() as u64 * n as u64 >> 32) as usize
    }

    /// `true` with the given probability in percent.
    pub fn chance(&mut self, percent: u8) -> bool {
        self.below(100) < percent as usize
    }

    /// Mix extra entropy in (e.g. input timing on the MCU).
    pub fn stir(&mut self, value: u32) {
        self.0 = Self::new(self.0 ^ value.wrapping_mul(0x9e37_79b9)).0;
        self.next_u32();
    }
}
