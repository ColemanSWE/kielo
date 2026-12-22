//! Lossless audio compression for saving recordings inside the host's project.
//!
//! 24-bit samples, predicted from the ones before them with a fixed polynomial (as in Shorten and
//! FLAC), with the errors Rice-coded. Silence takes next to nothing. Recordings louder than full
//! scale are scaled down to fit and back up when read, so nothing clips.

const VERSION: u8 = 1;
const BLOCK: usize = 4096;
const FULL_SCALE: f32 = 8_388_608.0;
/// Quotients this long are written as a plain 32-bit number instead.
const ESCAPE: u32 = 40;
/// Marks a block of silence.
const SILENT: u32 = 31;

struct BitWriter {
    bytes: Vec<u8>,
    acc: u64,
    bits: u32,
}

impl BitWriter {
    /// Up to 32 bits, most significant first.
    fn put(&mut self, value: u32, bits: u32) {
        self.acc = (self.acc << bits) | (value as u64 & ((1u64 << bits) - 1));
        self.bits += bits;
        while self.bits >= 8 {
            self.bits -= 8;
            self.bytes.push((self.acc >> self.bits) as u8);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bits > 0 {
            self.put(0, 8 - self.bits);
        }
        self.bytes
    }
}

struct BitReader<'a> {
    bytes: &'a [u8],
    at: usize,
    acc: u64,
    bits: u32,
}

impl BitReader<'_> {
    fn get(&mut self, bits: u32) -> Option<u32> {
        while self.bits < bits {
            self.acc = (self.acc << 8) | *self.bytes.get(self.at)? as u64;
            self.at += 1;
            self.bits += 8;
        }
        self.bits -= bits;
        Some(((self.acc >> self.bits) & ((1u64 << bits) - 1)) as u32)
    }
}

pub fn encode(channels: &[Vec<f32>]) -> Vec<u8> {
    let len = channels.first().map_or(0, |c| c.len());
    let peak = channels.iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()));
    let scale = if peak.is_finite() { peak.max(1.0) } else { 1.0 };
    let mut w = BitWriter { bytes: vec![VERSION, channels.len() as u8], acc: 0, bits: 0 };
    w.bytes.extend((len as u32).to_le_bytes());
    w.bytes.extend(scale.to_le_bytes());
    for channel in channels {
        let ints: Vec<i32> = channel.iter().map(|x| (x / scale * FULL_SCALE).round() as i32).collect();
        for block in ints.chunks(BLOCK) {
            encode_block(&mut w, block);
        }
    }
    w.finish()
}

fn encode_block(w: &mut BitWriter, block: &[i32]) {
    // 16-bit material has empty low bits.
    let shift = block.iter().fold(0, |m, x| m | x).trailing_zeros();
    if shift == 32 {
        w.put(SILENT, 5);
        return;
    }
    let x: Vec<i64> = block.iter().map(|&x| (x >> shift) as i64).collect();
    let cost = |order: usize| (0..x.len()).map(|i| residual(&x, i, order).unsigned_abs()).sum::<u64>();
    let order = (0..4).min_by_key(|&o| cost(o)).unwrap_or(0);
    let mean = cost(order) / x.len() as u64;
    let k = (u64::BITS - mean.leading_zeros()).min(30);
    w.put(shift, 5);
    w.put(order as u32, 2);
    w.put(k, 5);
    for i in 0..x.len() {
        let r = residual(&x, i, order);
        let zigzag = ((r << 1) ^ (r >> 63)) as u32;
        let q = zigzag >> k;
        if q < ESCAPE {
            if q >= 32 {
                w.put(u32::MAX, 32);
            }
            w.put(u32::MAX, q % 32);
            w.put(0, 1);
            w.put(zigzag, k);
        } else {
            w.put(u32::MAX, 32);
            w.put(u32::MAX, ESCAPE - 32);
            w.put(zigzag, 32);
        }
    }
}

