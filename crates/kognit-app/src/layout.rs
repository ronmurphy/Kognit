//! Rearrangeable panes (UI overhaul phase 5).
//!
//! The window's parts (Files, Git, Editor, Web, Chat, Terminal, Tasks, Changes,
//! Problems, Logs, Memory, To do, MCP, Usage, Code map, Search) are
//! *panes* in an `egui_tiles` tree. Containers in the tree split the space
//! horizontally or vertically or stack panes as tabs; the user drags a
//! pane's tab to move it, drops it beside another pane to split, or onto
//! a tab bar to stack. The arrangement is data (the tree serialises), so
//! it is saved in Settings and comes back on the next start, and a preset
//! is just a tree Kognit knows how to build.
//!
//! What stays outside the tree: the title bar and menus, the status line,
//! the command palette, dialogs. The review pane replaces the editor's
//! content inside the Editor pane.
//!
//! The pane *contents* are drawn by `KognitApp::draw_pane` in `app.rs`;
//! this module owns the tree, the presets and the look of the tab bars.

use egui_tiles::{Container, Linear, LinearDir, Tile, TileId, Tiles, Tree};
use serde::{Deserialize, Serialize};

use crate::theme::Palette;

/// One part of the window. The order here is the order in menus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Pane {
    Files,
    /// Shares the Files sidebar (a tab beside Files) and shows and hides
    /// with it.
    Git,
    /// The open documents, one row each: Kognit's tab bar. A pane of its
    /// own so it can sit above the folder tree or beside the editor, and
    /// stays in view when the sidebar shows Git.
    Open,
    /// The open document's functions and types, or its headings: a click
    /// goes there (`outline.rs`). A tab beside Files and Git.
    Outline,
    Editor,
    /// A tab beside the Editor: pages read as text (`web_pane.rs`).
    Web,
    /// A tab beside the Editor: where to start, recent projects, a new
    /// project (`welcome.rs`).
    Welcome,
    Chat,
    Terminal,
    Tasks,
    Changes,
    Problems,
    Logs,
    Memory,
    Todo,
    Mcp,
    Usage,
    /// The project's code map as lists to click through: who uses a
    /// function, what a file is tied to, what looks unused
    /// (`codemap_pane.rs`).
    CodeMap,
    /// Find text in every file of the project (`search_pane.rs`).
    Search,
}

impl Pane {
    pub const ALL: [Pane; 19] = [
        Pane::Files,
        Pane::Git,
        Pane::Open,
        Pane::Outline,
        Pane::Editor,
        Pane::Web,
        Pane::Welcome,
        Pane::Chat,
        Pane::Terminal,
        Pane::Tasks,
        Pane::Changes,
        Pane::Problems,
        Pane::Logs,
        Pane::Memory,
        Pane::Todo,
        Pane::Mcp,
        Pane::Usage,
        Pane::CodeMap,
        Pane::Search,
    ];

    /// The panes that started life as tabs of the bottom panel. They share
    /// one visibility switch (View ▸ Panel, Ctrl+`) and new ones join the
    /// group of an older saved layout.
    pub const BOTTOM: [Pane; 11] = [
        Pane::Terminal,
        Pane::Tasks,
        Pane::Changes,
        Pane::Problems,
        Pane::Logs,
        Pane::Memory,
        Pane::Todo,
        Pane::Mcp,
        Pane::Usage,
        Pane::CodeMap,
        Pane::Search,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Pane::Files => "Files",
            Pane::Git => "Git",
            Pane::Open => "Open",
            Pane::Outline => "Outline",
            Pane::Editor => "Editor",
            Pane::Web => "Web",
            Pane::Welcome => "Welcome",
            Pane::Chat => "Chat",
            Pane::Terminal => "Terminal",
            Pane::Tasks => "Tasks",
            Pane::Changes => "Changes",
            Pane::Problems => "Problems",
            Pane::Logs => "Logs",
            Pane::Memory => "Memory",
            Pane::Todo => "To do",
            Pane::Mcp => "MCP",
            Pane::Usage => "Usage",
            Pane::CodeMap => "Code map",
            Pane::Search => "Search",
        }
    }
}

