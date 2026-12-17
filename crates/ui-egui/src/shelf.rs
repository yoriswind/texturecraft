//! The Assets panel: built-in, saved and project assets in one grid by type, library and search, dragged onto the layer stack, the views or the brush

use egui::{Color32, RichText, Sense, Stroke, Ui, vec2};
use egui_phosphor::regular as ic;
use serde_json::json;
#[cfg(not(target_arch = "wasm32"))]
use texturecraft_engine::formats::mcmat::MCMAT_EXT;
use texturecraft_engine::geom::glam::Vec2;
use texturecraft_engine::orb_preview::MAX_PREVIEW_SIZE_PX;

use crate::TextureCraftApp;
use crate::decal_drop::DecalDrop;
use crate::i18n::{tr, trf};
use crate::search_terms::SearchTerms;
use crate::shelf_entry::ShelfEntry;
use crate::shelf_preview::ShelfPreview;
use crate::shelf_view::ShelfView;
use crate::theme::Tokens;
use crate::thumbs::Thumbs;
use crate::widgets::dnd_release;

/// The gap between tiles in points (their sizes are [`ShelfView`]'s)
const TILE_GAP: f32 = 2.0;
/// The gap after a grid or a list of rows, in points
const SECTION_GAP: f32 = 6.0;
/// The gap between the type row and asset grid, in points
const TYPE_GRID_GAP: f32 = 4.0;
/// The empty list's magnifier size, its message's size, the Reset query button's height and the air between them, in points
const NO_RESULTS_ICON_SIZE: f32 = 28.0;
const NO_RESULTS_TEXT_SIZE: f32 = 12.0;
const NO_RESULTS_BUTTON_HEIGHT: f32 = 24.0;
const NO_RESULTS_GAP: f32 = 8.0;
/// The Reset query button's side padding, in points
const NO_RESULTS_BUTTON_PADDING: f32 = 12.0;
/// A text row's height for its font size, to centre the empty list's block
const LINE_HEIGHT_FACTOR: f32 = 1.4;
/// The name of a saved material whose file name isn't text
const SAVED_MATERIAL_NAME: &str = "material";
/// Corner radius of a tile's hover and selection highlights, in points
const TILE_ROUNDING: f32 = 3.0;
/// The last clicked or right-clicked tile's [`ShelfEntry::identity`], kept in egui's memory under this id
const SELECTED_TILE: &str = "shelf_selected_tile";
/// The outline widths of the selected tile and of the one in use (the brush's alpha, the shown environment), in points
const SELECTED_OUTLINE_WIDTH: f32 = 1.5;
const IN_USE_OUTLINE_WIDTH: f32 = 1.0;
/// The randomness badge's dot radius, dot spacing and inset from the thumbnail's corner, in points
const BADGE_DOT_RADIUS: f32 = 1.3;
const BADGE_DOT_SPACING: f32 = 3.6;
const BADGE_INSET: f32 = 2.5;
/// The randomness badge's dot colour and its rim's width (points) and colour
const BADGE_DOT_FILL: Color32 = Color32::from_gray(205);
const BADGE_DOT_RIM: f32 = 0.8;
const BADGE_DOT_RIM_COLOR: Color32 = Color32::from_black_alpha(170);
/// The missing-file badge's radius, in points
const MISSING_BADGE_RADIUS: f32 = 8.0;
/// The missing-file badge's warning sign size against the badge's radius, so the sign fills its disc
const MISSING_SIGN_SCALE: f32 = 1.5;
/// Text size and side padding of the tile count on the first tile of a UV tile set
const TILE_COUNT_FONT_SIZE: f32 = 10.0;
const TILE_COUNT_PADDING: f32 = 3.0;
/// How long a file's found-or-missing answer is kept before the disk is asked again, in seconds
const MISSING_RECHECK_SECONDS: f64 = 2.0;
/// The hover preview's line about the dots: text size, the dots' box and the gap after it, in points
const MARK_LINE_SIZE: f32 = 11.0;
const MARK_BOX: f32 = 12.0;
const MARK_GAP: f32 = 4.0;
/// A saved file's glyph size relative to the thumbnail width
const GLYPH_SCALE: f32 = 0.55;
/// Loading icon size relative to the thumbnail width, and its opacity over the dim text color
const LOADING_ICON_SCALE: f32 = 0.9;
const LOADING_ICON_OPACITY: f32 = 0.5;
/// A tile label's font size, its gap below the thumbnail and its total side margin, in points
const LABEL_FONT_SIZE: f32 = 9.5;
const LABEL_GAP: f32 = 3.0;
const LABEL_MARGIN: f32 = 4.0;
/// The hover preview's size and its gap above the label, in points
const BIG_PREVIEW_SIZE: f32 = 256.0;
const BIG_PREVIEW_LABEL_GAP: f32 = 4.0;
/// Dwell in seconds before rendering, shorter than the popup delay
const BIG_PREVIEW_DWELL: f32 = 0.1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tab {
    Materials,
    Smart,
    Masks,
    Filters,
    Brushes,
    Alphas,
    /// Procedural patterns and the project's images
    Textures,
    Environments,
    /// The installed fonts' faces
    Fonts,
}

/// The shelf tabs: icon and (English, translated where shown) name
pub(crate) const TABS: [(Tab, &str, &str); 9] = [
    (Tab::Materials, ic::SPHERE, "Materials"),
    (Tab::Smart, ic::STACK, "Smart materials"),
    (Tab::Masks, ic::CIRCLE_HALF, "Smart masks"),
    (Tab::Filters, ic::FUNNEL, "Filters"),
    (Tab::Brushes, ic::PAINT_BRUSH_BROAD, "Brushes"),
    (Tab::Alphas, ic::SHAPES, "Alphas"),
    (Tab::Textures, ic::IMAGE, "Textures"),
    (Tab::Environments, ic::SUN_HORIZON, "Environments"),
    (Tab::Fonts, ic::TEXT_AA, "Fonts"),
];

