use std::f32::consts::PI;

use gpui::Rgba;

use crate::{
    blocks::{ACROSS, APART, BLOCKS, Block, DEEP, FIRST_TOP, Paint, TALL, open_svg, push_block},
    theme,
    threads::ThreadId,
};

pub(crate) const LOOP: f32 = 2.8;
const SMALL: f32 = 0.62;
const LANDS: [f32; BLOCKS] = [1.44, 1.21, 0.98];
const FALLING: f32 = 0.33;
const DENT_LASTS: f32 = 0.26;
const OPENS: f32 = 2.02;
const OPENING: f32 = 0.54;

fn part(seconds: f32, from: f32, to: f32) -> f32 {
    ((seconds - from) / (to - from)).clamp(0., 1.)
}

fn ease(along: f32) -> f32 {
    if along < 0.5 {
        4. * along.powi(3)
    } else {
        1. - (2. - 2. * along).powi(3) / 2.
    }
}

#[derive(Clone, Copy, Debug)]
struct Layer {
    loose: f32,
    solid: f32,
    size: f32,
    dent: f32,
    flash: f32,
    twist: f32,
    turn: f32,
}

fn layer(seconds: f32, block: usize) -> Layer {
    let lands = LANDS[block];
    let breaks = 0.08 + (BLOCKS - 1 - block) as f32 * 0.07;
    let apart = 1. - (1. - part(seconds, breaks, breaks + 0.48)).powi(3);
    let pull = part(seconds, lands - FALLING, lands).powi(3);
    let opens = OPENS + block as f32 * 0.09;
    let open = part(seconds, opens, opens + OPENING);
    let back = spring_back(open);
    let spun = if block == 1 { -pull } else { pull };
    Layer {
        loose: apart * (1. - pull),
        solid: pull * (1. - back.min(1.)),
        size: if pull < 1. {
            1. - (1. - SMALL) * pull
        } else {
            SMALL + (1. - SMALL) * back
        },
        dent: dent(seconds, block),
        flash: flash(seconds, lands),
        twist: (open * PI).sin(),
        turn: if pull < 1. { spun } else { ease(open) } * PI / 2.,
    }
}

fn spring_back(open: f32) -> f32 {
    if open <= 0. {
        0.
    } else if open >= 1. {
        1.
    } else {
        1. - (-6.5 * open).exp() * (open * 8.).cos()
    }
}

fn dent(seconds: f32, block: usize) -> f32 {
    LANDS[..=block]
        .iter()
        .enumerate()
        .map(|(hit, at)| (hit, seconds - at))
        .filter(|(_, since)| (0. ..DENT_LASTS).contains(since))
        .map(|(hit, since)| {
            let hard = if hit == 0 { 0.2 } else { 0.13 };
            (-since / 0.075).exp() * (since / 0.042).cos() * hard
        })
        .sum()
}

fn flash(seconds: f32, lands: f32) -> f32 {
    let after = |hit: f32, fades: f32, strength: f32| {
        if seconds < hit {
            0.
        } else {
            (-(seconds - hit) / fades).exp() * strength
        }
    };
    after(lands, 0.12, 0.55) + after(LANDS[0], 0.2, 0.45)
}

impl Layer {
    fn tint(&self, color: Rgba, paint: &Paint) -> Rgba {
        let tone = theme::mix(color, paint.agent, self.solid * 0.45);
        let lit = if self.flash > 0.02 {
            theme::mix(tone, theme::hex(0xFF_FFFF), self.flash.min(1.) * 0.62)
        } else {
            tone
        };
        let glow = 0.35 + 0.65 * self.loose.max(self.solid).max(self.twist);
        theme::mix(paint.rest, lit, glow.min(1.))
    }

    fn whole(&self, block: usize, drop: f32) -> Block {
        let gap = (1. + self.loose * 0.24) * self.size * (1. - self.dent * 0.8);
        let middle = FIRST_TOP + APART + TALL / 2.;
        Block {
            top: middle + drop + (block as f32 - 1.) * APART * gap - TALL / 2. * self.size,
            tall: (TALL + 1.12 * self.solid) * self.size * (1. - self.dent),
            wide: self.size * (1. + self.dent * 0.55),
            aside: 0.,
            angle: self.turn,
        }
    }
}

fn pieces(whole: Block, loose: f32) -> Vec<Block> {
    if loose <= 0. {
        return vec![whole];
    }
    let far = 0.5 * whole.wide * (1. + loose * 0.5);
    let mut pieces = [0, 1, 2, 3].map(|side| {
        let around = whole.angle + side as f32 * PI / 2.;
        Block {
            top: whole.top + around.sin() * far * DEEP,
            aside: around.cos() * far * ACROSS,
            wide: 0.5 * whole.wide,
            ..whole
        }
    });
    pieces.sort_by(|a, b| a.top.total_cmp(&b.top));
    pieces.into()
}

