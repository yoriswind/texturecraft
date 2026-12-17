//! Searches opened in tabs of their own: any number, each with its own search, kept after restart; saved searches open in a tab and rename in place

use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::docking::Panel;
use texturecraft_ui_egui::saved_search::SavedSearch;
use texturecraft_ui_egui::state::Mode;
use texturecraft_ui_egui::ui_state_store::UiStateStore;

use crate::memory_storage::MemoryStorage;

/// Every type picked: the shelf's no-type value, the type count before Fonts (crate-private)
const EVERY_TYPE: usize = 8;

/// The sample project at 1600 x 960
fn sample_app() -> Harness<'static, TextureCraftApp> {
    let session = texturecraft_engine::sample_session(256, 64).unwrap();
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1600.0, 960.0))
        .with_context_setup(texturecraft_ui_egui::framework::install_headless)
        .build_eframe(|cc| TextureCraftApp::new(cc, session));
    harness.run_steps(4);
    harness
}

/// Type `text` into the search field of the Assets panel shown left of the 3D view
fn search_shown_panel(harness: &mut Harness<'_, TextureCraftApp>, text: &str) {
    let left_of_view = harness.state().viewport_rect.min.x;
    harness.get_all_by_role(Role::TextInput).find(|field| field.rect().max.x < left_of_view).expect("the shown Assets panel has a search field").click();
    harness.run_steps(2);
    harness.event(egui::Event::Text(text.into()));
    harness.run_steps(2);
}

/// Clicks the shown panel's "Open in a new tab" button
fn open_in_a_new_tab(harness: &mut Harness<'_, TextureCraftApp>) {
    harness.get_all_by_label("Open in a new tab").next().expect("the toolbar's Open in a new tab").click();
    harness.run_steps(3);
}

/// The search tabs' names and search texts
fn tabs(harness: &Harness<'_, TextureCraftApp>) -> Vec<(String, String)> {
    harness.state().ui.shelf_search_tabs.iter().map(|tab| (tab.name.clone(), tab.query.filter.clone())).collect()
}

#[test]
fn open_in_a_new_tab_opens_any_number_each_with_its_own_search() {
    let mut harness = sample_app();
    search_shown_panel(&mut harness, "brick");
    open_in_a_new_tab(&mut harness);
    assert_eq!(tabs(&harness), [("brick".to_string(), "brick".to_string())], "the tab is named after the search it shows");
    let first = harness.state().ui.shelf_search_tabs[0].id;
    assert!(harness.state().ui.dock.is_visible(Panel::AssetsSearch(first)), "the new tab is in front");

    harness.state_mut().ui.dock.focus(Panel::Assets);
    harness.state_mut().ui.shelf_filter.clear();
    harness.run_steps(3);
    open_in_a_new_tab(&mut harness);
    search_shown_panel(&mut harness, "rust");

    let names: Vec<String> = tabs(&harness).into_iter().map(|(name, _)| name).collect();
    assert_eq!(names.len(), 2, "a second tab beside the first: {names:?}");
    assert!(names[1].starts_with("Assets "), "a tab without search text is numbered: {names:?}");
    assert_eq!(harness.state().ui.shelf_search_tabs[1].query.filter, "rust", "the shown tab searches on its own");
    assert_eq!(harness.state().ui.shelf_search_tabs[0].query.filter, "brick", "the other tab keeps its search");
    assert_eq!(harness.state().ui.shelf_filter, "", "the Assets panel keeps its search");
}

#[test]
fn a_numbered_tab_never_repeats_an_open_tab_s_name() {
    let mut harness = sample_app();
    open_in_a_new_tab(&mut harness);
    harness.state_mut().ui.dock.focus(Panel::Assets);
    harness.run_steps(3);
    open_in_a_new_tab(&mut harness);
    let first = Panel::AssetsSearch(harness.state().ui.shelf_search_tabs[0].id);
    harness.state_mut().ui.dock.close(first);
    harness.run_steps(3);

    harness.state_mut().ui.dock.focus(Panel::Assets);
    harness.run_steps(3);
    open_in_a_new_tab(&mut harness);

    let names: Vec<String> = tabs(&harness).into_iter().map(|(name, _)| name).collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert_ne!(names[0], names[1], "after a tab closes, the next one takes a free number");
}

#[test]
fn a_search_tab_stays_open_through_rendering_mode() {
    use texturecraft_ui_egui::state::Mode;

    let mut harness = sample_app();
    harness.state_mut().ui.mode = Mode::Rendering;
    harness.run_steps(3);
    harness.state_mut().ui.mode = Mode::Painting;
    harness.run_steps(3);
    search_shown_panel(&mut harness, "brick");
    open_in_a_new_tab(&mut harness);
    let panel = Panel::AssetsSearch(harness.state().ui.shelf_search_tabs[0].id);

    harness.state_mut().ui.mode = Mode::Rendering;
    harness.run_steps(3);
    harness.state_mut().ui.mode = Mode::Painting;
    harness.run_steps(3);

    assert_eq!(tabs(&harness), [("brick".to_string(), "brick".to_string())], "the tab and its search are kept");
    assert!(harness.state().ui.dock.is_open(panel), "and it is back in the painting layout");
}

