use std::collections::BTreeSet;

use texturecraft_core::{BlockScales, PathTangents};
use texturecraft_geom::glam::{Affine3A, Vec2, Vec3};
use texturecraft_paint::path::{automatic_handle_offset, transform_point};

use super::{PathState, Tool};
use crate::{EngineError, Result, Session};

impl PathState {
    pub fn is_point_selected(&self, index: usize) -> bool {
        let selected = if self.group_selection.is_empty() { self.selected == Some(index) } else { self.group_selection.contains(&index) };
        index < self.points.len() && selected
    }

    pub fn selected_point_indices(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.points.len()).filter(|&index| self.is_point_selected(index))
    }

    /// Saved handles or a read-only seed for a smooth point's first custom handle drag.
    pub fn point_tangent_handles(&self, index: usize) -> Option<PathTangents> {
        self.point_tangent_handles_with_layout(index, None)
    }

    /// UV handles derive their automatic direction in the displayed tile grid.
    pub fn point_tangent_handles_with_layout(&self, index: usize, layout: Option<&BlockScales>) -> Option<PathTangents> {
        let point = *self.points.get(index)?;
        if self.is_corner(index) {
            return None;
        }

        Some(self.point_style(index).tangents.unwrap_or_else(|| {
            let previous = if index > 0 {
                self.points[index - 1]
            } else if self.closed {
                self.points.last().copied().unwrap_or(point)
            } else {
                point
            };
            let next = self.points.get(index + 1).copied().unwrap_or(if self.closed { self.points[0] } else { point });
            let outgoing = if let Some(layout) = layout.filter(|_| self.uv) {
                let to_view = |point: Vec3| {
                    let uv = point.truncate().to_array();
                    Vec2::from_array(layout.view_uv(uv, uv)).extend(point.z)
                };
                let scale = layout.atlas_uv_with_scale(to_view(point).truncate().to_array()).1;
                automatic_handle_offset(to_view(previous), to_view(next)) * scale
            } else {
                automatic_handle_offset(previous, next)
            };
            let outgoing = outgoing.to_array();
            PathTangents { outgoing, incoming: None, aligned: false }
        }))
    }

    pub(super) fn select_only(&mut self, index: Option<usize>) {
        self.group_selection.clear();
        self.selected = index;
    }

    pub(super) fn select_inserted_point(&mut self, index: usize) {
        if !self.group_selection.is_empty() {
            self.group_selection = self
                .group_selection
                .iter()
                .copied()
                .filter(|&selected| selected < self.points.len().saturating_sub(1))
                .map(|selected| selected + usize::from(selected >= index))
                .collect();
            self.group_selection.insert(index);
        }
        self.selected = Some(index);
    }
}

impl Session {
    /// Replace the group selection with the in-range indices, as one point-history step.
    pub fn select_path_points(&mut self, indices: impl IntoIterator<Item = usize>) -> bool {
        if self.tool.tool != Tool::Path || self.quick_mask.editing {
            return false;
        }

        let path = &self.tool.path;
        let selected: BTreeSet<_> = indices.into_iter().filter(|&index| index < path.points.len()).collect();
        if path.selected_point_indices().eq(selected.iter().copied()) {
            return false;
        }

        self.path_checkpoint();
        let path = &mut self.tool.path;
        path.selected = path.selected.filter(|index| selected.contains(index)).or_else(|| selected.first().copied());
        path.group_selection = selected;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Control points inside the marquee. Use viewport pixels for 3D paths or UVs for a 2D path.
    pub fn path_points_in_marquee(&self, from: Vec2, to: Vec2, viewport: Vec2) -> Vec<usize> {
        if !from.is_finite() || !to.is_finite() {
            return Vec::new();
        }

        let (lo, hi) = (from.min(to), from.max(to));
        self.path_view_points(viewport)
            .into_iter()
            .enumerate()
            .filter_map(|(index, point)| point.filter(|point| point.cmpge(lo).all() && point.cmple(hi).all()).map(|_| index))
            .collect()
    }

    /// Center of the selected points in the path's coordinate space.
    pub fn path_selection_pivot(&self) -> Option<Vec3> {
        let path = &self.tool.path;
        let (total, count) = path.selected_point_indices().fold((Vec3::ZERO, 0usize), |(total, count), index| (total + path.points[index], count + 1));
        (count > 0 && total.is_finite()).then(|| total / count as f32)
    }

    /// Apply a gizmo increment and acknowledge it only after it repaints successfully.
    pub fn transform_path_selection_live(&mut self, transform: Affine3A, begin_change: bool) -> Result<bool> {
        self.edit_live_path_points(|s| s.transform_path_selection(transform, begin_change))
    }

    /// Apply one increment of a gizmo drag. Set `begin_change` only on its first actual movement.
    pub fn transform_path_selection(&mut self, transform: Affine3A, begin_change: bool) -> Result<bool> {
        if self.tool.tool != Tool::Path || self.quick_mask.editing {
            return Err(EngineError::Other("use the Path tool outside the quick mask".into()));
        }
        if !transform.is_finite() {
            return Err(EngineError::Other("the path transform must be finite".into()));
        }

        let path = &self.tool.path;
        if path.uv && (transform.translation.z != 0.0 || transform.matrix3.x_axis.z != 0.0 || transform.matrix3.y_axis.z != 0.0) {
            return Err(EngineError::Other("a UV path can only be transformed in its plane".into()));
        }

        // Prepare every point before touching the live curve or its undo stack
        let changes = path
            .selected_point_indices()
            .map(|index| {
                transform_point(transform, path.points[index], path.point_style(index))
                    .filter(|(_, style)| style.is_valid())
                    .map(|(point, style)| (index, point, style))
                    .ok_or_else(|| EngineError::Other("the path transform produced an invalid point or tangent".into()))
            })
            .collect::<Result<Vec<_>>>()?;
        if !changes.iter().any(|&(index, point, style)| path.points[index] != point || path.point_style(index) != style) {
            return Ok(false);
        }

        if begin_change {
            self.path_checkpoint();
        }
        for (index, point, style) in changes {
            self.move_path_point(index, point, false);
            self.set_path_point_style(index, style, false);
        }
        Ok(true)
    }
}
