use std::{path::PathBuf, time::Duration};

use gpui::{AppContext as _, Context, Window};

use super::{Overlay, Shell};
use crate::{
    picture,
    viewer::{Copying, Pictures, Shown, Viewer, ViewerAction, clipboard_picture},
};

const COPIED_FOR: Duration = Duration::from_millis(1600);

impl Shell {
    pub(super) fn see_pictures(
        &mut self,
        pictures: Pictures,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let shown = Self::load_picture(&pictures, cx);
        self.overlay = Overlay::Pictures(Viewer {
            pictures,
            shown,
            copying: Copying::Offered,
            focus,
        });
        cx.notify();
    }

    fn load_picture(pictures: &Pictures, cx: &Context<Self>) -> Shown {
        let file = pictures.current();
        let path = PathBuf::from(file.as_ref());
        let svgs = cx.svg_renderer();
        let read = cx.background_spawn(async move { picture::whole(&path, &svgs) });
        Shown::Loading {
            _reading: cx.spawn(async move |shell, cx| {
                let read = read.await;
                shell
                    .update(cx, |shell, cx| {
                        if let Overlay::Pictures(viewer) = &mut shell.overlay {
                            viewer.shown = read.map_or(Shown::Unreadable, Shown::Picture);
                            cx.notify();
                        }
                    })
                    .ok();
            }),
        }
    }

    pub(super) fn close_pictures(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Overlay::Pictures(viewer) = &mut self.overlay {
            let shown = std::mem::replace(&mut viewer.shown, Shown::Unreadable);
            self.overlay = Overlay::None;
            Self::let_go(shown, window, cx);
            self.focus_typing(window, cx);
            cx.notify();
        }
    }

    fn let_go(shown: Shown, window: &mut Window, cx: &mut Context<Self>) {
        if let Shown::Picture(seen) = shown {
            cx.drop_image(seen.image, Some(window));
        }
    }

