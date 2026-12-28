//! Small fixed-capacity text helpers (no allocator, from the 40C3 ARG firmware) and the display font.

/// Fixed-capacity text buffer for `write!`.
pub struct Line<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> Line<N> {
    pub const fn new() -> Self {
        Self { buf: [0; N], len: 0 }
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// Append one byte; `Err` if the buffer is full.
    pub fn push(&mut self, byte: u8) -> Result<(), ()> {
        if self.len == N {
            return Err(());
        }
        self.buf[self.len] = byte;
        self.len += 1;
        Ok(())
    }

    /// Remove the last byte, if any.
    pub fn pop(&mut self) {
        self.len = self.len.saturating_sub(1);
    }
}

impl<const N: usize> core::fmt::Write for Line<N> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let end = self.len + s.len();
        if end > N {
            return Err(core::fmt::Error);
        }
        self.buf[self.len..end].copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

/// 3 x 5 pixel font: five rows of three pixels, one octal digit per row, top row first, the
/// leftmost pixel is the high bit. Upper case only; unknown characters are blank.
pub fn glyph(c: u8) -> u16 {
    match c {
        b'0' => 0o75557,
        b'1' => 0o26227,
        b'2' => 0o71747,
        b'3' => 0o71717,
        b'4' => 0o55711,
        b'5' => 0o74717,
        b'6' => 0o74757,
        b'7' => 0o71122,
        b'8' => 0o75757,
        b'9' => 0o75717,
        b'A' => 0o25755,
        b'B' => 0o65656,
        b'C' => 0o34443,
        b'D' => 0o65556,
        b'E' => 0o74647,
        b'F' => 0o74644,
        b'G' => 0o34553,
        b'H' => 0o55755,
        b'I' => 0o72227,
        b'J' => 0o11152,
        b'K' => 0o55655,
        b'L' => 0o44447,
        b'M' => 0o57755,
        b'N' => 0o65555,
        b'O' => 0o25552,
        b'P' => 0o65644,
        b'Q' => 0o25563,
        b'R' => 0o65655,
        b'S' => 0o34216,
        b'T' => 0o72222,
        b'U' => 0o55557,
        b'V' => 0o55552,
        b'W' => 0o55775,
        b'X' => 0o55255,
        b'Y' => 0o55222,
        b'Z' => 0o71247,
        b':' => 0o02020,
        b'.' => 0o00002,
        b'%' => 0o51245,
        b'-' => 0o00700,
        b'/' => 0o11244,
        _ => 0,
    }
}
