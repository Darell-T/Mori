mod act;
mod chat;
mod files;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
};

use chrono::{DateTime, Local, NaiveDate, TimeZone};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, ClipboardItem, Context, Div, Entity, FontWeight, HighlightStyle,
    InteractiveElement, IntoElement, ParentElement, Render, Rgba, ScrollHandle, SharedString,
    Stateful, StatefulInteractiveElement, Styled, StyledText, Subscription, Window, div, px,
    transparent_black,
};
use gpui_base::input::{InputEvent, TextareaState};

use crate::{
    agent::{Act, OnAct},
    assets::Icon,
    cli::CommandError,
    code::CodeStyle,
    composer,
    diff::{self, Diff},
    github, motion, pull_side,
    pulls::{self, Check, Commit, Conflicts, Details, Outcome, PullRequest, Review, State},
    pulls_page::{
        ago, button, checks_mark, checks_note, notice, now, running_color, size, state_mark,
    },
    refresh::Refresh,
    theme,
};

const BAR: f32 = 46.;

enum Reading<T> {
    Loading,
    Failed(SharedString),
    Read(T),
}

struct LoadedDetails {
    details: Details,
    viewer: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DiffScope {
    #[default]
    All,
    Commit(usize),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum DiffKey {
    All,
    Commit(String),
}

impl DiffKey {
    fn sha(&self) -> Option<&str> {
        match self {
            Self::All => None,
            Self::Commit(sha) => Some(sha),
        }
    }
}

struct LoadedDiff {
    read: Reading<Vec<Diff>>,
    refresh: Refresh,
}

#[derive(Default)]
enum Prompt {
    #[default]
    None,
    MergeMenu,
    ConfirmDelete(String),
}

impl<T> From<Result<T, CommandError>> for Reading<T> {
    fn from(read: Result<T, CommandError>) -> Self {
        match read {
            Ok(value) => Self::Read(value),
            Err(error) => Self::Failed(pulls::explain(&error).into()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Section {
    Conversation,
    Commits,
    Checks,
    Files,
}

impl Section {
    const ALL: [Self; 4] = [Self::Conversation, Self::Commits, Self::Checks, Self::Files];

    fn name(self) -> &'static str {
        match self {
            Self::Conversation => "Conversation",
            Self::Commits => "Commits",
            Self::Checks => "Checks",
            Self::Files => "Files changed",
        }
    }
}

pub(crate) struct PullPage {
    folder: PathBuf,
    pull: PullRequest,
    details: Reading<LoadedDetails>,
    refresh: Refresh,
    diffs: HashMap<DiffKey, LoadedDiff>,
    section: Section,
    scope: DiffScope,
    picked: usize,
    style: CodeStyle,
    scroll: ScrollHandle,
    diff_scroll: motion::Glide,
    copy: OnAct,
    reply: Entity<TextareaState>,
    _reply_changed: Subscription,
    sending: act::Sending,
    prompt: Prompt,
}

impl PullPage {
    pub(crate) fn new(
        folder: PathBuf,
        pull: PullRequest,
        style: CodeStyle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let reply = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .placeholder("Leave a comment");
            state.set_editor_style(composer::editor_style());
            state
        });
        let reply_changed = cx.subscribe(&reply, |_, _, event: &InputEvent, cx| {
            if matches!(
                event,
                InputEvent::Change | InputEvent::Focus | InputEvent::Blur
            ) {
                cx.notify();
            }
        });
        let copy: OnAct = Rc::new(|_, act, _, cx| {
            if let Act::CopyText { text, .. } = act {
                cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
            }
        });
        let mut page = Self {
            folder,
            pull,
            details: Reading::Loading,
            refresh: Refresh::Idle,
            diffs: HashMap::new(),
            section: Section::Conversation,
            scope: DiffScope::default(),
            picked: 0,
            style,
            scroll: ScrollHandle::new(),
            diff_scroll: motion::Glide::new(),
            copy,
            reply,
            _reply_changed: reply_changed,
            sending: act::Sending::Idle,
            prompt: Prompt::default(),
        };
        page.load(cx);
        page
    }

    pub(crate) fn folder(&self) -> &Path {
        &self.folder
    }

    pub(crate) fn pull(&self) -> &PullRequest {
        &self.pull
    }

    pub(crate) fn set_style(&mut self, style: &CodeStyle) {
        self.style = style.clone();
    }

    fn viewer(&self) -> Option<&str> {
        match &self.details {
            Reading::Read(loaded) => loaded.viewer.as_deref(),
            Reading::Loading | Reading::Failed(_) => None,
        }
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        if let Reading::Failed(_) = self.details {
            self.details = Reading::Loading;
        }
        let folder = self.folder.clone();
        let number = self.pull.number;
        let task = cx.spawn(async move |page, cx| {
            let read = cx
                .background_executor()
                .spawn(async move { (pulls::details(&folder, number), pulls::viewer(&folder)) })
                .await;
            let (read, viewer) = read;
            page.update(cx, |page, cx| page.show(read, viewer, cx)).ok();
        });
        self.refresh = Refresh::Running { _task: task };
        if self.section == Section::Files {
            let shown = self.shown_diff();
            self.diffs.retain(|key, _| *key == shown);
            self.load_diff(shown, cx);
        } else {
            self.diffs.clear();
        }
        cx.notify();
    }

    fn show(
        &mut self,
        read: Result<Details, CommandError>,
        viewer: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.refresh = Refresh::Idle;
        match read {
            Ok(details) => {
                self.pull = details.pull.clone();
                if matches!(self.scope, DiffScope::Commit(index) if index >= details.commits.len())
                {
                    self.scope = DiffScope::All;
                }
                self.details = Reading::Read(LoadedDetails { details, viewer });
                if self.section == Section::Files {
                    self.need_diff(cx);
                }
            }
            Err(error) => self.details = Reading::Failed(pulls::explain(&error).into()),
        }
        cx.notify();
    }

    fn shown_diff(&self) -> DiffKey {
        let Reading::Read(loaded) = &self.details else {
            return DiffKey::All;
        };
        let commit = match self.scope {
            DiffScope::All => None,
            DiffScope::Commit(index) => loaded.details.commits.get(index),
        };
        commit.map_or(DiffKey::All, |commit| DiffKey::Commit(commit.sha.clone()))
    }

    fn load_diff(&mut self, key: DiffKey, cx: &mut Context<Self>) {
        let folder = self.folder.clone();
        let number = self.pull.number;
        let loading = key.clone();
        let task = cx.spawn(async move |page, cx| {
            let asked = loading.clone();
            let read = cx
                .background_executor()
                .spawn(async move {
                    pulls::diff(&folder, number, asked.sha()).map(|text| {
                        let mut diffs = diff::parse(&text);
                        files::in_tree_order(&mut diffs);
                        diffs
                    })
                })
                .await;
            page.update(cx, |page, cx| {
                let loaded = LoadedDiff {
                    read: read.into(),
                    refresh: Refresh::Idle,
                };
                page.diffs.insert(loading, loaded);
                cx.notify();
            })
            .ok();
        });
        let diff = self.diffs.entry(key).or_insert(LoadedDiff {
            read: Reading::Loading,
            refresh: Refresh::Idle,
        });
        if let Reading::Failed(_) = diff.read {
            diff.read = Reading::Loading;
        }
        diff.refresh = Refresh::Running { _task: task };
    }

    fn need_diff(&mut self, cx: &mut Context<Self>) {
        let key = self.shown_diff();
        if !self.diffs.contains_key(&key) {
            self.load_diff(key, cx);
        }
    }

    fn open(&mut self, section: Section, cx: &mut Context<Self>) {
        self.section = section;
        if section == Section::Files {
            self.need_diff(cx);
        }
        cx.notify();
    }

    fn inspect(&mut self, scope: DiffScope, cx: &mut Context<Self>) {
        self.scope = scope;
        self.section = Section::Files;
        self.pick(0, cx);
        self.need_diff(cx);
    }

    fn pick(&mut self, file: usize, cx: &mut Context<Self>) {
        self.picked = file;
        self.diff_scroll.jump_to(0.);
        cx.notify();
    }

    fn header(&self, cx: &mut Context<Self>) -> Div {
        let pull = &self.pull;
        let url = pull.url.clone();
        let opened = match &self.details {
            Reading::Read(loaded) => since(&loaded.details.opened, now()),
            Reading::Loading | Reading::Failed(_) => String::new(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(20.))
                            .line_height(px(26.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(title(pull)),
                    )
                    .child(
                        button("refresh", Some(Icon::RETRY), "Refresh")
                            .on_click(cx.listener(|page, _, _, cx| page.load(cx))),
                    )
                    .child(
                        button("open-on-github", None, "Open on GitHub")
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(12.))
                    .text_color(theme::text_muted())
                    .child(state_chip(pull))
                    .child(div().ml(px(4.)).child(github::avatar(&pull.author, 20.)))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::text())
                            .child(pull.author.clone()),
                    )
                    .child(if pull.state == State::Open {
                        "wants to merge"
                    } else {
                        "asked to merge"
                    })
                    .child(branch(&pull.branch))
                    .child("into")
                    .child(branch(&pull.base))
                    .when(!opened.is_empty(), |line| {
                        line.child(div().ml(px(4.)).child(format!("opened {opened}")))
                    }),
            )
            .children(self.standing(cx))
    }

    fn standing(&self, cx: &mut Context<Self>) -> Option<Div> {
        let pull = &self.pull;
        if pull.state != State::Open {
            return None;
        }
        let conflicts = match &self.details {
            Reading::Read(loaded) => loaded.details.conflicts,
            Reading::Loading | Reading::Failed(_) => Conflicts::Unknown,
        };
        Some(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x(px(24.))
                .gap_y(px(6.))
                .child(checks_fact(pull))
                .child(review_fact(pull.review))
                .child(conflicts_fact(conflicts, &pull.base))
                .child(div().flex_1())
                .children(self.merge_control(cx)),
        )
    }

    fn tabs(&self, cx: &mut Context<Self>) -> Div {
        let count = |section| match (&self.details, section) {
            (_, Section::Checks) => Some(self.pull.checks.len()),
            (Reading::Read(loaded), Section::Conversation) => Some(loaded.details.said.len()),
            (Reading::Read(loaded), Section::Commits) => Some(loaded.details.commits.len()),
            (Reading::Read(loaded), Section::Files) => Some(loaded.details.files.len()),
            (Reading::Loading | Reading::Failed(_), _) => None,
        };
        let tab = |section: Section| {
            let chosen = section == self.section;
            div()
                .id(section.name())
                .h_full()
                .px(px(12.))
                .flex()
                .items_center()
                .gap(px(6.))
                .border_b_2()
                .border_color(if chosen {
                    theme::text().into()
                } else {
                    transparent_black()
                })
                .cursor_pointer()
                .text_color(if chosen {
                    theme::text()
                } else {
                    theme::text_muted()
                })
                .hover(|style| style.text_color(theme::text()))
                .on_click(cx.listener(move |page, _, _, cx| page.open(section, cx)))
                .child(section.name())
                .when_some(count(section), |tab, count| {
                    tab.child(
                        div()
                            .px(px(6.))
                            .rounded(px(8.))
                            .bg(theme::on_glass())
                            .text_size(px(11.5))
                            .text_color(theme::text_muted())
                            .child(count.to_string()),
                    )
                })
                .into_any_element()
        };
        div()
            .h(px(BAR))
            .flex_none()
            .flex()
            .items_center()
            .border_b_1()
            .border_color(theme::ink(0.08))
            .children(Section::ALL.map(tab))
            .child(div().flex_1())
            .child(size(&self.pull))
    }

    fn sheet(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.tabs(cx))
            .child(self.section(window, cx))
    }

    fn section(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let loaded = match &self.details {
            Reading::Loading => {
                return notice("Reading the pull request…")
                    .p(px(20.))
                    .into_any_element();
            }
            Reading::Failed(why) => return self.failed(why, "retry-details", cx),
            Reading::Read(loaded) => loaded,
        };
        let details = &loaded.details;
        let now = now();
        let content = match self.section {
            Section::Files => return self.files(details, cx),
            Section::Conversation => self.conversation(details, loaded.viewer.as_deref(), now, cx),
            Section::Commits => commits(&details.commits, now, cx),
            Section::Checks => checks(&self.pull.checks),
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("pull-section")
                            .flex_1()
                            .min_h_0()
                            .py(px(20.))
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .child(content),
                    )
                    .when(self.section == Section::Conversation, |column| {
                        column.child(self.reply_box(window, cx))
                    }),
            )
            .child(
                div()
                    .id("pull-side")
                    .flex_none()
                    .pl(px(32.))
                    .py(px(20.))
                    .overflow_y_scroll()
                    .child(pull_side::column(&self.pull, details, now)),
            )
            .into_any_element()
    }

