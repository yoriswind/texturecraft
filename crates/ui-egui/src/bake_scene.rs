//! Keeps the GPU's copy of bake mode's visualization (high poly, cages, UV seams) in step with the session

mod bake_scene_link;
mod cage_link;
mod cage_shell_key;
mod cage_upload;
mod reach_link;
mod shared_handle;
mod skew_overlay;

pub(crate) use skew_overlay::skew_overlay;

pub(crate) use shared_handle::SharedHandle;

pub use bake_scene_link::BakeSceneLink;
pub use cage_upload::CageUpload;

pub(crate) fn paint_amount_rgba(
    paint: Option<&texturecraft_engine::bake::BakePaintMap>,
    target: texturecraft_engine::core::BakePaintTarget,
    opacity: u8,
) -> ((u32, u32), Vec<u8>) {
    use texturecraft_engine::core::BakePaintTarget;
    use texturecraft_engine::geom::glam::Vec2;

    const MAX_SIDE: u32 = 512;
    const NEUTRAL: [u8; 4] = [115, 115, 115, 255];
    let Some(paint) = paint else { return ((1, 1), NEUTRAL.to_vec()) };
    let [width, height] = paint.cage_overlay_size().unwrap_or([paint.width, paint.height]).map(|side| side.clamp(1, MAX_SIDE));
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let uv = Vec2::new((x as f32 + 0.5) / width as f32, (y as f32 + 0.5) / height as f32);
            let strength = match target {
                BakePaintTarget::Cage => paint.sample(uv) - 1.0,
                BakePaintTarget::Skew => paint.sample(uv),
            };
            let color: [u8; 3] = match target {
                BakePaintTarget::Cage if strength < 0.0 => [84, 151, 255],
                BakePaintTarget::Cage => [64, 202, 107],
                BakePaintTarget::Skew => [255, 140, 40],
            };
            let alpha = strength.abs().min(1.0) * f32::from(opacity) / 255.0;
            for (neutral, color) in NEUTRAL[..3].iter().zip(color) {
                rgba.push((f32::from(*neutral) * (1.0 - alpha) + f32::from(color) * alpha).round() as u8);
            }
            rgba.push(255);
        }
    }
    ((width, height), rgba)
}
