use crate::threads::{Thread, ThreadId, ThreadKind};

#[derive(Default)]
pub(crate) struct ThreadList {
    threads: Vec<Thread>,
    next_id: ThreadId,
}

impl ThreadList {
    pub(crate) fn new_id(&mut self) -> ThreadId {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub(crate) fn iter(&self) -> std::slice::Iter<'_, Thread> {
        self.threads.iter()
    }

    pub(crate) fn iter_mut(&mut self) -> std::slice::IterMut<'_, Thread> {
        self.threads.iter_mut()
    }

    pub(crate) fn len(&self) -> usize {
        self.threads.len()
    }

    pub(crate) fn split_at(&self, row: usize) -> (&[Thread], &[Thread]) {
        self.threads.split_at(row)
    }

    pub(crate) fn get(&self, id: ThreadId) -> Option<&Thread> {
        self.threads.iter().find(|thread| thread.id == id)
    }

    pub(crate) fn get_mut(&mut self, id: ThreadId) -> Option<&mut Thread> {
        self.threads.iter_mut().find(|thread| thread.id == id)
    }

    pub(crate) fn row_of(&self, id: ThreadId) -> Option<usize> {
        self.threads.iter().position(|thread| thread.id == id)
    }

    pub(crate) fn add_first(&mut self, thread: Thread) {
        self.threads.insert(0, thread);
    }

    pub(crate) fn add_last(&mut self, thread: Thread) {
        self.threads.push(thread);
    }

    pub(crate) fn put_back(&mut self, row: usize, thread: Thread) {
        self.threads.insert(row.min(self.threads.len()), thread);
    }

    pub(crate) fn move_last_to_front(&mut self, count: usize) {
        self.threads.rotate_right(count);
    }

    pub(crate) fn take(&mut self, id: ThreadId) -> Option<Thread> {
        self.row_of(id).map(|row| self.threads.remove(row))
    }

    pub(crate) fn parent_of(&self, id: ThreadId) -> Option<&Thread> {
        let parent = self.get(id)?.kind.parent()?;
        self.threads
            .iter()
            .find(|thread| thread.remote() == Some(parent))
    }

    pub(crate) fn side_chat_about(&self, id: ThreadId) -> Option<&Thread> {
        let parent = self.get(id)?.remote()?;
        self.threads
            .iter()
            .find(|thread| matches!(&thread.kind, ThreadKind::SideChatOf(of) if of == parent))
    }

    pub(crate) fn is_listed(&self, thread: &Thread) -> bool {
        !thread.kind.is_helper() && self.parent_of(thread.id).is_none()
    }

    pub(crate) fn listed(&self) -> impl Iterator<Item = &Thread> {
        self.threads.iter().filter(|thread| self.is_listed(thread))
    }
}

#[cfg(test)]
impl std::ops::Index<usize> for ThreadList {
    type Output = Thread;

    fn index(&self, row: usize) -> &Thread {
        &self.threads[row]
    }
}

#[cfg(test)]
impl std::ops::IndexMut<usize> for ThreadList {
    fn index_mut(&mut self, row: usize) -> &mut Thread {
        &mut self.threads[row]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::Provider;

    fn list(count: usize) -> ThreadList {
        let mut list = ThreadList::default();
        for _ in 0..count {
            let id = list.new_id();
            let model = Provider::Claude.default_model();
            list.add_last(Thread::new(id, "Fix the login".into(), model));
        }
        list
    }

    fn ids(list: &ThreadList) -> Vec<ThreadId> {
        list.iter().map(|thread| thread.id).collect()
    }

    #[test]
    fn an_id_is_never_used_twice() {
        let mut list = list(2);
        list.take(1);
        assert_eq!(list.new_id(), 2);
    }

    #[test]
    fn a_thread_put_back_returns_to_its_row() {
        let mut list = list(3);
        let taken = list.take(1).expect("the second thread");
        list.put_back(1, taken);
        assert_eq!(ids(&list), [0, 1, 2]);
    }

    #[test]
    fn a_thread_put_back_in_a_shorter_list_goes_last() {
        let mut list = list(3);
        let taken = list.take(2).expect("the last thread");
        list.take(0);
        list.put_back(2, taken);
        assert_eq!(ids(&list), [1, 2]);
    }
}