/// A shelf asset: built in (by id), a saved smart material (file path) or an image resource.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asset {
    Material(&'static str),
    SmartMask(&'static str),
    /// A smart mask file the user saved
    SavedMask(String),
    Filter(&'static str),
    Alpha(&'static str),
    Library(String),
    Texture(String),
}

impl Asset {
    /// Assets that add layers (built-in and saved smart materials).
    pub fn is_material(&self) -> bool {
        matches!(self, Asset::Material(_) | Asset::Library(_))
    }

    /// Assets a 3D view drop puts on the texture set under the pointer
    pub fn goes_onto_set(&self) -> bool {
        self.is_material() || matches!(self, Asset::Texture(_))
    }
}

/// The drag-and-drop payload of a shelf tile.
#[derive(Clone)]
pub struct ShelfDrag {
    pub asset: Asset,
    pub label: String,
    /// The tile's thumbnail, shown at the pointer while dragging (the name when there is none)
    pub thumb: Option<egui::TextureHandle>,
}

/// Apply `asset` the way a shelf click does: a simple material becomes the brush's material (no
/// layer), a smart material does nothing (its tile is highlighted), a smart mask on the selected layer, a filter on the selection (its mask when the mask is selected), an alpha
/// on the brush, a texture as an image fill.
pub fn apply(app: &mut TextureCraftApp, asset: &Asset) {
    let (cmd, params) = match asset {
        Asset::Material(id) if texturecraft_engine::materials::brush_values(id).is_some() => ("tool.material", json!({"material": id})),

        // A smart material (several layers) is no brush material: a click only highlights its tile, dragging adds the layers
        Asset::Material(_) => return,
        Asset::Library(path) => ("material.load", json!({"path": path})),
        Asset::SmartMask(id) => ("mask.smart.apply", json!({"name": id})),
        Asset::SavedMask(path) => ("mask.smart.apply", json!({"path": path})),
        Asset::Filter(id) => {
            let content = crate::dock::targets_content(app);
            if app.run("effect.add.filter", json!({"filter": id, "target": if content { "content" } else { "mask" }})).is_some()
                && content
                && let Some(name) = unpainted_paint_layer(app)
            {
                // Otherwise the filter seems to do nothing: it has nothing to change yet
                app.toast(trf("\"{layer}\" has no paint yet: the filter changes what you paint on it.", &[("layer", &name)]), false);
            }
            return;
        }
        Asset::Alpha(id) => ("tool.brush", json!({"alpha": {"library": id}})),
        Asset::Texture(name) => ("layer.add.image", json!({"name": name})),
    };

    app.run(cmd, params);
}

/// Apply `asset` the way a drop on a view does: a material becomes a new fill layer (a smart
/// material a folder) at the top of the stack; everything else as a click
fn apply_dropped(app: &mut TextureCraftApp, asset: &Asset) {
    match asset {
        Asset::Material(id) => {
            app.run("material.apply", json!({"material": id, "top": true}));
        }
        Asset::Library(path) => {
            app.run("material.load", json!({"path": path, "top": true}));
        }
        _ => apply(app, asset),
    }
}

/// The selected layer's name when it is a paint layer with nothing painted (in itself or in its
/// content paint effects).
fn unpainted_paint_layer(app: &TextureCraftApp) -> Option<String> {
    use texturecraft_engine::core::{EffectKind, LayerKind};
    let s = &app.session;
    let layer = s.selected_layer().and_then(|id| s.doc.project.content_layer(id))?;
    if !matches!(layer.kind, LayerKind::Paint) {
        return None;
    }

    let ids: Vec<_> = std::iter::once(layer.id).chain(layer.content_effects.iter().filter(|e| matches!(e.kind, EffectKind::Paint)).map(|e| e.id)).collect();
    let painted = s.doc.pixels.layers.iter().any(|((id, _), img)| ids.contains(id) && img.allocated_count() > 0);
    (!painted).then(|| layer.name.clone())
}

/// What a view accepts from the shelf.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DropZone {
    /// The brush properties: alphas.
    Brush,
    /// The 2D view: alphas and materials.
    View2d,
    /// The 3D view: alphas, materials (on the texture set they drop on) and textures (decals where they drop, on that set)
    View3d,
}

/// The texture set under the pointer while a shelf material or image is dragged over the 3D view `response`: the set a drop there goes to
pub fn drop_set(app: &TextureCraftApp, ui: &Ui, response: &egui::Response) -> Option<usize> {
    if app.ui.mode != crate::state::Mode::Painting {
        return None;
    }

    response.dnd_hover_payload::<ShelfDrag>().filter(|drag| drag.asset.goes_onto_set())?;
    set_under_pointer(app, ui, response)
}

/// The texture set of the surface under the pointer in the 3D view `response`
fn set_under_pointer(app: &TextureCraftApp, ui: &Ui, response: &egui::Response) -> Option<usize> {
    let local_position = ui.input(|input| input.pointer.interact_pos())? - response.rect.min;
    app.session.texture_set_at(Vec2::new(local_position.x, local_position.y), app.session.viewport)
}

/// Highlight accepted shelf assets on hover and apply them on drop. In the 3D view a material or image goes to the texture set under the pointer, highlighted by the view itself ([`drop_set`])
pub fn drop_target(app: &mut TextureCraftApp, ui: &Ui, response: &egui::Response, zone: DropZone) {
    if app.ui.mode != crate::state::Mode::Painting {
        return;
    }

    if zone == DropZone::View3d {
        DecalDrop::show_menu(app, ui, response);
    }

    let accepts = |drag: &ShelfDrag| match drag.asset {
        Asset::Alpha(_) => true,
        Asset::Material(_) | Asset::Library(_) => zone != DropZone::Brush,
        Asset::Texture(_) => zone == DropZone::View3d,
        Asset::SmartMask(_) | Asset::SavedMask(_) | Asset::Filter(_) => false,
    };
    let onto_set = |asset: &Asset| zone == DropZone::View3d && asset.goes_onto_set();
    if let Some(drag) = response.dnd_hover_payload::<ShelfDrag>().filter(|drag| accepts(drag)) {
        // The 3D view outlines the set under the pointer itself; its background takes nothing
        if !onto_set(&drag.asset) {
            crate::shelf_drag_ghost::outline_target(ui, response.rect);
        } else if set_under_pointer(app, ui, response).is_some() {
            crate::shelf_drag_ghost::accept(ui.ctx());
        }
    }

    let pointer = ui.input(|input| input.pointer.interact_pos());
    let Some(drag) = dnd_release::<ShelfDrag>(response).filter(|drag| accepts(drag)) else { return };

    match (&drag.asset, pointer) {
        // The background takes nothing
        (Asset::Texture(name), Some(position)) => {
            let Some(texture_set) = set_under_pointer(app, ui, response) else { return };

            let drop = DecalDrop {
                image: name.clone(),
                texture_set,
                view_position: position - response.rect.min,
                view_size: response.rect.size(),
                camera: app.session.camera,
                screen_position: position,
            };
            drop.open(ui);
        }
        (asset, _) if onto_set(asset) => {
            let Some(ts) = set_under_pointer(app, ui, response) else { return };

            if app.run("textureSet.select", json!({"ts": ts})).is_some() {
                apply_dropped(app, asset);
            }
        }
        (asset, _) => apply_dropped(app, asset),
    }
}

/// The Assets panel body (a dock tab)
pub fn body(app: &mut TextureCraftApp, ui: &mut Ui) {
    let filter = SearchTerms::parse(&app.ui.shelf_filter);
    scan_library(app);
    crate::shelf_library::refresh(app, ui.ctx());
    let all_entries = ShelfEntry::all(app);
    let added = app.ui.prefs.libraries.iter().map(|location| crate::shelf_library::library_id(location.name.trim()));
    let paths = crate::shelf_folders::with_every_library(crate::shelf_folders::paths(&all_entries), added, &app.ui.prefs.hidden_libraries);

    // A folder that is gone (its last image removed) shows everything again
    if !paths.iter().any(|path| path.starts_with(&app.ui.shelf_path)) {
        app.ui.shelf_path.clear();
    }

    let folder = app.ui.shelf_path.clone();
    let picked_tab = app.ui.shelf_tab;
    let mut matching: Vec<_> = {
        // A duplicated preference keeps the first rank it had on disk
        let mut ranks = std::collections::HashMap::with_capacity(app.ui.shelf_favorites.len());
        for (rank, favorite) in app.ui.shelf_favorites.iter().enumerate() {
            ranks.entry((favorite.kind.as_str(), favorite.id.as_str())).or_insert(rank);
        }

        all_entries
            .into_iter()
            .filter(|entry| {
                !app.ui.shelf_flattened_only || matches!(entry, ShelfEntry::Image(name, _) if app.session.doc.project.flattened_resources.contains(name))
            })
            .filter(|entry| entry.matches(&filter))
            .filter_map(|entry| {
                let rank = if ranks.is_empty() { None } else { ranks.get(&entry.identity()).copied() };
                (!app.ui.shelf_favorites_only || rank.is_some()).then_some((entry, rank))
            })
            .collect()
    };

    let path_pane_open = app.ui.shelf_panes.filter_by_path;
    let applicable = if path_pane_open {
        crate::shelf_folders::paths(matching.iter().map(|(entry, _)| entry).filter(|entry| crate::shelf_tabs::shows(picked_tab, entry.tab())))
    } else {
        Vec::new()
    };

    // All libraries includes every result without constructing an asset path
    if !folder.is_empty() {
        matching.retain(|(entry, _)| entry.in_folder(&folder));
    }

    let counts: Vec<usize> = TABS.iter().map(|(tab, _, _)| matching.iter().filter(|(entry, _)| entry.tab() == *tab).count()).collect();
    let favorites_only = app.ui.shelf_favorites_only;

    crate::shelf_folders::breadcrumb(app, ui, &paths);
    search_field(app, ui);
    crate::shelf_tabs::row(app, ui, &counts, crate::shelf_view::menu);
    ui.add_space(TYPE_GRID_GAP);

    let tab = app.ui.shelf_tab;
    let show_user_brushes = !app.ui.shelf_flattened_only
        && !favorites_only
        && crate::shelf_tabs::shows(tab, Tab::Brushes)
        && folder.len() <= 2
        && folder.iter().zip([crate::shelf_entry::USER, "Brushes"]).all(|(selected, part)| selected == part);
    let mut entries: Vec<_> = matching.into_iter().filter(|(entry, _)| crate::shelf_tabs::shows(tab, entry.tab())).collect();

    // Favorites first, the most recently added first, then by name
    entries.sort_by_cached_key(|(entry, rank)| (rank.unwrap_or(usize::MAX), entry.label().to_lowercase()));

    // The toolbar has its own strip at the panel's bottom, so nothing above it can push it out
    let area = ui.available_rect_before_wrap();
    let strip_top = (area.bottom() - crate::shelf_undo::height(app)).max(area.top());
    let toolbar_top = (strip_top - crate::shelf_toolbar::height(ui)).max(area.top());
    let grid_rect = egui::Rect::from_min_max(area.min, egui::pos2(area.right(), toolbar_top));
    let toolbar_rect = egui::Rect::from_min_max(egui::pos2(area.left(), toolbar_top), egui::pos2(area.right(), strip_top));
    ui.scope_builder(egui::UiBuilder::new().max_rect(grid_rect).layout(egui::Layout::left_to_right(egui::Align::Min)), |ui| {
        if let Some(width) = crate::shelf_panes::column_width(app, ui.available_width()) {
            ui.allocate_ui_with_layout(vec2(width, grid_rect.height()), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_min_size(vec2(width, grid_rect.height()));
                crate::shelf_panes::column(app, ui, &paths, &applicable);
            });
            crate::shelf_panes::edge(app, ui, width, grid_rect.width());
        }

        grid(app, ui, &entries, grid_rect.height(), show_user_brushes, &filter);
    });
    ui.scope_builder(egui::UiBuilder::new().max_rect(toolbar_rect), |ui| crate::shelf_toolbar::show(app, ui));

    // The strip reaches the panel's sides and bottom
    let margin = crate::docking::PANEL_BODY_MARGIN;
    let strip = egui::Rect::from_min_max(
        egui::pos2(area.left() - f32::from(margin.left), strip_top),
        egui::pos2(area.right() + f32::from(margin.right), area.bottom() + f32::from(margin.bottom)),
    );
    crate::shelf_undo::show(app, ui, strip);
}

/// The tiles of `entries` in a scroll area `height` high, then the user's brushes when selected
fn grid(app: &mut TextureCraftApp, ui: &mut Ui, entries: &[(ShelfEntry, Option<usize>)], height: f32, show_user_brushes: bool, filter: &SearchTerms) {
    let ctx = ui.ctx().clone();
    let view = app.ui.shelf_view;
    let selected: Option<(String, String)> = ctx.data(|data| data.get_temp(egui::Id::unique(SELECTED_TILE)));
    if nothing_listed(app, entries, show_user_brushes, filter) {
        no_results(app, ui, height);
        return;
    }

    egui::ScrollArea::vertical()
        .id_salt("shelf_scroll")
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
        .max_height(height)
        .show(ui, |ui| {
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                tiles(ui, |ui| {
                    for (entry, rank) in entries {
                        let is_selected = selected.as_ref().is_some_and(|(kind, id)| entry.identity() == (kind.as_str(), id.as_str()));
                        entry_tile(app, ui, &ctx, entry, view, is_selected, rank.is_some());
                    }
                });
                if show_user_brushes {
                    user_brushes(app, ui, filter);
                }
            });
        });
}

