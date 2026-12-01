use client_core::{
    catalog::ReferenceCatalog,
    drafts::{DraftBody, DraftId, DraftLine, StoredDraft},
    workspace::{Message, Status, Workspace},
};
use egui::{Id, Ui, WidgetText};
use egui_dock::{
    DockArea, DockState, Node, NodeIndex, NodePath, Split, TabDestination, TabInsert, TabPath,
    TabViewer, Tree, tab_viewer::OnCloseResponse,
};
use serde::{Deserialize, Serialize};

use crate::{
    catalog_ui::CatalogUi,
    network_admission::FeatureNetwork,
    products_ui::ProductUi,
    receipt_ui::{ReceiptEditorInput, ReceiptExecutor, ReceiptUi, ReceiptWiring},
    sales_ui::{SalesEditorInput, SalesExecutor, SalesUi, SalesWiring},
    sample_entry::{self, SampleEntry},
    storage::layout::{Layout, Pane, TabDescriptor},
};

pub use client_core::workspace::TabId;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub enum Feature {
    Products,
    Warehouses,
    Customers,
    Receipt,
    Sales,
}

impl Feature {
    pub(crate) const ALL: [Self; 5] = [
        Self::Products,
        Self::Warehouses,
        Self::Customers,
        Self::Receipt,
        Self::Sales,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Products => "Danh mục hàng hóa",
            Self::Warehouses => "Danh mục kho",
            Self::Customers => "Danh mục khách hàng",
            Self::Receipt => "Phiếu nhập",
            Self::Sales => "Phiếu bán",
        }
    }
}

enum TabContent {
    Receipt {
        sample: SampleEntry,
        editor: Box<ReceiptUi>,
    },
    Products(Box<ProductUi>),
    Catalog(Box<CatalogUi>),
    Sales(Box<SalesUi>),
}

pub struct WorkspaceTab {
    id: TabId,
    feature: Feature,
    content: TabContent,
    draft: Option<DraftId>,
    session_generation: Option<u64>,
    control: Option<Id>,
}

impl WorkspaceTab {
    pub fn id(&self) -> TabId {
        self.id
    }

    pub fn feature(&self) -> Feature {
        self.feature
    }

    fn widget_id(&self) -> Id {
        match self.session_generation {
            Some(generation) => Id::unique(("workspace-tab", generation, self.id)),
            None => Id::unique(("workspace-tab", self.id)),
        }
    }

    pub fn draft_id(&self) -> Option<DraftId> {
        self.draft
    }

    fn from_descriptor(descriptor: TabDescriptor, session_generation: Option<u64>) -> Self {
        Self {
            id: descriptor.id,
            feature: descriptor.feature,
            draft: descriptor.draft,
            session_generation,
            content: match descriptor.feature {
                Feature::Receipt => TabContent::Receipt {
                    sample: SampleEntry::default(),
                    editor: Box::default(),
                },
                Feature::Products => TabContent::Products(Box::default()),
                Feature::Sales => TabContent::Sales(Box::default()),
                Feature::Warehouses => {
                    TabContent::Catalog(Box::new(CatalogUi::new(ReferenceCatalog::Warehouse)))
                }
                Feature::Customers => {
                    TabContent::Catalog(Box::new(CatalogUi::new(ReferenceCatalog::Customer)))
                }
            },
            control: None,
        }
    }

    fn descriptor(&self) -> TabDescriptor {
        TabDescriptor {
            id: self.id,
            feature: self.feature,
            draft: self.draft,
        }
    }

