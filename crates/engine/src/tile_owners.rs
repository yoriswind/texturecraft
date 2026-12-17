//! Source-space triangle ownership for per-UV-tile texture sets.
//!
//! A triangle crossing a tile boundary cannot be assigned to one set without splitting it.
//! Refuse that layout before constructing a project rather than silently choosing its centroid.

use std::collections::BTreeMap;

use texturecraft_geom::Mesh;

use crate::{EngineError, Result};

/// Source material and UDIM identify a set independently of its display name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TileOwner {
    pub material: usize,
    pub udim: u32,
}

/// Resolve each source triangle to its material and tile. UV coordinates use a downward V axis.
/// Vertices on the outer edge belong to the triangle's interior tile.
pub fn triangle_owners(mesh: &Mesh) -> Result<Vec<TileOwner>> {
    (0..mesh.triangle_count())
        .map(|triangle| {
            let material = mesh.material_of(triangle).unwrap_or(0);
            let corners = mesh.tri(triangle).ok_or_else(|| EngineError::Other("Invalid triangle".into()))?;
            let mut uv = [texturecraft_geom::glam::Vec2::ZERO; 3];
            for (corner, vertex) in corners.into_iter().enumerate() {
                uv[corner] = *mesh.uvs.get(vertex).ok_or_else(|| EngineError::Other("Missing triangle UV".into()))?;
            }
            if uv.iter().any(|v| !v.is_finite()) {
                return Err(EngineError::Other("Non-finite triangle UV".into()));
            }
            let center = (uv[0] + uv[1] + uv[2]) / 3.0;
            let udim =
                texturecraft_core::project::udim_at(center.to_array()).ok_or_else(|| EngineError::Other("UVs lie outside UDIM tiles 1001..2000".into()))?;
            let col = center.x.floor();
            let row = center.y.floor();
            if uv.iter().any(|v| v.x < col || v.x > col + 1.0 || v.y < row || v.y > row + 1.0) {
                return Err(EngineError::Other("A triangle crosses a UV tile boundary".into()));
            }
            Ok(TileOwner { material, udim })
        })
        .collect()
}

/// Group source triangle indices without changing the source mesh or its material slots.
pub fn triangles_by_tile(mesh: &Mesh) -> Result<BTreeMap<TileOwner, Vec<usize>>> {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for (triangle, owner) in triangle_owners(mesh)?.into_iter().enumerate() {
        groups.entry(owner).or_default().push(triangle);
    }
    Ok(groups)
}
#[cfg(test)]
mod tests {
    use super::*;
    use texturecraft_geom::SubMesh;
    use texturecraft_geom::glam::{Vec2, Vec3};

    fn mesh() -> Mesh {
        Mesh {
            positions: vec![Vec3::ZERO; 6],
            uvs: vec![Vec2::new(0.1, 0.1), Vec2::new(0.8, 0.1), Vec2::new(0.1, 0.8), Vec2::new(1.1, 0.1), Vec2::new(1.8, 0.1), Vec2::new(1.1, 0.8)],
            indices: vec![0, 1, 2, 3, 4, 5],
            submeshes: vec![SubMesh { name: "shared".into(), material: 0, start: 0, count: 6 }],
            materials: vec!["shared".into()],
            ..Mesh::default()
        }
    }

    #[test]
    fn shared_material_has_distinct_tile_owners() {
        let groups = triangles_by_tile(&mesh()).unwrap();
        assert_eq!(groups.get(&TileOwner { material: 0, udim: 1001 }), Some(&vec![0]));
        assert_eq!(groups.get(&TileOwner { material: 0, udim: 1002 }), Some(&vec![1]));
    }

    #[test]
    fn crossing_triangle_is_rejected() {
        let mut mesh = mesh();
        mesh.uvs[0].x = 1.2;
        assert!(triangle_owners(&mesh).is_err());
    }

    #[test]
    fn tile_edge_vertices_belong_to_the_triangle_interior() {
        let mut mesh = mesh();
        mesh.uvs[1].x = 1.0;
        assert_eq!(triangle_owners(&mesh).unwrap()[0].udim, 1001);
    }
}

/// A working mesh with one material slot per source material/tile pair.
/// Triangle order and all vertex attributes are retained for source-space correspondence.
pub fn working_mesh(source: &Mesh) -> Result<(Mesh, Vec<TileOwner>)> {
    let triangles = triangle_owners(source)?;
    let owners: Vec<_> = triangles.iter().copied().collect::<std::collections::BTreeSet<_>>().into_iter().collect();
    let slots: BTreeMap<_, _> = owners.iter().copied().enumerate().map(|(slot, owner)| (owner, slot)).collect();
    let mut working = source.clone();
    working.materials =
        owners.iter().map(|owner| format!("{} {}", source.materials.get(owner.material).map_or("Default", String::as_str), owner.udim)).collect();
    working.submeshes.clear();
    let mut parts: Vec<_> = source.submeshes.iter().collect();
    parts.sort_by_key(|part| part.start);
    let mut cursor = 0;
    let mut previous_part = None;
    for (triangle, owner) in triangles.into_iter().enumerate() {
        let slot = slots[&owner];
        let start = u32::try_from(triangle.checked_mul(3).ok_or_else(|| EngineError::Other("Mesh index overflow".into()))?)
            .map_err(|_| EngineError::Other("Mesh index overflow".into()))?;
        while cursor < parts.len() && start >= parts[cursor].start && start - parts[cursor].start >= parts[cursor].count {
            cursor += 1;
        }
        let part = parts
            .get(cursor)
            .filter(|part| start >= part.start && start - part.start < part.count)
            .ok_or_else(|| EngineError::Other("Triangle has no source part".into()))?;
        if let Some(previous) = working.submeshes.last_mut()
            && previous_part == Some(cursor)
            && previous.material == slot
            && previous.start.checked_add(previous.count) == Some(start)
        {
            previous.count = previous.count.checked_add(3).ok_or_else(|| EngineError::Other("Mesh index overflow".into()))?;
        } else {
            working.submeshes.push(texturecraft_geom::SubMesh { name: part.name.clone(), material: slot, start, count: 3 });
        }
        previous_part = Some(cursor);
    }
    Ok((working, owners))
}