/// Whether the list would be empty: no tile, and no rows of saved brushes
fn nothing_listed(app: &TextureCraftApp, entries: &[(ShelfEntry, Option<usize>)], show_user_brushes: bool, filter: &SearchTerms) -> bool {
    let brush_rows = show_user_brushes && (filter.is_empty() || app.session.brush_presets.list.iter().any(|preset| filter.matches([preset.name.as_str()])));
    entries.is_empty() && !brush_rows
}

/// The empty list: a dim magnifier, "No results" and Reset query, centred in the list's place
fn no_results(app: &mut TextureCraftApp, ui: &mut Ui, height: f32) {
    let tokens = Tokens::get(ui.ctx());
    let width = ui.available_width();
    ui.allocate_ui_with_layout(vec2(width, height), egui::Layout::top_down(egui::Align::Center), |ui| {
        ui.set_min_size(vec2(width, height));
        ui.spacing_mut().item_spacing.y = 0.0;
        let block = NO_RESULTS_ICON_SIZE + NO_RESULTS_TEXT_SIZE * LINE_HEIGHT_FACTOR + NO_RESULTS_BUTTON_HEIGHT + NO_RESULTS_GAP * 2.0;
        ui.add_space(((height - block) * 0.5).max(0.0));
        crate::widgets::decorative_icon(ui, ic::MAGNIFYING_GLASS, egui::FontId::proportional(NO_RESULTS_ICON_SIZE), tokens.text_dim);
        ui.add_space(NO_RESULTS_GAP);

        // A library whose folder is gone says so instead
        let gone = app.ui.shelf_path.first().is_some_and(|library| app.library_files.is_missing(library));
        let message = if gone { tr("Folder not found") } else { tr("No results") };
        ui.label(RichText::new(message).font(crate::theme::semibold(NO_RESULTS_TEXT_SIZE)).color(tokens.text));
        ui.add_space(NO_RESULTS_GAP);
        ui.spacing_mut().button_padding.x = NO_RESULTS_BUTTON_PADDING;
        let reset = egui::Button::new(RichText::new(tr("Reset query")).size(NO_RESULTS_TEXT_SIZE))
            .fill(tokens.button)
            .stroke(Stroke::new(1.0, tokens.button_border))
            .min_size(vec2(0.0, NO_RESULTS_BUTTON_HEIGHT));
        if ui.add(reset).clicked() {
            crate::shelf_toolbar::reset_query(app);
        }
    });
}

