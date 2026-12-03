//! Surround buses: channel layouts, where a (stereo) route lands on one,
//! and the fixed matrices the engine mixes with. Channel order is Windows'
//! own (WAVEFORMATEXTENSIBLE): L, R, C, LFE, rear L, rear R, side L, side R.

use serde::{Deserialize, Serialize};

/// Most channels a bus can have.
pub const MAX_BUS_CHANNELS: usize = 8;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum BusLayout {
    #[default]
    Stereo,
    /// L, R, rear L, rear R.
    Quad,
    /// L, R, C, LFE, rear L, rear R.
    Surround51,
    /// L, R, C, LFE, rear L, rear R, side L, side R.
    Surround71,
}

/// One loudspeaker of a layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speaker {
    L,
    R,
    C,
    Lfe,
    RearL,
    RearR,
    SideL,
    SideR,
}

impl BusLayout {
    pub const ALL: [BusLayout; 4] = [BusLayout::Stereo, BusLayout::Quad, BusLayout::Surround51, BusLayout::Surround71];

    pub fn channels(self) -> usize {
        self.speakers().len()
    }

    pub fn is_stereo(&self) -> bool {
        *self == BusLayout::Stereo
    }

    pub fn label(self) -> &'static str {
        match self {
            BusLayout::Stereo => "Stereo",
            BusLayout::Quad => "Quad (4.0)",
            BusLayout::Surround51 => "5.1 surround",
            BusLayout::Surround71 => "7.1 surround",
        }
    }

    pub fn speakers(self) -> &'static [Speaker] {
        use Speaker::*;
        match self {
            BusLayout::Stereo => &[L, R],
            BusLayout::Quad => &[L, R, RearL, RearR],
            BusLayout::Surround51 => &[L, R, C, Lfe, RearL, RearR],
            BusLayout::Surround71 => &[L, R, C, Lfe, RearL, RearR, SideL, SideR],
        }
    }

    /// Windows' speaker mask for the layout (KSAUDIO_SPEAKER_*).
    pub fn speaker_mask(self) -> u32 {
        match self {
            BusLayout::Stereo => 0x3,
            BusLayout::Quad => 0x33,
            BusLayout::Surround51 => 0x3F,
            BusLayout::Surround71 => 0x63F,
        }
    }

    fn index(self, s: Speaker) -> Option<usize> {
        self.speakers().iter().position(|&x| x == s)
    }
}

impl Speaker {
    pub fn label(self) -> &'static str {
        match self {
            Speaker::L => "L",
            Speaker::R => "R",
            Speaker::C => "C",
            Speaker::Lfe => "LFE",
            Speaker::RearL => "Rear L",
            Speaker::RearR => "Rear R",
            Speaker::SideL => "Side L",
            Speaker::SideR => "Side R",
        }
    }

    /// Its share of a stereo downmix (left, right): ITU-style, the LFE left out.
    fn downmix(self) -> [f32; 2] {
        const H: f32 = std::f32::consts::FRAC_1_SQRT_2;
        match self {
            Speaker::L => [1.0, 0.0],
            Speaker::R => [0.0, 1.0],
            Speaker::C => [H, H],
            Speaker::Lfe => [0.0, 0.0],
            Speaker::RearL | Speaker::SideL => [H, 0.0],
            Speaker::RearR | Speaker::SideR => [0.0, H],
        }
    }
}

/// Where a stereo route lands on a surround bus (ignored on stereo buses).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SurroundPosition {
    /// Left and right front.
    #[default]
    Front,
    /// The centre speaker, in mono (dialogue).
    Center,
    /// The subwoofer channel, in mono.
    Lfe,
    /// Left and right rear.
    Rear,
    /// Left and right side (7.1; rear on smaller layouts).
    Side,
    /// Front and rear (and side) together, left on the left and right on the right.
    Wide,
    /// Every speaker but the LFE: front, centre, rear (and side).
    All,
}

