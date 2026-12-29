use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use gpui::{AppContext as _, Context, Entity, Task, Window};
use gpui_base::input::{InputEvent, TextareaState};

use crate::{
    file_search::{self, Results},
    ui,
};

const PAUSE_IN_TYPING: Duration = Duration::from_millis(160);

pub(crate) enum SearchState {
    Idle,
    Searching { _task: Task<()> },
    Found(Results),
}

pub(crate) struct ProjectSearch {
    folder: PathBuf,
    input: Entity<TextareaState>,
    state: SearchState,
}

impl ProjectSearch {
    pub(crate) fn new(folder: &Path, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| ui::textarea((1, 1), "Search files and code", window, cx));
        cx.subscribe(&input, |search, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                search.run(cx);
            }
        })
        .detach();
        Self {
            folder: folder.to_path_buf(),
            input,
            state: SearchState::Idle,
        }
    }

    pub(crate) fn input(&self) -> &Entity<TextareaState> {
        &self.input
    }

    pub(crate) fn state(&self) -> &SearchState {
        &self.state
    }

    pub(crate) fn set_folder(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.folder = folder;
        self.run(cx);
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value().trim().to_owned();
        self.state = if query.is_empty() {
            SearchState::Idle
        } else {
            SearchState::Searching {
                _task: self.search_for(query, cx),
            }
        };
        cx.notify();
    }

    fn search_for(&self, query: String, cx: &mut Context<Self>) -> Task<()> {
        let folder = self.folder.clone();
        cx.spawn(async move |search, cx| {
            cx.background_executor().timer(PAUSE_IN_TYPING).await;
            let found = cx
                .background_spawn(async move { file_search::search(&folder, &query) })
                .await;
            search
                .update(cx, |search, cx| {
                    search.state = SearchState::Found(found);
                    cx.notify();
                })
                .ok();
        })
    }
}

#[cfg(test)]
impl gpui::Render for ProjectSearch {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
        gpui::Empty
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use gpui::{TestAppContext, VisualTestContext};

    use super::*;

    fn project_with(file: &str) -> tempfile::TempDir {
        let folder = tempfile::tempdir().expect("a temp folder");
        fs::write(folder.path().join(file), "").expect("a file");
        folder
    }

    fn found(search: &Entity<ProjectSearch>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.executor().advance_clock(PAUSE_IN_TYPING);
        cx.run_until_parked();
        search.read_with(cx, |search, _| match search.state() {
            SearchState::Found(results) => results.files.iter().map(ToString::to_string).collect(),
            SearchState::Idle => panic!("nothing was searched"),
            SearchState::Searching { .. } => panic!("the search has not ended"),
        })
    }

    #[gpui::test]
    fn the_same_words_are_searched_in_the_project_you_switch_to(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (first, second) = (project_with("sidebar.rs"), project_with("sidebar.css"));
        let (search, cx) = cx.add_window_view(|window, cx| {
            gpui_base::init(cx);
            ProjectSearch::new(first.path(), window, cx)
        });
        let switch = |folder: &Path, cx: &mut VisualTestContext| {
            search.update(cx, |search, cx| search.set_folder(folder.to_path_buf(), cx));
        };
        search.update_in(cx, |search, window, cx| {
            let input = search.input().clone();
            input.update(cx, |input, cx| input.set_value("sidebar", window, cx));
            search.run(cx);
        });
        assert_eq!(found(&search, cx), ["sidebar.rs"]);
        switch(second.path(), cx);
        assert_eq!(found(&search, cx), ["sidebar.css"]);
    }
}