    fn lines<'a>(&self, workspace: &'a Workspace) -> Option<&'a [DraftLine]> {
        match &workspace.draft(self.draft?)?.body {
            DraftBody::ReceiptSample(lines) => Some(lines),
            DraftBody::Receipt(_) | DraftBody::Sales(_) => None,
        }
    }

    fn owns_focus(&self, workspace: &Workspace, focused: Id) -> bool {
        self.control == Some(focused)
            || matches!(&self.content, TabContent::Products(products) if products.owns_focus(focused))
            || matches!(&self.content, TabContent::Catalog(catalog) if catalog.owns_focus(focused))
            || matches!(&self.content, TabContent::Receipt { editor, .. } if editor.owns_focus(focused))
            || matches!(&self.content, TabContent::Sales(editor) if editor.owns_focus(focused))
            || self
                .lines(workspace)
                .is_some_and(|lines| sample_entry::owns_focus(self.widget_id(), lines, focused))
    }

    fn has_unsaved_catalog(&self) -> bool {
        match &self.content {
            TabContent::Products(products) => products.has_unsaved_changes(),
            TabContent::Catalog(catalog) => catalog.dirty(),
            _ => false,
        }
    }

    fn allow_close(&mut self) -> bool {
        match &mut self.content {
            TabContent::Products(products) => products.request_close(),
            TabContent::Catalog(catalog) => catalog.request_close(),
            _ => true,
        }
    }

    pub fn sample_confirmations(&self) -> usize {
        match &self.content {
            TabContent::Receipt { sample, .. } => sample.confirmations,
            TabContent::Products(_) | TabContent::Catalog(_) | TabContent::Sales(_) => 0,
        }
    }

    pub fn window_action_count(&self) -> usize {
        match &self.content {
            TabContent::Receipt { sample, .. } => sample.action_count,
            TabContent::Products(_) | TabContent::Catalog(_) | TabContent::Sales(_) => 0,
        }
    }
}

pub(crate) struct Dock {
    state: DockState<WorkspaceTab>,
    restore_focus: Option<TabId>,
    session_generation: Option<u64>,
}

impl Default for Dock {
    fn default() -> Self {
        Self {
            state: DockState::new(Vec::new()),
            restore_focus: None,
            session_generation: None,
        }
    }
}

impl Dock {
    pub(crate) fn for_session(generation: u64) -> Self {
        Self {
            session_generation: Some(generation),
            ..Self::default()
        }
    }

    pub(crate) fn open(
        &mut self,
        workspace: &mut Workspace,
        feature: Feature,
        native_receipts: bool,
        native_sales: bool,
    ) {
        let (id, draft) = match feature {
            Feature::Receipt => {
                let (tab, draft) = if native_receipts {
                    workspace.new_receipt_document()
                } else {
                    workspace.new_receipt()
                };
                (tab, Some(draft))
            }
            Feature::Sales if native_sales => {
                let (tab, draft) = workspace.new_sales_document();
                (tab, Some(draft))
            }
            _ => (workspace.open_tab(None).expect("new tab"), None),
        };
        self.push(TabDescriptor { id, feature, draft });
    }

    pub(crate) fn reopen(&mut self, workspace: &mut Workspace, draft: DraftId) {
        if let Some(id) = workspace.tab_for_draft(draft) {
            self.activate(id);
        } else if let Some(feature) = feature_of_draft(workspace, draft)
            && let Some(id) = workspace.open_tab(Some(draft))
        {
            self.push(TabDescriptor {
                id,
                feature,
                draft: Some(draft),
            });
        }
    }

    fn push(&mut self, descriptor: TabDescriptor) {
        self.state
            .push_to_focused_leaf(WorkspaceTab::from_descriptor(
                descriptor,
                self.session_generation,
            ));
        self.activate(descriptor.id);
    }

    pub(crate) fn tabs(&self) -> impl Iterator<Item = &WorkspaceTab> {
        self.state.iter_all_tabs().map(|(_, tab)| tab)
    }

    pub(crate) fn active_tab(&self) -> Option<&WorkspaceTab> {
        let leaf = self.state.leaf(self.state.focused_leaf()?).ok()?;
        leaf.tabs.get(leaf.active.0)
    }

