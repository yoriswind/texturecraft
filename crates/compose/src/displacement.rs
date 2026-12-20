//! CPU geometry for the viewport's height displacement and exports of the displaced surface.

pub mod subdivide;

use std::borrow::Borrow;

use texturecraft_core::Channel;
use texturecraft_geom::glam::{Vec2, Vec3, Vec4};
use texturecraft_geom::{Mesh, SubMesh};

use crate::Composite;
use subdivide::{Draw, Vertex};

/// A material's composited height and its viewport displacement strength.
#[derive(Clone, Copy)]
pub struct HeightSet<C> {
    pub material: usize,
    pub composite: C,
    pub height_strength: f32,
}

/// `mesh` subdivided like the viewport's dense copy and displaced by the height of the set over
/// each material (None when no set has height and a height strength).
pub fn displaced(mesh: &Mesh, sets: &[HeightSet<&Composite>]) -> Option<Mesh> {
    if !sets.iter().any(|s| s.height_strength != 0.0 && s.composite.channels.contains_key(&Channel::Height)) {
        return None;
    }

    displaced_geometry(mesh, sets.iter().copied(), false)
}

/// Displace as the settled 3D viewport samples its height textures. The caller supplies
/// the viewport's active strength for all materials. Each composite is consumed as its height
/// is sampled, so a caller can reconstruct a document set without holding every composite.
pub fn viewport_displaced<C: Borrow<Composite>>(mesh: &Mesh, sets: impl IntoIterator<Item = HeightSet<C>>) -> Option<Mesh> {
    displaced_geometry(mesh, sets, true)
}

fn displaced_geometry<C: Borrow<Composite>>(mesh: &Mesh, sets: impl IntoIterator<Item = HeightSet<C>>, viewport_sampling: bool) -> Option<Mesh> {
    let verts = subdivide::vertices(mesh);
    let draws = draws(mesh)?;
    let (lo, hi) = mesh.bounds();
    let world_per_uv = subdivide::world_per_uv(&verts, &mesh.indices).unwrap_or(((hi - lo).length() * 0.5).max(1e-3));
    let colors = if viewport_sampling { mesh.colors.as_slice() } else { &[] };
    let (dense, indices, dense_draws, colors) =
        subdivide::subdivide_with_colors(&verts, &mesh.indices, &draws, subdivide::level_for(mesh.triangle_count()), colors);
    // UV distance between neighbouring vertices: the viewport samples the mip that matches it.
    let spacing = 1.0 / ((indices.len() / 3).max(1) as f32 * 0.5).sqrt();
    let heights: Vec<_> = sets
        .into_iter()
        .map(|set| (set.material, set.height_strength, HeightSampler::new(set.composite.borrow(), set.height_strength, spacing, viewport_sampling)))
        .collect();
    if !heights.iter().any(|(_, _, height)| height.is_some()) {
        return None;
    }

    // Every dense vertex belongs to one triangle grid, so to one draw.
    let mut material = vec![usize::MAX; dense.len()];
    for &(start, count, m) in &dense_draws {
        for i in indices.get(start as usize..(start as usize).saturating_add(count as usize)).unwrap_or_default() {
            if let Some(slot) = material.get_mut(*i as usize) {
                *slot = m;
            }
        }
    }
    let lift = |v: &Vertex, m: usize| -> Vec3 {
        let p = Vec3::from(v.pos);
        let Some((_, strength, height)) = heights.iter().find(|(material, _, _)| *material == m) else { return p };
        let n = Vec3::from(v.nrm);
        let n = if viewport_sampling { n / n.length_squared().max(1e-12).sqrt() } else { n.normalize_or_zero() };
        let sample = height.as_ref().map_or(0.0, |h| h.sample(Vec2::from(v.uv)));
        p + n * (sample * *strength * world_per_uv / 16.0)
    };
    let positions: Vec<Vec3> = dense.iter().zip(&material).map(|(v, m)| lift(v, *m)).collect();
    Some(Mesh {
        positions,
        normals: dense.iter().map(|v| Vec3::from(v.nrm)).collect(),
        tangents: dense.iter().map(|v| Vec4::from(v.tan)).collect(),
        uvs: dense.iter().map(|v| Vec2::from(v.uv)).collect(),
        colors,
        submeshes: if mesh.submeshes.is_empty() {
            Vec::new()
        } else {
            dense_draws
                .iter()
                .zip(&mesh.submeshes)
                .map(|(&(start, count, material), part)| SubMesh { name: part.name.clone(), material, start, count })
                .collect()
        },
        indices,
        materials: mesh.materials.clone(),
        extra_uvs: Vec::new(),
        diagonals: Vec::new(),
    })
}

struct HeightSampler {
    lower: Heights,
    upper: Option<(Heights, f32)>,
}

