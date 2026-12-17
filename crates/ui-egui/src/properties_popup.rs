//! The Properties panel's contents in a popup at the cursor: a right click in the 3D or 2D view opens it

use egui::{PointerButton, Pos2, Rect, Ui};

use crate::TextureCraftApp;
use crate::held_dialogs::HeldDialogs;
use crate::property_sheet::SectionScope;
use crate::state::Mode;
use crate::theme::Tokens;

/// The popup's width, about the docked Properties panel's
const PROPERTIES_POPUP_WIDTH: f32 = 300.0;

/// Share of the view's height the popup fills before its contents scroll
const PROPERTIES_POPUP_MAX_HEIGHT_SHARE: f32 = 0.7;

/// Gap the popup keeps from the view's edges, so its border stays visible beside a split line
const PROPERTIES_POPUP_VIEW_MARGIN: f32 = 4.0;

/// The Properties popup over a view
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PropertiesPopup {
    /// Shown with its top-left corner at `at`, kept inside the view `bounds`
    Open { at: Pos2, bounds: Rect },
    /// Closed by a press outside it: until every button is up, that press neither paints nor reopens it
    Closing,
}

/// The popup's area, whose rect egui remembers between frames
pub fn area_id() -> egui::Id {
    egui::Id::unique("properties_popup")
}

/// Opens the popup for a routed context click while leaving drags to their gestures
pub(crate) fn open_on_right_click(app: &mut TextureCraftApp, ui: &Ui, response: &egui::Response, view: Rect, gesture_key_held: bool) {
    let free = app.ui.mode == Mode::Painting
        && app.properties_popup.is_none()
        && !app.session.stroke_active()
        && app.moving_on_model.is_none()
        && !gesture_key_held
        && !crate::viewport::focus_picking(ui.ctx())
        && crate::generator_point_pick::armed(ui.ctx()).is_none()
        && ui.input(|input| app.bindings.mouse(crate::keymap::Mouse::Context, input.modifiers));

    if !free || !response.clicked_by(PointerButton::Secondary) {
        return;
    }

    if let Some(at) = response.interact_pointer_pos() {
        app.properties_popup_owner = Some(ui.ctx().viewport_id());
        app.properties_popup = Some(PropertiesPopup::Open { at, bounds: view });
    }
}

/// Draws the open popup when it owns input, with outside presses and mode changes closing it
pub(crate) fn show(app: &mut TextureCraftApp, ctx: &egui::Context) {
    if app.properties_popup_owner.unwrap_or(egui::ViewportId::ROOT) != ctx.viewport_id() || !app.session.project_open || app.properties_popup.is_none() {
        return;
    }

    let child_escape = ctx.viewport_id() != egui::ViewportId::ROOT
        && matches!(app.properties_popup, Some(PropertiesPopup::Open { .. }))
        && !(app.layer_pick_list.is_some() && app.layer_popup_owner == app.properties_popup_owner)
        && !HeldDialogs::blocks_background_popup(ctx)
        && !egui::Popup::is_any_open(ctx)
        && crate::color_picker::open_window(ctx).is_none()
        && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    // Escape cancels an active eyedropper first.
    if child_escape && app.picking_color.take().is_none() {
        app.properties_popup = None;
        app.properties_popup_owner = None;
        return;
    }

    let (any_down, pressed_at) = ctx.input(|input| (input.pointer.any_down(), input.pointer.press_origin().filter(|_| input.pointer.any_pressed())));

    match app.properties_popup {
        _ if app.ui.mode != Mode::Painting => app.properties_popup = None,
        Some(PropertiesPopup::Closing) if !any_down => app.properties_popup = None,
        Some(PropertiesPopup::Open { .. }) => {
            // This foreground area sits outside the viewport's disabled Ui
            if HeldDialogs::blocks_background_popup(ctx) {
                return;
            }

            let shown = ctx.memory(|memory| memory.area_rect(area_id()));
            let in_picker = |at: egui::Pos2| crate::color_picker::open_window(ctx).is_some_and(|picker| picker.contains(at));
            let outside = pressed_at.is_some_and(|at| shown.is_some_and(|rect| !rect.contains(at)) && !in_picker(at));

            // A child picker or an eyedropper press can land outside the panel
            if outside && !egui::Popup::is_any_open(ctx) && app.picking_color.is_none() {
                app.properties_popup = Some(PropertiesPopup::Closing);
            }
        }
        _ => {}
    }

    let Some(PropertiesPopup::Open { at, bounds }) = app.properties_popup else { return };

    let tokens = Tokens::get(ctx);
    egui::Area::new(area_id()).order(egui::Order::Foreground).fixed_pos(at).constrain_to(bounds.shrink(PROPERTIES_POPUP_VIEW_MARGIN)).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).fill(tokens.panel).inner_margin(egui::Margin::ZERO).show(ui, |ui| {
            ui.set_width(PROPERTIES_POPUP_WIDTH);

            // The area's remembered size would otherwise cap the scroll height
            ui.set_max_height(bounds.height() * PROPERTIES_POPUP_MAX_HEIGHT_SHARE);

            // A floating bar would cover the sliders' right-aligned values
            ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();

            // The docked panel's jump tabs on the top edge stay put while the sections scroll under them
            let scope = SectionScope::Popup;
            if let Some(tabs) = crate::dock::properties_tabs(app) {
                crate::property_sheet::section_tabs(ui, scope, ui.style().visuals.menu_corner_radius.nw, &tabs);
            }
            crate::dock::pinned_brush_preview(app, ui);
            crate::property_sheet::in_scope(ui, scope, |ui| {
                // A popup that fits its rows keeps its size; one that scrolls goes on until its last section's top
                let area = egui::ScrollArea::vertical().id_salt("properties_popup_scroll");
                crate::dock::properties_scrolled(app, ui, area, crate::past_end::PastEnd::WhenScrolling);
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_closes_the_properties_popup_only_in_its_own_window() {
        let (mut harness, _) = crate::frame_gizmo::tests::fill_app("triplanar");
        let root = egui::ViewportId::ROOT;
        let child = egui::ViewportId::from_hash_of("properties child");
        let ctx = egui::Context::default();
        let popup = PropertiesPopup::Open { at: Pos2::ZERO, bounds: Rect::from_min_size(Pos2::ZERO, egui::vec2(600.0, 400.0)) };
        harness.state_mut().properties_popup = Some(popup);
        harness.state_mut().properties_popup_owner = Some(child);

        for (window, after) in [(root, Some(popup)), (child, None)] {
            let key = egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
            let mut input = egui::RawInput { viewport_id: window, events: vec![key], ..Default::default() };
            input.viewports.insert(child, egui::ViewportInfo { parent: Some(root), ..Default::default() });
            let mut output = ctx.run_ui(input, |ui| {
                assert_eq!(ui.ctx().viewport_id(), window);
                if window == root {
                    crate::menus::shortcuts(harness.state_mut(), ui.ctx());
                }
                show(harness.state_mut(), ui.ctx());
            });
            output.textures_delta.clear();
            assert_eq!(harness.state().properties_popup, after);
        }
        assert_eq!(harness.state().properties_popup_owner, None);
    }
}