    pub(crate) fn sync_keyboard_focus(&mut self, workspace: &Workspace, focused: Option<Id>) {
        let Some(focused) = focused else {
            return;
        };
        let owner = self.state.iter_all_tabs().find_map(|(path, tab)| {
            let leaf = self.state.leaf(path.node_path()).ok()?;
            (leaf.active == path.tab && tab.owns_focus(workspace, focused))
                .then_some(path.node_path())
        });
        if let Some(path) = owner {
            self.state.set_focused_node_and_surface(path);
        }
    }

    pub(crate) fn pane_count(&self) -> usize {
        self.state
            .main_surface()
            .iter()
            .filter(|node| node.tabs_count() > 0)
            .count()
    }

    pub(crate) fn can_split(&self) -> bool {
        self.state
            .focused_leaf()
            .and_then(|path| self.state.leaf(path).ok())
            .is_some_and(|leaf| leaf.tabs.len() > 1)
    }

    pub(crate) fn activate(&mut self, id: TabId) {
        if let Some(path) = self.path(id) {
            self.state
                .set_active_tab(path)
                .expect("path of an existing tab");
            self.state.set_focused_node_and_surface(path.node_path());
            self.restore_focus = Some(id);
        }
    }

    pub(crate) fn cycle(&mut self, backwards: bool) {
        let ids: Vec<_> = self.tabs().map(WorkspaceTab::id).collect();
        let Some(active) = self
            .active_tab()
            .and_then(|tab| ids.iter().position(|id| *id == tab.id))
        else {
            if let Some(id) = ids.first() {
                self.activate(*id);
            }
            return;
        };
        let step = if backwards { ids.len() - 1 } else { 1 };
        self.activate(ids[(active + step) % ids.len()]);
    }

    pub(crate) fn has_unsaved_catalogs(&self) -> bool {
        self.tabs().any(WorkspaceTab::has_unsaved_catalog)
    }

    pub(crate) fn close_active(&mut self, workspace: &mut Workspace) {
        let Some(path) = self.active_path() else {
            return;
        };
        let Some(tab) = self
            .state
            .leaf_mut(path.node_path())
            .ok()
            .and_then(|leaf| leaf.tabs.get_mut(path.tab.0))
        else {
            return;
        };
        if tab.allow_close()
            && let Some(tab) = self.state.remove_tab(path)
        {
            workspace.update(Message::CloseTab(tab.id));
            self.restore_active();
        }
    }

    pub(crate) fn split_right(&mut self) {
        if let Some(path) = self.active_path().filter(|_| self.can_split()) {
            let id = self.active_tab().expect("active tab has a path").id;
            self.state.move_tab(
                path,
                TabDestination::Node(path.node_path(), TabInsert::Split(Split::Right)),
            );
            self.activate(id);
        }
    }

    pub(crate) fn move_to_next_pane(&mut self) {
        let Some(path) = self.active_path() else {
            return;
        };
        let id = self.active_tab().expect("active tab has a path").id;
        let panes: Vec<_> = self
            .state
            .main_surface()
            .iter()
            .enumerate()
            .filter(|(_, node)| node.tabs_count() > 0)
            .map(|(index, _)| NodePath::new(path.surface, index.into()))
            .collect();
        if let Some(index) = panes.iter().position(|pane| *pane == path.node_path()) {
            let target = panes[(index + 1) % panes.len()];
            self.state
                .move_tab(path, TabDestination::Node(target, TabInsert::Append));
            self.activate(id);
        }
    }