    fn failed(&self, why: &SharedString, id: &'static str, cx: &mut Context<Self>) -> AnyElement {
        notice(why.clone())
            .p(px(20.))
            .child(
                button(id, Some(Icon::RETRY), "Try again")
                    .on_click(cx.listener(|page, _, _, cx| page.load(cx))),
            )
            .into_any_element()
    }
}

impl Render for PullPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(16.))
            .px(px(24.))
            .py(px(20.))
            .text_size(px(13.))
            .text_color(theme::text())
            .child(self.header(cx))
            .child(self.sheet(window, cx))
    }
}

fn title(pull: &PullRequest) -> StyledText {
    let text = format!("{} #{}", pull.title, pull.number);
    let number = pull.title.len() + 1..text.len();
    StyledText::new(SharedString::from(text)).with_highlights([(
        number,
        HighlightStyle {
            color: Some(theme::text_faint().into()),
            font_weight: Some(FontWeight::NORMAL),
            ..HighlightStyle::default()
        },
    )])
}

fn state_chip(pull: &PullRequest) -> Div {
    let (icon, color) = state_mark(pull);
    let name = match pull.state {
        State::Merged => "Merged",
        State::Closed => "Closed",
        State::Open if pull.draft => "Draft",
        State::Open => "Open",
    };
    div()
        .h(px(22.))
        .px(px(8.))
        .flex()
        .items_center()
        .gap(px(5.))
        .rounded(px(11.))
        .bg(theme::with_alpha(color, 0.14))
        .text_color(color)
        .font_weight(FontWeight::MEDIUM)
        .child(icon.render(13., color))
        .child(name)
}

