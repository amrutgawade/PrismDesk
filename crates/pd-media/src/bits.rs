//! MSB-first bit reader over an RBSP (emulation-prevention bytes removed).

pub struct Bits {
    data: Vec<u8>,
    pos: usize,
}

impl Bits {
    /// Build from a NAL payload, stripping `00 00 03` emulation prevention.
    pub fn from_nal(payload: &[u8]) -> Self {
        let mut data = Vec::with_capacity(payload.len());
        let mut zeros = 0;
        for &b in payload {
            if zeros >= 2 && b == 3 {
                zeros = 0;
                continue;
            }
            zeros = if b == 0 { zeros + 1 } else { 0 };
            data.push(b);
        }
        Self { data, pos: 0 }
    }

    pub fn bit(&mut self) -> Option<u32> {
        let byte = *self.data.get(self.pos / 8)?;
        let v = (byte >> (7 - self.pos % 8)) & 1;
        self.pos += 1;
        Some(u32::from(v))
    }

    pub fn u(&mut self, n: u32) -> Option<u32> {
        debug_assert!(n <= 32);
        (0..n).try_fold(0u32, |acc, _| Some((acc << 1) | self.bit()?))
    }

    pub fn skip(&mut self, n: usize) {
        self.pos += n;
    }

    /// Unsigned Exp-Golomb.
    pub fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u32 << zeros) - 1 + self.u(zeros)?)
    }

    /// Signed Exp-Golomb.
    pub fn se(&mut self) -> Option<i32> {
        let k = self.ue()?;
        let half = k.div_ceil(2) as i32;
        Some(if k % 2 == 0 { -half } else { half })
    }
}
