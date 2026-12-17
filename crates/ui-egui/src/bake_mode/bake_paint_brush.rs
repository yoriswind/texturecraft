use serde::{Deserialize, Serialize};
use texturecraft_engine::core::BakePaintTarget;
use texturecraft_engine::paint::{Alignment, BrushAlpha};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BakePaintBrush {
    pub on: bool,
    pub target: BakePaintTarget,
    #[serde(skip)]
    pub gesture_generation: u64,
    pub radius: f32,
    pub value: f32,
    pub hardness: f32,
    #[serde(default)]
    pub tip: BrushAlpha,
    #[serde(default)]
    pub alignment: Alignment,
    #[serde(default = "full_flow")]
    pub flow: f32,
    #[serde(default = "full_flow")]
    pub stroke_opacity: f32,
    #[serde(default = "default_spacing")]
    pub spacing: f32,
    #[serde(default)]
    pub erasing: bool,
    #[serde(default)]
    pub filling: bool,
    #[serde(default)]
    pub amount_view: bool,
    #[serde(default = "full_flow")]
    pub amount_opacity: f32,
    #[serde(default)]
    pub amount_grid: f32,
    #[serde(default = "default_vector_length")]
    pub vector_length: f32,
    #[serde(default = "default_vector_density")]
    pub vector_density: u32,
    #[serde(default = "full_flow")]
    pub vector_opacity: f32,
    #[serde(default)]
    pub fill_scope: BakeFillScope,
    #[serde(default)]
    pub cage_blend: CagePaintBlend,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum CagePaintBlend {
    #[default]
    Add,
    Normal,
    Lighten,
}

impl CagePaintBlend {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Add => "Add",
            Self::Normal => "Normal",
            Self::Lighten => "Lighten",
        }
    }

    fn command_name(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Normal => "normal",
            Self::Lighten => "lighten",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum BakeFillScope {
    #[default]
    Face,
    Island,
    Part,
}

impl BakeFillScope {
    fn label(self) -> &'static str {
        match self {
            Self::Face => "Face",
            Self::Island => "UV island",
            Self::Part => "Part",
        }
    }

    fn command_name(self) -> &'static str {
        match self {
            Self::Face => "face",
            Self::Island => "island",
            Self::Part => "part",
        }
    }
}

fn full_flow() -> f32 {
    1.0
}

fn default_spacing() -> f32 {
    0.25
}

fn default_vector_length() -> f32 {
    0.035
}

fn default_vector_density() -> u32 {
    16
}

impl BakePaintBrush {
    pub(crate) fn retire_gesture(&mut self) {
        self.gesture_generation = self.gesture_generation.wrapping_add(1);
    }

    pub(crate) fn retire_if_tool_changed(&mut self, before: Self) -> bool {
        if (self.on, self.target, self.erasing, self.filling, self.fill_scope) == (before.on, before.target, before.erasing, before.filling, before.fill_scope)
        {
            return false;
        }

        self.retire_gesture();
        true
    }

    pub(crate) fn top_bar(self, ui: &mut egui::Ui) -> Self {
        use crate::i18n::tr;
        use egui_phosphor::regular as icon;

        let mut brush = self;
        let button = ui.spacing().interact_size.y;
        if crate::widgets::icon_button(ui, icon::PAINT_BRUSH, tr("Brush"), !self.erasing && !self.filling, button).clicked() {
            brush.erasing = false;
            brush.filling = false;
        }
        if crate::widgets::icon_button(ui, icon::ERASER, tr("Eraser"), self.erasing, button).clicked() {
            brush.erasing = true;
            brush.filling = false;
        }
        if crate::widgets::icon_button(ui, icon::POLYGON, tr("Polygon Fill"), self.filling, button).clicked() {
            brush.erasing = false;
            brush.filling = true;
        }
        if brush.filling {
            egui::ComboBox::from_id_salt("bake_fill_scope").selected_text(tr(brush.fill_scope.label())).show_ui(ui, |ui| {
                for scope in [BakeFillScope::Face, BakeFillScope::Island, BakeFillScope::Part] {
                    ui.selectable_value(&mut brush.fill_scope, scope, tr(scope.label()));
                }
            });
            return brush;
        }

        crate::widgets::bar_slider(ui, tr("Size"), &mut brush.radius, 0.002..=0.2, 64.0);
        crate::widgets::bar_slider(ui, tr("Flow"), &mut brush.flow, 0.0..=1.0, 64.0);
        crate::widgets::bar_slider(ui, tr("Stroke opacity"), &mut brush.stroke_opacity, 0.0..=1.0, 80.0);
        crate::widgets::bar_slider(ui, tr("Spacing"), &mut brush.spacing, 0.01..=2.0, 64.0);
        brush
    }

