pub mod drafts;
pub mod layout;
pub mod pending;

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use client_core::{
    recovery::Fence,
    workspace::{Context, Effect, Failure, Outcome, Task},
};
use directories::ProjectDirs;
use tokio::{
    runtime::{Handle, Runtime},
    sync::mpsc,
    task::JoinHandle,
};

use self::{drafts::DraftStore, layout::Layout, pending::PendingStore};
use crate::diagnostics::{self, Event};

pub(crate) const CAPACITY: usize = 16;

#[derive(Debug)]
pub enum Command {
    Draft(Effect),
    Layout(Context, Layout),
}

pub enum Reply {
    Draft(Task, Result<Outcome, Failure>),
    Restored(
        Task,
        Result<Outcome, Failure>,
        Result<Option<Layout>, Failure>,
    ),
    Layout(Context, Result<(), Failure>),
}

pub trait Runner {
    fn runtime_handle(&self) -> Option<Handle> {
        None
    }

    fn submit(&mut self, command: Command) -> Result<(), Failure>;
    fn poll(&mut self) -> Option<Reply>;
}

pub struct Worker {
    runtime: Option<Runtime>,
    job: Option<JoinHandle<()>>,
    commands: Option<mpsc::Sender<Command>>,
    replies: mpsc::Receiver<Reply>,
}

impl Worker {
    pub fn data_directory() -> io::Result<PathBuf> {
        let directories = ProjectDirs::from("", "", "MyDmsVn").ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "App data directory unavailable")
        })?;
        Ok(directories.data_local_dir().to_owned())
    }

    pub fn for_app(egui: egui::Context) -> io::Result<Self> {
        Self::start(Self::data_directory()?, move || {
            egui.request_repaint();
        })
    }

    pub fn runtime_handle(&self) -> Handle {
        self.runtime
            .as_ref()
            .expect("live runtime")
            .handle()
            .clone()
    }

    pub fn start(directory: PathBuf, repaint: impl Fn() + Send + 'static) -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let (commands, mut incoming) = mpsc::channel(CAPACITY);
        let (outgoing, replies) = mpsc::channel(CAPACITY);
        let job = runtime.spawn_blocking(move || {
            let mut store = None;
            while let Some(command) = incoming.blocking_recv() {
                let reply = execute(&directory, &mut store, command);
                if outgoing.blocking_send(reply).is_ok() {
                    repaint();
                }
            }
        });
        Ok(Self {
            runtime: Some(runtime),
            job: Some(job),
            commands: Some(commands),
            replies,
        })
    }
}

impl Runner for Worker {
    fn runtime_handle(&self) -> Option<Handle> {
        Some(Worker::runtime_handle(self))
    }

    fn submit(&mut self, command: Command) -> Result<(), Failure> {
        enqueue(self.commands.as_ref().expect("live worker"), command)
    }

    fn poll(&mut self) -> Option<Reply> {
        self.replies.try_recv().ok()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.commands.take();
        self.replies.close();
        if let (Some(runtime), Some(job)) = (self.runtime.take(), self.job.take()) {
            // Graceful exit drains admitted writes even when no UI polls the acknowledgements.
            let _ = runtime.block_on(job);
        }
    }
}

fn enqueue(sender: &mpsc::Sender<Command>, command: Command) -> Result<(), Failure> {
    sender.try_send(command).map_err(|error| match error {
        mpsc::error::TrySendError::Full(_) => Failure::Busy,
        mpsc::error::TrySendError::Closed(_) => Failure::Unavailable,
    })
}

