//! Split source triangles at UDIM boundaries.
//! The result retains a source triangle and barycentric coordinates for every output corner.
//! Consumers retain this correspondence when working topology differs from the source.

use texturecraft_geom::glam::{Vec2, Vec3, Vec4};
use texturecraft_geom::{Mesh, SubMesh};

use super::{TileOwner, triangle_owners};
use crate::{EngineError, Result};

const MAX_CELLS_PER_TRIANGLE: usize = 256;
const MAX_OUTPUT_TRIANGLES: usize = 4_000_000;
const MIN_UV_AREA: f32 = 1e-10;

#[derive(Clone, Copy, Debug)]
struct Corner {
    uv: Vec2,
    bary: Vec3,
}

#[derive(Debug)]
pub(crate) struct Correspondence {
    pub(crate) source_triangle: usize,
    pub(crate) bary: [Vec3; 3],
    pub(crate) owner: TileOwner,
}

pub(crate) struct Split {
    pub(crate) mesh: Mesh,
    pub(crate) triangles: Vec<Correspondence>,
}

fn fail(message: &str) -> EngineError {
    EngineError::Other(message.into())
}

fn clip(poly: &[Corner], axis: usize, boundary: f32, keep_greater: bool) -> Vec<Corner> {
    let distance = |c: Corner| if keep_greater { c.uv[axis] - boundary } else { boundary - c.uv[axis] };
    let mut result = Vec::new();
    let Some(&last) = poly.last() else { return result };
    let mut previous = last;
    let mut d0 = distance(previous);
    for &current in poly {
        let d1 = distance(current);
        if (d0 >= 0.0) != (d1 >= 0.0) {
            let t = d0 / (d0 - d1);
            let mut uv = previous.uv.lerp(current.uv, t);
            uv[axis] = boundary;
            result.push(Corner { uv, bary: previous.bary.lerp(current.bary, t) });
        }
        if d1 >= 0.0 {
            result.push(current);
        }
        previous = current;
        d0 = d1;
    }
    result
}

fn interpolate3(values: &[Vec3], corners: [usize; 3], bary: Vec3) -> Option<Vec3> {
    Some(*values.get(corners[0])? * bary.x + *values.get(corners[1])? * bary.y + *values.get(corners[2])? * bary.z)
}

fn interpolate4(values: &[Vec4], corners: [usize; 3], bary: Vec3) -> Option<Vec4> {
    Some(*values.get(corners[0])? * bary.x + *values.get(corners[1])? * bary.y + *values.get(corners[2])? * bary.z)
}

