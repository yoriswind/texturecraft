use std::sync::Arc;

use texturecraft_geom::glam::{Vec2, Vec3};
use texturecraft_geom::{Mesh, TrianglePartition};
use texturecraft_paint::path::MeshSnap;

use crate::Session;

/// Keeps the source-polygon partition for the last mesh and material used by path snapping.
#[derive(Clone, Default)]
pub struct PathSnapCache {
    source: Option<((u64, usize), Arc<TrianglePartition>)>,
}

impl PathSnapCache {
    /// Pick the visible surface exactly as the Path tool does, then snap within its source polygon.
    pub fn pick(&mut self, session: &Session, screen: Vec2, viewport: Vec2, mode: MeshSnap) -> Option<Vec3> {
        if !screen.is_finite() || !viewport.is_finite() || viewport.min_element() <= 0.0 {
            return None;
        }

        let hit = session.pick(screen, viewport)?;
        let mesh = &session.mesh;
        if mesh.diagonals.get(hit.tri as usize).copied().unwrap_or(0) == 0 {
            return mode.snap(mesh, std::slice::from_ref(&hit.tri), hit.pos);
        }

        let key = (session.mesh_id, hit.material);
        if self.source.as_ref().is_none_or(|(cached, _)| *cached != key) {
            self.source = Some((key, Arc::new(TrianglePartition::new(mesh, hit.material, diagonal_keys))));
        }

        let (_, polygons) = self.source.as_ref()?;
        mode.snap(mesh, polygons.group(hit.tri)?, hit.pos)
    }
}

/// The partition joins source triangles only along the importer-marked triangulation diagonals.
fn diagonal_keys(mesh: &Mesh, triangle: usize) -> Vec<(usize, usize)> {
    let Some(vertices) = mesh.tri(triangle) else { return Vec::new() };
    let diagonals = mesh.diagonals.get(triangle).copied().unwrap_or(0);
    (0..3)
        .filter(|side| diagonals >> side & 1 != 0)
        .map(|side| {
            let (from, to) = (vertices[side], vertices[(side + 1) % 3]);
            (from.min(to), from.max(to))
        })
        .collect()
}