/// The arrangements Kognit ships. "Code first" is the editor-centred
/// layout Kognit had before tiles; "Agent first" gives the chat the room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    CodeFirst,
    AgentFirst,
}

impl Preset {
    pub fn label(self) -> &'static str {
        match self {
            Preset::CodeFirst => "Code first",
            Preset::AgentFirst => "Agent first",
        }
    }
}

/// The egui id the tree keeps its drag state under.
const TREE_ID: &str = "kognit_layout";

/// How much of the sidebar's height the Open list starts with.
const OPEN_SHARE: f32 = 0.3;

/// Build a preset. Shares are relative widths: a child with share 1.0 gets
/// 1/(sum of shares) of the row. They are kept around 1.0 each on purpose:
/// a pane the user drops into a row arrives with share 1.0, so shares of
/// 16/54/30 would have made it a 1% sliver.
pub fn preset(which: Preset) -> Tree<Pane> {
    let mut tiles: Tiles<Pane> = Tiles::default();
    // The sidebar: the Open list over Files and Git, which are two tabs
    // of one group. The Open list gets about a third of the height.
    let files = {
        let open = tiles.insert_pane(Pane::Open);
        let files = tiles.insert_pane(Pane::Files);
        let git = tiles.insert_pane(Pane::Git);
        let outline = tiles.insert_pane(Pane::Outline);
        let group = tiles.insert_tab_tile(vec![files, git, outline]);
        tiles.insert_new(Tile::Container(Container::Linear(Linear::new_binary(
            LinearDir::Vertical,
            [open, group],
            OPEN_SHARE,
        ))))
    };
    // The Editor with the Web and Welcome panes as more tabs.
    let editor = {
        let editor = tiles.insert_pane(Pane::Editor);
        let web = tiles.insert_pane(Pane::Web);
        let welcome = tiles.insert_pane(Pane::Welcome);
        tiles.insert_tab_tile(vec![editor, web, welcome])
    };
    let chat = tiles.insert_pane(Pane::Chat);
    let bottom = {
        let kids = Pane::BOTTOM
            .iter()
            .map(|&p| tiles.insert_pane(p))
            .collect::<Vec<_>>();
        tiles.insert_tab_tile(kids)
    };
    let root =
        match which {
            Preset::CodeFirst => {
                // Files | (Editor over the bottom group) | Chat
                let middle = tiles.insert_new(Tile::Container(Container::Linear(
                    Linear::new_binary(LinearDir::Vertical, [editor, bottom], 0.72),
                )));
                let mut row = Linear::new(LinearDir::Horizontal, vec![files, middle, chat]);
                row.shares.set_share(files, 0.48); // 16%
                row.shares.set_share(middle, 1.62); // 54%
                row.shares.set_share(chat, 0.90); // 30%
                tiles.insert_new(Tile::Container(Container::Linear(row)))
            }
            Preset::AgentFirst => {
                // Files | (Chat over the bottom group) | Editor: the chat is the
                // thing being read, the editor the thing being glanced at.
                let middle = tiles.insert_new(Tile::Container(Container::Linear(
                    Linear::new_binary(LinearDir::Vertical, [chat, bottom], 0.68),
                )));
                let mut row = Linear::new(LinearDir::Horizontal, vec![files, middle, editor]);
                row.shares.set_share(files, 0.42); // 14%
                row.shares.set_share(middle, 1.38); // 46%
                row.shares.set_share(editor, 1.20); // 40%
                tiles.insert_new(Tile::Container(Container::Linear(row)))
            }
        };
    Tree::new(egui::Id::unique(TREE_ID), root, tiles)
}

