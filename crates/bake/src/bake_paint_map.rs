use std::collections::BTreeMap;
use std::sync::Arc;

use crate::BakeError;
use texturecraft_geom::glam::{DVec2, Vec2};

/// Hardest brush edge: a fully hard edge would divide by zero in the falloff
const MAX_HARDNESS: f32 = 0.999;
/// Dab spacing along a stroke as a share of the brush radius, so dabs overlap into a line
const DAB_SPACING_PER_RADIUS: f32 = 0.25;
/// Smallest dab spacing in UV units
const MIN_DAB_SPACING: f32 = 1e-5;
/// Largest dab count whose indices f32 still tells apart (2^24): longer segments are dabbed from
/// their part within reach of the map
const EXACT_DAB_INDEX: f64 = 16_777_216.0;

#[derive(Clone, Debug, PartialEq)]
pub struct BakePaintMap {
    pub width: u32,
    pub height: u32,
    /// The original dense values over the texture set UV atlas
    pub values: Vec<f32>,
    cage_overlay: Option<CagePaintOverlay>,
    cage_inverted: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum CageBlend {
    Add,
    Normal,
    Lighten,
}

#[derive(Clone, Copy, PartialEq)]
pub struct CageBrush {
    /// Zero keeps the unpainted frontal distance, while positive values increase it.
    pub strength: f32,
    pub radius: f32,
    pub hardness: f32,
    pub flow: f32,
    pub spacing: f32,
    pub dabs_only: bool,
    pub blend: CageBlend,
}

pub type BakeTip<'a> = &'a dyn Fn(Vec2, f32, u32) -> f32;

const CAGE_TILE_SIDE: usize = 32;
type CageTile = Arc<[[f32; 2]]>;

/// Authored coverage and premultiplied absolute multiplier, sampled separately from the old cage.
#[derive(Clone, Debug, PartialEq)]
struct CagePaintOverlay {
    size: [u32; 2],
    tiles: BTreeMap<(usize, usize), CageTile>,
}

impl CagePaintOverlay {
    fn new(size: [u32; 2]) -> Self {
        Self { size, tiles: BTreeMap::new() }
    }

    fn texel(&self, x: usize, y: usize) -> [f32; 2] {
        let tile = (x / CAGE_TILE_SIDE, y / CAGE_TILE_SIDE);
        let offset = (y % CAGE_TILE_SIDE) * CAGE_TILE_SIDE + x % CAGE_TILE_SIDE;
        self.tiles.get(&tile).and_then(|values| values.get(offset)).copied().unwrap_or_default()
    }

    fn set_texel(&mut self, x: usize, y: usize, value: [f32; 2]) {
        let tile = (x / CAGE_TILE_SIDE, y / CAGE_TILE_SIDE);
        let offset = (y % CAGE_TILE_SIDE) * CAGE_TILE_SIDE + x % CAGE_TILE_SIDE;
        let values = self.tiles.entry(tile).or_insert_with(|| vec![[0.0; 2]; CAGE_TILE_SIDE * CAGE_TILE_SIDE].into());
        if let Some(texel) = Arc::make_mut(values).get_mut(offset) {
            *texel = value;
        }
    }

    fn bounds(&self) -> Option<[Vec2; 2]> {
        let &(first_x, first_y) = self.tiles.keys().next()?;
        let (low, high) = self
            .tiles
            .keys()
            .fold(([first_x, first_y], [first_x, first_y]), |(low, high), &(x, y)| ([low[0].min(x), low[1].min(y)], [high[0].max(x), high[1].max(y)]));
        let scale = Vec2::new(self.size[0] as f32, self.size[1] as f32);
        // Include a full extra texel around the bilinear support before skipping samples
        let low = Vec2::new((low[0] * CAGE_TILE_SIDE) as f32, (low[1] * CAGE_TILE_SIDE) as f32) - Vec2::ONE;
        let high = Vec2::new(((high[0] + 1) * CAGE_TILE_SIDE) as f32, ((high[1] + 1) * CAGE_TILE_SIDE) as f32) + Vec2::ONE;
        Some([low / scale, high / scale])
    }

