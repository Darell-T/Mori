use std::{fs, mem, rc::Rc};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnimationExt as _, AnyElement, App, BoxShadow, Div, Entity, ExternalPaths, InteractiveElement,
    IntoElement, ParentElement, Rgba, Role, SharedString, Stateful, StatefulInteractiveElement,
    Styled, Window, div, point, px, relative, rgba,
};
use gpui_base::input::{InputEditorStyle, Paste, TextareaState};

use crate::{
    access::AccessPicker,
    assets::Icon,
    attached,
    context_panel::ContextMeter,
    environment::Environment,
    frost::{composer_glass, drop_shadow, floating_shadow, frosted},
    motion,
    picker::ModelPicker,
    picture,
    review_menu::ReviewMenu,
    text_box::{Tag, TextBox},
    text_size::scaled,
    theme,
    ui::{WindowAction, hint, icon_button},
    usage::Limit,
};

pub(crate) const ROWS: (usize, usize) = (3, 8);
pub(crate) const REPLY_ROWS: (usize, usize) = (1, 6);
const REPLY_HEIGHT: f32 = 46.;
const REPLY_BUTTON: f32 = 32.;
const PILL_WIDTH: f32 = 480.;
pub(crate) const PILL_ABOVE_EDGE: f32 = 16.;
pub(crate) const ROOM_FOR_PILL: f32 = REPLY_HEIGHT + PILL_ABOVE_EDGE * 2.;
const CORNER_RADIUS: f32 = 26.;
const CARD_PADDING: f32 = 10.;
const TEXT_INSET: f32 = 8.;
const MESSAGE_FONT_SIZE: f32 = 16.;
const LINE_HEIGHT: f32 = 24.;
const REPLY_FONT_SIZE: f32 = 15.;
const BACKDROP_DIM_BLUR: f32 = 120.;
const CONTROL_SIZE: f32 = 28.;
const ACTION_SIZE: f32 = 30.;
const CONTROL_GAP: f32 = 2.;
const ATTACHED: f32 = 56.;
const STOP_SQUARE_SIZE: f32 = 12.;
const STOP_CORNER_RADIUS: f32 = 3.;

pub(crate) fn border_color(focused: bool) -> Rgba {
    rgba(if focused { 0xFFFFFF33 } else { 0xFFFFFF1A })
}

type OnDropFiles = Rc<dyn Fn(&ExternalPaths, &mut Window, &mut App)>;
type OnPasteFiles = Rc<dyn Fn(&mut Window, &mut App) -> bool>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SendButton {
    Disabled,
    Send,
    Waiting,
    Stop,
}

impl SendButton {
    fn name(self) -> &'static str {
        match self {
            Self::Send => "send",
            Self::Waiting => "send-waiting",
            Self::Stop => "stop",
            Self::Disabled => "send-dimmed",
        }
    }

    fn spoken(self) -> &'static str {
        match self {
            Self::Send => "Send",
            Self::Waiting => "Sending",
            Self::Stop => "Stop the agent",
            Self::Disabled => "Send, nothing to send yet",
        }
    }
}

pub(crate) enum Attaching {
    Files(WindowAction),
    Nothing,
}

pub(crate) struct ShownMentions {
    pub(crate) tags: Vec<Tag>,
    pub(crate) menu: Option<AnyElement>,
}

pub(crate) enum ReviewSlot {
    Hidden,
    Shown(Entity<ReviewMenu>),
}

