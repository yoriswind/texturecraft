use serde::{Deserialize, Serialize};
use texturecraft_geom::{Mesh, glam::Vec3};

/// Which feature of the picked source polygon receives a path point.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MeshSnap {
    Vertex,
    Edge,
    EdgeCenter,
}

impl MeshSnap {
    /// Nearest feature of the picked polygon. Its source triangles come from the polygon partition.
    pub fn snap(self, mesh: &Mesh, triangles: &[u32], target: Vec3) -> Option<Vec3> {
        let mut best = None;
        let mut best_distance = f32::INFINITY;

        for &triangle in triangles {
            let triangle = triangle as usize;
            if triangle >= mesh.triangle_count() {
                continue;
            }

            let Some(vertices) = mesh.tri(triangle) else { continue };
            let diagonals = mesh.diagonals.get(triangle).copied().unwrap_or(0);
            for (side, (from, to)) in vertices.into_iter().zip(vertices.into_iter().cycle().skip(1)).enumerate() {
                if diagonals >> side & 1 != 0 {
                    continue;
                }

                let (Some(&from), Some(&to)) = (mesh.positions.get(from), mesh.positions.get(to)) else { continue };
                let candidate = match self {
                    Self::Vertex if target.distance_squared(to) < target.distance_squared(from) => to,
                    Self::Vertex => from,
                    Self::Edge => {
                        let edge = to - from;
                        let fraction = if edge.length_squared() > 0.0 { ((target - from).dot(edge) / edge.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
                        from + edge * fraction
                    }
                    Self::EdgeCenter => from.midpoint(to),
                };
                let distance = target.distance_squared(candidate);
                if distance < best_distance {
                    best = Some(candidate);
                    best_distance = distance;
                }
            }
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapping_uses_the_quad_boundary_even_next_to_the_triangulation_diagonal() {
        let mesh = Mesh {
            positions: vec![Vec3::ZERO, Vec3::X, Vec3::new(1.0, 1.0, 0.0), Vec3::Y],
            indices: vec![0, 1, 2, 0, 2, 3],
            diagonals: vec![0b100, 0b001],
            ..Mesh::default()
        };
        let at = Vec3::new(0.6, 0.55, 0.0);
        let polygon = [0, 1];
        assert_eq!(MeshSnap::Vertex.snap(&mesh, &polygon, at), Some(Vec3::new(1.0, 1.0, 0.0)));
        assert_eq!(MeshSnap::Edge.snap(&mesh, &polygon, at), Some(Vec3::new(1.0, 0.55, 0.0)));
        assert_eq!(MeshSnap::EdgeCenter.snap(&mesh, &polygon, at), Some(Vec3::new(1.0, 0.5, 0.0)));
    }
}