impl SurroundPosition {
    pub const ALL: [SurroundPosition; 7] =
        [SurroundPosition::Front, SurroundPosition::Center, SurroundPosition::Lfe, SurroundPosition::Rear, SurroundPosition::Side, SurroundPosition::Wide, SurroundPosition::All];

    pub fn is_front(&self) -> bool {
        *self == SurroundPosition::Front
    }

    pub fn label(self) -> &'static str {
        match self {
            SurroundPosition::Front => "Front",
            SurroundPosition::Center => "Centre",
            SurroundPosition::Lfe => "Subwoofer (LFE)",
            SurroundPosition::Rear => "Rear",
            SurroundPosition::Side => "Side",
            SurroundPosition::Wide => "Front and rear",
            SurroundPosition::All => "All around",
        }
    }
}

/// `m[c] = [l, r]`: how much of the source's left and right goes into bus
/// channel `c`. Destinations share the power equally.
pub fn route_matrix(layout: BusLayout, pos: SurroundPosition) -> [[f32; 2]; MAX_BUS_CHANNELS] {
    use Speaker::*;
    let mut m = [[0.0f32; 2]; MAX_BUS_CHANNELS];
    let pairs: Vec<(Speaker, Speaker)> = match (layout, pos) {
        (BusLayout::Stereo, _) | (_, SurroundPosition::Front) => vec![(L, R)],
        (_, SurroundPosition::Rear) => vec![(RearL, RearR)],
        (BusLayout::Surround71, SurroundPosition::Side) => vec![(SideL, SideR)],
        (_, SurroundPosition::Side) => vec![(RearL, RearR)],
        (BusLayout::Surround71, SurroundPosition::Wide | SurroundPosition::All) => vec![(L, R), (RearL, RearR), (SideL, SideR)],
        (_, SurroundPosition::Wide | SurroundPosition::All) => vec![(L, R), (RearL, RearR)],
        (_, SurroundPosition::Center | SurroundPosition::Lfe) => Vec::new(),
    };
    let mono = |s: Speaker| match pos {
        SurroundPosition::Center => s == C,
        SurroundPosition::Lfe => s == Lfe,
        SurroundPosition::All => s == C,
        _ => false,
    };
    let mono_targets: Vec<usize> = [C, Lfe].into_iter().filter(|&s| mono(s)).filter_map(|s| layout.index(s)).collect();
    // Power shared between the destinations of each side.
    let n = (pairs.len() + mono_targets.len()).max(1) as f32;
    let g = 1.0 / n.sqrt();
    for (l, r) in pairs {
        if let (Some(li), Some(ri)) = (layout.index(l), layout.index(r)) {
            m[li] = [g, 0.0];
            m[ri] = [0.0, g];
        }
    }
    for i in mono_targets {
        // Half of each side: a mono source arrives at its own level.
        m[i] = [0.5 * g, 0.5 * g];
    }
    // Centre or LFE on a layout without one: the phantom centre (front).
    if matches!(pos, SurroundPosition::Center | SurroundPosition::Lfe) && m.iter().all(|w| w == &[0.0, 0.0]) {
        let h = std::f32::consts::FRAC_1_SQRT_2 * 0.5;
        m[0] = [h, h];
        m[1] = [h, h];
    }
    m
}

/// `m[d][s]`: how much of channel `s` of a `from` bus goes into channel `d`
/// of a `to` bus (bus sends). Same speakers map straight across; a stereo
/// destination gets the downmix; speakers the destination lacks fold into
/// its front pair.
pub fn convert_matrix(from: BusLayout, to: BusLayout) -> [[f32; MAX_BUS_CHANNELS]; MAX_BUS_CHANNELS] {
    let mut m = [[0.0f32; MAX_BUS_CHANNELS]; MAX_BUS_CHANNELS];
    for (s, &sp) in from.speakers().iter().enumerate() {
        match to.index(sp) {
            Some(d) => m[d][s] = 1.0,
            None => {
                let [l, r] = sp.downmix();
                m[0][s] += l;
                m[1][s] += r;
            }
        }
    }
    m
}