/// A saved tree, or the preset when there is none or it does not parse.
/// A saved tree from before a pane kind existed has no tile for it; the
/// missing pane is added next to its siblings (Git beside Files, the rest
/// with the bottom-panel group) rather than throwing the user's
/// arrangement away.
pub fn load(saved: &str, fallback: Preset) -> Tree<Pane> {
    if let Ok(mut tree) = serde_json::from_str::<Tree<Pane>>(saved) {
        if tree.root().is_some() {
            add_missing_panes(&mut tree);
            let complete = Pane::ALL.iter().all(|p| tree.tiles.find_pane(p).is_some());
            if complete {
                return tree;
            }
        }
    }
    preset(fallback)
}

/// Give every pane kind a tile. A new pane goes into the container that
/// holds another bottom pane (the tab group, in the presets), else the
/// root container. A tree with no containers at all is left alone, and
/// `load` falls back to a preset.
fn add_missing_panes(tree: &mut Tree<Pane>) {
    for pane in Pane::ALL {
        if tree.tiles.find_pane(&pane).is_some() {
            continue;
        }
        // Git belongs beside Files and Web beside the Editor, when that
        // pane is in a tab group (every pane is, once the tree has been
        // shown).
        let sibling = match pane {
            Pane::Git | Pane::Outline => Some(Pane::Files),
            Pane::Web | Pane::Welcome => Some(Pane::Editor),
            _ => None,
        };
        // The Open list goes above the sidebar, where it used to be a part
        // of the Files pane.
        if pane == Pane::Open && insert_above(tree, Pane::Files, pane) {
            continue;
        }
        if let Some(sibling) = sibling {
            let group = tree
                .tiles
                .find_pane(&sibling)
                .and_then(|f| tree.tiles.parent_of(f))
                .filter(|&g| {
                    tree.tiles
                        .get_container(g)
                        .is_some_and(|c| c.kind() == egui_tiles::ContainerKind::Tabs)
                });
            if let Some(group) = group {
                let new = tree.tiles.insert_pane(pane);
                if let Some(Tile::Container(c)) = tree.tiles.get_mut(group) {
                    c.add_child(new);
                }
                continue;
            }
        }
        // Where do its siblings live?
        let home = Pane::BOTTOM
            .iter()
            .filter(|&&p| p != pane)
            .filter_map(|p| tree.tiles.find_pane(p))
            .find_map(|id| tree.tiles.parent_of(id))
            .or_else(|| {
                tree.root()
                    .filter(|&r| tree.tiles.get_container(r).is_some())
            });
        let Some(home) = home else {
            return;
        };
        let new = tree.tiles.insert_pane(pane);
        if let Some(Tile::Container(c)) = tree.tiles.get_mut(home) {
            c.add_child(new);
        }
    }
}

/// Put a new `pane` above the tab group that holds `below`, by putting a
/// top-and-bottom split in the group's place. Returns false, changing
/// nothing, when `below` is not in the tree or sits in a grid (which has
/// no "replace this child"); the caller then adds the pane elsewhere.
fn insert_above(tree: &mut Tree<Pane>, below: Pane, pane: Pane) -> bool {
    let Some(target) = tree.tiles.find_pane(&below) else {
        return false;
    };
    // The thing to wrap: the pane's tab group if it has one, else the pane.
    let group = tree
        .tiles
        .parent_of(target)
        .filter(|&g| {
            tree.tiles
                .get_container(g)
                .is_some_and(|c| c.kind() == egui_tiles::ContainerKind::Tabs)
        })
        .unwrap_or(target);
    let parent = tree.tiles.parent_of(group);
    // A grid keeps its children in cells: leave it alone.
    if let Some(parent) = parent {
        if matches!(
            tree.tiles.get_container(parent),
            Some(Container::Grid(_)) | None
        ) {
            return false;
        }
    }
    let new = tree.tiles.insert_pane(pane);
    let split = tree
        .tiles
        .insert_new(Tile::Container(Container::Linear(Linear::new_binary(
            LinearDir::Vertical,
            [new, group],
            OPEN_SHARE,
        ))));
    match parent {
        // The group was the whole window: the split is now.
        None => tree.root = Some(split),
        Some(parent) => match tree.tiles.get_mut(parent) {
            Some(Tile::Container(Container::Linear(row))) => {
                // Same place in the row, same share of it.
                for child in &mut row.children {
                    if *child == group {
                        *child = split;
                    }
                }
                row.shares.replace_with(group, split);
            }
            Some(Tile::Container(Container::Tabs(tabs))) => {
                for child in &mut tabs.children {
                    if *child == group {
                        *child = split;
                    }
                }
                if tabs.active == Some(group) {
                    tabs.active = Some(split);
                }
            }
            _ => {}
        },
    }
    true
}