pub(crate) struct ComposerControls {
    pub(crate) focused: bool,
    pub(crate) microphone: Microphone,
    pub(crate) button: SendButton,
    pub(crate) send: WindowAction,
    pub(crate) stop: WindowAction,
    pub(crate) agent: Rgba,
    pub(crate) attaching: Attaching,
    pub(crate) picker: Entity<ModelPicker>,
    pub(crate) access: Entity<AccessPicker>,
    pub(crate) context: Entity<ContextMeter>,
    pub(crate) review: ReviewSlot,
    pub(crate) attachments: Vec<AnyElement>,
    pub(crate) mentions: ShownMentions,
    pub(crate) drop: OnDropFiles,
    pub(crate) paste: OnPasteFiles,
    pub(crate) quota: QuotaStrip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QuotaKind {
    Session,
    Weekly,
}

pub(crate) enum QuotaStrip {
    Hidden,
    Shown(Vec<QuotaItem>),
}

pub(crate) struct QuotaItem {
    pub(crate) kind: QuotaKind,
    pub(crate) limit: Limit,
}

pub(crate) fn editor_style() -> InputEditorStyle {
    InputEditorStyle {
        foreground: theme::text().into(),
        muted_foreground: theme::text_muted().into(),
        caret: theme::text().into(),
        selection: theme::selection().into(),
        ..InputEditorStyle::default()
    }
}

fn new_thread_editor_style() -> InputEditorStyle {
    InputEditorStyle {
        muted_foreground: theme::text_hint().into(),
        ..editor_style()
    }
}

const QUOTA_BAR_WIDTH: f32 = 36.;
const QUOTA_BAR_HEIGHT: f32 = 2.;
const QUOTA_GAP: f32 = 12.;

fn quota_strip(controls: &ComposerControls) -> Option<Div> {
    let QuotaStrip::Shown(items) = &controls.quota else {
        return None;
    };
    if items.is_empty() {
        return None;
    }
    let bar = |item: &QuotaItem| {
        let limit = &item.limit;
        let label = match item.kind {
            QuotaKind::Session => "Session",
            QuotaKind::Weekly => "Weekly",
        };
        let left = limit.left_percent();
        let fraction = left as f32 / 100.;
        let color = if limit.is_low() {
            theme::orange()
        } else {
            theme::ink(0.55)
        };
        let text_color = if limit.is_low() {
            theme::orange()
        } else {
            theme::text_soft()
        };
        let time_left = limit
            .resets_at
            .and_then(|at| {
                let now = std::time::SystemTime::now();
                at.duration_since(now).ok()
            })
            .map(|d| {
                let hours = d.as_secs() / 3600;
                if hours >= 24 {
                    format!("{}d", hours / 24)
                } else {
                    format!("{hours}h")
                }
            });
        let detail = match &time_left {
            Some(reset) => format!("{left}% left \u{00b7} {reset}"),
            None => format!("{left}% left"),
        };
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .text_color(text_color)
            .child(label)
            .child(
                div()
                    .w(px(QUOTA_BAR_WIDTH))
                    .h(px(QUOTA_BAR_HEIGHT))
                    .rounded_full()
                    .bg(theme::ink(0.18))
                    .child(
                        div()
                            .h_full()
                            .w(relative(fraction))
                            .rounded_full()
                            .bg(color),
                    ),
            )
            .child(detail)
    };
    Some(
        div()
            .debug_selector(|| "composer-quota-strip".to_owned())
            .mx(px(CORNER_RADIUS))
            .mb(px(QUOTA_GAP))
            .flex()
            .gap(px(16.))
            .text_size(px(11.))
            .text_color(theme::text_soft())
            .children(items.iter().map(bar)),
    )
}

pub(crate) fn composer(
    message: &Entity<TextareaState>,
    mut controls: ComposerControls,
    environment: Entity<Environment>,
    backdrop_dim: f32,
) -> impl IntoElement {
    let menu = controls.mentions.menu.take();
    let context = controls.context.clone();
    let quota = quota_strip(&controls);
    let dim = theme::with_alpha(theme::current().background, backdrop_dim);
    div()
        .debug_selector(|| "composer".to_owned())
        .relative()
        .flex()
        .flex_col()
        .children(quota)
        .child(context)
        .child(
            div()
                .rounded(px(CORNER_RADIUS))
                .when(backdrop_dim > 0., |box_div| {
                    box_div.shadow(vec![backdrop_dim_shadow(dim)])
                })
                .child(composer_glass(
                    CORNER_RADIUS,
                    message_box(message, controls, environment),
                )),
        )
        .children(menu.map(|menu| div().absolute().bottom_0().left_0().child(menu)))
}

fn message_box(
    message: &Entity<TextareaState>,
    controls: ComposerControls,
    environment: Entity<Environment>,
) -> Div {
    let (focused, agent) = (controls.focused, controls.agent);
    div()
        .debug_selector(|| "message-box".to_owned())
        .relative()
        .w_full()
        .rounded(px(CORNER_RADIUS))
        .shadow(vec![drop_shadow(14., 40., 0.3)])
        .child(composer_body(message, controls, environment))
        .child(outline(focused, agent, CORNER_RADIUS))
}

fn outline(focused: bool, agent: Rgba, radius: f32) -> impl IntoElement {
    let resting = theme::ink(0.13);
    let lit = theme::blend(resting, agent, 0.45);
    let (before, after) = if focused {
        (resting, lit)
    } else {
        (lit, resting)
    };
    div()
        .absolute()
        .inset_0()
        .rounded(px(radius))
        .border_1()
        .with_animation(
            SharedString::from(format!("composer-focus-{focused}")),
            motion::appear(motion::QUICK_DURATION),
            move |outline, shown| outline.border_color(theme::blend(before, after, shown)),
        )
}

fn backdrop_dim_shadow(color: Rgba) -> BoxShadow {
    BoxShadow {
        color: color.into(),
        offset: point(px(0.), px(0.)),
        blur_radius: px(BACKDROP_DIM_BLUR),
        spread_radius: px(BACKDROP_DIM_BLUR / 4.),
        inset: false,
    }
}

fn composer_body(
    message: &Entity<TextareaState>,
    controls: ComposerControls,
    environment: Entity<Environment>,
) -> impl IntoElement {
    with_file_drop_and_paste(div(), controls.drop, controls.paste)
        .flex()
        .flex_col()
        .pt(px(16.))
        .pb(px(CARD_PADDING))
        .px(px(CARD_PADDING))
        .when(!controls.attachments.is_empty(), |body| {
            body.child(
                div()
                    .mx(px(TEXT_INSET))
                    .mb(px(10.))
                    .flex()
                    .flex_wrap()
                    .gap(px(9.))
                    .children(controls.attachments),
            )
        })
        .children(controls.microphone.indicator())
        .child(
            div()
                .debug_selector(|| "message-text".to_owned())
                .mx(px(TEXT_INSET))
                .flex()
                .flex_none()
                .min_h(px(scaled(LINE_HEIGHT) * ROWS.0 as f32))
                .text_size(px(scaled(MESSAGE_FONT_SIZE)))
                .line_height(px(scaled(LINE_HEIGHT)))
                .child(
                    TextBox::new(message)
                        .style(new_thread_editor_style())
                        .tags(controls.mentions.tags),
                ),
        )
        .child(
            div()
                .debug_selector(|| "tray".to_owned())
                .min_h(px(ACTION_SIZE))
                .mt(px(8.))
                .px(px(2.))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(CONTROL_GAP))
                .text_size(px(13.))
                .text_color(theme::text_soft())
                .children(attach_button("attach", CONTROL_SIZE, controls.attaching))
                .child(div().min_w_0().child(controls.picker))
                .child(div().flex_1().min_w(px(210.)).child(environment))
                .child(
                    div()
                        .debug_selector(|| "tray-access".to_owned())
                        .flex_none()
                        .child(controls.access),
                )
                .children(actions(
                    ACTION_SIZE,
                    controls.microphone,
                    (controls.button, controls.send, controls.stop),
                )),
        )
}

