//! Per-route delay lines for latency compensation.
//!
//! Allocated on the control thread and handed to the audio thread through a
//! queue (`RtAlloc`); replaced lines go back through a trash queue so the
//! audio thread never allocates or frees. Changing the delay of an existing
//! line crossfades between the old and new read positions (10 ms) so the
//! change doesn't click.

/// Interleaved delay line (stereo unless made with `with_channels`).
pub struct DelayLine {
    buf: Box<[f32]>,
    ch: usize,
    cap: usize,
    pos: usize,
    delay: usize,
    target: usize,
    fade: usize,
    fade_len: usize,
}

impl DelayLine {
    /// `max_frames`: the longest delay this line will ever hold.
    pub fn new(max_frames: usize, delay: usize, sample_rate: u32) -> Self {
        Self::with_channels(max_frames, delay, sample_rate, 2)
    }

    /// A line for `channels` interleaved channels (surround buses).
    pub fn with_channels(max_frames: usize, delay: usize, sample_rate: u32, channels: usize) -> Self {
        let cap = max_frames + 1;
        let ch = channels.max(1);
        DelayLine {
            buf: vec![0.0; cap * ch].into_boxed_slice(),
            ch,
            cap,
            pos: 0,
            delay: delay.min(cap - 1),
            target: delay.min(cap - 1),
            fade: 0,
            fade_len: (sample_rate as usize / 100).max(1),
        }
    }

    pub fn channels(&self) -> usize {
        self.ch
    }

    pub fn capacity(&self) -> usize {
        self.cap - 1
    }

    pub fn delay(&self) -> usize {
        self.target
    }

    pub fn set_delay(&mut self, frames: usize) {
        let f = frames.min(self.cap - 1);
        if f != self.target {
            if self.fade > 0 {
                // Mid-fade: settle on the current target first.
                self.delay = self.target;
            }
            self.target = f;
            self.fade = self.fade_len;
        }
    }

    #[inline]
    fn at(&self, delay: usize) -> usize {
        (self.pos + self.cap - delay) % self.cap * self.ch
    }

    /// Write `input` and produce the delayed signal in `out` (same length).
    pub fn process(&mut self, input: &[f32], out: &mut [f32]) {
        let ch = self.ch;
        for (x, y) in input.chunks_exact(ch).zip(out.chunks_exact_mut(ch)) {
            let w = self.pos * ch;
            self.buf[w..w + ch].copy_from_slice(x);
            if self.fade > 0 {
                let t = 1.0 - self.fade as f32 / self.fade_len as f32;
                let (o, n) = (self.at(self.delay), self.at(self.target));
                for c in 0..ch {
                    let (a, b) = (self.buf[o + c], self.buf[n + c]);
                    y[c] = a + (b - a) * t;
                }
                self.fade -= 1;
                if self.fade == 0 {
                    self.delay = self.target;
                }
            } else {
                let o = self.at(self.delay);
                y.copy_from_slice(&self.buf[o..o + ch]);
            }
            self.pos = (self.pos + 1) % self.cap;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_by_exact_frames() {
        let mut d = DelayLine::new(100, 10, 48_000);
        let input: Vec<f32> = (0..64).flat_map(|i| [i as f32, -(i as f32)]).collect();
        let mut out = vec![0.0; input.len()];
        d.process(&input, &mut out);
        for i in 0..64 {
            let expect = if i >= 10 { (i - 10) as f32 } else { 0.0 };
            assert_eq!(out[2 * i], expect);
            assert_eq!(out[2 * i + 1], -expect);
        }
    }

    #[test]
    fn six_channels() {
        let mut d = DelayLine::with_channels(50, 3, 48_000, 6);
        let input: Vec<f32> = (0..6 * 10).map(|i| i as f32).collect();
        let mut out = vec![0.0; input.len()];
        d.process(&input, &mut out);
        assert!(out[..18].iter().all(|&x| x == 0.0));
        assert_eq!(&out[18..], &input[..input.len() - 18], "every channel 3 frames late");
        assert_eq!(d.channels(), 6);
    }

    #[test]
    fn zero_delay_passes_through() {
        let mut d = DelayLine::new(10, 0, 48_000);
        let input = [0.5, -0.5, 0.25, -0.25];
        let mut out = [0.0; 4];
        d.process(&input, &mut out);
        assert_eq!(out, input);
    }

    #[test]
    fn delay_change_crossfades_without_jumps() {
        let mut d = DelayLine::new(2000, 0, 48_000);
        let dc = vec![1.0f32; 2 * 1024];
        let mut out = vec![0.0; dc.len()];
        d.process(&dc, &mut out);
        // Jump to a 960-frame delay: the line's history is all 1.0, so the
        // output must stay at 1.0 throughout (no click).
        d.set_delay(960);
        d.process(&dc, &mut out);
        assert!(out.iter().all(|&x| (x - 1.0).abs() < 1e-6));
        assert_eq!(d.delay(), 960);
    }
}