    pub(crate) fn resize_active_pane(&mut self, amount: f32) {
        let Some(path) = self.state.focused_leaf() else {
            return;
        };
        let Some(parent) = path.node.parent() else {
            return;
        };
        let parent = NodePath::new(path.surface, parent);
        if let Ok(Node::Horizontal(split) | Node::Vertical(split)) = self.state.node_mut(parent) {
            let signed = if path.node.is_left() { amount } else { -amount };
            split.fraction = (split.fraction + signed).clamp(0.15, 0.85);
            self.restore_active();
        }
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        workspace: &mut Workspace,
        network: Option<&FeatureNetwork>,
        receipts: Option<&ReceiptWiring>,
        sales: Option<&SalesWiring>,
    ) {
        let previous = self.active_tab().map(WorkspaceTab::id);
        DockArea::new(&mut self.state)
            .style(egui_dock::Style::from_egui(ui.style()))
            .show_inside(
                ui,
                &mut WorkspaceViewer {
                    restore_focus: &mut self.restore_focus,
                    workspace,
                    network,
                    receipts,
                    sales,
                },
            );
        if self.active_tab().map(WorkspaceTab::id) != previous {
            self.restore_active();
            ui.ctx().request_repaint();
        }
    }

    fn active_path(&self) -> Option<TabPath> {
        self.path(self.active_tab()?.id)
    }

    fn path(&self, id: TabId) -> Option<TabPath> {
        self.state.find_tab_from(|tab| tab.id == id)
    }

    fn restore_active(&mut self) {
        let tab = self
            .active_tab()
            .or_else(|| self.tabs().next())
            .map(WorkspaceTab::id);
        self.restore_focus = None;
        if let Some(id) = tab {
            self.activate(id);
        }
    }
}

struct WorkspaceViewer<'a> {
    restore_focus: &'a mut Option<TabId>,
    workspace: &'a mut Workspace,
    network: Option<&'a FeatureNetwork>,
    receipts: Option<&'a ReceiptWiring>,
    sales: Option<&'a SalesWiring>,
}

impl TabViewer for WorkspaceViewer<'_> {
    type Tab = WorkspaceTab;

    fn id(&mut self, tab: &mut Self::Tab) -> Id {
        tab.widget_id()
    }

    fn title(&mut self, tab: &mut Self::Tab) -> WidgetText {
        tab.feature.title().into()
    }

    fn ui(&mut self, ui: &mut Ui, tab: &mut Self::Tab) {
        let restore = *self.restore_focus == Some(tab.id);
        if restore {
            self.restore_focus.take();
        }
        let id = self.id(tab);
        let lines = tab.lines(self.workspace).map(<[DraftLine]>::to_vec);
        let control = match &mut tab.content {
            TabContent::Sales(editor) => {
                if let Some(wiring) = self.sales
                    && let Some((draft, original)) = self.workspace.sales_by_tab(tab.id)
                {
                    let mut sale = original.clone();
                    let stored = saved_snapshot(self.workspace, draft);
                    let executor = self.network.map(|network| SalesExecutor {
                        network,
                        wiring,
                        tab: tab.id,
                    });
                    let services = executor.as_ref().map(SalesExecutor::services);
                    let control = egui::ScrollArea::vertical()
                        .id_salt(id.with("sales-editor"))
                        .show(ui, |ui| {
                            editor.show(
                                ui,
                                id,
                                restore,
                                SalesEditorInput {
                                    sale: &mut sale,
                                    stored: stored.as_ref(),
                                    services: services.as_ref(),
                                },
                            )
                        })
                        .inner;
                    if sale != *original {
                        self.workspace
                            .update(Message::EditSales(tab.id, Box::new(sale)));
                    }
                    control
                } else {
                    let status = ui.add(
                        egui::Label::new("Mở phiếu bán mới từ menu Tính năng.")
                            .sense(egui::Sense::focusable_noninteractive()),
                    );
                    if restore {
                        status.request_focus();
                    }
                    status.id
                }
            }
            TabContent::Products(products) => {
                let services = self.network.map(|runtime| runtime.product_services(tab.id));
                egui::ScrollArea::vertical()
                    .id_salt(id.with("products-content"))
                    .show(ui, |ui| products.show(ui, id, restore, services.as_ref()))
                    .inner
            }
            TabContent::Catalog(catalog) => {
                let services = self.network.map(|runtime| runtime.catalog_services(tab.id));
                egui::ScrollArea::vertical()
                    .id_salt(id.with("catalog-content"))
                    .show(ui, |ui| catalog.show(ui, id, restore, services.as_ref()))
                    .inner
            }
            TabContent::Receipt { sample, editor } => {
                if let Some(wiring) = self.receipts {
                    self.workspace.upgrade_receipt_for_tab(tab.id);
                    if let Some((draft, original)) = self.workspace.receipt_by_tab(tab.id) {
                        let mut receipt = original.clone();
                        let stored = saved_snapshot(self.workspace, draft);
                        let executor = self.network.map(|network| ReceiptExecutor {
                            network,
                            wiring,
                            tab: tab.id,
                        });
                        let services = executor.as_ref().map(ReceiptExecutor::services);
                        let control = egui::ScrollArea::vertical()
                            .id_salt(id.with("receipt-editor"))
                            .show(ui, |ui| {
                                editor.show(
                                    ui,
                                    id,
                                    restore,
                                    ReceiptEditorInput {
                                        receipt: &mut receipt,
                                        stored: stored.as_ref(),
                                        services: services.as_ref(),
                                    },
                                )
                            })
                            .inner;
                        if receipt != *original {
                            self.workspace
                                .update(Message::EditReceipt(tab.id, Box::new(receipt)));
                        }
                        tab.control = Some(control);
                        return;
                    }
                }
                let mut lines = lines.expect("open Receipt has a draft");
                let action = sample.show(ui, id, restore, &mut lines);
                self.workspace.update(Message::EditLines(tab.id, lines));
                action
            }
        };
        tab.control = Some(control);
    }

    fn on_close(&mut self, tab: &mut Self::Tab) -> OnCloseResponse {
        if tab.allow_close() {
            self.workspace.update(Message::CloseTab(tab.id));
            OnCloseResponse::Close
        } else {
            OnCloseResponse::Focus
        }
    }

    fn allowed_in_windows(&self, _tab: &mut Self::Tab) -> bool {
        false
    }

    fn scroll_bars(&self, _tab: &Self::Tab) -> [bool; 2] {
        [false, false]
    }
}

