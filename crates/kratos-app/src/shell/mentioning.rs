use std::{
    cell::RefCell,
    collections::HashMap,
    env,
    path::{Path, PathBuf},
    rc::Rc,
};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyElement, App, AppContext as _, Context, Entity, Focusable as _, FontWeight,
    HighlightStyle, InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, StyledText, Window, div, point, px,
};
use gpui_base::input::TextareaState;

use super::{ProjectFiles, RunMode, Shell};
use crate::{
    advisor::Switch,
    composer::ShownMentions,
    mention::{self, Choice, Picked, Sign, Typing},
    menu,
    motion::Glide,
    skills::{self, Skill},
    text_box::Tag,
    theme,
    threads::Thread,
};

const WIDTH: f32 = 400.;
const ROW: f32 = 30.;
const SHOWN: f32 = 8.;
const NAME_COLUMN: f32 = 104.;
const GAP: f32 = 8.;

enum MentionMenu {
    Closed,
    Dismissed { start: usize },
    Open(OpenMenu),
}

struct OpenMenu {
    input: Entity<TextareaState>,
    typing: Typing,
    choices: Vec<Choice>,
    highlighted: usize,
}

type SkillsOf = (PathBuf, Option<kratos_protocol::ThreadId>);

pub(super) struct Mentions {
    pub(super) home: Option<PathBuf>,
    local: HashMap<PathBuf, Vec<Skill>>,
    remote: HashMap<kratos_protocol::ThreadId, kratos_protocol::ThreadSkills>,
    merged: RefCell<HashMap<SkillsOf, Rc<[Skill]>>>,
    picked: Picked,
    menu: MentionMenu,
    scroll: Glide,
}

impl Mentions {
    pub(super) fn new(mode: RunMode) -> Self {
        Self {
            home: (mode == RunMode::Live).then(env::home_dir).flatten(),
            local: HashMap::new(),
            remote: HashMap::new(),
            merged: RefCell::default(),
            picked: Picked::default(),
            menu: MentionMenu::Closed,
            scroll: Glide::new(),
        }
    }

    pub(super) fn forget_menu(&mut self) {
        self.menu = MentionMenu::Closed;
    }

    fn merge(&self, folder: &Path, thread: Option<&kratos_protocol::ThreadId>) -> Rc<[Skill]> {
        let local = self
            .local
            .get(folder)
            .map(Vec::as_slice)
            .unwrap_or_default();
        match thread.and_then(|thread| self.remote.get(thread)) {
            Some(remote) => skills::merge_remote(local, remote).into(),
            None => local.into(),
        }
    }
}

impl Shell {
    pub(super) fn look_for_mention(
        &mut self,
        input: &Entity<TextareaState>,
        cx: &mut Context<Self>,
    ) {
        let state = input.read(cx);
        let Some(typing) = Typing::at(&state.value(), state.cursor()) else {
            self.mentions.menu = MentionMenu::Closed;
            return;
        };
        match &self.mentions.menu {
            MentionMenu::Dismissed { start } if *start == typing.range.start => return,
            MentionMenu::Open(open) if open.input == *input && open.typing.sign == typing.sign => {}
            _ => self.look_again_for(input, typing.sign, cx),
        }
        self.open_mentions(input.clone(), typing);
    }

    fn look_again_for(
        &mut self,
        input: &Entity<TextareaState>,
        sign: Sign,
        cx: &mut Context<Self>,
    ) {
        match sign {
            Sign::Skill => {
                self.find_skills_for(self.skill_folder(input), cx);
                self.refresh_remote_skills_for(self.skill_remote(input), cx);
                if *input == self.reply
                    && let Some(chat) = self.current().map(|thread| thread.id)
                {
                    self.ask_about_advisor(chat, cx);
                }
            }
            Sign::File => self.ensure_project_files(cx),
        }
    }

    fn skill_thread(&self, input: &Entity<TextareaState>) -> Option<&Thread> {
        if *input == self.new_thread.message {
            None
        } else if *input == self.side_reply {
            self.chat_in_panel().or_else(|| self.current())
        } else {
            self.current()
        }
    }

    fn skill_remote(&self, input: &Entity<TextareaState>) -> Option<kratos_protocol::ThreadId> {
        self.skill_thread(input)
            .and_then(|chat| chat.remote().cloned())
    }

    fn skill_folder(&self, input: &Entity<TextareaState>) -> PathBuf {
        self.skill_thread(input)
            .map(|chat| chat.workspace.working_folder())
            .filter(|folder| !folder.as_os_str().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.panes.folder.clone())
    }

    fn skills_for(&self, input: &Entity<TextareaState>) -> Rc<[Skill]> {
        self.mentions
            .merged
            .borrow_mut()
            .entry((self.skill_folder(input), self.skill_remote(input)))
            .or_insert_with_key(|(folder, thread)| self.mentions.merge(folder, thread.as_ref()))
            .clone()
    }

    fn merge_skills_on_screen(&self) {
        for input in [&self.new_thread.message, &self.reply, &self.side_reply] {
            self.skills_for(input);
        }
    }

