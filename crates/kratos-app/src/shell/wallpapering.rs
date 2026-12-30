use std::sync::Arc;

use gpui::{AppContext as _, Context, RenderImage};

use super::Shell;

impl Shell {
    pub(super) fn make_wallpaper(&mut self, cx: &mut Context<Self>) {
        let Some(job) = self.wallpaper.next_job() else {
            return;
        };
        let (key, wait, wanted) = (job.key(), job.wait(), Arc::new(()));
        let still_wanted = Arc::downgrade(&wanted);
        let task = cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(wait).await;
            let made = cx
                .background_spawn(async move { job.run(&still_wanted) })
                .await;
            shell
                .update(cx, |shell, cx| {
                    let replaced = shell.wallpaper.made(key, made);
                    Self::drop_pictures(replaced, cx);
                    cx.notify();
                })
                .ok();
        });
        self.wallpaper.making(key, wanted, task);
    }

    pub(super) fn remove_wallpaper(&mut self, cx: &mut Context<Self>) {
        let removed = self.wallpaper.clear();
        Self::drop_pictures(removed, cx);
    }

    pub(super) fn drop_pictures(pictures: Vec<Arc<RenderImage>>, cx: &mut Context<Self>) {
        cx.defer(move |cx| {
            for picture in pictures {
                cx.drop_image(picture, None);
            }
        });
    }
}
