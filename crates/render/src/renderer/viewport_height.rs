use texturecraft_core::project::{DisplaySettings, ShaderSettings};
use texturecraft_core::{HeightToNormalMethod, TextureSet};

use super::Shade;
use crate::BufferInit;

/// Height settings for one material in the 3D viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewportHeight {
    pub strength: f32,
    pub y_factor: f32,
    pub in_normal: bool,
    pub method: HeightToNormalMethod,
    /// Optional named shader override for this draw.
    pub shader: Option<ViewportShader>,
}

/// Optical settings used by a texture set's viewport draw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewportShader {
    pub spec_gloss: bool,
    pub parallax: bool,
    pub displacement: bool,
    pub ior: f32,
    pub dielectric_f0_scale: f32,
    pub ao_intensity: f32,
    pub scatter: [f32; 3],
    pub scatter_radius: [f32; 3],
}

impl ViewportShader {
    pub fn from_settings(settings: &ShaderSettings, display: &DisplaySettings) -> Self {
        let display = DisplaySettings {
            spec_gloss: settings.spec_gloss,
            parallax: settings.parallax,
            ior: settings.ior,
            ior_specular: settings.ior_specular,
            scatter_color: settings.scatter_color,
            scatter_radius: settings.scatter_radius,
            ao_intensity: settings.ao_intensity,
            ..display.clone()
        };
        Self {
            spec_gloss: display.spec_gloss,
            parallax: display.parallax,
            displacement: settings.displacement,
            ior: display.ior,
            dielectric_f0_scale: display.dielectric_f0_scale(),
            ao_intensity: display.ao_intensity,
            scatter: super::scatter_wrap(&display),
            scatter_radius: display.scatter_color.map(|c| c.max(0.0) * display.scatter_radius.max(0.0)),
        }
    }
}

impl From<&TextureSet> for ViewportHeight {
    fn from(set: &TextureSet) -> Self {
        Self {
            strength: set.atlas_height_strength(),
            y_factor: set.atlas_height_y_factor(),
            in_normal: set.height_in_normal(),
            method: set.height_to_normal,
            shader: None,
        }
    }
}

impl ViewportHeight {
    pub(super) fn from_shade(shade: &Shade) -> Self {
        Self {
            strength: shade.height_strength,
            y_factor: shade.height_y_factor,
            in_normal: shade.height_in_normal,
            method: shade.height_to_normal,
            shader: None,
        }
    }

    pub(super) fn uniform(self, device: &wgpu::Device) -> wgpu::Buffer {
        let height = [self.strength, self.y_factor, f32::from(u8::from(self.in_normal)), f32::from(u8::from(self.method == HeightToNormalMethod::Smooth))];
        let (optics, scatter, flags) = self.shader.map_or(([0.0; 4], [0.0; 4], [0.0; 4]), |shader| {
            (
                [f32::from(u8::from(shader.spec_gloss)), shader.ior, shader.dielectric_f0_scale, 1.0],
                [shader.scatter[0], shader.scatter[1], shader.scatter[2], shader.ao_intensity],
                [f32::from(u8::from(shader.parallax)), f32::from(u8::from(shader.displacement)), 0.0, 0.0],
            )
        });
        let radius = self.shader.map_or([0.0; 4], |shader| [shader.scatter_radius[0], shader.scatter_radius[1], shader.scatter_radius[2], 0.0]);
        let raw = [height, optics, scatter, flags, radius];
        device.buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("tc_viewport_height"),
            contents: bytemuck::bytes_of(&raw),
            usage: wgpu::BufferUsages::UNIFORM,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scatter_radius_follows_each_shader_and_zero_is_disabled() {
        let display = DisplaySettings::default();
        let mut first = ShaderSettings::from(&display);
        first.scatter_color = [1.0, 0.5, 0.25];
        first.scatter_radius = 0.2;
        let mut second = first.clone();
        second.scatter_radius = 0.6;
        let first_radius = ViewportShader::from_settings(&first, &display).scatter_radius;
        let second_radius = ViewportShader::from_settings(&second, &display).scatter_radius;
        assert!(second_radius.iter().zip(first_radius).all(|(large, small)| *large > small));
        second.scatter_radius = 0.0;
        assert_eq!(ViewportShader::from_settings(&second, &display).scatter_radius, [0.0; 3]);
    }
}
