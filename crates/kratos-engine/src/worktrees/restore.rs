use std::path::Path;

use kratos_protocol::{Ownership, Place, WorktreeId};
use kratos_store::{StoreError, WorktreeReservation};

use super::git::CHECKOUT;
use super::{PlaceError, Worktrees, ignore_everything_in, lock_as_kratos_worktree};
use crate::store_thread::StoreThread;

impl Worktrees {
    pub(crate) async fn wait_for_removal(&self, place: &Place) {
        if let Place::Worktree(worktree) = place {
            let _removed = self.lock_removal(&worktree.id).await;
        }
    }

    pub(crate) async fn bring_back(
        &self,
        store: &StoreThread,
        project: &Path,
        place: &Place,
    ) -> Result<(), PlaceError> {
        let Place::Worktree(worktree) = place else {
            return Ok(());
        };
        if worktree.ownership != Ownership::CreatedByKratos {
            return Ok(());
        }
        let _one_at_a_time = self.lock_removal(&worktree.id).await;
        let Some(removed) = take_back(store, &worktree.id).await? else {
            return Ok(());
        };
        let made = self.make_again(project, &removed, &worktree.id).await;
        if made.is_err() {
            let id = worktree.id.clone();
            store
                .call(move |store| store.close_replaced_worktree(&id))
                .await?;
        }
        made
    }

    async fn make_again(
        &self,
        project: &Path,
        removed: &WorktreeReservation,
        id: &WorktreeId,
    ) -> Result<(), PlaceError> {
        let _repository = self.lock_repo(Path::new(&removed.repository)).await;
        let path = Path::new(&removed.path);
        if let Some(folder) = path.parent() {
            ignore_everything_in(folder).await?;
        }
        let add = ["worktree", "add", "--", &removed.path, &removed.branch];
        self.git.run(project, &add, CHECKOUT).await?;
        lock_as_kratos_worktree(path, id).await
    }
}

async fn take_back(
    store: &StoreThread,
    id: &WorktreeId,
) -> Result<Option<WorktreeReservation>, StoreError> {
    let id = id.clone();
    store
        .call(move |store| {
            let removed = store.removed_worktree(&id)?;
            Ok(if store.take_removed_worktree_back(&id)? {
                removed
            } else {
                None
            })
        })
        .await
}
