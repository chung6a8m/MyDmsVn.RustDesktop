use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::drafts::{Draft, DraftBody, DraftId, DraftLine, LineId, Scope, StoredDraft};
use crate::receipt::ReceiptDraft;
use crate::sales::SalesDraft;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkspaceId(Uuid);

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(transparent)]
pub struct TabId(u64);

impl TabId {
    pub fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Context {
    workspace: WorkspaceId,
    generation: u64,
    scope: Scope,
}

impl Context {
    pub fn scope(&self) -> &Scope {
        &self.scope
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Task {
    pub context: Context,
    sequence: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LineQuery {
    context: Context,
    tab: TabId,
    draft: DraftId,
    line: LineId,
    generation: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Failure {
    Busy,
    Unavailable,
    Storage,
    RevisionConflict,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Status {
    Ready,
    Working,
    Failed(Failure),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Effect {
    Restore(Task),
    Save {
        task: Task,
        tab: TabId,
        draft: Draft,
        expected_revision: u64,
    },
    Delete {
        task: Task,
        draft: DraftId,
        expected_revision: u64,
    },
}

impl Effect {
    pub fn task(&self) -> &Task {
        match self {
            Self::Restore(task) | Self::Save { task, .. } | Self::Delete { task, .. } => task,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Outcome {
    Restored(Vec<StoredDraft>),
    Saved(u64),
    Deleted,
}

pub enum Message {
    Session(Option<Scope>),
    Restore,
    CloseTab(TabId),
    EditLines(TabId, Vec<DraftLine>),
    EditReceipt(TabId, Box<ReceiptDraft>),
    EditSales(TabId, Box<SalesDraft>),
    Save(TabId),
    Delete(DraftId),
    Completed(Task, Result<Outcome, Failure>),
    ConnectivityChanged(bool),
}

struct DraftState {
    draft: Draft,
    revision: u64,
    edit_generation: u64,
    saved_generation: Option<u64>,
    saved_document: Option<DraftBody>,
    queries: HashMap<LineId, u64>,
    status: Status,
    pending: Option<(Task, Pending)>,
}

enum Pending {
    Save {
        generation: u64,
        document: Option<DraftBody>,
    },
    Delete,
}

impl DraftState {
    fn new(draft: Draft, revision: u64) -> Self {
        let saved_document = (revision > 0)
            .then(|| document_snapshot(&draft.body))
            .flatten();
        Self {
            draft,
            revision,
            edit_generation: 0,
            saved_generation: (revision > 0).then_some(0),
            saved_document,
            queries: HashMap::new(),
            status: Status::Ready,
            pending: None,
        }
    }
}

#[derive(Clone, Copy)]
enum DocumentFamily {
    Receipt,
    Sales,
}

impl DocumentFamily {
    fn contains(self, body: &DraftBody) -> bool {
        matches!(
            (self, body),
            (Self::Receipt, DraftBody::Receipt(_)) | (Self::Sales, DraftBody::Sales(_))
        )
    }
}

fn document_snapshot(body: &DraftBody) -> Option<DraftBody> {
    match body {
        DraftBody::Receipt(_) | DraftBody::Sales(_) => Some(body.clone()),
        DraftBody::ReceiptSample(_) => None,
    }
}

fn same_local_content(first: &DraftBody, second: &DraftBody) -> bool {
    match (first, second) {
        (DraftBody::Receipt(first), DraftBody::Receipt(second)) => first.same_local_content(second),
        (DraftBody::Sales(first), DraftBody::Sales(second)) => first.same_local_content(second),
        _ => false,
    }
}

pub struct Workspace {
    id: WorkspaceId,
    generation: u64,
    scope: Option<Scope>,
    sequence: u64,
    tabs: HashMap<TabId, Option<DraftId>>,
    allocated_tabs: HashSet<TabId>,
    drafts: BTreeMap<DraftId, DraftState>,
    restore_task: Option<Task>,
    restore_status: Status,
    restored: bool,
    online: bool,
}

impl Default for Workspace {
    fn default() -> Self {
        Self {
            id: WorkspaceId(Uuid::new_v4()),
            generation: 0,
            scope: None,
            sequence: 0,
            tabs: HashMap::new(),
            allocated_tabs: HashSet::new(),
            drafts: BTreeMap::new(),
            restore_task: None,
            restore_status: Status::Ready,
            restored: false,
            online: false,
        }
    }
}

impl Workspace {
    pub fn view_generation(&self) -> u64 {
        self.generation
    }

    pub fn context(&self) -> Option<Context> {
        Some(Context {
            workspace: self.id,
            generation: self.generation,
            scope: self.scope.clone()?,
        })
    }

    pub fn open_tab(&mut self, draft: Option<DraftId>) -> Option<TabId> {
        loop {
            self.sequence += 1;
            let tab = TabId(self.sequence);
            if !self.allocated_tabs.contains(&tab) {
                return self.restore_tab(tab, draft).then_some(tab);
            }
        }
    }

    pub fn restore_tab(&mut self, tab: TabId, draft: Option<DraftId>) -> bool {
        if tab.0 == 0 || tab.0 > u64::MAX / 2 || self.allocated_tabs.contains(&tab) {
            return false;
        }
        if let Some(draft) = draft
            && (!self.drafts.contains_key(&draft)
                || self.tab_for_draft(draft).is_some()
                || self.is_deleting(draft))
        {
            return false;
        }
        self.allocated_tabs.insert(tab);
        self.tabs.insert(tab, draft);
        true
    }

    pub fn new_receipt(&mut self) -> (TabId, DraftId) {
        self.insert_new_draft(Draft::receipt_sample())
    }

    pub fn new_receipt_document(&mut self) -> (TabId, DraftId) {
        self.insert_new_draft(Draft::receipt())
    }

    pub fn new_sales_document(&mut self) -> (TabId, DraftId) {
        self.insert_new_draft(Draft::sales())
    }

    fn insert_new_draft(&mut self, draft: Draft) -> (TabId, DraftId) {
        let id = draft.id;
        self.drafts.insert(id, DraftState::new(draft, 0));
        let tab = self.open_tab(Some(id)).expect("fresh draft");
        (tab, id)
    }

    pub fn receipt_by_tab(&self, tab: TabId) -> Option<(DraftId, &ReceiptDraft)> {
        let id = self.tabs.get(&tab).copied().flatten()?;
        let DraftBody::Receipt(receipt) = &self.drafts.get(&id)?.draft.body else {
            return None;
        };
        Some((id, receipt))
    }

    pub fn sales_by_tab(&self, tab: TabId) -> Option<(DraftId, &SalesDraft)> {
        let id = self.tabs.get(&tab).copied().flatten()?;
        let DraftBody::Sales(sales) = &self.drafts.get(&id)?.draft.body else {
            return None;
        };
        Some((id, sales))
    }

    pub fn upgrade_receipt_for_tab(&mut self, tab: TabId) -> bool {
        let Some(id) = self.tabs.get(&tab).copied().flatten() else {
            return false;
        };
        let state = self.drafts.get_mut(&id).expect("linked draft");
        let DraftBody::ReceiptSample(lines) = &state.draft.body else {
            return false;
        };
        let Some(receipt) = ReceiptDraft::from_sample(lines) else {
            return false;
        };
        state.draft.body = DraftBody::Receipt(Box::new(receipt));
        state.edit_generation += 1;
        state.queries.clear();
        true
    }

    /// Adopt validated settlement metadata from SQLite without replacing any
    /// text edited since the durable snapshot was read.
    pub fn apply_receipt_baseline(&mut self, context: &Context, stored: StoredDraft) -> bool {
        self.apply_document_baseline(context, stored, DocumentFamily::Receipt)
    }

    pub fn apply_sales_baseline(&mut self, context: &Context, stored: StoredDraft) -> bool {
        self.apply_document_baseline(context, stored, DocumentFamily::Sales)
    }

    fn apply_document_baseline(
        &mut self,
        context: &Context,
        stored: StoredDraft,
        family: DocumentFamily,
    ) -> bool {
        if self.context().as_ref() != Some(context) || !stored.draft.is_valid() {
            return false;
        }
        let Some(state) = self.drafts.get_mut(&stored.draft.id) else {
            return false;
        };
        let current = &mut state.draft.body;
        let durable = &stored.draft.body;
        if stored.revision <= state.revision
            || !family.contains(current)
            || !family.contains(durable)
        {
            return false;
        }
        let changed = match (&*current, durable) {
            (DraftBody::Receipt(current), DraftBody::Receipt(durable)) => {
                durable.last_settled().is_some()
                    && (current.baseline() != durable.baseline()
                        || current.last_settled() != durable.last_settled())
            }
            (DraftBody::Sales(current), DraftBody::Sales(durable)) => {
                durable.last_settled().is_some() && !current.same_durable_state(durable)
            }
            _ => false,
        };
        if !changed {
            return false;
        }
        let pending_document = match &state.pending {
            Some((_, Pending::Save { document, .. })) if stored.revision - state.revision > 1 => {
                document.as_ref()
            }
            _ => None,
        };
        let local_content = same_local_content(current, durable)
            || state
                .saved_document
                .as_ref()
                .is_some_and(|saved| same_local_content(saved, durable))
            || pending_document.is_some_and(|saved| same_local_content(saved, durable));
        if !local_content {
            if state.pending.is_none() {
                state.status = Status::Failed(Failure::RevisionConflict);
            }
            return false;
        }
        match (&mut *current, durable) {
            (DraftBody::Receipt(current), DraftBody::Receipt(durable)) => {
                current.use_durable_state(durable)
            }
            (DraftBody::Sales(current), DraftBody::Sales(durable)) => {
                current.use_durable_state(durable)
            }
            _ => unreachable!("validated document family"),
        }
        state.revision = stored.revision;
        state.saved_generation =
            same_local_content(current, durable).then_some(state.edit_generation);
        state.saved_document = document_snapshot(durable);
        // An earlier local CAS either preceded this durable revision or could
        // no longer write. Its late reply must not overwrite this adoption.
        state.pending = None;
        state.status = Status::Ready;
        true
    }

    /// Apply an explicit SQLite reread only to an unchanged, clean editor.
    pub fn reload_receipt(&mut self, context: &Context, stored: StoredDraft) -> bool {
        self.reload_document(context, stored, DocumentFamily::Receipt)
    }

    pub fn reload_sales(&mut self, context: &Context, stored: StoredDraft) -> bool {
        self.reload_document(context, stored, DocumentFamily::Sales)
    }

    fn reload_document(
        &mut self,
        context: &Context,
        stored: StoredDraft,
        family: DocumentFamily,
    ) -> bool {
        if self.context().as_ref() != Some(context) || !stored.draft.is_valid() {
            return false;
        }
        let Some(state) = self.drafts.get_mut(&stored.draft.id) else {
            return false;
        };
        if !family.contains(&stored.draft.body)
            || !family.contains(&state.draft.body)
            || state.pending.is_some()
            || state.saved_generation != Some(state.edit_generation)
            || stored.revision < state.revision
        {
            return false;
        }
        if stored.revision == state.revision {
            return state.draft == stored.draft;
        }
        state.saved_document = document_snapshot(&stored.draft.body);
        state.draft = stored.draft;
        state.revision = stored.revision;
        state.saved_generation = Some(state.edit_generation);
        state.queries.clear();
        state.status = Status::Ready;
        true
    }

    pub fn tab_for_draft(&self, draft: DraftId) -> Option<TabId> {
        self.tabs
            .iter()
            .find_map(|(tab, id)| (*id == Some(draft)).then_some(*tab))
    }

    pub fn draft(&self, id: DraftId) -> Option<&Draft> {
        self.drafts.get(&id).map(|state| &state.draft)
    }

    pub fn drafts(&self) -> impl Iterator<Item = &Draft> {
        self.drafts.values().map(|state| &state.draft)
    }

    pub fn draft_status(&self, id: DraftId) -> Option<&Status> {
        self.drafts.get(&id).map(|state| &state.status)
    }

    pub fn is_deleting(&self, id: DraftId) -> bool {
        self.drafts
            .get(&id)
            .is_some_and(|state| matches!(state.pending.as_ref(), Some((_, Pending::Delete))))
    }

    pub fn revision(&self, id: DraftId) -> Option<u64> {
        self.drafts.get(&id).map(|state| state.revision)
    }

    pub fn is_dirty(&self, id: DraftId) -> bool {
        self.drafts
            .get(&id)
            .is_some_and(|state| state.saved_generation != Some(state.edit_generation))
    }

    pub fn has_pending_draft_write(&self) -> bool {
        self.drafts.values().any(|state| state.pending.is_some())
    }

    pub fn has_failed_draft_write(&self) -> bool {
        self.drafts
            .values()
            .any(|state| matches!(state.status, Status::Failed(_)))
    }

    pub fn restore_status(&self) -> &Status {
        &self.restore_status
    }

    pub fn is_restored(&self) -> bool {
        self.restored
    }

    pub fn online(&self) -> bool {
        self.online
    }

    /// Start (or supersede) a read-only lookup for one stable line in an open editor.
    pub fn begin_line_query(&mut self, tab: TabId, line: LineId) -> Option<LineQuery> {
        let context = self.context()?;
        let draft = self.tabs.get(&tab).copied().flatten()?;
        let state = self.drafts.get_mut(&draft)?;
        let has_line = match &state.draft.body {
            DraftBody::ReceiptSample(lines) => lines.iter().any(|row| row.id == line),
            DraftBody::Receipt(receipt) => receipt.lines.iter().any(|row| row.id == line),
            DraftBody::Sales(sales) => sales.lines.iter().any(|row| row.id == line),
        };
        if !has_line {
            return None;
        }
        self.sequence += 1;
        state.queries.insert(line, self.sequence);
        Some(LineQuery {
            context,
            tab,
            draft,
            line,
            generation: self.sequence,
        })
    }

    /// Resolve the target only while its original owner, editor and line generation are current.
    pub fn accept_line_query(&mut self, query: &LineQuery) -> Option<LineId> {
        if self.context().as_ref() != Some(&query.context)
            || self.tabs.get(&query.tab) != Some(&Some(query.draft))
        {
            return None;
        }
        let state = self.drafts.get_mut(&query.draft)?;
        if state.queries.get(&query.line) != Some(&query.generation) {
            return None;
        }
        state.queries.remove(&query.line);
        Some(query.line)
    }

    pub fn update(&mut self, message: Message) -> Option<Effect> {
        match message {
            Message::Session(scope) => {
                self.generation += 1;
                self.scope = scope;
                self.tabs.clear();
                self.allocated_tabs.clear();
                self.drafts.clear();
                self.restore_task = None;
                self.restore_status = Status::Ready;
                self.restored = false;
                self.online = false;
                self.start_restore()
            }
            Message::Restore => self.start_restore(),
            Message::CloseTab(tab) => {
                self.tabs.remove(&tab);
                None
            }
            Message::EditLines(tab, lines) => {
                self.edit_lines(tab, lines);
                None
            }
            Message::EditReceipt(tab, receipt) => {
                self.edit_receipt(tab, receipt);
                None
            }
            Message::EditSales(tab, sales) => {
                self.edit_sales(tab, sales);
                None
            }
            Message::Save(tab) => self.start_save(tab),
            Message::Delete(draft) => self.start_delete(draft),
            Message::Completed(task, result) => {
                self.complete(task, result);
                None
            }
            Message::ConnectivityChanged(online) => {
                self.online = online;
                None
            }
        }
    }

    fn next_task(&mut self) -> Option<Task> {
        let context = self.context()?;
        self.sequence += 1;
        Some(Task {
            context,
            sequence: self.sequence,
        })
    }

    fn start_restore(&mut self) -> Option<Effect> {
        if self.restore_task.is_some() || self.restored {
            return None;
        }
        let task = self.next_task()?;
        self.restore_task = Some(task.clone());
        self.restore_status = Status::Working;
        Some(Effect::Restore(task))
    }

    fn edit_lines(&mut self, tab: TabId, lines: Vec<DraftLine>) {
        let Some(id) = self.tabs.get(&tab).copied().flatten() else {
            return;
        };
        let state = self.drafts.get_mut(&id).expect("linked draft");
        let DraftBody::ReceiptSample(previous) = &state.draft.body else {
            return;
        };
        if *previous == lines {
            return;
        }
        let edited = Draft {
            id,
            body: DraftBody::ReceiptSample(lines),
        };
        if !edited.is_valid() {
            return;
        }
        let DraftBody::ReceiptSample(lines) = &edited.body else {
            unreachable!();
        };
        state.queries.retain(|id, _| {
            previous.iter().find(|line| line.id == *id) == lines.iter().find(|line| line.id == *id)
        });
        state.edit_generation += 1;
        state.draft = edited;
    }

    fn edit_receipt(&mut self, tab: TabId, mut receipt: Box<ReceiptDraft>) {
        let Some(id) = self.tabs.get(&tab).copied().flatten() else {
            return;
        };
        let state = self.drafts.get_mut(&id).expect("linked draft");
        let DraftBody::Receipt(previous) = &state.draft.body else {
            return;
        };
        receipt.use_durable_state(previous);
        if !receipt.is_valid_for_storage() || previous == &receipt {
            return;
        }
        state.queries.retain(|id, _| {
            previous.lines.iter().find(|line| line.id == *id)
                == receipt.lines.iter().find(|line| line.id == *id)
        });
        state.edit_generation += 1;
        state.draft.body = DraftBody::Receipt(receipt);
    }

    fn edit_sales(&mut self, tab: TabId, mut sales: Box<SalesDraft>) {
        let Some(id) = self.tabs.get(&tab).copied().flatten() else {
            return;
        };
        let state = self.drafts.get_mut(&id).expect("linked draft");
        let DraftBody::Sales(previous) = &state.draft.body else {
            return;
        };
        sales.use_durable_state(previous);
        if !sales.is_valid_for_storage() || previous == &sales {
            return;
        }
        state.queries.retain(|id, _| {
            previous.lines.iter().find(|line| line.id == *id)
                == sales.lines.iter().find(|line| line.id == *id)
        });
        state.edit_generation += 1;
        state.draft.body = DraftBody::Sales(sales);
    }

    fn start_save(&mut self, tab: TabId) -> Option<Effect> {
        let id = self.tabs.get(&tab).copied().flatten()?;
        let task = self.next_task()?;
        let state = self.drafts.get_mut(&id)?;
        if state.pending.is_some() || state.saved_generation == Some(state.edit_generation) {
            return None;
        }
        let document = document_snapshot(&state.draft.body);
        state.pending = Some((
            task.clone(),
            Pending::Save {
                generation: state.edit_generation,
                document,
            },
        ));
        state.status = Status::Working;
        Some(Effect::Save {
            task,
            tab,
            draft: state.draft.clone(),
            expected_revision: state.revision,
        })
    }

    fn start_delete(&mut self, draft: DraftId) -> Option<Effect> {
        if self.tab_for_draft(draft).is_some() {
            return None;
        }
        if self.drafts.get(&draft)?.pending.is_some() || self.scope.is_none() {
            return None;
        }
        if self.drafts.get(&draft)?.revision == 0 {
            self.drafts.remove(&draft);
            return None;
        }
        let task = self.next_task()?;
        let state = self.drafts.get_mut(&draft)?;
        state.pending = Some((task.clone(), Pending::Delete));
        state.status = Status::Working;
        Some(Effect::Delete {
            task,
            draft,
            expected_revision: state.revision,
        })
    }

    fn complete(&mut self, task: Task, result: Result<Outcome, Failure>) {
        if self.context().as_ref() != Some(&task.context) {
            return;
        }
        if self.restore_task.as_ref() == Some(&task) {
            self.restore_task = None;
            self.restore_status = match result {
                Ok(Outcome::Restored(drafts)) => {
                    for stored in drafts {
                        self.drafts
                            .entry(stored.draft.id)
                            .or_insert_with(|| DraftState::new(stored.draft, stored.revision));
                    }
                    self.restored = true;
                    Status::Ready
                }
                Err(failure) => Status::Failed(failure),
                _ => Status::Failed(Failure::Storage),
            };
            return;
        }
        let mut deleted = None;
        for (id, state) in &mut self.drafts {
            if !state
                .pending
                .as_ref()
                .is_some_and(|(pending, _)| *pending == task)
            {
                continue;
            }
            let (_, pending) = state.pending.take().expect("matching task");
            state.status = match (pending, result) {
                (
                    Pending::Save {
                        generation,
                        document,
                    },
                    Ok(Outcome::Saved(revision)),
                ) if state.revision.checked_add(1) == Some(revision) => {
                    state.revision = revision;
                    state.saved_generation = Some(generation);
                    state.saved_document = document;
                    Status::Ready
                }
                (Pending::Delete, Ok(Outcome::Deleted)) => {
                    deleted = Some(*id);
                    Status::Ready
                }
                (_, Err(failure)) => Status::Failed(failure),
                _ => Status::Failed(Failure::Storage),
            };
            break;
        }
        if let Some(id) = deleted {
            self.drafts.remove(&id);
        }
    }
}