fn predict(x: &[i64], i: usize, order: usize) -> i64 {
    let at = |d: usize| if i >= d { x[i - d] } else { 0 };
    match order {
        0 => 0,
        1 => at(1),
        2 => 2 * at(1) - at(2),
        _ => 3 * at(1) - 3 * at(2) + at(3),
    }
}

fn residual(x: &[i64], i: usize, order: usize) -> i64 {
    x[i] - predict(x, i, order)
}

/// `None` if the data is damaged or from a newer version.
pub fn decode(bytes: &[u8]) -> Option<Vec<Vec<f32>>> {
    let (header, body) = bytes.split_at_checked(10)?;
    if header[0] != VERSION {
        return None;
    }
    let count = header[1] as usize;
    let len = u32::from_le_bytes(header[2..6].try_into().ok()?) as usize;
    let scale = f32::from_le_bytes(header[6..10].try_into().ok()?);
    let mut r = BitReader { bytes: body, at: 0, acc: 0, bits: 0 };
    let mut channels = Vec::new();
    for _ in 0..count {
        let mut out: Vec<f32> = Vec::new();
        while out.len() < len {
            let n = BLOCK.min(len - out.len());
            let shift = r.get(5)?;
            if shift == SILENT {
                out.resize(out.len() + n, 0.0);
                continue;
            }
            let order = r.get(2)? as usize;
            let k = r.get(5)?;
            let mut x: Vec<i64> = Vec::with_capacity(n);
            for i in 0..n {
                let mut q = 0;
                while q < ESCAPE && r.get(1)? == 1 {
                    q += 1;
                }
                let zigzag = if q < ESCAPE { q.checked_shl(k)? | r.get(k)? } else { r.get(32)? };
                let residual = (zigzag >> 1) as i64 ^ -((zigzag & 1) as i64);
                x.push(predict(&x, i, order).wrapping_add(residual));
            }
            out.extend(x.iter().map(|&x| x.wrapping_shl(shift) as f32 / FULL_SCALE * scale));
        }
        channels.push(out);
    }
    Some(channels)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(channels: Vec<Vec<f32>>) -> usize {
        let bytes = encode(&channels);
        let back = decode(&bytes).expect("decodes");
        assert_eq!(back.len(), channels.len());
        let peak = channels.iter().flatten().fold(1.0f32, |m, x| m.max(x.abs()));
        for (a, b) in channels.iter().zip(&back) {
            assert_eq!(a.len(), b.len());
            assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() <= peak * 1.2e-7));
        }
        bytes.len()
    }

    #[test]
    fn round_trips() {
        let mut x = 7u32;
        let mut noise = |gain: f32| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x as f32 / u32::MAX as f32 - 0.5) * 2.0 * gain
        };
        check(vec![]);
        check(vec![vec![]]);
        check(vec![(0..10_000).map(|_| noise(1.0)).collect(), (0..10_000).map(|_| noise(1e-4)).collect()]);
        // Full scale both ways, an isolated click, and an over.
        let mut spikes = vec![0.0; 9_000];
        (spikes[0], spikes[1], spikes[5_000], spikes[8_999]) = (1.0, -1.0, 1.0, -1.0);
        check(vec![spikes.clone()]);
        spikes[100] = 2.5;
        check(vec![spikes]);
        let tone: Vec<f32> = (0..48_000).map(|i| (i as f32 * 0.03).sin() * 0.3).collect();
        assert!(check(vec![tone]) < 48_000 * 2);
        assert!(check(vec![vec![0.0; 480_000]]) < 200);
    }

    #[test]
    fn damaged_data_is_refused() {
        let bytes = encode(&[(0..5000).map(|i| (i as f32 * 0.1).sin()).collect()]);
        assert!(decode(&bytes[..bytes.len() / 2]).is_none());
        assert!(decode(&[]).is_none());
    }
}
