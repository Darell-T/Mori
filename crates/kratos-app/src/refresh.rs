use gpui::{SharedString, Task};

#[derive(Debug, PartialEq, Eq)]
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