/// Whether a library file is a saved smart mask (not a smart material)
pub(crate) fn is_saved_mask(path: &std::path::Path) -> bool {
    path.extension().is_some_and(|extension| extension == texturecraft_engine::smart_masks::SMART_MASK_EXT)
}

/// The search field: a live filter on names (and categories) with a clear button while it has text
fn search_field(app: &mut TextureCraftApp, ui: &mut Ui) {
    let tokens = Tokens::get(ui.ctx());
    ui.horizontal(|ui| {
        ui.label(RichText::new(ic::MAGNIFYING_GLASS).color(tokens.text_dim));
        let clear_width = if app.ui.shelf_filter.is_empty() { 0.0 } else { ui.spacing().interact_size.y + ui.spacing().item_spacing.x };
        let field = egui::TextEdit::singleline(&mut app.ui.shelf_filter).hint_text(tr("Search")).desired_width(ui.available_width() - clear_width);
        ui.add(field);
        if !app.ui.shelf_filter.is_empty() && ui.add(egui::Button::new(ic::X).frame(false)).on_hover_text(tr("Clear")).clicked() {
            app.ui.shelf_filter.clear();
        }
    });
}

/// The texts a saved smart material or mask file is searched by: its name and its folder's name
pub(crate) fn saved_texts(path: &std::path::Path) -> [&str; 2] {
    let folder = path.parent().and_then(|folder| folder.file_name()).and_then(|name| name.to_str()).unwrap_or_default();
    [saved_material_name(path), folder]
}

