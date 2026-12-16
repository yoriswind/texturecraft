use std::sync::Arc;

use texturecraft_engine::core::BakePaintTarget;
use texturecraft_engine::geom::glam::Vec3;
use texturecraft_render::OverlayQuad;

use crate::TextureCraftApp;

#[derive(Clone)]
struct VectorCache {
    key: (u64, u64, usize, u64, u32),
    samples: Arc<Vec<(Vec3, Vec3, f32)>>,
    mesh_size: f32,
}

pub(crate) fn skew_overlay(app: &TextureCraftApp, ui: &egui::Ui) -> Vec<OverlayQuad> {
    let brush = app.ui.bake_paint_brush;
    if app.ui.mode != crate::state::Mode::Baking
        || !brush.on
        || brush.target != BakePaintTarget::Skew
        || brush.vector_opacity <= 0.0
        || brush.vector_length <= 0.0
        || app.session.bake_preview_takes_view()
    {
        return Vec::new();
    }

    let session = &app.session;
    let key = (session.project_id, session.mesh_id, session.ts(), session.revision, brush.vector_density);
    let id = ui.scope_id().with("bake_skew_vectors");
    let cache = ui.data(|data| data.get_temp::<VectorCache>(id)).filter(|entry| entry.key == key);
    let cache = cache.unwrap_or_else(|| {
        let samples = session
            .bake_cage_inputs(session.ts())
            .ok()
            .flatten()
            .and_then(|inputs| inputs.skew_vectors(brush.vector_density).ok())
            .unwrap_or_default();
        let (low, high) = session.mesh.bounds();
        let entry = VectorCache { key, samples: Arc::new(samples), mesh_size: (high - low).length() };
        ui.data_mut(|data| data.insert_temp(id, entry.clone()));
        entry
    });

    let eye = session.camera.eye();
    let length = brush.vector_length * cache.mesh_size;
    let mut arrows = Vec::with_capacity(cache.samples.len() * 3);
    for &(surface, direction, strength) in cache.samples.iter() {
        let from = surface - direction * length;
        let to = surface - direction * (length * 0.03);
        let side = direction.cross(eye - surface).normalize_or_zero();
        if side == Vec3::ZERO {
            continue;
        }

        let color = [0.9 * (1.0 - strength), 0.75 * strength, 0.025];
        let base = to - direction * (length * 0.26);
        let edge = side * (length * 0.12);
        let half_width = side * (length * 0.018);
        for (start, end) in [(from, to), (base + edge, to), (base - edge, to)] {
            arrows.push(OverlayQuad {
                corners: [start - half_width, end - half_width, end + half_width, start + half_width],
                color,
                opacity: brush.vector_opacity.clamp(0.0, 1.0),
            });
        }
    }
    arrows
}
