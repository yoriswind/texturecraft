//! More Assets panels with their own query: the second panel of older layouts, and searches opened in tabs of their own (any number, kept after restart)

use egui::Ui;
use serde::{Deserialize, Serialize};

use crate::TextureCraftApp;
use crate::docking::Panel;
use crate::i18n::trf;
use crate::shelf_query::ShelfQuery;

/// A search opened in a tab of its own: the tab's name and the query it shows
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchTab {
    /// The panel's number (`Panel::AssetsSearch`), never reused while the tab is open
    pub id: u32,
    /// The tab's name: the saved search's name, the typed text, or "Assets {n}"
    pub name: String,
    pub query: ShelfQuery,
}

/// Swap `query` with the first Assets panel's query in `ui`
fn swap_query(ui: &mut crate::state::UiState, query: &mut ShelfQuery) {
    std::mem::swap(&mut ui.shelf_filter, &mut query.filter);
    std::mem::swap(&mut ui.shelf_tab, &mut query.tab);
    std::mem::swap(&mut ui.shelf_path, &mut query.path);
    std::mem::swap(&mut ui.shelf_favorites_only, &mut query.favorites_only);
    std::mem::swap(&mut ui.shelf_flattened_only, &mut query.flattened_only);
}

/// The Assets panel drawn with `query` in place of the first panel's, under its own id
fn body_with(app: &mut TextureCraftApp, ui: &mut Ui, query: &mut ShelfQuery, id: impl std::hash::Hash + std::fmt::Debug) {
    swap_query(&mut app.ui, query);
    ui.push_id(id, |ui| crate::shelf::body(app, ui));
    swap_query(&mut app.ui, query);
}

/// The second Assets panel's body: the Assets panel drawn with its own query
pub(crate) fn body(app: &mut TextureCraftApp, ui: &mut Ui) {
    let mut query = std::mem::take(&mut app.ui.shelf_second);
    body_with(app, ui, &mut query, "assets_second");
    app.ui.shelf_second = query;
}

/// The body of search tab `id`
pub(crate) fn search_body(app: &mut TextureCraftApp, ui: &mut Ui, id: u32) {
    let Some(mut query) = app.ui.shelf_search_tabs.iter_mut().find(|tab| tab.id == id).map(|tab| std::mem::take(&mut tab.query)) else { return };
    body_with(app, ui, &mut query, ("assets_search", id));
    if let Some(tab) = app.ui.shelf_search_tabs.iter_mut().find(|tab| tab.id == id) {
        tab.query = query;
    }
}

/// Opens `query` in a new tab beside the Assets panel, named `name` (empty: "Assets {n}"), and returns its panel
pub(crate) fn open(app: &mut TextureCraftApp, name: &str, query: ShelfQuery) -> Panel {
    let id = app.ui.shelf_search_tabs.iter().map(|tab| tab.id.saturating_add(1)).max().unwrap_or_default();
    let name = match name.trim() {
        "" => free_tab_name(app),
        name => name.to_owned(),
    };
    app.ui.shelf_search_tabs.push(SearchTab { id, name, query });
    let panel = Panel::AssetsSearch(id);
    app.ui.dock.open_beside(panel, Panel::Assets);
    panel
}

/// "Assets {n}" with the lowest number no open tab uses; the Assets panel itself is the first
fn free_tab_name(app: &TextureCraftApp) -> String {
    const FIRST_TAB_NUMBER: usize = 2;

    (FIRST_TAB_NUMBER..)
        .map(|number| trf("Assets {n}", &[("n", &number)]))
        .find(|name| app.ui.shelf_search_tabs.iter().all(|tab| tab.name != *name))
        .unwrap_or_default()
}

/// Opens the first Assets panel's query in a new tab, named after the saved search it is, else its search text
pub(crate) fn open_current(app: &mut TextureCraftApp) -> Panel {
    let ui = &app.ui;
    let query = ShelfQuery {
        filter: ui.shelf_filter.clone(),
        tab: ui.shelf_tab,
        path: ui.shelf_path.clone(),
        favorites_only: ui.shelf_favorites_only,
        flattened_only: ui.shelf_flattened_only,
    };
    let saved = ui.shelf_saved_searches.iter().find(|saved| {
        saved.filter == query.filter
            && saved.tab == query.tab
            && saved.path == query.path
            && saved.favorites_only == query.favorites_only
            && saved.flattened_only == query.flattened_only
    });
    let name = saved.map_or_else(|| query.filter.clone(), |saved| saved.name.clone());
    open(app, &name, query)
}

/// Closes and forgets the search tabs of `dock` that none of `tabs` holds the search of
pub(crate) fn close_tabs_without_search(dock: &mut crate::docking::Dock, tabs: &[SearchTab]) {
    let without: Vec<Panel> = dock
        .workspace()
        .layout()
        .panels()
        .into_iter()
        .copied()
        .filter(|panel| matches!(panel, Panel::AssetsSearch(id) if tabs.iter().all(|tab| tab.id != *id)))
        .collect();
    for panel in without {
        dock.close(panel);
        dock.forget(panel);
    }
}

/// Forgets the search tabs closed since the last frame: a closed search tab does not come back
pub(crate) fn forget_closed(app: &mut TextureCraftApp) {
    let ui = &mut app.ui;
    if ui.shelf_search_tabs.is_empty() {
        return;
    }

    // Baking and Rendering swap the painting dock out, so a tab open in any dock stays
    let open_anywhere = |ui: &crate::state::UiState, panel: Panel| {
        ui.dock.is_open(panel) || ui.inactive_mode_dock.is_open(panel) || ui.inactive_render_dock.as_ref().is_some_and(|dock| dock.is_open(panel))
    };
    let closed: Vec<u32> = ui.shelf_search_tabs.iter().map(|tab| tab.id).filter(|id| !open_anywhere(ui, Panel::AssetsSearch(*id))).collect();
    for id in &closed {
        ui.dock.forget(Panel::AssetsSearch(*id));
        ui.inactive_mode_dock.forget(Panel::AssetsSearch(*id));
        if let Some(dock) = ui.inactive_render_dock.as_mut() {
            dock.forget(Panel::AssetsSearch(*id));
        }
    }
    ui.shelf_search_tabs.retain(|tab| !closed.contains(&tab.id));
}
