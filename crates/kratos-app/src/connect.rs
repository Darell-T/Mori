use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyElement, App, AppContext as _, Bounds, Context, EventEmitter, FocusHandle,
    InteractiveElement, IntoElement, MouseDownEvent, ParentElement, PathBuilder, Pixels, Render,
    SharedString, StatefulInteractiveElement, Styled, Task, Window, canvas, div, point, px,
};

use crate::{
    agent_check::{Connection, Readiness, Step, offered},
    menu::{self, MenuState},
    motion::Presence,
    provider::Provider,
    shell::RunMode,
    theme,
};

const CARD: f32 = 42.;
const CORNER: f32 = 12.;
const MARK: f32 = 20.;
const STACKED: f32 = -12.;
const FANNED: f32 = 8.;
const TILTS: [f32; 4] = [-5., 3., -3., 5.];
const LIST_WIDTH: f32 = 330.;
const LIST_GAP: f32 = 8.;
const CIRCLE_TO_BEZIER: f32 = 0.552_28;

type Look = Arc<dyn Fn(&Connection) -> Readiness + Send + Sync>;

#[derive(Clone, Copy, Debug)]
pub(crate) struct SetUp {
    pub(crate) connection: Connection,
    pub(crate) step: Step,
}

pub(crate) enum ConnectEvent {
    Start(SetUp),
    Looked(Connection),
}

struct Agent {
    connection: Connection,
    readiness: Readiness,
    check: Check,
}

