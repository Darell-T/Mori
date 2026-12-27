use gpui::{SharedString, Task};

pub(crate) enum Reading<T> {
    Loading,
    Failed(SharedString),
    Read(T),
}

#[derive(Default)]
pub(crate) enum Refresh {
    #[default]
    Idle,
    Running {
        _task: Task<()>,
    },
}
