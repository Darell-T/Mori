use std::path::PathBuf;

use gpui::{AppContext as _, Context, SharedString, Window};

use super::{ProjectFiles, Shell, regions::Region};
use crate::{
    advisor::Switched,
    settings_page::Section,
    side_panel::PanelTab,
    threads::{Place, ThreadId, WorkspaceTarget},
    tree::FileTree,
};

impl Shell {
    pub(super) fn arrive_from(&mut self, left: Place, window: &mut Window, cx: &mut Context<Self>) {
        let place = self.place();
        if left == place {
            return;
        }
        self.dictation = super::Dictation::Idle;
        if let Place::Thread(id) = left
            && let Some(thread) = self.thread_mut(id)
        {
            thread.leave();
        }
        self.settings.recording = None;
        self.new_thread.stop_waiting();
        self.close_find();
        self.panes.following = super::panes::Following::Waiting;
        self.settle_side_chat(window, cx);
        match place {
            Place::Thread(id) => self.notices.forget(id),
            Place::Home => self.new_thread.tip.turn(),
            Place::Settings | Place::PullRequests | Place::PullRequest(_) => {}
        }
        if let Some(thread) = self.current_mut() {
            thread.arrive();
            let draft = thread.draft.text.clone();
            self.reply
                .update(cx, |reply, cx| reply.set_value(draft, window, cx));
        }
        self.read_what_is_new(window, cx);
    }

    fn read_what_is_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_remote_skills(cx);
        self.ask_about_tests(cx);
        if let Place::Thread(id) = self.place() {
            self.ask_about_reviews(id, cx);
            self.ask_about_advisor(id, cx);
        }
        if self.place() == Place::Settings && self.settings.section == Section::Projects {
            self.load_projects(window, cx);
        }
    }

    pub(super) fn keep_draft(&mut self, cx: &Context<Self>) {
        let text = self.reply.read(cx).value();
        if let Some(thread) = self.current_mut() {
            if !text.is_empty() {
                thread.advisor.switched = Switched::NotLately;
            }
            thread.draft.text = text;
        }
    }

    pub(super) fn attached_files(&self) -> &[SharedString] {
        self.current()
            .map_or(&self.new_thread.files, |thread| &thread.draft.files)
    }

    pub(super) fn attached_files_mut(&mut self) -> &mut Vec<SharedString> {
        let Place::Thread(id) = self.place() else {
            return &mut self.new_thread.files;
        };
        match self.threads.get_mut(id) {
            Some(thread) => &mut thread.draft.files,
            None => &mut self.new_thread.files,
        }
    }

    pub(super) fn show_newest(&self) {
        if let Some(thread) = self.current() {
            thread.transcript.scroll_to_bottom();
        }
    }

    pub(super) fn jump_to_newest(&self, id: ThreadId) {
        if let Some(thread) = self.thread(id) {
            thread.transcript.glide_to_end();
        }
    }

    pub(super) fn jump_to_turn(&self, id: ThreadId, entry: usize) {
        if let Some(thread) = self.thread(id) {
            thread.nearby.glide_to(entry);
        }
    }

    pub(super) fn look_up_files(&self, cx: &Context<Self>) {
        let links = self.panes.file_links.here().clone();
        let Some(look_up) = links.to_look_up() else {
            return;
        };
        let looking = cx.background_spawn(async move { look_up.run() });
        cx.spawn(async move |shell, cx| {
            let found = looking.await;
            if links.learn(found) {
                shell
                    .update(cx, |shell, cx| {
                        shell.find_in_new_links(cx);
                        cx.emit(Region::Screen);
                        cx.emit(Region::Column);
                    })
                    .ok();
            }
        })
        .detach();
    }

    fn folder_on_screen(&self, cx: &Context<Self>) -> PathBuf {
        match self.current().map(|thread| &thread.workspace) {
            None => self.project_folder(cx),
            Some(WorkspaceTarget::NoProject) => self
                .engine
                .connected()
                .map(|engine| engine.no_project_folder())
                .unwrap_or_default(),
            Some(workspace) => workspace.working_folder().to_path_buf(),
        }
    }

    pub(super) fn sync_panes_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.folder_on_screen(cx);
        if folder == self.panes.folder {
            return;
        }
        self.tree = FileTree::new(folder.clone());
        self.project_files = ProjectFiles::Unloaded;
        self.mentions.forget_menu();
        self.panes
            .search
            .update(cx, |search, cx| search.set_folder(folder.clone(), cx));
        self.panes.files.clear();
        self.panes
            .panel
            .retain(|tab| !matches!(tab, PanelTab::File { .. }));
        self.panes.following = super::panes::Following::Waiting;
        self.panes
            .git
            .update(cx, |git, cx| git.set_folder(folder.clone(), window, cx));
        self.panes
            .terminal
            .update(cx, |terminal, cx| terminal.set_folder(folder.clone(), cx));
        self.panes
            .open_folder_in
            .update(cx, |open_in, _| open_in.aim_at_folder(folder.clone()));
        self.panes.file_links.go_to(folder.clone());
        self.panes.folder = folder;
        self.find_skills(cx);
        cx.notify();
    }
}
