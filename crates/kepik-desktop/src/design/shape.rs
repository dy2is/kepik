//! Material corner scale in egui logical points and the shapes between states.
use super::Kind;
use egui::{lerp, CornerRadius};

pub const XS: u8 = 4;
pub const SMALL: u8 = 8;
pub const MEDIUM: u8 = 12;
pub const LARGE: u8 = 16;
pub const LARGE_PLUS: u8 = 20;
pub const XL: u8 = 28;
pub const XL_PLUS: u8 = 32;
pub const XXL: u8 = 48;
pub const GAP: f32 = 2.;

pub fn full(height: f32) -> u8 {
    (height * 0.5).round() as u8
}

fn tween(from: u8, to: u8, amount: f32) -> u8 {
    lerp(f32::from(from)..=f32::from(to), amount.clamp(0., 1.)).round() as u8
}

pub fn button(kind: Kind, height: f32, press: f32) -> CornerRadius {
    let pill = full(height);
    let (rest, down) = match kind {
        Kind::Stop => (LARGE, pill),
        _ if height >= 48. => (pill, MEDIUM),
        _ => (pill, SMALL),
    };
    CornerRadius::same(tween(rest, down, press))
}

pub fn list(first: bool, last: bool, hover: f32, press: f32) -> CornerRadius {
    let seam = tween(tween(XS, MEDIUM, hover), LARGE, press);
    let top = if first { LARGE } else { seam };
    let bottom = if last { LARGE } else { seam };
    CornerRadius {
        nw: top,
        ne: top,
        sw: bottom,
        se: bottom,
    }
}

pub fn connected(first: bool, last: bool, height: f32, selection: f32, press: f32) -> CornerRadius {
    let pill = full(height);
    let seam = tween(tween(SMALL, pill, selection), XS, press);
    let left = if first { pill } else { seam };
    let right = if last { pill } else { seam };
    CornerRadius {
        nw: left,
        sw: left,
        ne: right,
        se: right,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjacent_targets_retain_their_outer_edges_through_interruptions() {
        for k in [0., 0.5, 1., 1.1] {
            let first = connected(true, false, 40., 1. - k, k);
            let last = connected(false, true, 40., 1. - k, k);
            assert_eq!(first.nw, 20);
            assert_eq!(last.ne, 20);
            assert_eq!(first.ne, last.nw);
            assert_eq!(list(true, false, k, k).ne, 16);
        }
        assert_eq!(connected(false, false, 40., 0., 0.), CornerRadius::same(8));
        assert_eq!(connected(false, false, 40., 0., 1.), CornerRadius::same(4));
        assert_eq!(connected(false, false, 40., 1., 0.), CornerRadius::same(20));
        assert_eq!(button(Kind::Primary, 40., 1.), CornerRadius::same(8));
        assert_eq!(button(Kind::Primary, 56., 1.), CornerRadius::same(12));
    }
}