    fn skills_changed(&mut self, cx: &mut Context<Self>) {
        self.mentions.merged.get_mut().clear();
        self.merge_skills_on_screen();
        self.refill_mentions();
        cx.notify();
    }

    fn open_mentions(&mut self, input: Entity<TextareaState>, typing: Typing) {
        let choices = self.choices(&input, &typing);
        self.mentions.scroll.jump_to(0.);
        self.mentions.menu = MentionMenu::Open(OpenMenu {
            input,
            typing,
            choices,
            highlighted: 0,
        });
    }

    fn choices(&self, input: &Entity<TextareaState>, typing: &Typing) -> Vec<Choice> {
        match typing.sign {
            Sign::Skill => {
                let takes_commands = typing.range.start == 0 && *input == self.reply;
                let skills = self.skills_for(input);
                mention::skills(
                    self.commands()
                        .filter(|_| takes_commands)
                        .unwrap_or_default(),
                    &skills,
                    &typing.query,
                )
            }
            Sign::File => match &self.project_files {
                ProjectFiles::Loaded { files, folders, .. } => {
                    mention::paths(files, folders, &typing.query)
                }
                ProjectFiles::Unloaded | ProjectFiles::Loading(_) => Vec::new(),
            },
        }
    }

    fn commands(&self) -> Option<Vec<Choice>> {
        let advisor = self.current()?.advisor.other();
        self.can_ask_aside()
            .then(|| vec![Choice::Aside, Choice::Advisor(advisor)])
    }

    pub(super) fn refresh_remote_skills(&mut self, cx: &mut Context<Self>) {
        self.refresh_remote_skills_for(self.skill_remote(&self.reply), cx);
    }

    pub(super) fn refresh_side_skills(&mut self, cx: &mut Context<Self>) {
        self.find_skills_for(self.skill_folder(&self.side_reply), cx);
        self.refresh_remote_skills_for(self.skill_remote(&self.side_reply), cx);
    }

    fn refresh_remote_skills_for(
        &mut self,
        thread: Option<kratos_protocol::ThreadId>,
        cx: &mut Context<Self>,
    ) {
        self.merge_skills_on_screen();
        let Some(thread) = thread else {
            return;
        };
        self.spawn_engine(
            cx,
            move |engine| (engine.thread_skills(&thread), thread),
            |shell, (result, thread), cx| {
                if let Ok(skills) = result {
                    shell.mentions.remote.insert(thread, skills);
                    shell.skills_changed(cx);
                }
            },
        );
    }

    pub(super) fn find_skills(&mut self, cx: &mut Context<Self>) {
        self.find_skills_for(self.panes.folder.clone(), cx);
    }

    fn find_skills_for(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        if self.mode == RunMode::Test
            && self.mentions.home.is_none()
            && folder.as_os_str().is_empty()
        {
            return;
        }
        let home = self.mentions.home.clone();
        cx.spawn(async move |shell, cx| {
            let looked_in = folder.clone();
            let found = cx
                .background_spawn(async move { skills::on_this_computer(&folder, home.as_deref()) })
                .await;
            shell
                .update(cx, |shell, cx| {
                    shell.mentions.local.insert(looked_in, found);
                    shell.skills_changed(cx);
                })
                .ok();
        })
        .detach();
    }

    pub(super) fn refill_mentions(&mut self) {
        let MentionMenu::Open(open) = &self.mentions.menu else {
            return;
        };
        let choices = self.choices(&open.input, &open.typing);
        if choices == open.choices {
            return;
        }
        let kept = open.choices.get(open.highlighted);
        let highlighted = kept
            .and_then(|kept| choices.iter().position(|choice| choice == kept))
            .unwrap_or(0);
        if let MentionMenu::Open(open) = &mut self.mentions.menu {
            open.choices = choices;
        }
        self.highlight_mention(highlighted);
    }

    fn open_menu(&self, window: &Window, cx: &App) -> Option<&OpenMenu> {
        let MentionMenu::Open(open) = &self.mentions.menu else {
            return None;
        };
        let state = open.input.read(cx);
        let still_there = state.cursor() == open.typing.range.end
            && state.focus_handle(cx).is_focused(window)
            && !open.choices.is_empty();
        still_there.then_some(open)
    }