    fn sample(&self, uv: Vec2) -> [f32; 2] {
        if self.tiles.is_empty() {
            return [0.0; 2];
        }

        sample_texels(self.size, uv, |x, y| self.texel(x, y))
    }
}

impl BakePaintMap {
    pub fn constant(value: f32) -> BakePaintMap {
        Self::from_values(1, 1, vec![value])
    }

    pub fn from_values(width: u32, height: u32, values: Vec<f32>) -> Self {
        Self { width, height, values, cage_overlay: None, cage_inverted: false }
    }

    pub fn cage_overlay_size(&self) -> Option<[u32; 2]> {
        self.cage_overlay.as_ref().map(|overlay| overlay.size)
    }

    pub fn has_cage_overlay(&self) -> bool {
        self.cage_inverted || self.cage_overlay.as_ref().is_some_and(|overlay| !overlay.tiles.is_empty())
    }

    pub fn cage_inverted(&self) -> bool {
        self.cage_inverted
    }

    pub fn invert_cage(&mut self) {
        self.cage_inverted = !self.cage_inverted;
    }

    pub fn cage_overlay_tiles(&self) -> impl Iterator<Item = ([u32; 2], Arc<[[f32; 2]]>)> + '_ {
        self.cage_overlay.iter().flat_map(|overlay| overlay.tiles.iter().map(|(&(x, y), samples)| ([x as u32, y as u32], Arc::clone(samples))))
    }

    pub fn restore_cage_overlay(
        &mut self,
        size: [u32; 2],
        inverted: bool,
        tiles: impl IntoIterator<Item = ([u32; 2], Arc<[[f32; 2]]>)>,
    ) -> Result<(), BakeError> {
        crate::texel_count(u64::from(size[0]), u64::from(size[1]), 2)?;
        let mut overlay = CagePaintOverlay::new(size);
        for ([x, y], samples) in tiles {
            if x >= size[0].div_ceil(CAGE_TILE_SIDE as u32)
                || y >= size[1].div_ceil(CAGE_TILE_SIDE as u32)
                || samples.len() != CAGE_TILE_SIDE * CAGE_TILE_SIDE
                || samples.iter().any(|[alpha, value]| !(0.0..=1.0).contains(alpha) || !(0.0..=2.0 * *alpha).contains(value))
                || overlay.tiles.insert((x as usize, y as usize), samples).is_some()
            {
                return Err(BakeError::Invalid("invalid cage paint coverage tile".into()));
            }
        }
        self.cage_inverted = inverted;
        self.cage_overlay = Some(overlay);
        Ok(())
    }

    pub fn cage_coverage(&self, uv: Vec2) -> f32 {
        self.cage_overlay.as_ref().map_or(0.0, |overlay| overlay.sample(uv)[0].clamp(0.0, 1.0))
    }

    pub fn paint_cage_tiles(&mut self, points: &[Vec2], brush: CageBrush, size: [u32; 2], layout: &texturecraft_core::BlockScales) -> Result<(), BakeError> {
        self.paint_cage_samples(points, brush, size, layout, None)
    }

    pub fn paint_cage_samples(
        &mut self,
        points: &[Vec2],
        brush: CageBrush,
        size: [u32; 2],
        layout: &texturecraft_core::BlockScales,
        tip: Option<BakeTip<'_>>,
    ) -> Result<(), BakeError> {
        self.paint_cage_samples_with_boundary(points, brush, size, layout, tip, false)
    }