pub(crate) fn header(ui: &mut Ui, text: &str) {
    let tk = Tokens::get(ui.ctx());
    ui.add_space(2.0);
    ui.label(RichText::new(text).size(11.0).color(tk.text_dim));
}

pub(crate) fn tiles(ui: &mut Ui, body: impl FnOnce(&mut Ui)) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(TILE_GAP, TILE_GAP);
        body(ui);
    });
    ui.add_space(SECTION_GAP);
}

/// Read the user's saved smart materials (desktop library folder and the added library locations) unless they are already listed
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn scan_library(app: &mut TextureCraftApp) {
    if app.library.is_some() {
        return;
    }

    // A rescan reads the added libraries' pictures and brushes again too
    app.library_files.rescan();

    let saved_asset = |path: &std::path::PathBuf| {
        path.extension()
            .is_some_and(|extension| extension == "tcmat" || extension == MCMAT_EXT || extension == texturecraft_engine::smart_masks::SMART_MASK_EXT)
    };

    // The library folder, then each location added in Settings > Libraries
    let added = app.ui.prefs.libraries.iter().map(|location| std::path::PathBuf::from(location.path.trim()));
    let mut files: Vec<std::path::PathBuf> = std::iter::once(crate::library_dir())
        .chain(added.filter(|path| path.is_absolute()))
        .filter_map(|folder| std::fs::read_dir(folder).ok())
        .flatten()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(saved_asset)
        .collect();
    files.sort();
    files.dedup();
    app.library_stamps = files.iter().map(|path| (path.clone(), std::fs::metadata(path).map_or(0, |metadata| file_stamp(&metadata)))).collect();
    app.library = Some(files);
}

/// A number that changes when a file is written again: its modified time and length, mixed
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn file_stamp(metadata: &std::fs::Metadata) -> u64 {
    let modified = metadata.modified().ok().and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |since| since.as_nanos() as u64);
    modified ^ metadata.len().rotate_left(32)
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn scan_library(_: &mut TextureCraftApp) {}

/// A saved smart material's name: its file name without the extension
pub(crate) fn saved_material_name(path: &std::path::Path) -> &str {
    path.file_stem().and_then(|stem| stem.to_str()).unwrap_or(SAVED_MATERIAL_NAME)
}

/// The tile of `entry`, outlined when `selected`: a click applies it, a right-click opens its menu
fn entry_tile(app: &mut TextureCraftApp, ui: &mut Ui, ctx: &egui::Context, entry: &ShelfEntry, view: ShelfView, selected: bool, favorite: bool) {
    // An image removed this frame has nothing to show
    if let ShelfEntry::Image(name, _) = entry
        && !app.session.images.contains_key(name)
    {
        return;
    }

    let custom_file = crate::shelf_custom_preview::file_for(&app.ui.shelf_custom_previews, entry);
    let asset = entry.asset();
    let session = &app.session;
    let response = tile_in_view(
        ui,
        &mut app.thumbs,
        |ui, thumbs| custom_file.and_then(|file| thumbs.custom_preview(ui.ctx(), file)).or_else(|| entry.thumbnail(thumbs, session, ui.ctx())),
        |thumbs| match entry {
            ShelfEntry::SavedBrush { path: Some(path), .. } => Some(thumbs.saved_brush_preview(path, &session.images)),
            ShelfEntry::LibraryFile(file) if file.tab == Tab::Brushes => Some(thumbs.saved_brush_preview(&file.file, &session.images)),
            _ => entry.preview(session),
        },
        TileText { label: entry.label(), note: entry.includes_randomness().then(|| tr("Changes with the random seed")), glyph: entry.glyph() },
        asset.as_ref(),
        view,
    );

    if selected || entry.in_use(app) {
        let tokens = Tokens::get(ctx);
        let width = if selected { SELECTED_OUTLINE_WIDTH } else { IN_USE_OUTLINE_WIDTH };
        ui.painter().rect_stroke(response.rect, TILE_ROUNDING, Stroke::new(width, tokens.accent), egui::StrokeKind::Inside);
    }

    if entry.includes_randomness() {
        randomness_badge(ui.painter(), view.thumbnail_rect(response.rect));
    }

    // Every badge is read out, since a node keeps one description
    let mut badge_descriptions = Vec::new();
    if let Some(count) = first_tile_of_set(app, entry) {
        tile_count_badge(ui.painter(), view.thumbnail_rect(response.rect), count);
        badge_descriptions.push(trf("UV tile 1001 of a set of {count}", &[("count", &count)]));
    }
    if let ShelfEntry::Image(name, _) = entry
        && file_missing(app, ctx, name)
    {
        missing_badge(ui.painter(), view.thumbnail_rect(response.rect), &Tokens::get(ctx));
        badge_descriptions.push(tr("File not found").to_owned());
    }
    if favorite {
        crate::shelf_favorite::star(ui.painter(), view.thumbnail_rect(response.rect), Tokens::get(ctx).warning);
        badge_descriptions.push(tr("Favorite").to_owned());
    }
    if !badge_descriptions.is_empty() {
        ctx.accesskit_node_builder(response.id, |node| node.set_description(badge_descriptions.join(", ")));
    }

    if response.clicked() || response.secondary_clicked() {
        let (kind, id) = entry.identity();
        ctx.data_mut(|data| data.insert_temp(egui::Id::unique(SELECTED_TILE), (kind.to_string(), id.to_string())));
    }
    if response.clicked() {
        entry.activate(app);
    }

    crate::shelf_menu::show(app, &response, entry);
}