    pub(super) fn handle_mention_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(open) = self.open_menu(window, cx) else {
            return false;
        };
        let (at, count) = (open.highlighted, open.choices.len());
        match key {
            "down" => self.highlight_mention((at + 1) % count),
            "up" => self.highlight_mention((at + count - 1) % count),
            "enter" if open.choices[at].name() == open.typing.query => return false,
            "enter" | "tab" => self.pick_mention(at, window, cx),
            _ => return false,
        }
        true
    }

    fn highlight_mention(&mut self, index: usize) {
        if let MentionMenu::Open(open) = &mut self.mentions.menu {
            open.highlighted = index;
            let top = ROW * index as f32;
            self.mentions.scroll.reveal(top, top + ROW);
        }
    }

    fn pick_mention(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let menu = std::mem::replace(&mut self.mentions.menu, MentionMenu::Closed);
        let MentionMenu::Open(mut open) = menu else {
            return;
        };
        if index >= open.choices.len() {
            return;
        }
        let word = match open.choices.swap_remove(index) {
            Choice::Path { path, kind } => self.mentions.picked.tag_for(&path, kind),
            choice @ (Choice::Aside | Choice::Advisor(_) | Choice::Skill(_)) => {
                format!("/{}", choice.name())
            }
        };
        open.input.update(cx, |state, cx| {
            state.set_selected_range(open.typing.range, cx);
            state.replace(format!("{word} "), window, cx);
        });
        cx.notify();
    }

    fn dismiss_mentions(&mut self) {
        if let MentionMenu::Open(open) = &self.mentions.menu {
            self.mentions.menu = MentionMenu::Dismissed {
                start: open.typing.range.start,
            };
        }
    }

    pub(super) fn tags_in(&self, input: &Entity<TextareaState>, cx: &App) -> Vec<Tag> {
        let text = input.read(cx).value();
        let mut tags = self.mentions.picked.tags(&text);
        if text.contains('/') {
            tags.extend(
                mention::named(&text, &self.skills_for(input))
                    .into_iter()
                    .map(|(range, _)| Tag { range, icon: None }),
            );
        }
        tags
    }

    pub(super) fn point_at_mentions(
        &self,
        input: &Entity<TextareaState>,
        text: &str,
    ) -> (SharedString, Vec<SharedString>) {
        let skills = self.skills_for(input);
        let mut files: Vec<SharedString> = Vec::new();
        for (_, skill) in mention::named(text, &skills) {
            if let Some(file) = skill.file()
                && !files.contains(file)
            {
                files.push(file.clone());
            }
        }
        (self.mentions.picked.with_whole_paths(text).into(), files)
    }

    pub(super) fn shown_mentions(
        &self,
        input: &Entity<TextareaState>,
        window: &Window,
        cx: &Context<Self>,
    ) -> ShownMentions {
        ShownMentions {
            tags: self.tags_in(input, cx),
            menu: self.mention_menu(input, window, cx),
        }
    }

    fn mention_menu(
        &self,
        input: &Entity<TextareaState>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let open = self
            .open_menu(window, cx)
            .filter(|open| open.input == *input)?;
        let (anchor, gap) = if *input == self.new_thread.message {
            (Anchor::TopLeft, GAP)
        } else {
            (Anchor::BottomLeft, -GAP)
        };
        let rows = open.choices.iter().enumerate().map(|(index, choice)| {
            menu::item(("mention", index))
                .debug_selector(|| format!("mention-{}", choice.name()))
                .flex_none()
                .h(px(ROW))
                .when(index == open.highlighted, |row| row.bg(theme::hover()))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(cx.listener(move |shell, _, window, cx| {
                    shell.pick_mention(index, window, cx);
                }))
                .children(row(choice, &open.typing.query))
        });
        let list = div()
            .relative()
            .child(
                div()
                    .id("mention-rows")
                    .max_h(px(ROW * SHOWN))
                    .overflow_y_scroll()
                    .track_scroll(&self.mentions.scroll.handle)
                    .flex()
                    .flex_col()
                    .children(rows),
            )
            .child(self.mentions.scroll.wheel());
        Some(
            menu::popover(
                "mentions",
                anchor,
                point(px(0.), px(gap)),
                WIDTH,
                cx.listener(|shell, _, _, cx| {
                    shell.dismiss_mentions();
                    cx.notify();
                }),
                [list.into_any_element()],
            )
            .into_any_element(),
        )
    }
}

fn row(choice: &Choice, query: &str) -> Vec<AnyElement> {
    let about: SharedString = match choice {
        Choice::Aside => "Ask about this chat without interrupting it".into(),
        Choice::Advisor(Switch::On) => "Turn the advisor on in this chat".into(),
        Choice::Advisor(Switch::Off) => "Turn the advisor off in this chat".into(),
        Choice::Skill(skill) => skill.about.clone(),
        Choice::Path { path, .. } => mention::split(path).0.to_owned().into(),
    };
    let name = div()
        .flex_none()
        .max_w(px(WIDTH * 0.6))
        .truncate()
        .text_color(theme::text());
    let name = match choice {
        Choice::Path { .. } => name.child(matched(choice.name(), query)),
        Choice::Aside | Choice::Advisor(_) | Choice::Skill(_) => name
            .min_w(px(NAME_COLUMN))
            .child(format!("/{}", choice.name())),
    };
    let about = div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_color(theme::text_muted())
        .child(about);
    let icon = choice
        .icon()
        .map(|icon| icon.render(15.).into_any_element());
    icon.into_iter()
        .chain([name.into_any_element(), about.into_any_element()])
        .collect()
}

fn matched(name: &str, query: &str) -> StyledText {
    let bold = HighlightStyle {
        font_weight: Some(FontWeight::SEMIBOLD),
        ..HighlightStyle::default()
    };
    let at = name
        .to_ascii_lowercase()
        .find(&query.to_ascii_lowercase())
        .filter(|_| !query.is_empty());
    StyledText::new(name.to_owned()).with_highlights(at.map(|at| (at..at + query.len(), bold)))
}