    /// Paint a path whose first sample may already have been stamped by the previous segment.
    /// Explicit dab lists always retain every supplied sample.
    pub fn paint_cage_samples_with_boundary(
        &mut self,
        points: &[Vec2],
        brush: CageBrush,
        size: [u32; 2],
        layout: &texturecraft_core::BlockScales,
        tip: Option<BakeTip<'_>>,
        skip_first: bool,
    ) -> Result<(), BakeError> {
        let CageBrush { strength, radius, hardness, flow, spacing, dabs_only, blend } = brush;
        if ![strength, radius, hardness, flow, spacing].into_iter().all(f32::is_finite)
            || radius <= 0.0
            || spacing <= 0.0
            || size.contains(&0)
            || points.iter().any(|point| !point.is_finite())
        {
            return Err(BakeError::Invalid("the cage brush needs finite values, a positive radius and spacing, and a nonempty map".into()));
        }

        self.validate()?;
        crate::texel_count(u64::from(size[0]), u64::from(size[1]), 2)?;
        let overlay = self.cage_overlay.get_or_insert_with(|| CagePaintOverlay::new(size));
        let [width, height] = overlay.size;
        let size = [width as usize, height as usize];
        let base_size = [self.width, self.height];
        let base = &self.values;
        let inverted = self.cage_inverted;
        let strength = strength.clamp(-1.0, 1.0);
        let flow = flow.clamp(0.0, 1.0);
        let hardness = hardness.clamp(0.0, MAX_HARDNESS);
        Self::rasterize_stroke(size, points, [radius, hardness], ((!dabs_only).then_some(spacing), skip_first), layout, tip, |index, falloff| {
            let weight = falloff * flow;
            if weight == 0.0 {
                return;
            }

            let (x, y) = (index % size[0], index / size[0]);
            let uv = Vec2::new((x as f32 + 0.5) / width as f32, (y as f32 + 0.5) / height as f32);
            let [legacy] = sample_texels(base_size, uv, |x, y| [base.get(y * base_size[0].max(1) as usize + x).copied().unwrap_or_default()]);
            let legacy = legacy.clamp(0.0, 1.0);
            let [coverage, premultiplied] = overlay.texel(x, y);
            let current = cage_polarity(inverted, composite_cage(legacy, coverage, premultiplied));
            let target = match blend {
                CageBlend::Add => (current + strength).clamp(0.0, 2.0),
                CageBlend::Normal => 1.0 + strength,
                CageBlend::Lighten => current.max(1.0 + strength),
            };
            let target = cage_polarity(inverted, target);
            overlay.set_texel(x, y, [weight + (1.0 - weight) * coverage, weight * target + (1.0 - weight) * premultiplied]);
        });
        Ok(())
    }

    /// Mix a finished stroke back onto the state it began from, independent of per-dab flow.
    pub fn apply_stroke_opacity(&mut self, before: &Self, opacity: f32) -> Result<(), BakeError> {
        if let Some(overlay) = self.cage_overlay.as_mut() {
            if before.cage_overlay_size().is_some_and(|size| size != overlay.size) || before.cage_inverted != self.cage_inverted {
                return Err(BakeError::Invalid("the cage map changed during the stroke".into()));
            }

            for (coord, samples) in &mut overlay.tiles {
                let old = before.cage_overlay.as_ref().and_then(|old| old.tiles.get(coord));
                for (index, [coverage, amount]) in Arc::make_mut(samples).iter_mut().enumerate() {
                    let [start_coverage, start_amount] = old.and_then(|tile| tile.get(index)).copied().unwrap_or_default();
                    *coverage = (start_coverage + (*coverage - start_coverage) * opacity).clamp(0.0, 1.0);
                    *amount = (start_amount + (*amount - start_amount) * opacity).clamp(0.0, 2.0 * *coverage);
                }
            }
            return Ok(());
        }

        let earlier;
        let before = if before.width == self.width && before.height == self.height {
            before
        } else {
            earlier = before.resized(self.width, self.height)?;
            &earlier
        };
        for (value, old) in self.values.iter_mut().zip(&before.values) {
            *value = *old + (*value - *old) * opacity;
        }
        Ok(())
    }

