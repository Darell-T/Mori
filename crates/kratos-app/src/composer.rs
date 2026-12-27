use std::{fs, rc::Rc};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnimationExt as _, AnyElement, App, BoxShadow, Div, Entity, ExternalPaths, InteractiveElement,
    IntoElement, ParentElement, Rgba, SharedString, Stateful, StatefulInteractiveElement, Styled,
    Window, div, point, px, rgba,
};
use gpui_base::{
    Textarea,
    input::{InputEditorStyle, Paste, TextareaState},
};

use crate::{
    access::AccessPicker,
    assets::Icon,
    attached, dictation,
    environment::Environment,
    frost::{drop_shadow, floating_shadow, hanging_glass, thick_glass},
    motion,
    picker::ModelPicker,
    picture,
    ring::context_ring,
    theme,
    ui::{WindowAction, icon_button},
};

pub(crate) const ROWS: (usize, usize) = (1, 8);
pub(crate) const REPLY_ROWS: (usize, usize) = (1, 6);
const REPLY_HEIGHT: f32 = 46.;
const REPLY_BUTTON: f32 = 32.;
const CORNER_RADIUS: f32 = 22.;
const ATTACHED: f32 = 56.;
const TRAY_HEIGHT: f32 = 38.;
const CARD_PADDING: f32 = 13.;
const MESSAGE_FONT_SIZE: f32 = 15.;
const LINE_HEIGHT: f32 = 22.;
const BACKDROP_DIM_BLUR: f32 = 120.;
const CONTROL_SIZE: f32 = 32.;
const CONTROL_GAP: f32 = 8.;
const STOP_SQUARE_SIZE: f32 = 12.;
const STOP_CORNER_RADIUS: f32 = 3.;

pub(crate) fn border_color(focused: bool) -> Rgba {
    rgba(if focused { 0xFFFFFF33 } else { 0xFFFFFF1A })
}

pub(crate) type OnDropFiles = Rc<dyn Fn(&ExternalPaths, &mut Window, &mut App)>;
pub(crate) type OnPasteFiles = Rc<dyn Fn(&mut Window, &mut App) -> bool>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SendButton {
    Disabled,
    Send,
    Stop,
}

impl SendButton {
    fn name(self) -> &'static str {
        match self {
            Self::Send => "send",
            Self::Stop => "stop",
            Self::Disabled => "send-dimmed",
        }
    }
}

#[derive(Default)]
pub(crate) enum PromptSlot {
    #[default]
    Empty,
    WorkingLine(AnyElement),
    Request(AnyElement),
}

pub(crate) struct ComposerControls {
    pub(crate) focused: bool,
    pub(crate) button: SendButton,
    pub(crate) send: WindowAction,
    pub(crate) stop: WindowAction,
    pub(crate) attach: WindowAction,
    pub(crate) picker: Entity<ModelPicker>,
    pub(crate) access: Entity<AccessPicker>,
    pub(crate) context: f32,
    pub(crate) attachments: Vec<AnyElement>,
    pub(crate) drop: OnDropFiles,
    pub(crate) paste: OnPasteFiles,
}

pub(crate) fn editor_style() -> InputEditorStyle {
    InputEditorStyle {
        foreground: theme::text().into(),
        muted_foreground: theme::text_hint().into(),
        caret: theme::text().into(),
        selection: theme::selection().into(),
        ..InputEditorStyle::default()
    }
}

pub(crate) fn composer(
    message: &Entity<TextareaState>,
    controls: ComposerControls,
    environment: Entity<Environment>,
    backdrop_dim: f32,
) -> impl IntoElement {
    let access = controls.access.clone();
    let focused = controls.focused;
    let dim = theme::with_alpha(theme::current().background, backdrop_dim);

    div()
        .rounded(px(CORNER_RADIUS))
        .shadow(vec![backdrop_dim_shadow(dim)])
        .child(thick_glass(
            CORNER_RADIUS,
            div()
                .m(px(-1.))
                .rounded(px(CORNER_RADIUS))
                .border_1()
                .bg(theme::message_box())
                .shadow(vec![raised_card_shadow()])
                .child(composer_body(message, controls))
                .with_animation(
                    SharedString::from(format!("composer-focus-{focused}")),
                    motion::appear(motion::QUICK_DURATION),
                    move |card, shown| {
                        card.border_color(theme::blend(
                            border_color(false),
                            border_color(focused),
                            shown,
                        ))
                    },
                ),
        ))
        .child(hanging_glass(
            CORNER_RADIUS,
            div()
                .bg(theme::shelf())
                .rounded_bl(px(CORNER_RADIUS))
                .rounded_br(px(CORNER_RADIUS))
                .h(px(TRAY_HEIGHT))
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(4.))
                .text_size(px(13.))
                .text_color(theme::text_soft())
                .child(environment)
                .child(div().flex_1())
                .child(access),
        ))
}

fn raised_card_shadow() -> BoxShadow {
    drop_shadow(6., 18., 0.32)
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

fn composer_body(message: &Entity<TextareaState>, controls: ComposerControls) -> impl IntoElement {
    let button = controls.button;
    with_file_drop_and_paste(div(), controls.drop, controls.paste)
        .flex()
        .flex_col()
        .gap(px(CONTROL_GAP))
        .pt(px(CARD_PADDING + 1.))
        .pb(px(8.))
        .pl(px(CARD_PADDING + 4.))
        .pr(px(10.))
        .when(!controls.attachments.is_empty(), |body| {
            body.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(controls.attachments),
            )
        })
        .child(
            div()
                .min_h(px(crate::text_size::scaled(LINE_HEIGHT)))
                .pr(px(10.))
                .text_size(px(crate::text_size::scaled(MESSAGE_FONT_SIZE)))
                .line_height(px(crate::text_size::scaled(LINE_HEIGHT)))
                .child(Textarea::new(message)),
        )
        .child(
            div()
                .h(px(CONTROL_SIZE))
                .ml(px(-10.))
                .flex()
                .items_center()
                .gap(px(4.))
                .text_size(px(14.))
                .child(attach_button("attach", CONTROL_SIZE, controls.attach))
                .child(div().flex_1())
                .child(controls.picker)
                .children(dictation_button("dictate", CONTROL_SIZE, message.clone()))
                .child(send_button(
                    CONTROL_SIZE,
                    button,
                    controls.send,
                    controls.stop,
                )),
        )
}