/// Asset tile with optional dragging and a larger hover preview, at the medium size
pub(crate) fn tile(
    ui: &mut Ui,
    thumbs: &mut Thumbs,
    texture: impl FnOnce(&Ui, &mut Thumbs) -> Option<egui::TextureHandle>,
    preview: impl FnOnce() -> ShelfPreview,
    label: &str,
    drag: Option<&Asset>,
) -> egui::Response {
    tile_in_view(ui, thumbs, texture, |_| Some(preview()), TileText { label, note: None, glyph: None }, drag, ShelfView::Medium)
}

/// A tile's name, a line its hover popup adds about the tile's marks, and the glyph it shows without a picture (none: the loading sign)
struct TileText<'a> {
    label: &'a str,
    note: Option<&'a str>,
    glyph: Option<&'static str>,
}

/// [`tile`] at `view`'s size: a grid tile with the name under the thumbnail, or a list row with it beside; `preview` runs on hover
fn tile_in_view(
    ui: &mut Ui,
    thumbs: &mut Thumbs,
    texture: impl FnOnce(&Ui, &mut Thumbs) -> Option<egui::TextureHandle>,
    preview: impl FnOnce(&mut Thumbs) -> Option<ShelfPreview>,
    text: TileText<'_>,
    drag: Option<&Asset>,
    view: ShelfView,
) -> egui::Response {
    let TileText { label, note, glyph } = text;
    let tokens = Tokens::get(ui.ctx());
    let sense = if drag.is_some() { Sense::click_and_drag() } else { Sense::click() };
    let (rect, response) = ui.allocate_exact_size(view.tile_size(ui.available_width()), sense);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let visible = ui.is_rect_visible(rect);
    let texture = if visible { texture(ui, thumbs) } else { None };
    if let Some(asset) = drag
        && response.drag_started()
    {
        response.dnd_set_drag_payload(ShelfDrag { asset: asset.clone(), label: label.to_string(), thumb: texture.clone() });
    }

    // A tile scrolled out of view draws nothing and can't be hovered, so a long list lays out only the names on screen
    if !visible {
        return response;
    }

    let painter = ui.painter();
    if response.hovered() || response.dragged() {
        painter.rect_filled(rect, TILE_ROUNDING, tokens.row_hover);
    }

    let image_rect = view.thumbnail_rect(rect);
    thumbnail(painter, texture.as_ref(), glyph, image_rect, &tokens);
    if view.name_beside() {
        let left = image_rect.right() + crate::shelf_view::LIST_NAME_GAP;
        let galley = painter.layout_job(one_line(label, rect.right() - left - LABEL_MARGIN, tokens.text));
        painter.galley(egui::pos2(left, rect.center().y - galley.size().y * 0.5), galley, tokens.text);
    } else {
        let galley = painter.layout_job(one_line(label, rect.width() - LABEL_MARGIN, tokens.text));
        painter.galley(egui::pos2(rect.center().x - galley.size().x * 0.5, image_rect.bottom() + LABEL_GAP), galley, tokens.text);
    }

    let big = if response.hovered() { preview(thumbs).and_then(|preview| big_preview(ui, thumbs, || preview)) } else { None };
    response.on_hover_ui(|ui| hover_preview(ui, texture.as_ref(), big.as_ref(), &TileText { label, note, glyph }, rect))
}

/// Whether the file project image `name` was imported from is gone; the answer is kept a moment, so the disk isn't asked every frame
pub(crate) fn file_missing(app: &TextureCraftApp, ctx: &egui::Context, name: &str) -> bool {
    // The browser keeps no paths to look at
    if cfg!(target_arch = "wasm32") {
        return false;
    }

    let Some(source) = app.session.doc.project.resource_sources.get(name) else { return false };
    let now = ctx.input(|input| input.time);
    let id = egui::Id::unique("shelf_missing_files");
    ctx.data_mut(|data| {
        let known: &mut std::collections::HashMap<String, (bool, f64)> = data.get_temp_mut_or_default(id);
        let answer = known.entry(source.path.clone()).or_insert((false, f64::NEG_INFINITY));
        if now - answer.1 >= MISSING_RECHECK_SECONDS {
            *answer = (!std::path::Path::new(&source.path).is_file(), now);
        }
        answer.0
    })
}

/// A warning sign on a dark disc at the thumbnail's top-left corner: the asset's file is gone
fn missing_badge(painter: &egui::Painter, thumbnail: egui::Rect, tokens: &Tokens) {
    let center = thumbnail.left_top() + vec2(MISSING_BADGE_RADIUS + BADGE_INSET, MISSING_BADGE_RADIUS + BADGE_INSET);
    painter.circle_filled(center, MISSING_BADGE_RADIUS, BADGE_DOT_RIM_COLOR);
    painter.text(center, egui::Align2::CENTER_CENTER, ic::WARNING, egui::FontId::proportional(MISSING_BADGE_RADIUS * MISSING_SIGN_SCALE), tokens.warning);
}