    /// Replace the authored cage amount at texels selected by the caller's UV raster.
    pub fn fill_cage(&mut self, size: [u32; 2], selected: impl Iterator<Item = usize>, strength: f32) -> Result<(), BakeError> {
        let count = crate::texel_count(u64::from(size[0]), u64::from(size[1]), 1)?;
        if count == 0 || !strength.is_finite() || self.cage_overlay_size().is_some_and(|old| old != size) {
            return Err(BakeError::Invalid("cage fill does not match the paint map".into()));
        }

        let value = cage_polarity(self.cage_inverted, 1.0 + strength.clamp(-1.0, 1.0));
        let overlay = self.cage_overlay.get_or_insert_with(|| CagePaintOverlay::new(size));
        let width = size[0] as usize;
        for index in selected.filter(|&index| index < count) {
            overlay.set_texel(index % width, index / width, [1.0, value]);
        }
        Ok(())
    }

    /// Carry coverage and amount independently through bake-atlas or texture-tile remapping.
    pub fn copy_cage_overlay_from(&mut self, old: &Self, size: [u32; 2], source: impl Fn(Vec2) -> Option<Vec2>) -> Result<(), BakeError> {
        self.cage_inverted = old.cage_inverted;
        let Some(old) = &old.cage_overlay else { return Ok(()) };
        crate::texel_count(u64::from(size[0]), u64::from(size[1]), 2)?;
        let mut overlay = CagePaintOverlay::new(size);
        let Some(bounds) = old.bounds() else {
            self.cage_overlay = Some(overlay);
            return Ok(());
        };

        for y in 0..size[1] {
            for x in 0..size[0] {
                let uv = Vec2::new((x as f32 + 0.5) / size[0] as f32, (y as f32 + 0.5) / size[1] as f32);
                if let Some(uv) = source(uv) {
                    let lookup = uv.clamp(Vec2::ZERO, Vec2::ONE);
                    if !lookup.cmpge(bounds[0]).all() || !lookup.cmple(bounds[1]).all() {
                        continue;
                    }
                    let sample = old.sample(uv);
                    if sample[0] > 0.0 {
                        overlay.set_texel(x as usize, y as usize, sample);
                    }
                }
            }
        }
        self.cage_overlay = Some(overlay);
        Ok(())
    }

    pub fn validate(&self) -> Result<(), BakeError> {
        let invalid = |m: &str| Err(BakeError::Invalid(m.into()));
        let texels = u64::from(self.width) * u64::from(self.height);
        if self.width == 0 || self.height == 0 || self.values.len() as u64 != texels {
            return invalid("the bake paint map's size doesn't match its values");
        }

        if self.values.iter().any(|v| !v.is_finite()) {
            return invalid("the bake paint map has a value that is not a finite number");
        }

        Ok(())
    }

    pub fn resized(&self, width: u32, height: u32) -> Result<BakePaintMap, BakeError> {
        if width == 0 || height == 0 {
            return Err(BakeError::Invalid(format!("a {width} × {height} bake paint map has no texels")));
        }

        let mut values = crate::texel_buffer(width, height, 1, 0.0)?;
        for (y, row) in values.chunks_mut(width as usize).enumerate() {
            let v = (y as f32 + 0.5) / height as f32;
            for (x, value) in row.iter_mut().enumerate() {
                *value = self.sample_legacy(Vec2::new((x as f32 + 0.5) / width as f32, v));
            }
        }

        let mut resized = Self::from_values(width, height, values);
        resized.copy_cage_overlay_from(self, [width, height], Some)?;
        Ok(resized)
    }

    pub fn paint(&mut self, points: &[Vec2], radius: f32, value: f32, hardness: f32, strength: f32) -> Result<(), BakeError> {
        self.paint_tiles(points, radius, value, hardness, strength, &texturecraft_core::BlockScales::default())
    }

    /// Paint points in the full 2D grid, clipping each dab to the packed parts of the map.
    pub fn paint_tiles(
        &mut self,
        points: &[Vec2],
        radius: f32,
        value: f32,
        hardness: f32,
        strength: f32,
        layout: &texturecraft_core::BlockScales,
    ) -> Result<(), BakeError> {
        self.paint_samples(points, radius, [value, hardness, strength], Some(DAB_SPACING_PER_RADIUS), layout, None)
    }