pub fn save(tree: &Tree<Pane>) -> String {
    serde_json::to_string(tree).unwrap_or_default()
}

/// Show or hide one pane. A container whose children are all hidden is
/// hidden too, so a split does not keep an empty strip on screen; showing
/// a pane makes its ancestors visible again.
pub fn set_visible(tree: &mut Tree<Pane>, pane: Pane, visible: bool) {
    let Some(id) = tree.tiles.find_pane(&pane) else {
        return;
    };
    tree.tiles.set_visible(id, visible);
    let mut cur = id;
    while let Some(parent) = tree.tiles.parent_of(cur) {
        let any_child_visible = tree
            .tiles
            .get_container(parent)
            .map(|c| c.children().any(|&ch| tree.tiles.is_visible(ch)))
            .unwrap_or(true);
        tree.tiles.set_visible(parent, any_child_visible);
        cur = parent;
    }
}

#[cfg(test)]
pub fn is_visible(tree: &Tree<Pane>, pane: Pane) -> bool {
    tree.tiles
        .find_pane(&pane)
        .is_some_and(|id| tree.tiles.is_visible_in_layout(id))
}

/// Bring a pane to the front of its tab group (and show it).
pub fn activate(tree: &mut Tree<Pane>, pane: Pane) {
    set_visible(tree, pane, true);
    tree.make_active(|_, tile| matches!(tile, Tile::Pane(p) if *p == pane));
}

/// Is `pane` on screen: visible, and the front tab of its tab group?
pub fn is_showing(tree: &Tree<Pane>, pane: Pane) -> bool {
    tree.tiles
        .find_pane(&pane)
        .is_some_and(|id| tree.active_tiles().contains(&id))
}

/// What the app hands the tree each frame: who draws the panes, and the
/// palette for the tab bars. `draw` gets the pane and the ui for its area.
pub struct Host<'a> {
    pub palette: Palette,
    pub draw: &'a mut dyn FnMut(Pane, &mut egui::Ui),
}

