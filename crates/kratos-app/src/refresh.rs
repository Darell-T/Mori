use gpui::Task;

#[derive(Default)]
pub(crate) enum Refresh {
    #[default]
    Idle,
    Running {
        _task: Task<()>,
    },
}