    /// Apply either an already projected set of dabs, or a connected stroke in the 2D view.
    pub fn paint_samples(
        &mut self,
        points: &[Vec2],
        radius: f32,
        [value, hardness, strength]: [f32; 3],
        spacing: Option<f32>,
        layout: &texturecraft_core::BlockScales,
        tip: Option<BakeTip<'_>>,
    ) -> Result<(), BakeError> {
        let ok = radius.is_finite()
            && radius > 0.0
            && value.is_finite()
            && hardness.is_finite()
            && strength.is_finite()
            && spacing.is_none_or(|spacing| spacing.is_finite() && spacing > 0.0);
        if !ok || points.iter().any(|p| !p.is_finite()) {
            return Err(BakeError::Invalid("the bake brush needs finite numbers and a radius above 0".into()));
        }

        self.validate()?;
        let (value, hardness, strength) = (value.clamp(0.0, 1.0), hardness.clamp(0.0, MAX_HARDNESS), strength.clamp(0.0, 1.0));
        let size = [self.width as usize, self.height as usize];
        Self::rasterize_stroke(size, points, [radius, hardness], (spacing, false), layout, tip, |index, falloff| {
            if let Some(texel) = self.values.get_mut(index) {
                *texel += (value - *texel) * falloff * strength;
            }
        });
        Ok(())
    }

    fn rasterize_stroke(
        size: [usize; 2],
        points: &[Vec2],
        [radius, hardness]: [f32; 2],
        (spacing, skip_first): (Option<f32>, bool),
        layout: &texturecraft_core::BlockScales,
        tip: Option<BakeTip<'_>>,
        mut visit: impl FnMut(usize, f32),
    ) {
        let (_, cols, scales) = layout.layout();
        let aspect = if scales.is_empty() { 1.0 } else { cols as f32 / (scales.len() as u32 / cols) as f32 };
        let extent = radius * if tip.is_some() { std::f32::consts::SQRT_2 } else { 1.0 };
        let mut dab = |point: Vec2| {
            if scales.is_empty() {
                Self::rasterize_dab(size, point, Vec2::splat(radius), [0.0, 0.0, 1.0, 1.0], hardness, tip, &mut visit);
            } else {
                for (center, scale, bounds) in layout.dab_parts(point.to_array(), extent) {
                    Self::rasterize_dab(size, Vec2::from_array(center), Vec2::new(1.0, aspect) * (radius * scale), bounds, hardness, tip, &mut visit);
                }
            }
        };
        let Some(spacing) = spacing else {
            for &point in points {
                dab(point);
            }
            return;
        };

        let step = f64::from((radius * spacing).max(MIN_DAB_SPACING));
        let reach = f64::from(extent) * f64::from(aspect.max(1.0));
        let view_distance = |delta: DVec2| DVec2::new(delta.x, delta.y / f64::from(aspect)).length();

        for (index, p) in points.iter().enumerate() {
            match index.checked_sub(1).and_then(|previous| points.get(previous)) {
                Some(prev) => {
                    // Only dabs that can reach the map are visited, so a stroke far off it costs nothing
                    let (from, delta) = (prev.as_dvec2(), p.as_dvec2() - prev.as_dvec2());
                    let dabs = (view_distance(delta) / step).ceil().max(1.0);
                    let Some((enter, leave)) = segment_within_reach(from, delta, reach) else { continue };

                    if dabs <= EXACT_DAB_INDEX {
                        let first = (enter * dabs).ceil().max(1.0) as u64;
                        let last = (leave * dabs).floor().min(dabs) as u64;
                        let span = *p - *prev;
                        let use_f32_centers = span.is_finite();
                        for k in first..=last {
                            let center = if use_f32_centers { *prev + span * (k as f32 / dabs as f32) } else { (from + delta * (k as f64 / dabs)).as_vec2() };
                            dab(center);
                        }
                        continue;
                    }

                    // Resample only the reachable segment when distant dab indices lose precision
                    let (low, high) = (-reach, 1.0 + reach);
                    let to = p.as_dvec2();

                    // The dominant axis keeps each centre on the reach square
                    let along_x = delta.x.abs() >= delta.y.abs();
                    let (from_along, from_across, to_along, to_across) = if along_x { (from.x, from.y, to.x, to.y) } else { (from.y, from.x, to.y, to.x) };
                    let slope = (to_across - from_across) / (to_along - from_along);

                    // Exact f32 products in f64 preserve the intercept between distant endpoints
                    let intercept = (from_across * to_along - from_along * to_across) / (to_along - from_along);
                    let (mut first, mut last) = (from_along.min(to_along).max(low), from_along.max(to_along).min(high));

                    // Clip against the cross axis before rounding or the segment can bend
                    if slope != 0.0 {
                        let (entry, exit) = ((low - intercept) / slope, (high - intercept) / slope);
                        (first, last) = (first.max(entry.min(exit)), last.min(entry.max(exit)));
                    } else if !(low..=high).contains(&intercept) {
                        continue;
                    }

                    if first > last {
                        continue;
                    }

                    // The clamp only absorbs rounding at the square's edge
                    let at = |along: f64| {
                        let across = (intercept + along * slope).clamp(low, high);
                        if along_x { DVec2::new(along, across) } else { DVec2::new(across, along) }
                    };
                    let (start, end) = (at(first), at(last));
                    let count = (view_distance(end - start) / step).ceil().max(1.0) as u64;
                    for k in 0..=count {
                        dab((start + (end - start) * (k as f64 / count as f64)).as_vec2());
                    }
                }
                None if !skip_first => dab(*p),
                None => {}
            }
        }
    }