fn branch(name: &str) -> Div {
    div()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(5.))
        .bg(theme::on_glass())
        .font_family(theme::MONO_FONT)
        .text_size(px(12.))
        .text_color(theme::text_soft())
        .child(name.to_owned())
}

pub(crate) fn since(stamp: &str, now: i64) -> String {
    match ago(stamp, now).as_str() {
        "" => String::new(),
        "now" => "just now".into(),
        age => format!("{age} ago"),
    }
}

fn fact(icon: Icon, color: Rgba, text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(7.))
        .child(icon.render(15., color))
        .child(text.into())
}

fn checks_fact(pull: &PullRequest) -> Div {
    let Some((icon, color)) = checks_mark(pull) else {
        return fact(Icon::CHECK_PASSED, theme::text_faint(), "No checks");
    };
    let text = checks_note(pull).map_or_else(
        || match pull.checks.len() {
            1 => "The check passed".to_owned(),
            all => format!("All {all} checks passed"),
        },
        |(note, _)| note,
    );
    fact(icon, color, text)
}

fn review_fact(review: Review) -> Div {
    match review {
        Review::Approved => fact(Icon::CHECK_PASSED, theme::green(), "Approved"),
        Review::ChangesRequested => fact(Icon::CHECK_FAILED, theme::coral(), "Changes requested"),
        Review::Required => fact(Icon::USERS, theme::text_muted(), "Review required"),
        Review::None => fact(Icon::USERS, theme::text_faint(), "No review required"),
    }
}