fn actions(
    size: f32,
    microphone: Microphone,
    (button, send, stop): (SendButton, WindowAction, WindowAction),
) -> Vec<AnyElement> {
    let main = send_button(SendLook::message(size), button, send, stop).into_any_element();
    microphone
        .button(size)
        .map(IntoElement::into_any_element)
        .into_iter()
        .chain([main])
        .collect()
}

fn circle_icon_button(id: &'static str, size: f32, icon: Icon) -> Stateful<Div> {
    icon_button(id, size, size / 2.).child(icon.render(size / 2., theme::text_soft()))
}

fn attach_button(
    id: &'static str,
    size: f32,
    attaching: Attaching,
) -> Option<impl IntoElement + use<>> {
    match attaching {
        Attaching::Files(attach) => Some(
            circle_icon_button(id, size, Icon::PLUS)
                .tooltip(hint("Attach a file"))
                .on_click(move |_, window, cx| attach(window, cx)),
        ),
        Attaching::Nothing => None,
    }
}

pub(crate) enum Microphone {
    Hidden,
    Ready(WindowAction),
    Listening(WindowAction, SharedString),
    Trouble(WindowAction, &'static str),
}

impl Microphone {
    fn indicator(&self) -> Option<Div> {
        let line = div()
            .px(px(12.))
            .text_size(px(scaled(13.)))
            .line_height(px(scaled(20.)));
        match self {
            Self::Hidden | Self::Ready(_) => None,
            Self::Trouble(_, message) => Some(
                line.debug_selector(|| "dictation-error".to_owned())
                    .text_color(theme::coral())
                    .child(*message),
            ),
            Self::Listening(_, preview) => Some(
                line.debug_selector(|| "dictation-listening".to_owned())
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_color(theme::text_soft())
                    .child(
                        div()
                            .flex_none()
                            .size(px(6.))
                            .rounded_full()
                            .bg(theme::coral()),
                    )
                    .child(div().min_w_0().truncate().child(preview.clone())),
            ),
        }
    }