    fn rasterize_dab(
        [w, h]: [usize; 2],
        center: Vec2,
        radii: Vec2,
        bounds: [f32; 4],
        hardness: f32,
        tip: Option<BakeTip<'_>>,
        visit: &mut impl FnMut(usize, f32),
    ) {
        let radius = radii.x;
        let extent = radii * if tip.is_some() { std::f32::consts::SQRT_2 } else { 1.0 };
        let seed = center.x.to_bits().rotate_left(7) ^ center.y.to_bits();
        let center_bound = |uv: f32, side: usize| (uv * side as f32 - 0.5).ceil() as usize;
        let x0 = center_bound((center.x - extent.x).max(bounds[0]), w);
        let x1 = center_bound((center.x + extent.x).min(bounds[2]), w);
        let y0 = center_bound((center.y - extent.y).max(bounds[1]), h);
        let y1 = center_bound((center.y + extent.y).min(bounds[3]), h);

        // At extreme radii a distance inside the brush can overflow when squared
        let use_hypot = radius > f32::MAX.sqrt();
        for y in y0..y1 {
            let dv = ((y as f32 + 0.5) / h as f32 - center.y) * (radius / radii.y);
            for x in x0..x1 {
                let du = (x as f32 + 0.5) / w as f32 - center.x;
                if let Some(tip) = tip {
                    let alpha = tip(Vec2::new(du / radius, dv / radius), hardness, seed).clamp(0.0, 1.0);
                    if alpha > 0.0 {
                        visit(y * w + x, alpha);
                    }
                    continue;
                }

                let distance = if use_hypot { du.hypot(dv) } else { (du * du + dv * dv).sqrt() };
                let distance_fraction = distance / radius;
                if distance_fraction >= 1.0 {
                    continue;
                }

                let falloff = if distance_fraction <= hardness {
                    1.0
                } else {
                    let edge = (1.0 - distance_fraction) / (1.0 - hardness);
                    edge * edge * (3.0 - 2.0 * edge)
                };
                visit(y * w + x, falloff);
            }
        }
    }

    pub fn sample(&self, uv: Vec2) -> f32 {
        let legacy = self.sample_legacy(uv);
        let multiplier = match &self.cage_overlay {
            Some(overlay) => {
                let [coverage, premultiplied] = overlay.sample(uv);
                composite_cage(legacy, coverage, premultiplied)
            }
            None => legacy,
        };
        cage_polarity(self.cage_inverted, multiplier)
    }