fn conflicts_fact(conflicts: Conflicts, base: &str) -> Div {
    match conflicts {
        Conflicts::None => fact(
            Icon::CHECK_PASSED,
            theme::green(),
            format!("No conflicts with {base}"),
        ),
        Conflicts::Some => fact(
            Icon::CHECK_FAILED,
            theme::coral(),
            format!("Conflicts with {base}"),
        ),
        Conflicts::Unknown => fact(
            Icon::CHECK_RUNNING,
            running_color(),
            "Checking for conflicts",
        ),
    }
}

fn commits(commits: &[Commit], now: i64, cx: &mut Context<PullPage>) -> Div {
    let date = |commit: &Commit| local_day(&commit.when, &Local);
    let mut first = 0;
    let days = commits
        .chunk_by(|one, other| date(one) == date(other))
        .map(|day| {
            let start = first;
            first += day.len();
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme::text_faint())
                        .child(format!("Commits on {}", day_name(&day[0].when, &Local))),
                )
                .child(
                    card().children(day.iter().enumerate().map(|(index, commit)| {
                        commit_row(commit, start + index, now, cx).when(index > 0, |row| {
                            row.border_t_1().border_color(theme::divider())
                        })
                    })),
                )
        });
    div()
        .flex()
        .flex_col()
        .gap(px(16.))
        .pb(px(16.))
        .children(days)
}