    pub(super) fn handle_viewer_action(
        &mut self,
        action: ViewerAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            ViewerAction::Close => self.close_pictures(window, cx),
            ViewerAction::Copy => self.copy_picture(cx),
            ViewerAction::Next | ViewerAction::Previous => {
                let Overlay::Pictures(viewer) = &mut self.overlay else {
                    return;
                };
                let Some(pictures) = viewer.pictures.step(action) else {
                    return;
                };
                let next = Self::load_picture(&pictures, cx);
                viewer.pictures = pictures;
                viewer.copying = Copying::Offered;
                Self::let_go(std::mem::replace(&mut viewer.shown, next), window, cx);
                cx.notify();
            }
        }
    }

    fn copy_picture(&self, cx: &mut Context<Self>) {
        let Overlay::Pictures(viewer) = &self.overlay else {
            return;
        };
        let file = viewer.pictures.current();
        let path = PathBuf::from(file.as_ref());
        let svgs = cx.svg_renderer();
        let read = cx.background_spawn(async move { clipboard_picture(&path, &svgs) });
        cx.spawn(async move |shell, cx| {
            let copied = read.await;
            shell
                .update(cx, |shell, cx| {
                    let copying = if copied.is_some() {
                        Copying::Copied
                    } else {
                        Copying::Failed
                    };
                    if let Some(item) = copied {
                        cx.write_to_clipboard(item);
                    }
                    shell.say_copied(&file, copying, cx);
                })
                .ok();
            cx.background_executor().timer(COPIED_FOR).await;
            shell
                .update(cx, |shell, cx| {
                    shell.say_copied(&file, Copying::Offered, cx);
                })
                .ok();
        })
        .detach();
    }

    fn say_copied(&mut self, file: &str, copying: Copying, cx: &mut Context<Self>) {
        if let Overlay::Pictures(viewer) = &mut self.overlay
            && viewer.pictures.current() == file
        {
            viewer.copying = copying;
            cx.notify();
        }
    }

    pub(super) fn handle_viewer_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let action = match key {
            "left" => ViewerAction::Previous,
            "right" => ViewerAction::Next,
            "escape" => ViewerAction::Close,
            _ => return false,
        };
        self.handle_viewer_action(action, window, cx);
        true
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use gpui::{Entity, Modifiers, SharedString, TestAppContext, VisualTestContext, point, px};

    use super::*;
    use crate::{
        shell::long_thread::{open_threads, settle},
        threads::{Entry, ProjectPlace, WorkspaceTarget},
    };

    fn save(folder: &Path, name: &str) -> SharedString {
        let path = folder.join(name);
        image::RgbaImage::new(60, 40).save(&path).unwrap();
        path.to_string_lossy().into_owned().into()
    }

    fn send(shell: &Entity<Shell>, files: Vec<SharedString>, cx: &mut VisualTestContext) {
        shell.update(cx, |shell, cx| {
            let thread = shell.current_mut().expect("a chat is open");
            thread.entries.push(Entry::You {
                text: "Look at these".into(),
                files,
            });
            thread.transcript.scroll_to_bottom();
            cx.notify();
        });
        settle(cx);
        settle(cx);
    }

    fn viewing(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<String> {
        shell.read_with(cx, |shell, _| match &shell.overlay {
            Overlay::Pictures(viewer) => {
                Some(crate::attached::label(&viewer.pictures.current()).to_string())
            }
            _ => None,
        })
    }

    fn click(name: &'static str, cx: &mut VisualTestContext) {
        let place = cx.debug_bounds(name).expect("it is drawn");
        cx.simulate_click(place.center(), Modifiers::none());
        settle(cx);
    }

    #[gpui::test]
    fn a_sent_picture_opens_bigger_and_the_arrow_keys_step(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let files = vec![
            save(folder.path(), "one.png"),
            save(folder.path(), "two.png"),
        ];
        let (shell, cx) = open_threads(cx, [2]);
        send(&shell, files, cx);
        click("sent-picture-0", cx);
        assert_eq!(viewing(&shell, cx).as_deref(), Some("one.png"));
        let shown = cx.debug_bounds("bigger-picture").expect("it is loaded");
        assert_eq!(shown.size.width, px(60.));

        cx.simulate_keystrokes("left");
        assert_eq!(viewing(&shell, cx).as_deref(), Some("one.png"));
        cx.simulate_keystrokes("right");
        settle(cx);
        assert_eq!(viewing(&shell, cx).as_deref(), Some("two.png"));
        click("copy-picture", cx);
        let copied = cx.read_from_clipboard().expect("something was copied");
        assert!(matches!(copied.entries(), [gpui::ClipboardEntry::Image(_)]));

        cx.simulate_keystrokes("escape");
        settle(cx);
        assert_eq!(viewing(&shell, cx), None);
        cx.simulate_input("typed");
        let typed = shell.read_with(cx, |shell, cx| shell.reply.read(cx).value());
        assert_eq!(typed, "typed");
    }

    #[gpui::test]
    fn a_click_beside_the_picture_closes_it_and_one_on_it_does_not(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let file = save(folder.path(), "one.png");
        let (shell, cx) = open_threads(cx, [2]);
        shell.update(cx, |shell, cx| {
            shell.attached_files_mut().push(file);
            cx.notify();
        });
        settle(cx);
        click("see-attachment-0", cx);
        click("bigger-picture", cx);
        assert_eq!(viewing(&shell, cx).as_deref(), Some("one.png"));
        cx.simulate_click(point(px(300.), px(500.)), Modifiers::none());
        settle(cx);
        assert_eq!(viewing(&shell, cx), None);
    }

    #[gpui::test]
    fn a_picture_that_is_gone_says_so(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let file = save(folder.path(), "one.png");
        std::fs::remove_file(file.as_ref()).unwrap();
        let (shell, cx) = open_threads(cx, [2]);
        send(&shell, vec![file], cx);
        click("sent-picture-0", cx);
        assert!(shell.read_with(cx, |shell, _| matches!(
            &shell.overlay,
            Overlay::Pictures(viewer) if matches!(viewer.shown, Shown::Unreadable)
        )));
        assert!(cx.debug_bounds("copy-picture").is_none());
        cx.simulate_keystrokes("secondary-k");
        settle(cx);
        assert_eq!(viewing(&shell, cx), None, "search takes its place");
    }

    #[gpui::test]
    fn a_picture_in_a_reply_opens_bigger(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        save(folder.path(), "chart.png");
        let svg = r#"<svg width="60" height="40"><rect width="9" height="9"/></svg>"#;
        std::fs::write(folder.path().join("plan.svg"), svg).unwrap();
        let (shell, cx) = open_threads(cx, [2]);
        for name in ["chart.png", "plan.svg"] {
            shell.update(cx, |shell, cx| {
                let mut turn = crate::agent::Turn::live();
                turn.live.parts = vec![crate::live::Part::Reply {
                    id: name.into(),
                    text: format!("Here it is:\n\n![The chart]({name})"),
                }];
                turn.live.end = Some(crate::live::End::Done);
                let thread = shell.current_mut().expect("a chat is open");
                thread.workspace = WorkspaceTarget::Project {
                    name: "Charts".into(),
                    folder: folder.path().to_path_buf(),
                    place: ProjectPlace::LocalCheckout,
                };
                thread.entries.truncate(2);
                thread.entries.push(Entry::Agent(turn));
                thread.transcript.scroll_to_bottom();
                cx.notify();
            });
            for _ in 0..3 {
                settle(cx);
            }
            click("reply-picture", cx);
            assert_eq!(viewing(&shell, cx).as_deref(), Some(name));
            assert!(cx.debug_bounds("bigger-picture").is_some(), "{name}");
            click("copy-picture", cx);
            let copied = cx.read_from_clipboard().expect("something was copied");
            assert!(matches!(
                copied.entries(),
                [gpui::ClipboardEntry::Image(image)] if image.format == gpui::ImageFormat::Png
            ));
            cx.simulate_keystrokes("escape");
            settle(cx);
        }
    }
}