fn circle_icon_button(id: &'static str, size: f32, icon: Icon) -> Stateful<Div> {
    icon_button(id, size, size / 2.).child(icon.render(size / 2., theme::text_soft()))
}

fn attach_button(id: &'static str, size: f32, attach: WindowAction) -> impl IntoElement {
    circle_icon_button(id, size, Icon::PLUS).on_click(move |_, window, cx| attach(window, cx))
}

fn dictation_button(
    id: &'static str,
    size: f32,
    message: Entity<TextareaState>,
) -> Option<impl IntoElement> {
    dictation::AVAILABLE.then(|| {
        circle_icon_button(id, size, Icon::MIC).on_click(move |_, window, cx| {
            message.update(cx, |state, cx| state.focus(window, cx));
            dictation::start();
        })
    })
}

pub(crate) fn send_button(
    size: f32,
    kind: SendButton,
    send: WindowAction,
    stop: WindowAction,
) -> impl IntoElement {
    let can_stop = kind == SendButton::Stop;
    let ready = kind != SendButton::Disabled;
    let (bg_color, icon_color): (Rgba, Rgba) = if ready {
        (theme::text(), theme::window())
    } else {
        (theme::ink(0.1), theme::text_faint())
    };
    let was_bg = if ready { theme::ink(0.1) } else { bg_color };
    let button = div()
        .id("send")
        .debug_selector(move || kind.name().to_owned())
        .size(px(size))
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
    let glyph = if can_stop {
        div()
            .size(px(STOP_SQUARE_SIZE - 2.))
            .rounded(px(STOP_CORNER_RADIUS))
            .bg(icon_color)
            .into_any_element()
    } else {
        Icon::ARROW_UP.render(16., icon_color).into_any_element()
    };
    let button = if can_stop {
        button.on_click(move |_, window, cx| stop(window, cx))
    } else {
        button.on_click(move |_, window, cx| send(window, cx))
    };
    button
        .child(div().flex().child(glyph).with_animation(
            SharedString::from(format!("send-glyph-{can_stop}-{ready}")),
            motion::appear(motion::QUICK_DURATION),
            |glyph, shown| glyph.opacity(shown).top(px(3. * (1. - shown))),
        ))
        .with_animation(
            SharedString::from(format!("send-fill-{ready}")),
            motion::appear(motion::QUICK_DURATION),
            move |button, shown| button.bg(theme::blend(was_bg, bg_color, shown)),
        )
}

pub(crate) fn reply_composer(
    reply: &Entity<TextareaState>,
    controls: ComposerControls,
    prompt: PromptSlot,
    banner: Option<AnyElement>,
    backdrop_dim: f32,
) -> impl IntoElement {
    let dim = theme::with_alpha(theme::current().panel, backdrop_dim);
    let ComposerControls {
        focused,
        button,
        send,
        stop,
        attach,
        picker,
        access,
        context,
        attachments,
        drop,
        paste,
    } = controls;
    let prompt = match prompt {
        PromptSlot::Empty => None,
        PromptSlot::WorkingLine(line) => Some(div().w_full().px(px(16.)).child(line)),
        PromptSlot::Request(request) => Some(div().w_full().px(px(14.)).child(request)),
    };
    let field = div()
        .debug_selector(|| "reply-field".to_owned())
        .w_full()
        .rounded(px(REPLY_HEIGHT / 2.))
        .when(backdrop_dim > 0., |shown| {
            shown.shadow(vec![backdrop_dim_shadow(dim)])
        })
        .child(thick_glass(
            REPLY_HEIGHT / 2.,
            with_file_drop_and_paste(div(), drop, paste)
                .w_full()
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
                .bg(theme::message_box())
                .shadow(vec![floating_shadow()])
                .child(
                    div()
                        .rounded_full()
                        .bg(theme::on_glass())
                        .child(attach_button("attach-reply", REPLY_BUTTON, attach)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .pl(px(4.))
                        .text_size(px(crate::text_size::scaled(MESSAGE_FONT_SIZE)))
                        .line_height(px(crate::text_size::scaled(22.)))
                        .debug_selector(|| "message-text".to_owned())
                        .child(Textarea::new(reply)),
                )
                .children(dictation_button(
                    "dictate-reply",
                    REPLY_BUTTON,
                    reply.clone(),
                ))
                .child(send_button(REPLY_BUTTON, button, send, stop)),
        ));
    let tray = div()
        .debug_selector(|| "reply-tray".to_owned())
        .flex()
        .justify_end()
        .items_center()
        .gap(px(4.))
        .pt(px(6.))
        .pr(px(14.))
        .text_size(px(12.))
        .text_color(theme::text_soft())
        .child(picker)
        .child(access)
        .child(div().ml(px(2.)).flex().child(context_ring(context)));
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .children(prompt)
        .children(banner.map(|banner| div().w_full().px(px(14.)).child(banner)))
        .when(!attachments.is_empty(), |reply| {
            reply.child(
                div()
                    .w_full()
                    .px(px(14.))
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(attachments),
            )
        })
        .child(div().w_full().flex().flex_col().child(field).child(tray))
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

    use super::*;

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