pub(crate) fn split(source: &Mesh) -> Result<Split> {
    source.validate().map_err(|e| fail(&e.to_string()))?;
    if source.tangents.iter().any(|v| !v.is_finite()) || source.colors.iter().any(|v| !v.is_finite()) {
        return Err(fail("Non-finite source vertex attributes"));
    }
    // Reject degenerate UVs even on the identity path.
    for t in 0..source.triangle_count() {
        let [a, b, c] = source.tri(t).ok_or_else(|| fail("Invalid source triangle"))?;
        let (a, b, c) = (source.uvs[a], source.uvs[b], source.uvs[c]);
        if !a.is_finite() || !b.is_finite() || !c.is_finite() || (b - a).perp_dot(c - a).abs() <= MIN_UV_AREA {
            return Err(fail("Degenerate or non-finite source UV triangle"));
        }
    }
    if let Ok(owners) = triangle_owners(source) {
        if owners.len() > MAX_OUTPUT_TRIANGLES {
            return Err(fail("Too many source triangles"));
        }
        let triangles = owners
            .into_iter()
            .enumerate()
            .map(|(source_triangle, owner)| Correspondence { source_triangle, bary: [Vec3::X, Vec3::Y, Vec3::Z], owner })
            .collect();
        return Ok(Split { mesh: source.clone(), triangles });
    }

    let mut mesh = Mesh { materials: source.materials.clone(), ..Mesh::default() };
    let mut triangles = Vec::new();
    let mut parts: Vec<_> = source.submeshes.iter().collect();
    parts.sort_by_key(|part| part.start);
    if parts.iter().any(|part| part.start % 3 != 0 || part.count % 3 != 0)
        || parts.windows(2).any(|pair| pair[0].start.checked_add(pair[0].count).is_none_or(|end| end > pair[1].start))
    {
        return Err(fail("Source parts overlap or do not align to triangles"));
    }
    let mut cursor = 0;
    let mut previous_part = None;
    for t in 0..source.triangle_count() {
        let corners = source.tri(t).ok_or_else(|| fail("Invalid source triangle"))?;
        let uv = corners.map(|i| source.uvs[i]);
        let lo = uv[0].min(uv[1]).min(uv[2]);
        let hi = uv[0].max(uv[1]).max(uv[2]);
        if lo.x < 0.0 || hi.x > 10.0 || lo.y < -99.0 || hi.y > 1.0 {
            return Err(fail("UVs lie outside supported UDIM tiles"));
        }
        // A vertex exactly on the upper edge belongs to the preceding cell.
        let (x0, x1) = (lo.x.floor() as i32, hi.x.ceil() as i32 - 1);
        let (y0, y1) = (lo.y.floor() as i32, hi.y.ceil() as i32 - 1);
        let cells = (x1 - x0 + 1) as usize * (y1 - y0 + 1) as usize;
        if cells > MAX_CELLS_PER_TRIANGLE {
            return Err(fail("Triangle spans too many UV cells"));
        }
        let start = u32::try_from(t.checked_mul(3).ok_or_else(|| fail("Source index overflow"))?).map_err(|_| fail("Source index overflow"))?;
        while cursor < parts.len() && start >= parts[cursor].start && start - parts[cursor].start >= parts[cursor].count {
            cursor += 1;
        }
        let part = parts.get(cursor).filter(|p| start >= p.start && start - p.start < p.count).ok_or_else(|| fail("Triangle has no source part"))?;
        let original = [Corner { uv: uv[0], bary: Vec3::X }, Corner { uv: uv[1], bary: Vec3::Y }, Corner { uv: uv[2], bary: Vec3::Z }];
        for y in y0..=y1 {
            for x in x0..=x1 {
                let mut poly = original.to_vec();
                for (axis, edge, greater) in [(0, x as f32, true), (0, x as f32 + 1.0, false), (1, y as f32, true), (1, y as f32 + 1.0, false)] {
                    poly = clip(&poly, axis, edge, greater);
                }
                for k in 1..poly.len().saturating_sub(1) {
                    let tri = [poly[0], poly[k], poly[k + 1]];
                    let area = (tri[1].uv - tri[0].uv).perp_dot(tri[2].uv - tri[0].uv).abs();
                    if area == 0.0 {
                        continue;
                    }
                    if area <= MIN_UV_AREA {
                        return Err(fail("Clipped UV triangle is too small to preserve"));
                    }
                    if triangles.len() >= MAX_OUTPUT_TRIANGLES {
                        return Err(fail("Split mesh exceeds triangle limit"));
                    }
                    let start = u32::try_from(mesh.indices.len()).map_err(|_| fail("Output index overflow"))?;
                    let material = part.material;
                    if previous_part == Some(cursor)
                        && let Some(last) = mesh.submeshes.last_mut()
                    {
                        last.count = last.count.checked_add(3).ok_or_else(|| fail("Part index overflow"))?;
                    } else {
                        mesh.submeshes.push(SubMesh { name: part.name.clone(), material, start, count: 3 });
                    }
                    previous_part = Some(cursor);
                    for corner in tri {
                        let index = u32::try_from(mesh.positions.len()).map_err(|_| fail("Vertex index overflow"))?;
                        mesh.positions.push(interpolate3(&source.positions, corners, corner.bary).ok_or_else(|| fail("Missing position"))?);
                        mesh.normals.push(interpolate3(&source.normals, corners, corner.bary).ok_or_else(|| fail("Missing normal"))?);
                        mesh.tangents.push(interpolate4(&source.tangents, corners, corner.bary).ok_or_else(|| fail("Missing tangent"))?);
                        if !source.colors.is_empty() {
                            mesh.colors.push(interpolate4(&source.colors, corners, corner.bary).ok_or_else(|| fail("Missing color"))?);
                        }
                        mesh.uvs.push(corner.uv);
                        mesh.indices.push(index);
                    }
                    // Hide generated edges and preserve the source polygon's hidden diagonals.
                    let mut hidden = 0;
                    for edge in 0..3 {
                        let a = tri[edge].bary;
                        let b = tri[(edge + 1) % 3].bary;
                        let source_edge = (0..3).find(|&i| a[(i + 2) % 3].abs() < 1e-6 && b[(i + 2) % 3].abs() < 1e-6);
                        if source_edge.is_none_or(|i| source.diagonals.get(t).copied().unwrap_or(0) & (1 << i) != 0) {
                            hidden |= 1 << edge;
                        }
                    }
                    mesh.diagonals.push(hidden);
                    triangles.push(Correspondence {
                        source_triangle: t,
                        bary: tri.map(|c| c.bary),
                        owner: TileOwner { material, udim: 1001 + x as u32 + 10 * (-y) as u32 },
                    });
                }
            }
        }
    }
    mesh.validate().map_err(|e| fail(&e.to_string()))?;
    Ok(Split { mesh, triangles })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Mesh {
        Mesh {
            positions: vec![Vec3::ZERO, Vec3::X, Vec3::Y],
            normals: vec![Vec3::Z; 3],
            tangents: vec![Vec4::new(1.0, 0.0, 0.0, 1.0); 3],
            colors: vec![Vec4::X, Vec4::Y, Vec4::Z],
            uvs: vec![Vec2::new(0.5, 0.1), Vec2::new(1.5, 0.1), Vec2::new(0.5, 0.9)],
            indices: vec![0, 1, 2],
            materials: vec!["shared".into()],
            submeshes: vec![SubMesh { name: "part".into(), material: 0, start: 0, count: 3 }],
            ..Mesh::default()
        }
    }

    #[test]
    fn crossing_preserves_source_and_barycentrics_in_both_cells() {
        let source = fixture();
        let original = source.clone();
        let result = split(&source).unwrap();
        assert_eq!(source, original);
        assert_eq!(result.triangles.len(), 3);
        for udim in [1001, 1002] {
            assert!(result.triangles.iter().any(|t| t.owner.udim == udim));
        }
        for (i, tri) in result.triangles.iter().enumerate() {
            assert_eq!(tri.source_triangle, 0);
            assert_eq!(tri.owner.material, 0);
            for (vertex, bary) in result.mesh.tri(i).unwrap().into_iter().zip(tri.bary) {
                let expected = source.positions[0] * bary.x + source.positions[1] * bary.y + source.positions[2] * bary.z;
                assert!((result.mesh.positions[vertex] - expected).length() < 1e-5);
                assert!((result.mesh.colors[vertex] - bary.extend(0.0)).length() < 1e-5);
            }
        }
        assert!(result.mesh.submeshes.iter().all(|p| p.name == "part"));
    }

    #[test]
    fn ordinary_mesh_keeps_identity_and_degenerate_uvs_fail() {
        let mut source = fixture();
        source.uvs[1].x = 0.9;
        let result = split(&source).unwrap();
        assert_eq!(result.mesh, source);
        assert_eq!(result.triangles[0].source_triangle, 0);
        source.uvs[2] = source.uvs[0];
        assert!(split(&source).is_err());
    }
}