    pub(crate) fn fill_command(self, triangle: u32, strength: f32, adjust: bool) -> (&'static str, serde_json::Value) {
        let command = match self.target {
            BakePaintTarget::Cage => "bake.cage.fill",
            BakePaintTarget::Skew => "bake.skew.fill",
        };
        (command, serde_json::json!({"triangle": triangle, "scope": self.fill_scope.command_name(), "strength": strength, "adjust": adjust}))
    }

    pub(crate) fn fill_strength(self) -> std::ops::RangeInclusive<f32> {
        let minimum = if self.target == BakePaintTarget::Cage { -1.0 } else { 0.0 };
        minimum..=1.0
    }

    pub(crate) fn tip_panel(&mut self, ui: &mut egui::Ui) {
        use crate::i18n::tr;

        egui::ComboBox::from_label(tr("Tip shape")).selected_text(tr(self.tip.label())).show_ui(ui, |ui| {
            for tip in BrushAlpha::ALL {
                ui.selectable_value(&mut self.tip, tip, tr(tip.label()));
            }
        });
        let alignment_label = |alignment| match alignment {
            Alignment::Tangent => tr("Surface"),
            Alignment::Camera => tr("Camera"),
        };
        egui::ComboBox::from_label(tr("Alignment")).selected_text(alignment_label(self.alignment)).show_ui(ui, |ui| {
            for alignment in [Alignment::Tangent, Alignment::Camera] {
                ui.selectable_value(&mut self.alignment, alignment, alignment_label(alignment));
            }
        });
        ui.add(egui::Slider::new(&mut self.hardness, 0.0..=1.0).text(tr("Hardness")));
    }

    pub(crate) fn dab_radius(self, pressure: f32) -> f32 {
        (self.radius * pressure).max(0.00001)
    }

    pub(crate) fn stroke_command(
        self,
        points: Vec<[f32; 2]>,
        pressure: f32,
        dab_options: (bool, bool, f32),
        continued: bool,
    ) -> (&'static str, serde_json::Value) {
        let (dabs, symmetry, tip_angle) = dab_options;
        let hardness = self.hardness;
        let radius = self.dab_radius(pressure);
        let flow = self.flow * pressure;
        match self.target {
            BakePaintTarget::Cage => (
                "bake.cage.paint",
                serde_json::json!({"points": points, "radius": radius, "hardness": hardness, "strength": flow, "spacing": self.spacing,
                    "signedStrength": if self.erasing { 0.0 } else { self.value },
                    "blend": if self.erasing { "normal" } else { self.cage_blend.command_name() },
                    "strokeOpacity": self.stroke_opacity, "tip": self.tip.label(), "tipAngle": tip_angle, "dabsOnly": dabs, "symmetry": symmetry,
                    "continue": continued}),
            ),
            BakePaintTarget::Skew => (
                "bake.skew.paint",
                serde_json::json!({"points": points, "radius": radius, "hardness": hardness, "strength": flow,
                    "value": if self.erasing { 0.0 } else { self.value }, "spacing": self.spacing, "strokeOpacity": self.stroke_opacity,
                    "tip": self.tip.label(), "tipAngle": tip_angle, "dabsOnly": dabs, "symmetry": symmetry, "continue": continued}),
            ),
        }
    }
}

impl Default for BakePaintBrush {
    fn default() -> Self {
        Self {
            on: false,
            target: BakePaintTarget::Skew,
            gesture_generation: 0,
            radius: 0.03,
            value: 1.0,
            hardness: 0.5,
            tip: BrushAlpha::default(),
            alignment: Alignment::default(),
            flow: full_flow(),
            stroke_opacity: full_flow(),
            spacing: default_spacing(),
            erasing: false,
            filling: false,
            amount_view: false,
            amount_opacity: 1.0,
            amount_grid: 0.0,
            vector_length: default_vector_length(),
            vector_density: default_vector_density(),
            vector_opacity: 1.0,
            fill_scope: BakeFillScope::default(),
            cage_blend: CagePaintBlend::default(),
        }
    }
}