#[derive(Default)]
enum Check {
    #[default]
    Idle,
    Running {
        then: AfterCheck,
        _task: Task<()>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AfterCheck {
    Nothing,
    SignInIfNeeded,
}

impl Check {
    fn then(&self) -> AfterCheck {
        match self {
            Self::Idle => AfterCheck::Nothing,
            Self::Running { then, .. } => *then,
        }
    }
}

impl Agent {
    fn start_check(&mut self, look: &Look, then: AfterCheck, cx: &mut Context<ConnectAgents>) {
        let then = match self.check.then() {
            AfterCheck::SignInIfNeeded => AfterCheck::SignInIfNeeded,
            AfterCheck::Nothing => then,
        };
        let (look, connection) = (look.clone(), self.connection);
        self.check = Check::Running {
            then,
            _task: cx.spawn(async move |agents, cx| {
                let found = cx.background_spawn(async move { look(&connection) }).await;
                agents
                    .update(cx, |agents, cx| {
                        agents.found(connection.provider, found, cx);
                    })
                    .ok();
            }),
        };
    }

    fn can_run(&self) -> bool {
        matches!(self.readiness, Readiness::Connected | Readiness::Unclear)
    }

    fn set_up(&self) -> Option<SetUp> {
        Some(SetUp {
            connection: self.connection,
            step: self.readiness.next_step()?,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pointer {
    Away,
    OverCards,
}

pub(crate) struct ConnectAgents {
    agents: Vec<Agent>,
    look: Look,
    picked: Provider,
    list: MenuState,
    pointer: Pointer,
    spread: Presence,
    cards: FocusHandle,
    rows: FocusHandle,
}

impl EventEmitter<ConnectEvent> for ConnectAgents {}

impl ConnectAgents {
    pub(crate) fn new(mode: RunMode, cx: &mut Context<Self>) -> Self {
        let look: Look = Arc::new(|connection| connection.look(&kratos_process::search_path()));
        let connections = if mode == RunMode::Test {
            Vec::new()
        } else {
            offered()
        };
        let mut agents = Self {
            agents: Vec::new(),
            look,
            picked: Provider::default(),
            list: MenuState::Closed,
            pointer: Pointer::Away,
            spread: Presence::new(false),
            cards: cx.focus_handle().tab_index(0).tab_stop(true),
            rows: cx.focus_handle(),
        };
        agents.offer(connections, cx);
        agents
    }

    fn offer(&mut self, connections: Vec<Connection>, cx: &mut Context<Self>) {
        self.agents = connections
            .into_iter()
            .map(|connection| Agent {
                connection,
                readiness: Readiness::Unchecked,
                check: Check::Idle,
            })
            .collect();
        self.look_again(cx);
    }

    #[cfg(test)]
    pub(crate) fn offer_fakes(
        &mut self,
        connections: Vec<Connection>,
        look: impl Fn(&Connection) -> Readiness + Send + Sync + 'static,
        cx: &mut Context<Self>,
    ) {
        self.look = Arc::new(look);
        self.offer(connections, cx);
    }

    pub(crate) fn look_again(&mut self, cx: &mut Context<Self>) {
        for agent in &mut self.agents {
            if agent.readiness != Readiness::Connected {
                agent.start_check(&self.look, AfterCheck::Nothing, cx);
            }
        }
    }

    pub(crate) fn finished(&mut self, ended: SetUp, cx: &mut Context<Self>) {
        let then = match ended.step {
            Step::Install => AfterCheck::SignInIfNeeded,
            Step::SignIn => AfterCheck::Nothing,
        };
        let look = self.look.clone();
        if let Some(agent) = self.agent_mut(ended.connection.provider) {
            agent.start_check(&look, then, cx);
        }
    }

    fn agent_mut(&mut self, provider: Provider) -> Option<&mut Agent> {
        let mut agents = self.agents.iter_mut();
        agents.find(|agent| agent.connection.provider == provider)
    }

    fn found(&mut self, provider: Provider, readiness: Readiness, cx: &mut Context<Self>) {
        let Some(agent) = self.agent_mut(provider) else {
            return;
        };
        let connection = agent.connection;
        let then = agent.check.then();
        agent.check = Check::Idle;
        if agent.readiness != readiness {
            agent.readiness = readiness;
            cx.emit(ConnectEvent::Looked(connection));
            cx.notify();
        }
        if (then, readiness) == (AfterCheck::SignInIfNeeded, Readiness::SignedOut) {
            cx.emit(ConnectEvent::Start(SetUp {
                connection,
                step: Step::SignIn,
            }));
        }
    }

    pub(crate) fn pick(&mut self, provider: Provider) {
        self.picked = provider;
    }

    pub(crate) fn start(&mut self, provider: Provider, cx: &mut Context<Self>) {
        self.list = MenuState::Closed;
        let set_up = self
            .agents
            .iter()
            .find(|agent| agent.connection.provider == provider)
            .and_then(Agent::set_up);
        if let Some(set_up) = set_up {
            cx.emit(ConnectEvent::Start(set_up));
        }
        cx.notify();
    }

    pub(crate) fn needs_set_up(&self, provider: Provider) -> bool {
        self.agents.iter().any(|agent| {
            agent.connection.provider == provider && agent.readiness.next_step().is_some()
        })
    }

    pub(crate) fn instead_of(&self, provider: Provider) -> Option<Provider> {
        if !self.needs_set_up(provider) {
            return None;
        }
        self.agents
            .iter()
            .find(|agent| agent.readiness == Readiness::Connected)
            .map(|agent| agent.connection.provider)
    }

    pub(crate) fn readiness(&self) -> Vec<(Provider, Readiness)> {
        self.agents
            .iter()
            .map(|agent| (agent.connection.provider, agent.readiness))
            .collect()
    }

    fn needed(&self) -> &[Agent] {
        let is_checking = self
            .agents
            .iter()
            .any(|agent| agent.readiness == Readiness::Unchecked);
        if is_checking {
            return &[];
        }
        if !self.agents.iter().any(Agent::can_run) {
            return &self.agents;
        }
        self.agents
            .iter()
            .position(|agent| agent.connection.provider == self.picked && !agent.can_run())
            .map_or(&[], |index| &self.agents[index..=index])
    }

    pub(crate) fn hint(&self) -> Option<SharedString> {
        match self.needed() {
            [] => None,
            [agent] => {
                let name = agent.connection.provider.name();
                Some(match agent.readiness.next_step()? {
                    Step::SignIn => format!("Sign in to {name} to start").into(),
                    Step::Install => format!("Install {name} to start").into(),
                })
            }
            _ => Some("Connect an agent to start".into()),
        }
    }

    pub(crate) fn keeps_focus(&self, window: &Window) -> bool {
        self.cards.is_focused(window)
    }

    fn press(&mut self, cx: &mut Context<Self>) {
        match self.needed() {
            [] => {}
            [agent] => self.start(agent.connection.provider, cx),
            _ => {
                self.list = MenuState::Open;
                cx.notify();
            }
        }
    }

    fn close(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.list = MenuState::Closed;
        let by_keyboard = event.click_count == 0;
        if by_keyboard {
            window.focus(&self.cards, cx);
        }
        cx.notify();
    }

    fn spread(&mut self, window: &mut Window, cx: &App) -> f32 {
        let focused = self.cards.is_focused(window) && window.last_input_was_keyboard();
        let fanned = focused || self.pointer == Pointer::OverCards || self.list == MenuState::Open;
        self.spread.set_visible(fanned);
        match (cx.reduce_motion(), fanned) {
            (true, true) => 1.,
            (true, false) => 0.,
            (false, _) => self.spread.progress(window),
        }
    }

    fn list(&self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let rows: Vec<AnyElement> = self
            .agents
            .iter()
            .filter_map(|agent| Some((agent.connection.provider, agent.readiness.next_step()?)))
            .map(|(provider, step)| {
                menu::item(("connect", provider as usize))
                    .debug_selector(move || format!("connect-{}", provider.name()))
                    .on_click(cx.listener(move |agents, _, _, cx| agents.start(provider, cx)))
                    .child(provider.logo(15.))
                    .child(
                        div()
                            .flex_1()
                            .text_color(theme::text())
                            .child(provider.name()),
                    )
                    .child(div().text_color(theme::text_muted()).child(step.name()))
                    .into_any_element()
            })
            .collect();
        menu::popover(
            "connect-list",
            Anchor::TopLeft,
            point(px((width - LIST_WIDTH) / 2.), px(CARD + LIST_GAP)),
            LIST_WIDTH,
            cx.listener(Self::close),
            [menu::arrow_key_rows(&self.rows, rows)],
        )
        .into_any_element()
    }
}

impl Render for ConnectAgents {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown: Vec<Provider> = self
            .needed()
            .iter()
            .take(TILTS.len())
            .map(|agent| agent.connection.provider)
            .collect();
        if shown.is_empty() {
            self.list = MenuState::Closed;
            self.pointer = Pointer::Away;
            return div().into_any_element();
        }
        let label = self.hint().unwrap_or_default();
        let spread = self.spread(window, cx);
        let gap = STACKED + (FANNED - STACKED) * spread;
        let count = shown.len() as f32;
        let width = CARD * count + gap * (count - 1.);
        let tilt = |index: usize| match shown.len() {
            1 => 0.,
            _ => TILTS[index] * (1. - spread),
        };
        let agents = cx.weak_entity();
        let open = move |_: &mut Window, cx: &mut App| {
            agents.update(cx, |agents, cx| agents.press(cx)).ok();
        };
        div()
            .relative()
            .flex()
            .justify_center()
            .child(
                div()
                    .relative()
                    .child(
                        div()
                            .id("connect-cards")
                            .debug_selector(|| "connect-cards".to_owned())
                            .track_focus(&self.cards)
                            .focus_visible(|_| theme::focus_ring())
                            .aria_label(label)
                            .flex()
                            .rounded(px(CORNER))
                            .cursor_pointer()
                            .on_hover(cx.listener(|agents, over: &bool, _, cx| {
                                agents.pointer = if *over {
                                    Pointer::OverCards
                                } else {
                                    Pointer::Away
                                };
                                cx.notify();
                            }))
                            .map(|cards| match shown[..] {
                                [_] => cards.on_click(cx.listener(|agents, _, _, cx| {
                                    agents.press(cx);
                                })),
                                _ => menu::opens_menu(
                                    cards,
                                    self.list == MenuState::Open,
                                    &self.rows,
                                    open,
                                ),
                            })
                            .children(shown.iter().enumerate().map(|(index, provider)| {
                                div()
                                    .debug_selector(move || format!("connect-card-{index}"))
                                    .when(index > 0, |card| card.ml(px(gap)))
                                    .child(card(*provider, tilt(index)))
                            })),
                    )
                    .when(self.list == MenuState::Open, |cards| {
                        cards.child(self.list(width, cx))
                    }),
            )
            .into_any_element()
    }
}

fn card(provider: Provider, tilt: f32) -> impl IntoElement {
    let turn = tilt.to_radians();
    div()
        .relative()
        .size(px(CARD))
        .flex()
        .items_center()
        .justify_center()
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| paint_card(bounds, tilt, window),
            )
            .absolute()
            .size_full(),
        )
        .child(provider.turned_logo(MARK, turn))
}

fn paint_card(bounds: Bounds<Pixels>, tilt: f32, window: &mut Window) {
    let fill = theme::mix(theme::surface(1.), theme::text(), 0.05);
    let edge = theme::mix(theme::surface(1.), theme::text(), 0.18);
    for (mut path, color) in [
        (PathBuilder::fill(), fill),
        (PathBuilder::stroke(px(1.)), edge),
    ] {
        trace_card(&mut path);
        path.rotate(tilt);
        path.translate(bounds.center());
        if let Ok(path) = path.build() {
            #[cfg(test)]
            crate::perf::count(crate::perf::Counted::PaintedPath);
            window.paint_path(path, color);
        }
    }
}

fn trace_card(path: &mut PathBuilder) {
    let half = (CARD - 1.) / 2.;
    let straight = half - CORNER;
    let bend = straight + CORNER * CIRCLE_TO_BEZIER;
    let at = |x: f32, y: f32| point(px(x), px(y));
    path.move_to(at(-straight, -half));
    path.line_to(at(straight, -half));
    path.cubic_bezier_to(at(half, -straight), at(bend, -half), at(half, -bend));
    path.line_to(at(half, straight));
    path.cubic_bezier_to(at(straight, half), at(half, bend), at(bend, half));
    path.line_to(at(-straight, half));
    path.cubic_bezier_to(at(-half, straight), at(-bend, half), at(-half, bend));
    path.line_to(at(-half, -straight));
    path.cubic_bezier_to(at(-straight, -half), at(-half, -bend), at(-bend, -half));
    path.close();
}

#[cfg(test)]
pub(crate) fn made_up(provider: Provider) -> Connection {
    Connection {
        provider,
        find: |_| None,
        status: &[],
        signed_out: "",
        sign_in: "echo kratos-signs-in",
        install_in_powershell: "echo kratos-installs",
        install_in_unix: "echo kratos-installs",
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        rc::Rc,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use gpui::{Entity, TestAppContext};

    use super::*;

    fn signed_out_claude(cx: &mut TestAppContext) -> (Entity<ConnectAgents>, Arc<AtomicUsize>) {
        let looks = Arc::new(AtomicUsize::new(0));
        let counted = looks.clone();
        let agents = cx.new(|cx| ConnectAgents::new(RunMode::Test, cx));
        agents.update(cx, |agents, cx| {
            let look = move |_: &Connection| {
                counted.fetch_add(1, Ordering::Relaxed);
                Readiness::SignedOut
            };
            agents.offer_fakes(vec![made_up(Provider::Claude)], look, cx);
        });
        (agents, looks)
    }

    #[gpui::test]
    fn a_newer_check_takes_the_place_of_one_still_running(cx: &mut TestAppContext) {
        let (agents, looks) = signed_out_claude(cx);
        agents.update(cx, |agents, cx| agents.look_again(cx));
        cx.run_until_parked();
        assert_eq!(looks.load(Ordering::Relaxed), 1);
    }

    #[gpui::test]
    fn coming_back_to_the_window_after_an_install_still_leads_to_signing_in(
        cx: &mut TestAppContext,
    ) {
        let (agents, _) = signed_out_claude(cx);
        cx.run_until_parked();
        let sign_ins = Rc::new(Cell::new(0));
        let counted = sign_ins.clone();
        cx.update(|cx| {
            cx.subscribe(&agents, move |_, event, _| {
                if let ConnectEvent::Start(SetUp {
                    step: Step::SignIn, ..
                }) = event
                {
                    counted.set(counted.get() + 1);
                }
            })
            .detach();
        });
        agents.update(cx, |agents, cx| {
            let connection = made_up(Provider::Claude);
            agents.finished(
                SetUp {
                    connection,
                    step: Step::Install,
                },
                cx,
            );
            agents.look_again(cx);
        });
        cx.run_until_parked();
        assert_eq!(sign_ins.get(), 1);
    }
}
