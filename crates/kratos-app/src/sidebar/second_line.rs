use gpui::{
    AnyElement, App, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce, Styled,
    Window, div, px,
};

use super::{AGENT_ICON, ICON_GAP, Need, RowActivity, Work};
use crate::{lift::lift_across, loading_animation::shimmer, motion::Presence, threads::ThreadId};

const LINE: f32 = 15.;
const TEXT: f32 = 12.;

#[derive(IntoElement)]
pub(super) struct SecondLine {
    pub(super) id: ThreadId,
    pub(super) activity: RowActivity,
}

struct Unfolding {
    shown: Presence,
    says: RowActivity,
}

impl RenderOnce for SecondLine {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { id, activity } = self;
        let has_line = matches!(activity, RowActivity::Working(_) | RowActivity::NeedsYou(_));
        let line = window.use_keyed_state(("second-line", id as usize), cx, |_, _| Unfolding {
            shown: Presence::new(has_line),
            says: activity.clone(),
        });
        let (shown, says) = line.update(cx, |line, _| {
            line.shown.set_visible(has_line);
            if has_line {
                line.says = activity;
            }
            (line.shown, line.says.clone())
        });
        let shown = if cx.reduce_motion() {
            f32::from(has_line)
        } else {
            shown.progress(window)
        };
        div()
            .h(px(LINE * shown))
            .pl(px(AGENT_ICON + ICON_GAP))
            .overflow_hidden()
            .opacity(shown)
            .text_size(px(TEXT))
            .line_height(px(LINE))
            .children((shown > 0.).then(|| words(id, says)).flatten())
    }
}

fn words(id: ThreadId, says: RowActivity) -> Option<AnyElement> {
    match says {
        RowActivity::Resting | RowActivity::Finished => None,
        RowActivity::Working(work) => Some(doing(id, work)),
        RowActivity::NeedsYou(need) => Some(needs(id, need)),
    }
}

fn doing(id: ThreadId, Work { doing }: Work) -> AnyElement {
    let color = crate::theme::text();
    div()
        .debug_selector(move || format!("doing-{id}"))
        .child(lift_across(px(LINE), move |_, _| {
            div()
                .id(("doing", id as usize))
                .text_size(px(TEXT))
                .line_height(px(LINE))
                .child(shimmer(doing.clone(), color))
                .into_any_element()
        }))
        .into_any_element()
}

fn needs(id: ThreadId, need: Need) -> AnyElement {
    div()
        .debug_selector(move || format!("need-{id}"))
        .truncate()
        .text_color(need.color())
        .child(need.words())
        .into_any_element()
}
