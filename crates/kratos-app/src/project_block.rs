use std::{cell::RefCell, collections::HashMap, rc::Rc};

use gpui::{
    App, Bounds, Corners, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Rgba,
    Styled as _, Window, canvas, div, px, size,
};

use crate::{
    blocks::{Move, Paint, Reel},
    lift::lift,
    motion, theme,
};

pub(crate) const SIDE: f32 = 14.;
const LIT_WITHOUT_MOTION: f32 = 0.7;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ProjectState {
    Resting,
    Working(Rgba),
    NeedsYou,
    NeedsYouWhileWorking,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Tint {
    Muted,
    Agent(u32),
    Amber,
}

#[derive(Clone, Copy)]
struct Look {
    tint: Tint,
    agent: Rgba,
    rest: Rgba,
}

impl ProjectState {
    pub(crate) fn turns(self) -> bool {
        matches!(self, Self::Working(_) | Self::NeedsYouWhileWorking)
    }

    fn look(self, cx: &App) -> Look {
        let muted = theme::text_muted();
        match self {
            Self::Resting => Look {
                tint: Tint::Muted,
                agent: muted,
                rest: muted,
            },
            Self::Working(agent) => Look {
                tint: Tint::Agent(agent.into()),
                agent,
                rest: if cx.reduce_motion() {
                    theme::mix(muted, agent, LIT_WITHOUT_MOTION)
                } else {
                    muted
                },
            },
            Self::NeedsYou | Self::NeedsYouWhileWorking => Look {
                tint: Tint::Amber,
                agent: theme::orange(),
                rest: theme::orange(),
            },
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct ProjectBlocks(Rc<RefCell<HashMap<Tint, Reel>>>);

impl ProjectBlocks {
    pub(crate) fn block(&self, state: ProjectState) -> impl IntoElement + use<> {
        let blocks = self.clone();
        let draw = move || {
            let blocks = blocks.clone();
            canvas(
                |_, _, _| {},
                move |bounds, (), window, cx| blocks.paint(state, bounds, window, cx),
            )
            .size(px(SIDE))
            .into_any_element()
        };
        let block = div()
            .debug_selector(|| "project-block".to_owned())
            .size(px(SIDE))
            .flex_none();
        if state.turns() {
            block.child(lift(size(px(SIDE), px(SIDE)), move |_, _| draw()))
        } else {
            block.child(draw())
        }
    }

    fn paint(
        &self,
        state: ProjectState,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let look = state.look(cx);
        let paint = Paint {
            rest: look.rest,
            ..Paint::of(look.agent, window)
        };
        let seconds = if state.turns() {
            motion::beat(window, cx)
        } else {
            0.
        };
        let picture = self.0.borrow_mut().entry(look.tint).or_default().picture(
            (Move::Alone, paint),
            seconds,
            window,
            cx,
        );
        if let Some(picture) = picture {
            window
                .paint_image(bounds, Corners::default(), picture, 0, false)
                .ok();
        }
    }
}
