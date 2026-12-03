//! ASIO sample formats (the little-endian ones Windows drivers use) to and
//! from floats.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleType {
    Int16Lsb,
    /// Packed 3-byte samples.
    Int24Lsb,
    Int32Lsb,
    Float32Lsb,
    Float64Lsb,
    /// 32-bit containers holding 16, 18, 20 or 24 valid bits, right-aligned.
    Int32Lsb16,
    Int32Lsb18,
    Int32Lsb20,
    Int32Lsb24,
}

impl SampleType {
    /// From the driver's `ASIOSampleType` (big-endian and DSD formats aren't
    /// supported).
    pub fn from_raw(t: i32) -> Option<SampleType> {
        Some(match t {
            16 => SampleType::Int16Lsb,
            17 => SampleType::Int24Lsb,
            18 => SampleType::Int32Lsb,
            19 => SampleType::Float32Lsb,
            20 => SampleType::Float64Lsb,
            24 => SampleType::Int32Lsb16,
            25 => SampleType::Int32Lsb18,
            26 => SampleType::Int32Lsb20,
            27 => SampleType::Int32Lsb24,
            _ => return None,
        })
    }

    pub fn raw(self) -> i32 {
        match self {
            SampleType::Int16Lsb => 16,
            SampleType::Int24Lsb => 17,
            SampleType::Int32Lsb => 18,
            SampleType::Float32Lsb => 19,
            SampleType::Float64Lsb => 20,
            SampleType::Int32Lsb16 => 24,
            SampleType::Int32Lsb18 => 25,
            SampleType::Int32Lsb20 => 26,
            SampleType::Int32Lsb24 => 27,
        }
    }

    pub fn bytes(self) -> usize {
        match self {
            SampleType::Int16Lsb => 2,
            SampleType::Int24Lsb => 3,
            SampleType::Float64Lsb => 8,
            _ => 4,
        }
    }

    /// Full scale of an integer format.
    fn scale(self) -> f64 {
        match self {
            SampleType::Int16Lsb | SampleType::Int32Lsb16 => 32_768.0,
            SampleType::Int32Lsb18 => 131_072.0,
            SampleType::Int32Lsb20 => 524_288.0,
            SampleType::Int24Lsb | SampleType::Int32Lsb24 => 8_388_608.0,
            _ => 2_147_483_648.0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SampleType::Int16Lsb | SampleType::Int32Lsb16 => "16-bit",
            SampleType::Int32Lsb18 => "18-bit",
            SampleType::Int32Lsb20 => "20-bit",
            SampleType::Int24Lsb | SampleType::Int32Lsb24 => "24-bit",
            SampleType::Int32Lsb => "32-bit",
            SampleType::Float32Lsb => "32-bit float",
            SampleType::Float64Lsb => "64-bit float",
        }
    }
}

/// Driver samples in `bytes` to floats at `out[i * stride + offset]`.
pub fn to_f32(bytes: &[u8], t: SampleType, out: &mut [f32], stride: usize, offset: usize) {
    let n = bytes.len() / t.bytes();
    let scale = t.scale();
    for i in 0..n {
        let Some(o) = out.get_mut(i * stride + offset) else { break };
        let b = &bytes[i * t.bytes()..(i + 1) * t.bytes()];
        *o = match t {
            SampleType::Float32Lsb => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            SampleType::Float64Lsb => f64::from_le_bytes(b.try_into().unwrap_or([0; 8])) as f32,
            SampleType::Int16Lsb => (i16::from_le_bytes([b[0], b[1]]) as f64 / scale) as f32,
            SampleType::Int24Lsb => ((i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f64 / scale) as f32,
            _ => (i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64 / scale) as f32,
        };
    }
}

/// Floats at `src[i * stride + offset]` into driver samples in `bytes`,
/// clipped to full scale.
pub fn from_f32(src: &[f32], stride: usize, offset: usize, t: SampleType, bytes: &mut [u8]) {
    let n = bytes.len() / t.bytes();
    let scale = t.scale();
    for i in 0..n {
        let x = src.get(i * stride + offset).copied().unwrap_or(0.0);
        let x = if x.is_finite() { x.clamp(-1.0, 1.0) as f64 } else { 0.0 };
        let b = &mut bytes[i * t.bytes()..(i + 1) * t.bytes()];
        let int = |s: f64| (x * s).round().clamp(-s, s - 1.0) as i64;
        match t {
            SampleType::Float32Lsb => b.copy_from_slice(&(x as f32).to_le_bytes()),
            SampleType::Float64Lsb => b.copy_from_slice(&x.to_le_bytes()),
            SampleType::Int16Lsb => b.copy_from_slice(&(int(scale) as i16).to_le_bytes()),
            SampleType::Int24Lsb => b.copy_from_slice(&(int(scale) as i32).to_le_bytes()[..3]),
            _ => b.copy_from_slice(&(int(scale) as i32).to_le_bytes()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_format_round_trips() {
        let src = [0.0f32, 0.5, -0.5, 0.999, -1.0, 2.0, f32::NAN, 0.25];
        for raw in [16, 17, 18, 19, 20, 24, 25, 26, 27] {
            let t = SampleType::from_raw(raw).unwrap();
            assert_eq!(t.raw(), raw);
            let mut bytes = vec![0u8; src.len() * t.bytes()];
            from_f32(&src, 1, 0, t, &mut bytes);
            let mut back = vec![9.0f32; src.len()];
            to_f32(&bytes, t, &mut back, 1, 0);
            let tol = 1.0 / t.scale() as f32 * 2.0;
            let want = [0.0, 0.5, -0.5, 0.999, -1.0, 1.0, 0.0, 0.25];
            for (b, w) in back.iter().zip(want) {
                assert!((b - w).abs() <= tol.max(1e-6), "{t:?}: {b} vs {w}");
            }
        }
        assert_eq!(SampleType::from_raw(0), None, "big-endian isn't supported");
        // Interleaving: stride and offset.
        let t = SampleType::Int16Lsb;
        let mut bytes = vec![0u8; 3 * 2];
        from_f32(&[0.5, 9.0, -0.5, 9.0, 0.25, 9.0], 2, 0, t, &mut bytes);
        let mut out = vec![0.0f32; 6];
        to_f32(&bytes, t, &mut out, 2, 1);
        assert_eq!(out, [0.0, 0.5, 0.0, -0.5, 0.0, 0.25]);
        // 24 valid bits in 32: right-aligned.
        let mut b = [0u8; 4];
        from_f32(&[0.5], 1, 0, SampleType::Int32Lsb24, &mut b);
        assert_eq!(i32::from_le_bytes(b), 4_194_304);
    }
}
