use egui::{Id, Ui, WidgetText};
use egui_dock::{
    DockArea, DockState, Node, NodePath, Split, TabDestination, TabInsert, TabPath, TabViewer,
    tab_viewer::OnCloseResponse,
};

use crate::sample_entry::SampleEntry;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TabId(u64);

impl TabId {
    pub fn get(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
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
    Placeholder,
    SampleEntry(SampleEntry),
}

pub struct WorkspaceTab {
    id: TabId,
    feature: Feature,
    content: TabContent,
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
        Id::unique(("workspace-tab", self.id))
    }

    fn owns_focus(&self, focused: Id) -> bool {
        self.control == Some(focused)
            || matches!(&self.content, TabContent::SampleEntry(entry)
                if entry.owns_focus(self.widget_id(), focused))
    }

    pub fn sample_confirmations(&self) -> usize {
        match &self.content {
            TabContent::SampleEntry(entry) => entry.confirmations,
            TabContent::Placeholder => 0,
        }
    }

    pub fn window_action_count(&self) -> usize {
        match &self.content {
            TabContent::SampleEntry(entry) => entry.action_count,
            TabContent::Placeholder => 0,
        }
    }

    fn request_close(&mut self) -> OnCloseResponse {
        OnCloseResponse::Close
    }
}

pub(crate) struct Dock {
    state: DockState<WorkspaceTab>,
    next_tab: u64,
    restore_focus: Option<TabId>,
}

impl Default for Dock {
    fn default() -> Self {
        Self {
            state: DockState::new(Vec::new()),
            next_tab: 1,
            restore_focus: None,
        }
    }
}

impl Dock {
    pub(crate) fn open(&mut self, feature: Feature) {
        let id = TabId(self.next_tab);
        self.next_tab += 1;
        let content = match feature {
            Feature::Receipt => TabContent::SampleEntry(SampleEntry::default()),
            _ => TabContent::Placeholder,
        };
        self.state.push_to_focused_leaf(WorkspaceTab {
            id,
            feature,
            content,
            control: None,
        });
        self.activate(id);
    }

    pub(crate) fn tabs(&self) -> impl Iterator<Item = &WorkspaceTab> {
        self.state.iter_all_tabs().map(|(_, tab)| tab)
    }

    pub(crate) fn active_tab(&self) -> Option<&WorkspaceTab> {
        let leaf = self.state.leaf(self.state.focused_leaf()?).ok()?;
        leaf.tabs.get(leaf.active.0)
    }

    pub(crate) fn sync_keyboard_focus(&mut self, focused: Option<Id>) {
        let Some(focused) = focused else {
            return;
        };
        let owner = self.state.iter_all_tabs().find_map(|(path, tab)| {
            let leaf = self.state.leaf(path.node_path()).ok()?;
            (leaf.active == path.tab && tab.owns_focus(focused)).then_some(path.node_path())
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

    pub(crate) fn close_active(&mut self) {
        let Some(path) = self.active_path() else {
            return;
        };
        let tab = &mut self
            .state
            .leaf_mut(path.node_path())
            .expect("active tab is in a leaf")
            .tabs[path.tab.0];
        if matches!(tab.request_close(), OnCloseResponse::Close) {
            self.state.remove_tab(path);
        }
        self.restore_active();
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

    pub(crate) fn show(&mut self, ui: &mut Ui) {
        let previous = self.active_tab().map(WorkspaceTab::id);
        DockArea::new(&mut self.state)
            .style(egui_dock::Style::from_egui(ui.style()))
            .show_inside(
                ui,
                &mut WorkspaceViewer {
                    restore_focus: &mut self.restore_focus,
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
        let control = match &mut tab.content {
            TabContent::Placeholder => {
                let status = ui.add(
                    egui::Label::new("Tính năng đang được chuẩn bị.")
                        .sense(egui::Sense::focusable_noninteractive()),
                );
                if restore {
                    status.request_focus();
                }
                status.id
            }
            TabContent::SampleEntry(entry) => entry.show(ui, id, restore),
        };
        tab.control = Some(control);
    }

    fn on_close(&mut self, tab: &mut Self::Tab) -> OnCloseResponse {
        tab.request_close()
    }

    fn allowed_in_windows(&self, _tab: &mut Self::Tab) -> bool {
        false
    }

    fn scroll_bars(&self, _tab: &Self::Tab) -> [bool; 2] {
        [false, false]
    }
}