/// `m[c] = [l, r]`: bus channel `c`'s share of a stereo downmix (meters,
/// sidechain keys, recordings of surround buses).
pub fn downmix_matrix(layout: BusLayout) -> [[f32; 2]; MAX_BUS_CHANNELS] {
    let mut m = [[0.0f32; 2]; MAX_BUS_CHANNELS];
    for (c, &sp) in layout.speakers().iter().enumerate() {
        m[c] = sp.downmix();
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    fn power(m: &[[f32; 2]; MAX_BUS_CHANNELS], side: usize) -> f32 {
        m.iter().map(|w| w[side] * w[side]).sum()
    }

    #[test]
    fn layouts() {
        assert_eq!(BusLayout::ALL.map(|l| l.channels()), [2, 4, 6, 8]);
        assert_eq!(BusLayout::Surround51.speakers()[2], Speaker::C);
        assert_eq!(serde_json::to_string(&BusLayout::Surround71).unwrap(), "\"surround71\"");
    }

    #[test]
    fn routes_keep_their_power() {
        for layout in BusLayout::ALL {
            for pos in SurroundPosition::ALL {
                let m = route_matrix(layout, pos);
                for side in 0..2 {
                    let p = power(&m, side);
                    let ok = match pos {
                        SurroundPosition::Center | SurroundPosition::Lfe => p <= 1.0,
                        SurroundPosition::All => (0.7..=1.0 + 1e-5).contains(&p),
                        _ => (p - 1.0).abs() < 1e-5,
                    };
                    assert!(ok, "{layout:?} {pos:?} side {side}: {p}");
                }
                assert!(m[layout.channels()..].iter().all(|w| w == &[0.0, 0.0]), "nothing past the layout");
            }
        }
        // Front on 5.1: L and R only.
        let m = route_matrix(BusLayout::Surround51, SurroundPosition::Front);
        assert_eq!(&m[..6], &[[1.0, 0.0], [0.0, 1.0], [0.0, 0.0], [0.0, 0.0], [0.0, 0.0], [0.0, 0.0]]);
        // Centre: the mono mix, a mono source at its own level.
        let m = route_matrix(BusLayout::Surround51, SurroundPosition::Center);
        assert!((m[2][0] + m[2][1] - 1.0).abs() < 1e-6 && m[0] == [0.0, 0.0]);
        // Side on 5.1 falls back to rear; on 7.1 it's the sides.
        assert_eq!(route_matrix(BusLayout::Surround51, SurroundPosition::Side)[4], [1.0, 0.0]);
        assert_eq!(route_matrix(BusLayout::Surround71, SurroundPosition::Side)[6], [1.0, 0.0]);
        // Centre on quad: the phantom centre.
        let m = route_matrix(BusLayout::Quad, SurroundPosition::Center);
        assert!(m[0][0] > 0.0 && m[1][1] > 0.0 && m[2] == [0.0, 0.0]);
        // A stereo bus ignores positions.
        assert_eq!(route_matrix(BusLayout::Stereo, SurroundPosition::Rear), route_matrix(BusLayout::Stereo, SurroundPosition::Front));
    }

    #[test]
    fn sends_and_downmix() {
        let m = convert_matrix(BusLayout::Surround51, BusLayout::Stereo);
        let h = std::f32::consts::FRAC_1_SQRT_2;
        assert_eq!(m[0][..6], [1.0, 0.0, h, 0.0, h, 0.0]);
        assert_eq!(m[1][..6], [0.0, 1.0, h, 0.0, 0.0, h]);
        let m = convert_matrix(BusLayout::Stereo, BusLayout::Surround71);
        assert_eq!((m[0][0], m[1][1], m[2][0]), (1.0, 1.0, 0.0), "stereo lands on the front");
        let m = convert_matrix(BusLayout::Surround71, BusLayout::Surround51);
        assert_eq!((m[4][4], m[0][6], m[1][7]), (1.0, h, h), "sides fold into the front of a 5.1");
        let d = downmix_matrix(BusLayout::Quad);
        assert_eq!(d[2], [h, 0.0]);
    }
}