impl HeightSampler {
    fn new(composite: &Composite, strength: f32, spacing: f32, viewport_sampling: bool) -> Option<Self> {
        if strength == 0.0 || !composite.channels.contains_key(&Channel::Height) {
            return None;
        }

        if !viewport_sampling {
            return Some(Self { lower: Heights::for_tracer(composite, spacing), upper: None });
        }

        // The renderer uploads padded height as Rgba16Float. Each lower mip is a linearly
        // filtered read of the previous level, rounded to f16 again by the render target.
        let (width, height) = (composite.resolution.max(1) as usize, composite.height.max(1) as usize);
        let lod = (width as f32 * spacing).log2().clamp(0.0, width.max(height).ilog2() as f32);
        let level = lod.floor() as u32;
        let quantize = |height| half::f16::from_f32(height).to_f32();
        let source = |x, y| quantize(composite.value(Channel::Height, x as u32, y as u32)[0]);
        let first = level.min(1);
        let (w, h) = ((width >> first).max(1), (height >> first).max(1));
        let mut lower = Heights::from_texels(w, h, |x, y| {
            if first == 0 {
                return source(x, y);
            }
            quantize(bilinear(Heights::texel_center(w, h, x, y), width, height, source))
        });
        for _ in first..level {
            lower = lower.next_mip();
        }
        let fraction = lod.fract();
        let upper = (fraction > 0.0).then(|| (lower.next_mip(), fraction));
        Some(Self { lower, upper })
    }

    fn sample(&self, uv: Vec2) -> f32 {
        let lower = self.lower.sample(uv);
        self.upper.as_ref().map_or(lower, |(upper, fraction)| lower + (upper.sample(uv) - lower) * fraction)
    }
}

/// One height image, sampled with bilinear filtering and clamped addressing.
struct Heights {
    w: usize,
    h: usize,
    data: Vec<f32>,
}

impl Heights {
    fn from_texels(w: usize, h: usize, mut value: impl FnMut(usize, usize) -> f32) -> Self {
        let mut data = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                data.push(value(x, y));
            }
        }
        Self { w, h, data }
    }

    fn texel_center(w: usize, h: usize, x: usize, y: usize) -> Vec2 {
        Vec2::new((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32)
    }

    fn next_mip(&self) -> Self {
        let (w, h) = ((self.w / 2).max(1), (self.h / 2).max(1));
        Self::from_texels(w, h, |x, y| half::f16::from_f32(self.sample(Self::texel_center(w, h, x, y))).to_f32())
    }

    fn for_tracer(composite: &Composite, spacing: f32) -> Self {
        let (w0, h0) = (composite.resolution.max(1), composite.height.max(1));
        let mip = (w0 as f32 * spacing).max(1.0).log2().floor().clamp(0.0, 6.0) as u32;
        let k = 1u32 << mip;
        let (w, h) = ((w0 / k).max(1), (h0 / k).max(1));
        let mut data = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                let mut sum = 0.0;
                for dy in 0..k {
                    for dx in 0..k {
                        sum += composite.value(Channel::Height, (x * k + dx).min(w0 - 1), (y * k + dy).min(h0 - 1))[0];
                    }
                }
                data.push(sum / (k * k) as f32);
            }
        }
        Self { w: w as usize, h: h as usize, data }
    }

    fn sample(&self, uv: Vec2) -> f32 {
        bilinear(uv, self.w, self.h, |x, y| self.data.get(y * self.w + x).copied().unwrap_or(0.0))
    }
}

fn bilinear(uv: Vec2, width: usize, height: usize, texel: impl Fn(usize, usize) -> f32) -> f32 {
    let at = |x: isize, y: isize| texel(x.clamp(0, width as isize - 1) as usize, y.clamp(0, height as isize - 1) as usize);
    let (fx, fy) = (uv.x * width as f32 - 0.5, uv.y * height as f32 - 0.5);
    if !(fx.is_finite() && fy.is_finite()) {
        return 0.0;
    }

    // Past one texel outside, every lookup clamps to the same edge texel. Clamp before
    // converting to integers so the addition below cannot overflow for a huge finite UV.
    let (fx, fy) = (fx.clamp(-1.0, width as f32), fy.clamp(-1.0, height as f32));
    let (x0, y0) = (fx.floor(), fy.floor());
    let (tx, ty) = (fx - x0, fy - y0);
    let (x0, y0) = (x0 as isize, y0 as isize);
    let top = at(x0, y0) * (1.0 - tx) + at(x0 + 1, y0) * tx;
    let bottom = at(x0, y0 + 1) * (1.0 - tx) + at(x0 + 1, y0 + 1) * tx;
    top * (1.0 - ty) + bottom * ty
}

/// Interpolate the source mesh's original UVs in the same triangle and vertex order as
/// [`displaced`]. The render mesh can use an atlas to sample the height channel while an
/// exported mesh keeps its original tile coordinates.
pub fn subdivided_uvs(mesh: &Mesh) -> Option<Vec<Vec2>> {
    let (dense, _, _) = subdivide::subdivide(&subdivide::vertices(mesh), &mesh.indices, &draws(mesh)?, subdivide::level_for(mesh.triangle_count()));
    Some(dense.into_iter().map(|v| Vec2::from(v.uv)).collect())
}

fn draws(mesh: &Mesh) -> Option<Vec<Draw>> {
    Some(if mesh.submeshes.is_empty() {
        vec![(0, u32::try_from(mesh.indices.len()).ok()?, 0)]
    } else {
        mesh.submeshes.iter().map(|s| (s.start, s.count, s.material)).collect()
    })
}