fn execute(directory: &Path, store: &mut Option<DraftStore>, command: Command) -> Reply {
    match command {
        Command::Layout(context, value) => {
            let result = layout::save(&directory.join("layout"), context.scope(), value)
                .map_err(|_| Failure::Storage);
            Reply::Layout(context, result)
        }
        Command::Draft(effect) => {
            let task = effect.task().clone();
            let scope = task.context.scope();
            let result = open_store(directory, store).and_then(|store| {
                match &effect {
                    Effect::Restore(_) => store.restore(scope).map(Outcome::Restored),
                    Effect::Save {
                        draft,
                        expected_revision,
                        ..
                    } => store
                        .save(scope, draft, *expected_revision)
                        .map(Outcome::Saved),
                    Effect::Delete {
                        draft,
                        expected_revision,
                        ..
                    } => store
                        .delete_checked(scope, *draft, *expected_revision, || {
                            match PendingStore::open(&directory.join("pending.sqlite3"))
                                .and_then(|pending| pending.inspect(Some(scope)))
                            {
                                Ok(Fence::Clear | Fence::OtherOwner) => true,
                                Ok(Fence::Owned(record)) => record.draft_id() != Some(*draft),
                                Err(_) => false,
                            }
                        })
                        .map(|()| Outcome::Deleted),
                }
                .map_err(|error| match error {
                    drafts::Error::RevisionConflict => Failure::RevisionConflict,
                    _ => Failure::Storage,
                })
            });
            if matches!(result, Err(Failure::Storage)) {
                diagnostics::record_in(directory, Event::DraftStoreFailed);
            }
            if matches!(effect, Effect::Restore(_)) {
                let layout =
                    layout::load(&directory.join("layout"), scope).map_err(|_| Failure::Storage);
                Reply::Restored(task, result, layout)
            } else {
                Reply::Draft(task, result)
            }
        }
    }
}

fn open_store<'a>(
    directory: &Path,
    store: &'a mut Option<DraftStore>,
) -> Result<&'a mut DraftStore, Failure> {
    if store.is_none() {
        fs::create_dir_all(directory).map_err(|_| Failure::Storage)?;
        let opened =
            DraftStore::open(&directory.join("workspace.sqlite3")).map_err(|_| Failure::Storage)?;
        *store = Some(opened);
    }
    Ok(store.as_mut().expect("opened draft store"))
}

#[cfg(test)]
mod tests {
    use client_core::{
        drafts::{Draft, Scope},
        recovery::{OperationKind, PendingWrite, RecoveryProtocol},
        workspace::{Message, Workspace},
    };

    use super::*;

    #[test]
    fn bounded_queue_reports_full_and_closed_without_waiting() {
        let (tx, rx) = mpsc::channel(1);
        let mut workspace = Workspace::default();
        let scope = Scope::from_verified_context(
            "https://example.test",
            "11111111-2222-4333-8444-555555555555",
            1,
        )
        .unwrap();
        let effect = workspace.update(Message::Session(Some(scope))).unwrap();
        assert_eq!(enqueue(&tx, Command::Draft(effect.clone())), Ok(()));
        assert_eq!(
            enqueue(&tx, Command::Draft(effect.clone())),
            Err(Failure::Busy)
        );
        drop(rx);
        assert_eq!(
            enqueue(&tx, Command::Draft(effect)),
            Err(Failure::Unavailable)
        );
    }

    #[test]
    fn worker_preserves_the_draft_linked_to_an_unresolved_write() {
        let directory = tempfile::tempdir().unwrap();
        let scope = Scope::from_verified_context(
            "https://example.test",
            "11111111-2222-4333-8444-555555555555",
            1,
        )
        .unwrap();
        let linked = Draft::receipt();
        let other = Draft::receipt();
        let mut drafts = None;
        for draft in [&linked, &other] {
            open_store(directory.path(), &mut drafts)
                .unwrap()
                .save(&scope, draft, 0)
                .unwrap();
        }
        let prepared = PendingWrite::journaled(
            scope.clone(),
            RecoveryProtocol::Web5,
            OperationKind::ReceiptCreate,
            None,
            "a".repeat(64),
            Some(linked.id),
        )
        .unwrap();
        PendingStore::open(&directory.path().join("pending.sqlite3"))
            .unwrap()
            .reserve(prepared)
            .unwrap();
        let mut workspace = Workspace::default();
        let restore = workspace
            .update(Message::Session(Some(scope.clone())))
            .unwrap();
        let Reply::Restored(task, result, _) =
            execute(directory.path(), &mut drafts, Command::Draft(restore))
        else {
            panic!("expected restore reply");
        };
        workspace.update(Message::Completed(task, result));

        let delete = workspace.update(Message::Delete(linked.id)).unwrap();
        assert!(matches!(
            execute(directory.path(), &mut drafts, Command::Draft(delete)),
            Reply::Draft(_, Err(Failure::Storage))
        ));
        let delete = workspace.update(Message::Delete(other.id)).unwrap();
        assert!(matches!(
            execute(directory.path(), &mut drafts, Command::Draft(delete)),
            Reply::Draft(_, Ok(Outcome::Deleted))
        ));
        assert!(drafts.unwrap().get(&scope, linked.id).unwrap().is_some());
    }
}