impl egui_tiles::Behavior<Pane> for Host<'_> {
    fn pane_ui(
        &mut self,
        ui: &mut egui::Ui,
        _tile_id: TileId,
        pane: &mut Pane,
    ) -> egui_tiles::UiResponse {
        (self.draw)(*pane, ui);
        egui_tiles::UiResponse::None
    }

    fn tab_title_for_pane(&mut self, pane: &Pane) -> egui::WidgetText {
        pane.title().into()
    }

    fn is_tab_closable(&self, _tiles: &Tiles<Pane>, _tile_id: TileId) -> bool {
        false // panes are hidden from the View menu, never closed
    }

    fn simplification_options(&self) -> egui_tiles::SimplificationOptions {
        egui_tiles::SimplificationOptions {
            // Every pane keeps a tab bar: it is the title and the drag handle.
            all_panes_must_have_tabs: true,
            ..Default::default()
        }
    }

    fn tab_bar_height(&self, _style: &egui::Style) -> f32 {
        26.0
    }

    fn gap_width(&self, _style: &egui::Style) -> f32 {
        1.0 // the background shows through as a 1px border line
    }

    fn min_size(&self) -> f32 {
        120.0
    }

    fn tab_bar_color(&self, _visuals: &egui::Visuals) -> egui::Color32 {
        self.palette.raised
    }

    fn tab_bg_color(
        &self,
        _visuals: &egui::Visuals,
        _tiles: &Tiles<Pane>,
        _tile_id: TileId,
        state: &egui_tiles::TabState,
    ) -> egui::Color32 {
        if state.active {
            self.palette.surface
        } else {
            egui::Color32::TRANSPARENT
        }
    }

    fn tab_outline_stroke(
        &self,
        _visuals: &egui::Visuals,
        _tiles: &Tiles<Pane>,
        _tile_id: TileId,
        _state: &egui_tiles::TabState,
    ) -> egui::Stroke {
        egui::Stroke::NONE
    }

    fn tab_bar_hline_stroke(&self, _visuals: &egui::Visuals) -> egui::Stroke {
        egui::Stroke::new(1.0, self.palette.border)
    }

    fn tab_text_color(
        &self,
        _visuals: &egui::Visuals,
        _tiles: &Tiles<Pane>,
        _tile_id: TileId,
        state: &egui_tiles::TabState,
    ) -> egui::Color32 {
        if state.active {
            self.palette.text
        } else {
            self.palette.muted
        }
    }

    fn drag_preview_stroke(&self, _visuals: &egui::Visuals) -> egui::Stroke {
        egui::Stroke::new(1.0, self.palette.accent)
    }

    fn drag_preview_color(&self, _visuals: &egui::Visuals) -> egui::Color32 {
        self.palette.accent.gamma_multiply(0.25)
    }

    fn resize_stroke(&self, _style: &egui::Style, state: egui_tiles::ResizeState) -> egui::Stroke {
        match state {
            egui_tiles::ResizeState::Idle => egui::Stroke::NONE,
            egui_tiles::ResizeState::Hovering => egui::Stroke::new(2.0, self.palette.hover),
            egui_tiles::ResizeState::Dragging => egui::Stroke::new(2.0, self.palette.accent),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_have_every_pane_and_round_trip() {
        for which in [Preset::CodeFirst, Preset::AgentFirst] {
            let tree = preset(which);
            for p in Pane::ALL {
                assert!(tree.tiles.find_pane(&p).is_some(), "{which:?} lacks {p:?}");
            }
            let json = save(&tree);
            let back = load(&json, Preset::AgentFirst);
            assert_eq!(back.root(), tree.root());
            assert_eq!(back.tiles.len(), tree.tiles.len());
        }
        // Garbage falls back to the preset.
        assert!(load("not json", Preset::CodeFirst).root().is_some());
    }

    #[test]
    fn an_old_layout_gains_a_new_pane_without_losing_its_shape() {
        // A layout saved before the Tasks pane existed: no tile for it.
        let mut old = preset(Preset::CodeFirst);
        let tasks = old.tiles.find_pane(&Pane::Tasks).unwrap();
        old.tiles.remove(tasks);
        let tiles_before = old.tiles.len();
        let root_before = old.root();
        let json = save(&old);

        let back = load(&json, Preset::AgentFirst);
        let tasks = back.tiles.find_pane(&Pane::Tasks).expect("Tasks added");
        // Same tree, one more tile, and it sits with the other bottom panes.
        assert_eq!(back.root(), root_before);
        assert_eq!(back.tiles.len(), tiles_before + 1);
        let group = back.tiles.parent_of(tasks).unwrap();
        let terminal = back.tiles.find_pane(&Pane::Terminal).unwrap();
        assert_eq!(back.tiles.parent_of(terminal), Some(group));
    }

    #[test]
    fn an_old_layout_gains_the_open_list_above_the_sidebar() {
        // A layout from before the Open list was a pane: Files and Git as
        // a tab group straight in the row.
        let mut tiles: Tiles<Pane> = Tiles::default();
        let files = tiles.insert_pane(Pane::Files);
        let git = tiles.insert_pane(Pane::Git);
        let sidebar = tiles.insert_tab_tile(vec![files, git]);
        let editor = tiles.insert_pane(Pane::Editor);
        let web = tiles.insert_pane(Pane::Web);
        let middle = tiles.insert_tab_tile(vec![editor, web]);
        let chat = tiles.insert_pane(Pane::Chat);
        let bottom = {
            let kids = Pane::BOTTOM.iter().map(|&p| tiles.insert_pane(p)).collect();
            tiles.insert_tab_tile(kids)
        };
        let mut row = Linear::new(LinearDir::Horizontal, vec![sidebar, middle, chat, bottom]);
        row.shares.set_share(sidebar, 0.5);
        let root = tiles.insert_new(Tile::Container(Container::Linear(row)));
        let old = Tree::new(egui::Id::unique("old"), root, tiles);

        let back = load(&save(&old), Preset::AgentFirst);
        assert_eq!(back.root(), Some(root), "the user's arrangement is kept");
        let open = back.tiles.find_pane(&Pane::Open).expect("Open added");
        // Open and the Files group are the two halves of a new split,
        // which took the sidebar's place and its share of the row.
        let split = back.tiles.parent_of(open).unwrap();
        assert_eq!(back.tiles.parent_of(sidebar), Some(split));
        assert_eq!(back.tiles.parent_of(split), Some(root));
        let Some(Container::Linear(row)) = back.tiles.get_container(root) else {
            panic!("the root is still the row");
        };
        assert_eq!(row.children[0], split);
        assert_eq!(row.shares[split], 0.5);
        // Files and Git are still tabs of one group, which the Outline
        // (also new to this layout) joined.
        assert_eq!(back.tiles.parent_of(files), back.tiles.parent_of(git));
        let outline = back.tiles.find_pane(&Pane::Outline).expect("Outline added");
        assert_eq!(back.tiles.parent_of(outline), back.tiles.parent_of(files));
    }

    #[test]
    fn an_old_layout_gains_git_beside_files() {
        let mut old = preset(Preset::CodeFirst);
        let git = old.tiles.find_pane(&Pane::Git).unwrap();
        old.tiles.remove(git);
        // Take it out of the group's list too, as a tree saved without it
        // would be.
        let files = old.tiles.find_pane(&Pane::Files).unwrap();
        let group = old.tiles.parent_of(files).unwrap();
        if let Some(Tile::Container(c)) = old.tiles.get_mut(group) {
            c.retain(|id| id != git);
        }
        let back = load(&save(&old), Preset::AgentFirst);
        let git = back.tiles.find_pane(&Pane::Git).expect("Git added");
        let files = back.tiles.find_pane(&Pane::Files).unwrap();
        assert_eq!(back.tiles.parent_of(git), back.tiles.parent_of(files));
    }

    #[test]
    fn hiding_the_bottom_panes_hides_their_group_and_showing_one_restores_it() {
        let mut tree = preset(Preset::CodeFirst);
        for p in Pane::BOTTOM {
            set_visible(&mut tree, p, false);
        }
        let terminal = tree.tiles.find_pane(&Pane::Terminal).unwrap();
        let group = tree.tiles.parent_of(terminal).unwrap();
        assert!(!tree.tiles.is_visible(group), "empty tab group is hidden");
        assert!(!is_visible(&tree, Pane::Problems));
        assert!(is_visible(&tree, Pane::Editor));

        activate(&mut tree, Pane::Problems);
        assert!(tree.tiles.is_visible(group));
        assert!(is_visible(&tree, Pane::Problems));
        assert!(
            !is_visible(&tree, Pane::Terminal),
            "only the asked-for pane came back"
        );
    }
}