/// The size of the UV tile set whose tile 1001 `entry` is
fn first_tile_of_set(app: &TextureCraftApp, entry: &ShelfEntry) -> Option<usize> {
    let ShelfEntry::Image(name, _) = entry else { return None };
    let first = texturecraft_engine::core::UDIM_RANGE.start();
    app.session.doc.project.image_tile_sets.values().find(|tiles| tiles.get(first) == Some(name)).map(|tiles| tiles.len())
}

/// A dark pill at the thumbnail's bottom-left corner with a tile grid and `count`: the first tile of a UV tile set
fn tile_count_badge(painter: &egui::Painter, thumbnail: egui::Rect, count: usize) {
    let galley = painter.layout_no_wrap(format!("{} {count}", ic::SQUARES_FOUR), egui::FontId::proportional(TILE_COUNT_FONT_SIZE), BADGE_DOT_FILL);
    let size = galley.size() + vec2(2.0 * TILE_COUNT_PADDING, 0.0);
    let pill = egui::Rect::from_min_size(thumbnail.left_bottom() + vec2(BADGE_INSET, -BADGE_INSET - size.y), size);
    painter.rect_filled(pill, size.y * 0.5, BADGE_DOT_RIM_COLOR);
    painter.galley(pill.center() - galley.size() * 0.5, galley, BADGE_DOT_FILL);
}

/// Three light, dark-rimmed dots at the thumbnail's bottom-right corner: the asset includes randomness
fn randomness_badge(painter: &egui::Painter, thumbnail: egui::Rect) {
    let corner = thumbnail.right_bottom() - vec2(BADGE_INSET, BADGE_INSET);
    for offset in [vec2(0.0, 0.0), vec2(-BADGE_DOT_SPACING, 0.0), vec2(-BADGE_DOT_SPACING * 0.5, -BADGE_DOT_SPACING)] {
        painter.circle(corner + offset, BADGE_DOT_RADIUS, BADGE_DOT_FILL, Stroke::new(BADGE_DOT_RIM, BADGE_DOT_RIM_COLOR));
    }
}

/// A tile label on one line, cut with "…" past `width` points (the hover popup shows the whole name)
fn one_line(label: &str, width: f32, color: Color32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::single_section(label.to_string(), egui::TextFormat::simple(egui::FontId::proportional(LABEL_FONT_SIZE), color));
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    job
}

/// Start rendering during the popup delay once the pointer rests
fn big_preview(ui: &Ui, thumbs: &mut Thumbs, preview: impl FnOnce() -> ShelfPreview) -> Option<egui::TextureHandle> {
    let ctx = ui.ctx();
    let preview = preview();
    let requested_size_px = (BIG_PREVIEW_SIZE * ctx.pixels_per_point()).round() as usize;

    // High display scales must respect the orb camera's allocation limit
    let on_the_orb = matches!(
        &preview,
        ShelfPreview::SmartMask(_)
            | ShelfPreview::SavedSmart { .. }
            | ShelfPreview::Generator(_)
            | ShelfPreview::Curvature { .. }
            | ShelfPreview::GeneratorSet { .. }
            | ShelfPreview::SmartMaterial(_)
    );
    let size_px = if on_the_orb { requested_size_px.clamp(1, MAX_PREVIEW_SIZE_PX) } else { requested_size_px };

    // Scrolling moves tiles beneath a stationary pointer
    let idle_seconds = ui.input(|input| if input.is_scrolling() { 0.0 } else { input.pointer.time_since_last_movement().min(input.time_since_last_scroll()) });
    if idle_seconds >= BIG_PREVIEW_DWELL {
        return thumbs.big(ctx, preview, size_px);
    }

    ctx.request_repaint_after_secs(BIG_PREVIEW_DWELL - idle_seconds);
    thumbs.rendered_big(ctx, &preview, size_px)
}

/// `texture` drawn into `rect`, or a dim loading icon while it renders
fn thumbnail(painter: &egui::Painter, texture: Option<&egui::TextureHandle>, glyph: Option<&str>, rect: egui::Rect, tokens: &Tokens) {
    match (texture, glyph) {
        (Some(texture), _) => {
            painter.image(texture.id(), rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
        }
        (None, Some(glyph)) => {
            painter.rect_filled(rect, TILE_ROUNDING, tokens.field);
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, glyph, egui::FontId::proportional(rect.width() * GLYPH_SCALE), tokens.text_dim);
        }
        (None, None) => {
            let font = egui::FontId::proportional(rect.width() * LOADING_ICON_SCALE);
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                egui_phosphor::regular::ARROWS_CLOCKWISE,
                font,
                tokens.text_dim.gamma_multiply(LOADING_ICON_OPACITY),
            );
        }
    }
}

/// Use the thumbnail as a placeholder until the hover preview arrives; the text's note goes on the side away from the tile at `tile` (under the name below it, over the picture above it)
fn hover_preview(ui: &mut Ui, small: Option<&egui::TextureHandle>, big: Option<&egui::TextureHandle>, text: &TileText<'_>, tile: egui::Rect) {
    let &TileText { label, note, glyph } = text;
    let tokens = Tokens::get(ui.ctx());
    let above_tile = ui.max_rect().top() < tile.top();
    ui.set_max_width(BIG_PREVIEW_SIZE);
    ui.vertical_centered(|ui| {
        if let Some(note) = note.filter(|_| above_tile) {
            random_line(ui, note);
            ui.add_space(BIG_PREVIEW_LABEL_GAP);
        }
        let (rect, _) = ui.allocate_exact_size(vec2(BIG_PREVIEW_SIZE, BIG_PREVIEW_SIZE), Sense::hover());
        thumbnail(ui.painter(), big.or(small), glyph, rect, &tokens);
        ui.add_space(BIG_PREVIEW_LABEL_GAP);
        ui.label(label);
        if let Some(note) = note.filter(|_| !above_tile) {
            random_line(ui, note);
        }
    });
}