impl Dock {
    pub(crate) fn reset_layout(&mut self) {
        let active = self.active_tab().map(WorkspaceTab::id);
        let paths: Vec<_> = self.state.iter_all_tabs().map(|(_, tab)| tab.id).collect();
        let tabs = paths
            .into_iter()
            .filter_map(|id| self.path(id).and_then(|path| self.state.remove_tab(path)))
            .collect();
        self.state = DockState::new(tabs);
        if let Some(id) = active {
            self.activate(id);
        }
    }

    pub(crate) fn layout(&self, workspace: &Workspace) -> Layout {
        let can_restore = |tab: &WorkspaceTab| {
            tab.draft.is_none_or(|draft| {
                workspace
                    .revision(draft)
                    .is_some_and(|revision| revision > 0)
            })
        };
        let root = snapshot_pane(self.state.main_surface(), NodeIndex::root(), &can_restore);
        let active = self
            .active_tab()
            .filter(|tab| can_restore(tab))
            .map(WorkspaceTab::id)
            .or_else(|| root.as_ref().map(first_active));
        Layout { root, active }
    }

    pub(crate) fn restore_layout(&mut self, workspace: &mut Workspace, layout: Layout) -> bool {
        let Some(root) = layout.root else {
            return true;
        };
        if !drafts_available(&root, workspace) {
            return false;
        }
        self.state = DockState::new(seed_tabs(&root, self.session_generation));
        restore_pane(
            self.state.main_surface_mut(),
            NodeIndex::root(),
            &root,
            workspace,
            self.session_generation,
        );
        if let Some(active) = layout.active {
            self.activate(active);
        }
        true
    }
}