    pub fn sample_legacy(&self, uv: Vec2) -> f32 {
        let width = self.width.max(1) as usize;
        let [value] = sample_texels([self.width, self.height], uv, |x, y| [self.values.get(y * width + x).copied().unwrap_or_default()]);
        value.clamp(0.0, 1.0)
    }
}

fn cage_polarity(inverted: bool, multiplier: f32) -> f32 {
    if inverted { 2.0 - multiplier } else { multiplier }
}

fn composite_cage(legacy: f32, coverage: f32, premultiplied: f32) -> f32 {
    if coverage <= 0.0 {
        return legacy;
    }

    ((1.0 - coverage.min(1.0)) * legacy + premultiplied).clamp(0.0, 2.0)
}

fn sample_texels<const N: usize>([width, height]: [u32; 2], uv: Vec2, value: impl Fn(usize, usize) -> [f32; N]) -> [f32; N] {
    let (w, h) = (width.max(1) as usize, height.max(1) as usize);
    if !uv.is_finite() {
        return [0.0; N];
    }

    let x = (uv.x.clamp(0.0, 1.0) * w as f32 - 0.5).clamp(0.0, w as f32 - 1.0);
    let y = (uv.y.clamp(0.0, 1.0) * h as f32 - 0.5).clamp(0.0, h as f32 - 1.0);
    let (x0, y0) = (x.floor() as usize, y.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let [top_left, top_right, bottom_left, bottom_right] = [value(x0, y0), value(x1, y0), value(x0, y1), value(x1, y1)];
    std::array::from_fn(|i| {
        let top = top_left[i] * (1.0 - fx) + top_right[i] * fx;
        let bottom = bottom_left[i] * (1.0 - fx) + bottom_right[i] * fx;
        top * (1.0 - fy) + bottom * fy
    })
}

/// The part of the segment `from`..`to` (as fractions 0..=1 of its length) whose dabs of `radius` can touch the 0..1 UV square; None when none can
/// (`from` and `delta` in f64: the span of two finite f32 points cannot overflow it)
fn segment_within_reach(from: DVec2, delta: DVec2, radius: f64) -> Option<(f64, f64)> {
    let (low, high) = (-radius, 1.0 + radius);
    let (mut enter, mut leave) = (0.0f64, 1.0f64);
    for (start, change) in [(from.x, delta.x), (from.y, delta.y)] {
        if change == 0.0 {
            if !(low..=high).contains(&start) {
                return None;
            }

            continue;
        }

        let (a, b) = ((low - start) / change, (high - start) / change);
        enter = enter.max(a.min(b));
        leave = leave.min(a.max(b));
    }
    (enter <= leave).then_some((enter, leave))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_cage_edit_keeps_the_legacy_clamp_outside_coverage() {
        let mut map = BakePaintMap::from_values(2, 1, vec![0.0, 2.0]);
        let old = map.clone();
        let edited = Vec2::new(0.25, 0.25);
        let untouched = Vec2::new(0.625, 0.375);
        let brush = CageBrush { strength: 1.0, radius: 0.14, hardness: 0.9, flow: 1.0, spacing: 0.25, dabs_only: false, blend: CageBlend::Normal };
        let layout = texturecraft_core::BlockScales::default();
        assert_eq!(old.sample(untouched), 1.0);

        map.paint_cage_tiles(&[edited], brush, [16, 16], &layout).unwrap();
        assert_eq!(map.values, old.values);
        assert!(map.sample(edited) > 1.0);
        assert_eq!(map.cage_coverage(untouched), 0.0);
        assert_eq!(map.sample(untouched).to_bits(), old.sample(untouched).to_bits());

        map.paint_cage_tiles(&[edited], CageBrush { strength: 0.0, ..brush }, [16, 16], &layout).unwrap();
        assert_eq!(map.sample(edited), 1.0);
        assert!(map.cage_coverage(edited) > 0.0);
        assert!(old.sample(edited) < 1.0);
    }
}