/// The hover preview's line about the tile's dots: the dots, then what they mean
fn random_line(ui: &mut Ui, meaning: &str) {
    let tokens = Tokens::get(ui.ctx());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = MARK_GAP;
        let (mark, _) = ui.allocate_exact_size(vec2(MARK_BOX, MARK_BOX), Sense::hover());
        randomness_badge(ui.painter(), mark);
        ui.label(RichText::new(meaning).size(MARK_LINE_SIZE).color(tokens.text_dim));
    });
}

/// Manage the user brush library through engine commands
pub(crate) fn user_brushes(app: &mut TextureCraftApp, ui: &mut Ui, filter: &SearchTerms) {
    let names: Vec<String> = app.session.brush_presets.list.iter().map(|preset| preset.name.clone()).filter(|name| filter.matches([name.as_str()])).collect();
    if !filter.is_empty() && names.is_empty() {
        return;
    }

    header(ui, tr("My brushes"));
    let rename_id = ui.make_persistent_id("brush_preset_rename");
    let mut renaming: Option<(String, String)> = ui.data_mut(|data| data.get_temp(rename_id));

    for name in names {
        ui.horizontal(|ui| {
            if renaming.as_ref().is_some_and(|(old, _)| *old == name) {
                let Some((old_name, new_name)) = renaming.as_mut() else { return };

                let edit = ui.add(egui::TextEdit::singleline(new_name).desired_width(120.0));
                let (confirmed, cancelled) =
                    (edit.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)), ui.input(|input| input.key_pressed(egui::Key::Escape)));
                if !edit.has_focus() && !confirmed && !cancelled {
                    edit.request_focus();
                }

                if confirmed {
                    // A failed rename is reported by the command; the row goes back to its name either way
                    app.run("brush.preset.rename", json!({"name": old_name, "to": new_name}));
                }
                if confirmed || cancelled {
                    renaming = None;
                }

                return;
            }

            let use_button =
                ui.add(egui::Button::selectable(false, format!("{}  {name}", ic::PAINT_BRUSH_BROAD))).on_hover_text(tr("Use this brush (with its size)"));
            if use_button.clicked() {
                app.run("brush.preset.apply", json!({"preset": name}));
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button(ic::TRASH).on_hover_text(tr("Delete this brush")).clicked() {
                    app.run("brush.preset.delete", json!({"name": name}));
                }
                if ui.small_button(ic::ARROWS_CLOCKWISE).on_hover_text(tr("Replace with the current brush")).clicked() {
                    app.run("brush.preset.store", json!({"name": name, "overwrite": true}));
                }
                if ui.small_button(ic::PENCIL_SIMPLE).on_hover_text(tr("Rename this brush")).clicked() {
                    renaming = Some((name.clone(), name.clone()));
                }
            });
        });
    }

    ui.data_mut(|data| match renaming {
        Some(rename) => {
            data.insert_temp(rename_id, rename);
        }
        None => {
            data.remove_temp::<(String, String)>(rename_id);
        }
    });

    ui.horizontal(|ui| {
        let name_id = ui.make_persistent_id("brush_preset_name");
        let mut new_name: String = ui.data_mut(|data| data.get_temp(name_id)).unwrap_or_default();
        ui.add(egui::TextEdit::singleline(&mut new_name).hint_text(tr("Brush name")).desired_width(110.0));
        if ui.add_enabled(!new_name.trim().is_empty(), egui::Button::new(tr("Save current brush"))).clicked()
            && app.run("brush.preset.store", json!({"name": new_name})).is_some()
        {
            new_name.clear();
        }
        ui.data_mut(|data| data.insert_temp(name_id, new_name));
    });
    ui.add_space(6.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_label_stays_on_one_line_ending_in_an_ellipsis() {
        let width = 60.0;
        let mut laid_out = None;
        let mut output = egui::Context::default().run_ui(egui::RawInput::default(), |ui| {
            laid_out = Some(ui.painter().layout_job(one_line("Steel Painted Rust Leaks Extra", width, Color32::WHITE)));
        });

        // The font atlas upload is not under test
        output.textures_delta.clear();
        let galley = laid_out.unwrap();

        assert_eq!(galley.rows.len(), 1);
        assert!(galley.size().x <= width);
        assert_eq!(galley.rows[0].glyphs.last().map(|glyph| glyph.chr), Some('…'));
    }

    /// Saved smart materials in a location added in Settings > Libraries are listed with the library folder's
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_shelf_lists_saved_materials_of_added_library_locations() {
        let dir = std::env::temp_dir().join(format!("tc-shelf-added-library-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let saved = dir.join("Rusty Plate.tcmat");
        std::fs::write(&saved, b"").unwrap();
        std::fs::write(dir.join("notes.txt"), b"").unwrap();
        let session = texturecraft_engine::Session::closed().unwrap();
        let context = egui::Context::default();
        let mut app = TextureCraftApp::new(&eframe::CreationContext::_new_kittest(context.clone()), session);
        scan_library(&mut app);

        let prefs = serde_json::json!({"prefs": {"libraries": [{"name": "plates", "path": dir}]}});
        assert_eq!(crate::control::handle(&mut app, &context, "ui.set", &prefs)["ok"], true);
        scan_library(&mut app);

        let listed = app.library.as_ref().unwrap();
        assert!(listed.contains(&saved), "{listed:?}");
        assert!(!listed.iter().any(|path| path.extension().is_some_and(|extension| extension == "txt")), "only saved assets are listed");

        let prefs = serde_json::json!({"prefs": {"libraries": []}});
        assert_eq!(crate::control::handle(&mut app, &context, "ui.set", &prefs)["ok"], true);
        scan_library(&mut app);

        assert!(!app.library.as_ref().unwrap().contains(&saved));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