    fn button(self, size: f32) -> Option<Stateful<Div>> {
        let listening = matches!(self, Self::Listening(..));
        let (toggle, label, color) = match self {
            Self::Hidden => return None,
            Self::Ready(toggle) | Self::Trouble(toggle, _) => (toggle, "Dictate", theme::text()),
            Self::Listening(toggle, _) => (toggle, "Stop dictation", theme::coral()),
        };
        Some(
            icon_button("dictate", size, size / 2.)
                .debug_selector(|| "dictate".to_owned())
                .role(Role::Button)
                .aria_label(label)
                .when(listening, |button| {
                    button.bg(theme::with_alpha(color, 0.16))
                })
                .child(Icon::MIC.render(16., color))
                .tooltip(hint(label))
                .on_click(move |_, window, cx| toggle(window, cx)),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct SendColors {
    fill: Rgba,
    arrow: Rgba,
}

#[derive(Clone, Copy)]
pub(crate) struct SendLook {
    size: f32,
    arrow_size: f32,
    ready: SendColors,
    disabled: SendColors,
}

impl SendLook {
    pub(crate) fn reply(size: f32) -> Self {
        Self {
            size,
            arrow_size: 16.,
            ready: SendColors {
                fill: theme::text(),
                arrow: theme::window(),
            },
            disabled: SendColors {
                fill: theme::ink(0.1),
                arrow: theme::text_faint(),
            },
        }
    }

    fn colors(self, kind: SendButton) -> SendColors {
        match kind {
            SendButton::Send | SendButton::Stop => self.ready,
            SendButton::Waiting | SendButton::Disabled => self.disabled,
        }
    }

    fn message(size: f32) -> Self {
        Self {
            arrow_size: 17.,
            disabled: SendColors {
                fill: theme::ink(0.12),
                arrow: theme::text_muted(),
            },
            ..Self::reply(size)
        }
    }
}

pub(crate) fn send_button(
    look: SendLook,
    kind: SendButton,
    send: WindowAction,
    stop: WindowAction,
) -> impl IntoElement {
    let ready = matches!(kind, SendButton::Send | SendButton::Stop);
    let colors = look.colors(kind);
    let button = div()
        .id("send")
        .debug_selector(move || kind.name().to_owned())
        .role(Role::Button)
        .aria_label(kind.spoken())
        .size(px(look.size))
        .ml(px(4.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .when(ready, |button| {
            button
                .cursor_pointer()
                .hover(|button| button.opacity(0.88))
                .active(|button| button.opacity(0.76))
        });
    let glyph = match kind {
        SendButton::Stop => div()
            .size(px(STOP_SQUARE_SIZE - 2.))
            .rounded(px(STOP_CORNER_RADIUS))
            .bg(colors.arrow)
            .into_any_element(),
        SendButton::Waiting => Icon::CHECK_RUNNING
            .render(look.arrow_size, colors.arrow)
            .into_any_element(),
        SendButton::Send | SendButton::Disabled => Icon::ARROW_UP
            .render(look.arrow_size, colors.arrow)
            .into_any_element(),
    };
    let button = match kind {
        SendButton::Stop => button.on_click(move |_, window, cx| stop(window, cx)),
        SendButton::Send => button.on_click(move |_, window, cx| send(window, cx)),
        SendButton::Waiting | SendButton::Disabled => button,
    };
    button
        .child(div().flex().child(glyph).with_animation(
            SharedString::from(format!("send-glyph-{kind:?}")),
            motion::appear(motion::QUICK_DURATION),
            |glyph, shown| glyph.opacity(shown).top(px(3. * (1. - shown))),
        ))
        .with_animation(
            SharedString::from(format!("send-fill-{ready}")),
            motion::appear(motion::QUICK_DURATION),
            move |button, shown| button.bg(theme::blend(look.disabled.fill, colors.fill, shown)),
        )
}

#[derive(Default)]
pub(crate) enum PromptSlot {
    #[default]
    Empty,
    Request(AnyElement),
}

#[derive(Default)]
pub(crate) enum HelperSlot {
    #[default]
    Empty,
    AboveMessageBox(AnyElement),
    BehindMessageBox(AnyElement),
}

#[derive(Default)]
pub(crate) struct AboveReply {
    pub(crate) prompt: PromptSlot,
    pub(crate) tests: Option<AnyElement>,
    pub(crate) helpers: HelperSlot,
    pub(crate) banner: Option<AnyElement>,
}

pub(crate) fn reply_composer(
    reply: &Entity<TextareaState>,
    controls: ComposerControls,
    above: AboveReply,
    backdrop_dim: f32,
) -> impl IntoElement {
    let mut controls = controls;
    let context = controls.context.clone();
    let quota = quota_strip(&controls);
    let attachments = attached_above(mem::take(&mut controls.attachments));
    let (above, behind) = above_the_box(above, &controls.microphone);
    let (focused, agent) = (controls.focused, controls.agent);
    let body = reply_card_body(reply, controls);
    let card = div()
        .debug_selector(|| "reply-box".to_owned())
        .relative()
        .w_full()
        .flex()
        .flex_col()
        .rounded(px(CORNER_RADIUS))
        .shadow(vec![floating_shadow()])
        .child(body)
        .child(outline(focused, agent, CORNER_RADIUS));
    let dim = theme::with_alpha(theme::current().panel, backdrop_dim);
    div()
        .relative()
        .when(backdrop_dim > 0., |composer| {
            composer.child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(CORNER_RADIUS))
                    .shadow(vec![backdrop_dim_shadow(dim)]),
            )
        })
        .child(
            above
                .children(attachments)
                .children(behind)
                .children(quota)
                .child(context)
                .child(composer_glass(CORNER_RADIUS, card)),
        )
}

fn attached_above(attachments: Vec<AnyElement>) -> Option<Div> {
    (!attachments.is_empty()).then(|| {
        above_box_inset()
            .debug_selector(|| "reply-attachments".to_owned())
            .flex()
            .flex_wrap()
            .gap(px(9.))
            .children(attachments)
    })
}

pub(crate) fn side_reply_composer(
    reply: &Entity<TextareaState>,
    controls: ComposerControls,
    above: AboveReply,
) -> impl IntoElement {
    let (above, behind) = above_the_box(above, &controls.microphone);
    above.children(behind).child(frosted(
        REPLY_HEIGHT / 2.,
        reply_field(reply, controls)
            .w_full()
            .bg(theme::composer_surface())
            .shadow(vec![floating_shadow()]),
    ))
}

pub(crate) fn floating_reply(
    reply: &Entity<TextareaState>,
    mut controls: ComposerControls,
    prompt: PromptSlot,
) -> impl IntoElement {
    let attachments = attached_above(mem::take(&mut controls.attachments));
    let above = AboveReply {
        prompt,
        ..AboveReply::default()
    };
    div()
        .id("reply-pill")
        .debug_selector(|| "reply-pill".to_owned())
        .occlude()
        .w_full()
        .max_w(px(PILL_WIDTH))
        .flex()
        .flex_col()
        .gap(px(6.))
        .children(attachments)
        .child(side_reply_composer(reply, controls, above))
        .with_animation(
            "reply-pill-in",
            motion::appear(motion::QUICK_DURATION),
            |pill, shown| pill.opacity(shown),
        )
}

fn reply_card_body(reply: &Entity<TextareaState>, controls: ComposerControls) -> Div {
    let review = match &controls.review {
        ReviewSlot::Hidden => None,
        ReviewSlot::Shown(menu) => Some(menu.clone()),
    };
    let ComposerControls {
        microphone,
        button,
        send,
        stop,
        attaching,
        picker,
        access,
        mentions,
        drop,
        paste,
        ..
    } = controls;
    with_file_drop_and_paste(div(), drop, paste)
        .relative()
        .flex()
        .flex_col()
        .pt(px(12.))
        .pb(px(CARD_PADDING))
        .px(px(CARD_PADDING))
        .children(
            mentions
                .menu
                .map(|menu| div().absolute().top_0().left_0().child(menu)),
        )
        .child(
            div()
                .debug_selector(|| "reply-field".to_owned())
                .min_h(px(scaled(LINE_HEIGHT)))
                .px(px(TEXT_INSET))
                .pb(px(8.))
                .flex()
                .items_start()
                .text_size(px(scaled(REPLY_FONT_SIZE)))
                .line_height(px(scaled(22.)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .debug_selector(|| "message-text".to_owned())
                        .child(TextBox::new(reply).tags(mentions.tags)),
                ),
        )
        .child(
            div()
                .debug_selector(|| "reply-tray".to_owned())
                .min_h(px(ACTION_SIZE))
                .px(px(2.))
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_y(px(4.))
                .gap_x(px(CONTROL_GAP))
                .text_size(px(13.))
                .text_color(theme::text_soft())
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(CONTROL_GAP))
                        .children(attach_button("attach-reply", CONTROL_SIZE, attaching))
                        .child(div().min_w_0().child(picker))
                        .children(review),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(CONTROL_GAP))
                        .child(
                            div()
                                .debug_selector(|| "tray-access".to_owned())
                                .flex_none()
                                .child(access),
                        )
                        .children(actions(ACTION_SIZE, microphone, (button, send, stop))),
                ),
        )
}

fn above_box_inset() -> Div {
    div().w_full().px(px(14.))
}

fn above_the_box(above: AboveReply, microphone: &Microphone) -> (Div, Option<AnyElement>) {
    let prompt = match above.prompt {
        PromptSlot::Empty => None,
        PromptSlot::Request(request) => Some(above_box_inset().child(request)),
    };
    let (above_box, behind_box) = match above.helpers {
        HelperSlot::Empty => (None, None),
        HelperSlot::AboveMessageBox(helpers) => (Some(helpers), None),
        HelperSlot::BehindMessageBox(helpers) => (None, Some(helpers)),
    };
    let shown = div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .children(prompt)
        .children(above.tests.map(|tests| above_box_inset().child(tests)))
        .children(above_box)
        .children(above.banner.map(|banner| above_box_inset().child(banner)))
        .children(microphone.indicator());
    (shown, behind_box)
}

fn reply_field(reply: &Entity<TextareaState>, controls: ComposerControls) -> Div {
    let ComposerControls {
        focused,
        button,
        send,
        stop,
        attaching,
        mentions,
        drop,
        paste,
        ..
    } = controls;
    with_file_drop_and_paste(div(), drop, paste)
        .debug_selector(|| "reply-field".to_owned())
        .relative()
        .children(
            mentions
                .menu
                .map(|menu| div().absolute().top_0().left_0().child(menu)),
        )
        .min_h(px(REPLY_HEIGHT))
        .flex()
        .items_center()
        .gap(px(6.))
        .py(px(6.))
        .pl(px(7.))
        .pr(px(7.))
        .rounded(px(REPLY_HEIGHT / 2.))
        .border_1()
        .border_color(border_color(focused))
        .children(
            attach_button("attach-reply", REPLY_BUTTON, attaching)
                .map(|button| div().rounded_full().bg(theme::on_glass()).child(button)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .pl(px(4.))
                .text_size(px(scaled(REPLY_FONT_SIZE)))
                .line_height(px(scaled(22.)))
                .debug_selector(|| "message-text".to_owned())
                .child(TextBox::new(reply).tags(mentions.tags)),
        )
        .children(actions(
            REPLY_BUTTON,
            controls.microphone,
            (button, send, stop),
        ))
}

fn with_file_drop_and_paste(surface: Div, drop: OnDropFiles, paste: OnPasteFiles) -> Div {
    surface
        .drag_over::<ExternalPaths>(|style, _, _, _| style.border_color(theme::accent()))
        .on_drop(move |paths: &ExternalPaths, window, cx| drop(paths, window, cx))
        .capture_action(move |_: &Paste, window, cx| {
            if paste(window, cx) {
                cx.stop_propagation();
            }
        })
}

pub(crate) fn attachment(
    reference: &str,
    index: usize,
    see: WindowAction,
    remove: WindowAction,
) -> AnyElement {
    let group = SharedString::from(format!("attachment-{index}"));
    let held = if picture::is_picture(reference) {
        div()
            .id(("see-attachment", index))
            .debug_selector(move || format!("see-attachment-{index}"))
            .tab_index(0)
            .rounded(px(10.))
            .cursor_pointer()
            .on_click(move |_, window, cx| see(window, cx))
            .child(
                picture::preview(reference)
                    .size(px(ATTACHED))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(theme::ink(0.1)),
            )
            .into_any_element()
    } else {
        attached_file(reference).into_any_element()
    };
    div()
        .group(group.clone())
        .relative()
        .child(held)
        .child(
            div()
                .id(("remove-attachment", index))
                .size(px(18.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .debug_selector(move || format!("remove-attachment-{index}"))
                .absolute()
                .top(px(-6.))
                .right(px(-6.))
                .bg(theme::text())
                .hover(|style| style.bg(theme::text_soft()))
                .opacity(0.)
                .group_hover(group, |style| style.opacity(1.))
                .focus_visible(|style| style.opacity(1.))
                .on_click(move |_, window, cx| remove(window, cx))
                .child(Icon::X.render(9., theme::window())),
        )
        .into_any_element()
}

fn attached_file(reference: &str) -> Div {
    let name = attached::label(reference);
    let size = fs::metadata(reference)
        .ok()
        .filter(fs::Metadata::is_file)
        .map(|file| picture::size(file.len()));
    div()
        .h(px(ATTACHED))
        .px(px(12.))
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded(px(10.))
        .border_1()
        .border_color(theme::ink(0.08))
        .bg(theme::on_glass())
        .child(attached::icon(&name).render(18.))
        .child(
            div()
                .max_w(px(180.))
                .flex()
                .flex_col()
                .line_height(px(17.))
                .child(
                    div()
                        .truncate()
                        .text_size(px(13.))
                        .text_color(theme::text())
                        .child(name),
                )
                .children(size.map(|size| {
                    div()
                        .text_size(px(11.5))
                        .text_color(theme::text_muted())
                        .child(size)
                })),
        )
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use gpui::{
        AppContext as _, ClipboardItem, Context, Focusable as _, Image, ImageFormat, Render,
        TestAppContext,
    };

    use gpui_base::Textarea;

    use super::*;

    #[test]
    fn send_is_white_like_stop_and_dimmed_when_it_can_do_nothing() {
        let look = SendLook::message(ACTION_SIZE);
        let white = SendColors {
            fill: theme::text(),
            arrow: theme::window(),
        };
        assert_eq!(look.colors(SendButton::Send), white);
        assert_eq!(look.colors(SendButton::Stop), white);
        let dimmed = SendColors {
            fill: theme::ink(0.12),
            arrow: theme::text_muted(),
        };
        assert_eq!(look.colors(SendButton::Disabled), dimmed);
        assert_eq!(look.colors(SendButton::Waiting), dimmed);
    }

    struct PasteTestView {
        message: Entity<TextareaState>,
        pasted_count: Rc<Cell<usize>>,
    }

    impl Render for PasteTestView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let pasted_count = self.pasted_count.clone();
            with_file_drop_and_paste(
                div().size_full(),
                Rc::new(|_, _, _| {}),
                Rc::new(move |_, cx| {
                    let pasted_image = cx
                        .read_from_clipboard()
                        .and_then(|item| attached::Pasted::from(&item));
                    pasted_count.set(pasted_count.get() + usize::from(pasted_image.is_some()));
                    pasted_image.is_some()
                }),
            )
            .child(Textarea::new(&self.message))
        }
    }

    #[gpui::test]
    fn pasted_image_is_captured_before_textarea_while_text_pastes_normally(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_base::init);
        let pasted_count = Rc::new(Cell::new(0));
        let (view, cx) = cx.add_window_view(|window, cx| PasteTestView {
            message: cx.new(|cx| TextareaState::new(window, cx)),
            pasted_count: pasted_count.clone(),
        });
        let message = view.read_with(cx, |view, _| view.message.clone());
        cx.update(|window, cx| message.focus_handle(cx).focus(window, cx));

        cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(
            ImageFormat::Png,
            vec![1, 2, 3],
        )));
        cx.simulate_keystrokes("secondary-v");
        assert_eq!(pasted_count.get(), 1);
        assert_eq!(message.read_with(cx, |message, _| message.value()), "");

        cx.write_to_clipboard(ClipboardItem::new_string("hello".into()));
        cx.simulate_keystrokes("secondary-v");
        assert_eq!(pasted_count.get(), 1);
        assert_eq!(message.read_with(cx, |message, _| message.value()), "hello");
    }
}