#[test]
fn search_tabs_are_kept_after_restart_and_a_closed_one_is_forgotten() {
    let mut harness = sample_app();
    search_shown_panel(&mut harness, "brick");
    open_in_a_new_tab(&mut harness);
    let panel = Panel::AssetsSearch(harness.state().ui.shelf_search_tabs[0].id);

    let mut storage = MemoryStorage::default();
    UiStateStore::default().save(&harness.state().ui, &mut storage);
    let restored = UiStateStore::default().load(Some(&storage)).expect("the saved state loads");
    assert_eq!(restored.shelf_search_tabs, harness.state().ui.shelf_search_tabs, "the tabs and their searches come back");
    assert!(restored.dock.is_open(panel), "in their place in the layout");

    harness.state_mut().ui.dock.close(panel);
    harness.run_steps(3);
    assert!(harness.state().ui.shelf_search_tabs.is_empty(), "a closed search tab is forgotten");
    UiStateStore::default().save(&harness.state().ui, &mut storage);
    let restored = UiStateStore::default().load(Some(&storage)).expect("the saved state loads");
    assert!(restored.shelf_search_tabs.is_empty() && !restored.dock.is_open(panel), "and does not come back after a restart");
}

#[test]
fn a_saved_search_opens_in_a_new_tab_and_renames_in_place() {
    let mut harness = sample_app();
    let ui = &mut harness.state_mut().ui;
    ui.shelf_panes.saved_searches = true;
    ui.shelf_saved_searches.push(SavedSearch {
        name: "Rusty".into(),
        filter: "rust".into(),
        tab: EVERY_TYPE,
        path: Vec::new(),
        favorites_only: false,
        flattened_only: false,
    });
    harness.run_steps(3);

    click_in_row_menu(&mut harness, "Rusty", "Open in a new tab");
    assert_eq!(tabs(&harness), [("Rusty".to_string(), "rust".to_string())], "the tab takes the saved search's name and query");

    click_in_row_menu(&mut harness, "Rusty", "Rename");
    harness.key_press(egui::Key::End);
    harness.run_steps(1);
    harness.event(egui::Event::Text(" old".into()));
    harness.run_steps(2);
    harness.key_press(egui::Key::Enter);
    harness.run_steps(3);

    assert_eq!(harness.state().ui.shelf_saved_searches[0].name, "Rusty old", "Enter keeps the new name");
    assert!(harness.query_by_label("Rusty old").is_some(), "the row shows it");
}

#[test]
fn escape_in_a_saved_search_s_name_field_keeps_the_old_name_while_painting() {
    let mut harness = sample_app();
    let ui = &mut harness.state_mut().ui;
    ui.mode = Mode::Painting;
    ui.shelf_panes.saved_searches = true;
    ui.shelf_saved_searches.push(SavedSearch {
        name: "Rusty".into(),
        filter: "rust".into(),
        tab: EVERY_TYPE,
        path: Vec::new(),
        favorites_only: false,
        flattened_only: false,
    });
    harness.run_steps(3);

    click_in_row_menu(&mut harness, "Rusty", "Rename");
    harness.key_press(egui::Key::End);
    harness.run_steps(1);
    harness.event(egui::Event::Text(" old".into()));
    harness.run_steps(2);
    let typed = harness.get_by_label("Saved search name").accesskit_node().value();
    assert_eq!(typed.as_deref(), Some("Rusty old"), "the words reached the field before Escape");
    harness.key_press(egui::Key::Escape);
    harness.run_steps(3);

    assert_eq!(harness.state().ui.shelf_saved_searches[0].name, "Rusty", "Escape drops the typed name");
    assert!(harness.query_by_label("Rusty old").is_none(), "the row shows the old name");
}

/// Right-clicks the saved search row `row` and clicks `item` in its menu: of the nodes so named, the row is the lowest (a tab may take its name in the tab bar) and the menu item the nearest to it (the toolbar has an "Open in a new tab" too)
fn click_in_row_menu(harness: &mut Harness<'_, TextureCraftApp>, row: &str, item: &str) {
    let row_node = harness.get_all_by_label(row).max_by(|a, b| a.rect().top().total_cmp(&b.rect().top())).expect("the saved search row");
    let row_rect = row_node.rect();
    row_node.click_secondary();
    harness.run_steps(2);
    let distance = |rect: &egui::Rect| rect.center().distance(row_rect.center());
    let nearest = harness.get_all_by_label(item).min_by(|a, b| distance(&a.rect()).total_cmp(&distance(&b.rect()))).expect("the row menu's item");
    nearest.click();
    harness.run_steps(3);
}

#[test]
fn a_layout_saved_with_a_closed_search_tab_shows_no_empty_tab() {
    let mut harness = sample_app();
    search_shown_panel(&mut harness, "brick");
    open_in_a_new_tab(&mut harness);
    let panel = Panel::AssetsSearch(harness.state().ui.shelf_search_tabs[0].id);
    assert!(harness.state_mut().ui.save_named_layout("With search"));
    harness.state_mut().ui.dock.close(panel);
    harness.run_steps(3);

    assert!(harness.state_mut().ui.apply_named_layout("With search"));
    harness.run_steps(3);

    assert!(!harness.state().ui.dock.is_open(panel), "the tab whose search was forgotten is not brought back empty");
}