fn commit_row(
    commit: &Commit,
    index: usize,
    now: i64,
    cx: &mut Context<PullPage>,
) -> Stateful<Div> {
    let sha = commit.sha.clone();
    let short: String = commit.sha.chars().take(7).collect();
    div()
        .id(("commit", index))
        .cursor_pointer()
        .hover(|style| style.bg(theme::on_glass()))
        .on_click(cx.listener(move |page, _, _, cx| page.inspect(DiffScope::Commit(index), cx)))
        .px(px(14.))
        .py(px(9.))
        .flex()
        .items_center()
        .gap(px(12.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(commit.headline.clone()),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_color(theme::text_muted())
                .children(commit.agents.iter().map(|agent| agent.logo(13.)))
                .child(github::avatar(&commit.author, 20.))
                .child(commit.author.clone()),
        )
        .child(
            div()
                .id(SharedString::from(commit.sha.clone()))
                .px(px(6.))
                .rounded(px(5.))
                .cursor_pointer()
                .font_family(theme::MONO_FONT)
                .text_size(px(12.))
                .text_color(theme::text_faint())
                .hover(|style| style.bg(theme::on_glass()).text_color(theme::text()))
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.write_to_clipboard(ClipboardItem::new_string(sha.clone()));
                }))
                .child(short),
        )
        .child(
            div()
                .w(px(56.))
                .flex()
                .justify_end()
                .text_color(theme::text_faint())
                .child(since(&commit.when, now)),
        )
}

fn card() -> Div {
    div()
        .flex()
        .flex_col()
        .rounded(px(10.))
        .border_1()
        .border_color(theme::ink(0.08))
        .bg(theme::ink(0.025))
        .overflow_hidden()
}

fn local_day<Zone: TimeZone>(stamp: &str, zone: &Zone) -> Option<NaiveDate> {
    DateTime::parse_from_rfc3339(stamp)
        .ok()
        .map(|time| time.with_timezone(zone).date_naive())
}

fn day_name<Zone: TimeZone>(stamp: &str, zone: &Zone) -> String {
    local_day(stamp, zone).map_or_else(
        || stamp.to_owned(),
        |day| day.format("%b %-d, %Y").to_string(),
    )
}