fn snapshot_pane(
    tree: &Tree<WorkspaceTab>,
    index: NodeIndex,
    can_restore: &impl Fn(&WorkspaceTab) -> bool,
) -> Option<Pane> {
    match tree.iter().nth(index.0)? {
        Node::Leaf(leaf) => {
            let tabs: Vec<_> = leaf
                .tabs
                .iter()
                .filter(|tab| can_restore(tab))
                .map(WorkspaceTab::descriptor)
                .collect();
            let active = leaf
                .tabs
                .get(leaf.active.0)
                .filter(|tab| can_restore(tab))
                .map(WorkspaceTab::id)
                .or_else(|| tabs.first().map(|tab| tab.id))?;
            Some(Pane::Tabs { tabs, active })
        }
        node @ (Node::Horizontal(split) | Node::Vertical(split)) => {
            let first = snapshot_pane(tree, index.left(), can_restore);
            let second = snapshot_pane(tree, index.right(), can_restore);
            match (first, second) {
                (Some(first), Some(second)) => Some(Pane::Split {
                    horizontal: matches!(node, Node::Horizontal(_)),
                    fraction: split.fraction,
                    first: Box::new(first),
                    second: Box::new(second),
                }),
                (first, second) => first.or(second),
            }
        }
        Node::Empty => None,
    }
}

fn first_active(pane: &Pane) -> TabId {
    match pane {
        Pane::Tabs { active, .. } => *active,
        Pane::Split { first, .. } => first_active(first),
    }
}

fn feature_of_draft(workspace: &Workspace, id: DraftId) -> Option<Feature> {
    Some(match &workspace.draft(id)?.body {
        DraftBody::Receipt(_) | DraftBody::ReceiptSample(_) => Feature::Receipt,
        DraftBody::Sales(_) => Feature::Sales,
    })
}

fn saved_snapshot(workspace: &Workspace, id: DraftId) -> Option<StoredDraft> {
    let revision = workspace.revision(id).filter(|revision| *revision > 0)?;
    if workspace.is_dirty(id) || workspace.draft_status(id) != Some(&Status::Ready) {
        return None;
    }
    Some(StoredDraft {
        draft: workspace.draft(id)?.clone(),
        revision,
    })
}

fn drafts_available(pane: &Pane, workspace: &Workspace) -> bool {
    match pane {
        Pane::Tabs { tabs, .. } => tabs.iter().all(|tab| {
            tab.draft
                .is_none_or(|draft| feature_of_draft(workspace, draft) == Some(tab.feature))
        }),
        Pane::Split { first, second, .. } => {
            drafts_available(first, workspace) && drafts_available(second, workspace)
        }
    }
}

fn seed_tabs(pane: &Pane, generation: Option<u64>) -> Vec<WorkspaceTab> {
    match pane {
        Pane::Tabs { tabs, .. } => tabs
            .iter()
            .copied()
            .map(|tab| WorkspaceTab::from_descriptor(tab, generation))
            .collect(),
        Pane::Split { first, .. } => seed_tabs(first, generation),
    }
}

fn restore_pane(
    tree: &mut Tree<WorkspaceTab>,
    index: NodeIndex,
    pane: &Pane,
    workspace: &mut Workspace,
    generation: Option<u64>,
) {
    match pane {
        Pane::Tabs { tabs, active } => {
            for tab in tabs {
                assert!(workspace.restore_tab(tab.id, tab.draft));
            }
            tree.leaf_mut(index).expect("seeded leaf").active = tabs
                .iter()
                .position(|tab| tab.id == *active)
                .expect("validated active tab")
                .into();
        }
        Pane::Split {
            horizontal,
            fraction,
            first,
            second,
        } => {
            let direction = if *horizontal {
                Split::Right
            } else {
                Split::Below
            };
            let [left, right] = tree.split(
                index,
                direction,
                *fraction,
                Node::leaf_with(seed_tabs(second, generation)),
            );
            restore_pane(tree, left, first, workspace, generation);
            restore_pane(tree, right, second, workspace, generation);
        }
    }
}
