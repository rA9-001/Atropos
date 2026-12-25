//! A short text on the stack, so that showing one never needs memory.

const SIZE: usize = 128;

/// Holds UTF-16 and is always terminated by a zero.
pub struct Text {
    units: [u16; SIZE],
    len: usize,
}

impl Text {
    pub const fn new() -> Self {
        Self {
            units: [0; SIZE],
            len: 0,
        }
    }

    pub fn push(&mut self, text: &str) -> &mut Self {
        for unit in text.encode_utf16() {
            self.push_unit(unit);
        }
        self
    }

    pub fn push_units(&mut self, units: &[u16]) -> &mut Self {
        for &unit in units {
            self.push_unit(unit);
        }
        self
    }

    fn push_unit(&mut self, unit: u16) {
        // The last unit stays zero, so the text is always terminated.
        if self.len + 1 < SIZE {
            self.units[self.len] = unit;
            self.len += 1;
        }
    }

    pub fn push_number(&mut self, mut number: u64) -> &mut Self {
        let mut digits = [0; 20];
        let mut first = digits.len();
        loop {
            first -= 1;
            digits[first] = b'0' as u16 + (number % 10) as u16;
            number /= 10;
            if number == 0 {
                return self.push_units(&digits[first..]);
            }
        }
    }

    /// Rounds up to tenths of a second, so that a countdown ends at zero.
    pub fn push_seconds(&mut self, milliseconds: u64) -> &mut Self {
        let tenths = milliseconds.div_ceil(100);
        self.push_number(tenths / 10).push(".");
        self.push_number(tenths % 10).push(" s")
    }

    pub fn push_memory(&mut self, bytes: u64) -> &mut Self {
        let megabytes = bytes >> 20;
        if megabytes == 0 {
            return self.push("< 1 MB");
        }
        if megabytes < 1000 {
            return self.push_number(megabytes).push(" MB");
        }
        let tenths = (megabytes * 10 + 512) / 1024;
        self.push_number(tenths / 10).push(".");
        self.push_number(tenths % 10).push(" GB")
    }

    pub fn units(&self) -> &[u16] {
        &self.units[..self.len]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(write: impl Fn(&mut Text)) -> String {
        let mut text = Text::new();
        write(&mut text);
        String::from_utf16(text.units()).unwrap()
    }

    #[test]
    fn numbers_have_no_leading_zeros() {
        assert_eq!(shown(|t| _ = t.push_number(0)), "0");
        assert_eq!(shown(|t| _ = t.push_number(1024)), "1024");
        assert_eq!(shown(|t| _ = t.push_number(u64::MAX)), u64::MAX.to_string());
    }

    #[test]
    fn seconds_round_up() {
        assert_eq!(shown(|t| _ = t.push_seconds(0)), "0.0 s");
        assert_eq!(shown(|t| _ = t.push_seconds(1)), "0.1 s");
        assert_eq!(shown(|t| _ = t.push_seconds(2950)), "3.0 s");
    }

    #[test]
    fn memory_picks_a_unit() {
        assert_eq!(shown(|t| _ = t.push_memory(500 << 10)), "< 1 MB");
        assert_eq!(shown(|t| _ = t.push_memory(812 << 20)), "812 MB");
        assert_eq!(shown(|t| _ = t.push_memory(1000 << 20)), "1.0 GB");
        assert_eq!(shown(|t| _ = t.push_memory(1536 << 20)), "1.5 GB");
        assert_eq!(shown(|t| _ = t.push_memory(20 << 30)), "20.0 GB");
    }

    #[test]
    fn text_is_cut_off_and_stays_terminated() {
        let mut text = Text::new();
        text.push(&"x".repeat(2 * SIZE));
        assert_eq!(text.units().len(), SIZE - 1);
        assert_eq!(text.units[SIZE - 1], 0);
    }
}