fn checks(checks: &[Check]) -> Div {
    if checks.is_empty() {
        return notice("No checks ran on this pull request.");
    }
    let mut sorted: Vec<&Check> = checks.iter().collect();
    sorted.sort_by_key(|check| match check.outcome {
        Outcome::Failed => 0,
        Outcome::Running => 1,
        Outcome::Passed => 2,
    });
    let rows = sorted.into_iter().enumerate().map(|(index, check)| {
        let (icon, color, word) = match check.outcome {
            Outcome::Passed => (Icon::CHECK_PASSED, theme::green(), "Passed"),
            Outcome::Failed => (Icon::CHECK_FAILED, theme::coral(), "Failed"),
            Outcome::Running => (Icon::CHECK_RUNNING, running_color(), "Running"),
        };
        div()
            .px(px(14.))
            .py(px(9.))
            .flex()
            .items_center()
            .gap(px(10.))
            .when(index > 0, |row| {
                row.border_t_1().border_color(theme::divider())
            })
            .child(icon.render(15., color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(check.name.clone()),
            )
            .child(div().text_color(theme::text_muted()).child(word))
    });
    card().children(rows)
}

#[cfg(test)]
mod tests {
    use chrono::FixedOffset;
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;

    fn open_page(cx: &mut TestAppContext) -> (Entity<PullPage>, &mut VisualTestContext) {
        cx.executor().allow_parking();
        let pull = pulls::sample(12);
        let style = crate::zed::code_style(theme::Appearance::Dark);
        cx.add_window_view(|window, cx| {
            gpui_base::init(cx);
            PullPage::new("no-such-folder".into(), pull, style, window, cx)
        })
    }

    fn reply_after_sending(typed_meanwhile: &'static str, cx: &mut TestAppContext) -> SharedString {
        const SUBMITTED: &str = "Please fix the first test.";
        let (page, cx) = open_page(cx);
        page.update_in(cx, |page, window, cx| {
            page.reply
                .update(cx, |reply, cx| reply.set_value(typed_meanwhile, window, cx));
            let send = act::Send::Reply(pulls::Reply::Comment);
            page.finish_sending(send, SUBMITTED, Ok(()), window, cx);
            page.reply.read(cx).value()
        })
    }

    fn details_with_commit(sha: &str) -> Details {
        Details {
            pull: pulls::sample(12),
            description: String::new(),
            opened: String::new(),
            conflicts: Conflicts::Unknown,
            commits: vec![Commit {
                sha: sha.to_owned(),
                headline: "Fix the theme".into(),
                author: "sam".into(),
                agents: Vec::new(),
                when: String::new(),
            }],
            files: Vec::new(),
            said: Vec::new(),
            finished: None,
        }
    }

    #[gpui::test]
    fn a_refresh_loads_the_new_version_of_the_commit_on_screen(cx: &mut TestAppContext) {
        let (page, cx) = open_page(cx);
        page.update(cx, |page, cx| {
            page.show(Ok(details_with_commit("old")), None, cx);
            page.inspect(DiffScope::Commit(0), cx);
            assert!(page.diffs.contains_key(&DiffKey::Commit("old".to_owned())));
            page.show(Ok(details_with_commit("new")), None, cx);
            assert!(page.diffs.contains_key(&DiffKey::Commit("new".to_owned())));
        });
    }

    #[gpui::test]
    fn a_refresh_from_another_tab_loads_the_changes_again(cx: &mut TestAppContext) {
        let (page, cx) = open_page(cx);
        page.update(cx, |page, cx| {
            page.show(Ok(details_with_commit("one")), None, cx);
            page.open(Section::Files, cx);
            page.open(Section::Conversation, cx);
            page.load(cx);
            page.open(Section::Files, cx);
        });
        cx.run_until_parked();
        page.read_with(cx, |page, _| {
            let shown = page
                .diffs
                .get(&DiffKey::All)
                .expect("the changes were asked for");
            assert!(!matches!(shown.read, Reading::Loading));
        });
    }

    #[gpui::test]
    fn a_sent_comment_leaves_the_box(cx: &mut TestAppContext) {
        assert_eq!(reply_after_sending("Please fix the first test.", cx), "");
    }

    #[gpui::test]
    fn a_comment_written_while_another_is_sending_stays(cx: &mut TestAppContext) {
        let next = "And the second one.";
        assert_eq!(reply_after_sending(next, cx), next);
    }

    #[test]
    fn a_commit_day_reads_as_a_heading_says_it() {
        let utc = chrono::Utc;
        assert_eq!(day_name("2026-11-28T16:17:30Z", &utc), "Nov 28, 2026");
        assert_eq!(day_name("2026-01-05T00:00:00Z", &utc), "Jan 5, 2026");
        assert_eq!(
            day_name("2026-13-05T00:00:00Z", &utc),
            "2026-13-05T00:00:00Z"
        );
        assert_eq!(day_name("someday", &utc), "someday");
    }

    #[test]
    fn a_commit_late_in_the_evening_stays_on_its_own_day() {
        let new_york = FixedOffset::west_opt(5 * 3_600).expect("five hours is a real offset");
        assert_eq!(day_name("2026-11-29T03:10:00Z", &new_york), "Nov 28, 2026");
        assert_eq!(
            local_day("2026-11-28T20:00:00Z", &new_york),
            local_day("2026-11-29T03:10:00Z", &new_york),
            "one evening is one heading"
        );
    }

    #[test]
    fn an_age_ends_a_sentence() {
        let then = "2026-11-28T16:17:30Z";
        let at = crate::pulls_page::seconds_since_1970(then).unwrap();
        assert_eq!(since(then, at + 10), "just now");
        assert_eq!(since(then, at + 3 * 86_400), "3d ago");
        assert_eq!(since("not a time", at), "");
    }
}