/// Build the same packed geometry used by the session's set caches. The returned
/// owners retain the original material identity for source-space export and reload.
pub fn packed_working_mesh(source: &Mesh, resolution: u32) -> Result<(std::sync::Arc<Mesh>, texturecraft_core::Project, Vec<TileOwner>)> {
    let (working, owners) = working_mesh(source)?;
    let mut project = texturecraft_core::Project::new("Per-tile working mesh", "");
    for (slot, owner) in owners.iter().enumerate() {
        let mut set = texturecraft_core::TextureSet::new(working.materials[slot].clone(), slot, resolution);
        set.uv_tiles = vec![owner.udim];
        project.texture_sets.push(set);
    }
    let mesh = crate::session::tiled_mesh(&std::sync::Arc::new(working), &project);
    Ok((mesh, project, owners))
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    use texturecraft_geom::SubMesh;
    use texturecraft_geom::glam::{Vec2, Vec3};

    #[test]
    fn packed_sets_keep_source_triangle_correspondence() {
        let source = Mesh {
            positions: vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z, Vec3::X + Vec3::Z, Vec3::Y + Vec3::Z],
            uvs: vec![Vec2::new(0.1, 0.1), Vec2::new(0.8, 0.1), Vec2::new(0.1, 0.8), Vec2::new(1.1, 0.1), Vec2::new(1.8, 0.1), Vec2::new(1.1, 0.8)],
            indices: vec![0, 1, 2, 3, 4, 5],
            submeshes: vec![SubMesh { name: "shared".into(), material: 0, start: 0, count: 6 }],
            materials: vec!["shared".into()],
            ..Mesh::default()
        };
        let original = source.clone();
        let (packed, project, owners) = packed_working_mesh(&source, 128).unwrap();
        assert_eq!(source, original);
        assert_eq!(owners, vec![TileOwner { material: 0, udim: 1001 }, TileOwner { material: 0, udim: 1002 }]);
        assert_eq!(packed.material_of(0), Some(0));
        assert_eq!(packed.material_of(1), Some(1));
        assert_eq!(packed.triangle_count(), source.triangle_count());
        for set in &project.texture_sets {
            let cache = crate::session::SetCache::new(&packed, set).unwrap();
            assert!(!cache.covered_tiles.is_empty());
        }
    }
}

#[cfg(test)]
mod session_tests {
    use super::*;
    use texturecraft_geom::SubMesh;
    use texturecraft_geom::glam::{Vec2, Vec3, Vec4};

    #[test]
    fn session_picks_distinct_tiles_and_preserves_named_parts() {
        let source = Mesh {
            positions: vec![
                Vec3::new(-3.0, 0.0, 0.0),
                Vec3::new(-2.0, 0.0, 0.0),
                Vec3::new(-3.0, 1.0, 0.0),
                Vec3::new(-1.0, 0.0, 0.0),
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(-1.0, 1.0, 0.0),
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(2.0, 0.0, 0.0),
                Vec3::new(1.0, 1.0, 0.0),
            ],
            normals: vec![Vec3::Z; 9],
            tangents: vec![Vec4::new(1.0, 0.0, 0.0, 1.0); 9],
            uvs: vec![
                Vec2::new(0.1, 0.1),
                Vec2::new(0.8, 0.1),
                Vec2::new(0.1, 0.8),
                Vec2::new(0.1, 0.1),
                Vec2::new(0.8, 0.1),
                Vec2::new(0.1, 0.8),
                Vec2::new(1.1, 0.1),
                Vec2::new(1.8, 0.1),
                Vec2::new(1.1, 0.8),
            ],
            indices: (0..9).collect(),
            submeshes: vec![
                SubMesh { name: "left".into(), material: 0, start: 0, count: 3 },
                SubMesh { name: "middle".into(), material: 0, start: 3, count: 3 },
                SubMesh { name: "right".into(), material: 0, start: 6, count: 3 },
            ],
            materials: vec!["shared".into()],
            ..Mesh::default()
        };
        let (working, owners) = working_mesh(&source).unwrap();
        assert_eq!(working.submeshes.iter().map(|part| part.name.as_str()).collect::<Vec<_>>(), vec!["left", "middle", "right"]);
        let mut session = crate::Session::new_project_tiled("Tiles", working, "fixture", None, 128, Some(true)).unwrap();
        // This fixture exercises the real session cache and picking path while keeping the
        // original source separate. Production save/reload needs a persisted ownership map.
        session.source = std::sync::Arc::new(source.clone());
        assert_eq!(session.source_mesh(), source);
        assert_eq!(owners.len(), 2);
        let viewport = Vec2::new(1280.0, 800.0);
        for (triangle, expected) in [(0, 0), (1, 0), (2, 1)] {
            let [a, b, c] = source.tri(triangle).unwrap();
            let point = (source.positions[a] + source.positions[b] + source.positions[c]) / 3.0;
            let ndc = session.camera.project(point, viewport.x / viewport.y).unwrap();
            let screen = Vec2::new((ndc.x * 0.5 + 0.5) * viewport.x, (0.5 - ndc.y * 0.5) * viewport.y);
            let hit = session.pick(screen, viewport).unwrap();
            assert_eq!(hit.tri as usize, triangle);
            assert_eq!(session.texture_set_of_material(hit.material), Some(expected));
        }
    }
}