pub(crate) fn svg(seconds: f32, paint: &Paint) -> String {
    let drop = layer(seconds, BLOCKS - 1).dent * 3.;
    let mut svg = open_svg();
    for (block, color) in paint.blocks().into_iter().enumerate().rev() {
        let layer = layer(seconds, block);
        let tint = layer.tint(color, paint);
        for piece in pieces(layer.whole(block, drop), layer.loose) {
            push_block(&mut svg, piece, tint);
        }
    }
    svg.push_str("</svg>");
    svg
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Squeeze {
    NotCompacting,
    Compacting {
        chat: ThreadId,
        since: f32,
    },
    Finishing {
        chat: ThreadId,
        since: f32,
        until: f32,
    },
}

impl Squeeze {
    pub(crate) fn in_chat(self, shown: Option<ThreadId>) -> Self {
        match self {
            Self::Compacting { chat, .. } | Self::Finishing { chat, .. } if Some(chat) == shown => {
                self
            }
            _ => Self::NotCompacting,
        }
    }

    pub(crate) fn carry_on(self, chat: ThreadId, now: f32) -> Self {
        match self {
            Self::Compacting { .. } => self,
            Self::NotCompacting | Self::Finishing { .. } => Self::Compacting { chat, since: now },
        }
    }

    pub(crate) fn finish(self, now: f32) -> Self {
        match self {
            Self::Compacting { chat, since } => {
                let loops = ((now - since) / LOOP).ceil().max(1.);
                Self::Finishing {
                    chat,
                    since,
                    until: since + loops * LOOP,
                }
            }
            Self::Finishing { until, .. } if now >= until => Self::NotCompacting,
            Self::Finishing { .. } | Self::NotCompacting => self,
        }
    }

    pub(crate) fn since(self) -> Option<f32> {
        match self {
            Self::NotCompacting => None,
            Self::Compacting { since, .. } | Self::Finishing { since, .. } => Some(since),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sizes(seconds: f32) -> [f32; BLOCKS] {
        [0, 1, 2].map(|block| layer(seconds, block).size)
    }

    #[test]
    fn the_layers_come_apart_and_land_from_the_bottom_up() {
        assert!((0..BLOCKS).all(|block| layer(0.9, block).loose > 0.));
        let landed = |seconds| {
            (0..BLOCKS)
                .filter(|b| layer(seconds, *b).solid >= 1.)
                .count()
        };
        assert_eq!([0.9, 1., 1.25, 1.45].map(landed), [0, 1, 2, 3]);
        assert!(layer(1., 2).solid >= 1., "the bottom one lands first");
    }

    #[test]
    fn no_piece_leaves_the_picture() {
        for frame in 0..84 {
            let seconds = frame as f32 / 30.;
            let drop = layer(seconds, BLOCKS - 1).dent * 3.;
            for block in 0..BLOCKS {
                let layer = layer(seconds, block);
                for piece in pieces(layer.whole(block, drop), layer.loose) {
                    let deep = DEEP * piece.wide;
                    assert!(piece.aside.abs() + ACROSS * piece.wide <= 18., "{seconds}");
                    assert!(piece.top - deep >= -2., "{seconds}");
                    assert!(piece.top + piece.tall + deep <= 42., "{seconds}");
                }
            }
        }
    }

    #[test]
    fn it_rests_as_one_small_cube_and_the_loop_ends_where_it_began() {
        assert_eq!(sizes(1.9), [SMALL; BLOCKS]);
        assert_eq!(sizes(0.), [1.; BLOCKS]);
        assert_eq!(sizes(LOOP), [1.; BLOCKS]);
        assert!((0..BLOCKS).all(|block| layer(LOOP, block).twist.abs() < 1e-3));
    }

    #[test]
    fn a_hit_dents_only_what_is_under_it() {
        assert!(dent(LANDS[1], 1) > 0. && dent(LANDS[1], 2) > 0.);
        assert_eq!(dent(LANDS[1], 0), 0.);
        assert!(
            dent(LANDS[0], 2) > dent(LANDS[1], 2),
            "the last hits hardest"
        );
    }

    #[test]
    fn the_icon_stays_until_its_loop_is_over() {
        let compacting = Squeeze::NotCompacting.carry_on(0, 10.);
        assert_eq!(compacting.carry_on(0, 12.), compacting);
        let finishing = compacting.finish(11.);
        assert_eq!(finishing.finish(12.7), finishing);
        assert_eq!(finishing.finish(12.9), Squeeze::NotCompacting);
        assert_eq!(finishing.in_chat(Some(0)), finishing);
        assert_eq!(finishing.in_chat(Some(1)), Squeeze::NotCompacting);
        let second_loop = compacting.finish(13.);
        assert_eq!(second_loop.finish(15.5), second_loop);
        assert_eq!(second_loop.finish(15.7), Squeeze::NotCompacting);
    }
}