#[cfg(test)]
mod tests {
    use texturecraft_geom::primitives;

    use super::*;

    /// A plane's set with a uniform height.
    fn height_map(height: f32) -> Composite {
        let mut composite = Composite::new(&[Channel::BaseColor, Channel::Height], 64);
        if let Some(img) = composite.channels.get_mut(&Channel::Height) {
            for (x, y) in crate::all_tiles(64, 64) {
                img.tile_mut(x, y, &[texturecraft_texel::to_u16_signed(height)]);
            }
        }
        composite
    }

    /// Far-off UVs clamp to the nearest edge texel without overflow; NaN gives 0 and in-range sampling is unchanged.
    #[test]
    fn sampling_at_huge_or_far_uvs_clamps_to_the_edge_without_overflow() {
        let heights = Heights { w: 2, h: 2, data: vec![1.0, 2.0, 3.0, 4.0] };
        // x0 + 1 used to overflow for these (the cast to isize saturates at isize::MAX).
        for far in [1.0e30_f32, -1.0e30, f32::MAX, f32::MIN, 1.0e10] {
            assert!(heights.sample(Vec2::new(far, far)).is_finite());
        }
        assert_eq!(heights.sample(Vec2::new(1.0e30, 1.0e30)), 4.0);
        assert_eq!(heights.sample(Vec2::new(-1.0e30, -1.0e30)), 1.0);
        assert_eq!(heights.sample(Vec2::new(1.0e30, -1.0e30)), 2.0);
        assert_eq!(heights.sample(Vec2::new(f32::NAN, 0.5)), 0.0);
        // In range, bilinear is unchanged: the centre of the 2 x 2 is the mean.
        assert!((heights.sample(Vec2::new(0.5, 0.5)) - 2.5).abs() < 1e-6);
    }

    #[test]
    fn viewport_height_uses_the_fractional_mip() {
        let mut height = Composite::new(&[Channel::Height], 4);
        let tile = height.channels.get_mut(&Channel::Height).unwrap().tile_mut(0, 0, &[texturecraft_texel::to_u16_signed(0.0)]).unwrap();
        tile[0] = texturecraft_texel::to_u16_signed(1.0);
        let uv = Vec2::splat(0.125);
        let sampler = HeightSampler::new(&height, 1.0, 2.0f32.sqrt() / 4.0, true).unwrap();
        // At this texel center, mip 0 reads the high texel, and mip 1 averages its 2×2 block.
        assert!((sampler.sample(uv) - (1.0 + 0.25) * 0.5).abs() < 1e-3);
    }

    #[test]
    fn uniform_height_lifts_the_dense_plane_along_its_normal() {
        let plane = primitives::plane(2.0, 1);
        let composite = height_map(0.5);
        let height = HeightSet { material: 0, composite: &composite, height_strength: 0.0 };
        assert!(displaced(&plane, &[height]).is_none(), "no strength, nothing to displace");
        assert!(displaced(&plane, &[]).is_none());
        let height = HeightSet { material: 0, composite: &composite, height_strength: 2.0 };
        let m = displaced(&plane, &[height]).unwrap();
        assert!(m.triangle_count() > plane.triangle_count());
        assert_eq!((m.positions.len(), m.uvs.len(), m.normals.len()), (m.tangents.len(), m.positions.len(), m.positions.len()));
        // world per UV is 2 (a 2 × 2 plane over the UV square): 0.5 × 2 × 2 / 16.
        let n = plane.normals[0];
        let lift = m.positions.iter().map(|p| p.dot(n)).collect::<Vec<f32>>();
        assert!(lift.iter().all(|d| (d - 0.125).abs() < 1e-3), "{:?}", &lift[..4]);
        assert_eq!(m.uvs, subdivided_uvs(&plane).unwrap());
    }

    #[test]
    fn viewport_displacement_interpolates_authored_vertex_colors_with_the_uvs() {
        let mut plane = primitives::plane(2.0, 1);
        let color_at = |uv: Vec2| Vec4::new(uv.x, uv.y, 0.25, 0.25 + 0.5 * uv.x);
        let composite = height_map(0.5);
        let height = HeightSet { material: 0, composite: &composite, height_strength: 2.0 };
        let sets = [height];
        let uncolored = viewport_displaced(&plane, sets).unwrap();
        plane.colors = plane.uvs.iter().copied().map(color_at).collect();

        let colored = viewport_displaced(&plane, sets).unwrap();
        assert!(uncolored.colors.is_empty());
        assert_eq!(colored.indices, uncolored.indices);
        assert_eq!(colored.positions, uncolored.positions);
        assert_eq!(colored.colors.len(), colored.vertex_count());
        assert!(colored.uvs.contains(&Vec2::splat(0.5)));
        for (&uv, &color) in colored.uvs.iter().zip(&colored.colors) {
            assert!(color.abs_diff_eq(color_at(uv), 1e-6), "{uv:?}: {color:?}");
        }
    }
}
