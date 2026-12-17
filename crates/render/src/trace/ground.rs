use texturecraft_core::project::GroundSettings;
use texturecraft_geom::glam::{Vec2, Vec3};

use super::{Rng, Sample, TraceScene, TraceSettings, cosine_around, occluded, trace};

/// A catcher anchored to the actual traced geometry, including displacement.
#[derive(Clone, Copy)]
pub(crate) struct Ground {
    center: Vec3,
    radius: f32,
    shadow_strength: f32,
    reflectivity: Vec3,
    glossiness: f32,
    visible_from_below: bool,
}

impl Ground {
    pub(crate) fn new(settings: GroundSettings, lo: Vec3, hi: Vec3) -> Option<Self> {
        let center = Vec3::new(lo.x * 0.5 + hi.x * 0.5, lo.y, lo.z * 0.5 + hi.z * 0.5) + Vec3::from_array(settings.position);
        // Fade out over a few object widths so the invisible catcher has no hard edge
        const WIDTHS: f32 = 3.0;
        let radius = (hi - lo).length() * WIDTHS;
        (center.is_finite() && radius.is_finite() && radius > 0.0).then_some(Self {
            center,
            radius,
            shadow_strength: settings.shadow_strength.clamp(0.0, 1.0),
            reflectivity: Vec3::from_array(settings.reflectivity).clamp(Vec3::ZERO, Vec3::ONE),
            glossiness: settings.glossiness.clamp(0.0, 1.0),
            visible_from_below: settings.visible_from_below,
        })
    }

    pub(crate) fn uniform(self) -> [[f32; 4]; 3] {
        [
            self.center.extend(self.radius).to_array(),
            self.reflectivity.extend(self.shadow_strength).to_array(),
            [self.glossiness, f32::from(u8::from(self.visible_from_below)), 0.0, 0.0],
        ]
    }

    fn hit(self, origin: Vec3, direction: Vec3, eps: f32) -> Option<(Vec3, Vec3, f32, f32)> {
        const PARALLEL: f32 = 1e-6;
        const FADE_START: f32 = 0.75;
        let below = origin.y < self.center.y;
        if (below && !self.visible_from_below) || direction.y.abs() < PARALLEL {
            return None;
        }
        let distance = (self.center.y - origin.y) / direction.y;
        if distance <= eps {
            return None;
        }
        let position = origin + direction * distance;
        let offset = (position - self.center) / self.radius;
        let fade = ((Vec2::new(offset.x, offset.z).length() - FADE_START) / (1.0 - FADE_START)).clamp(0.0, 1.0);
        let weight = 1.0 - fade * fade * (3.0 - 2.0 * fade);
        if weight <= 0.0 || !weight.is_finite() {
            return None;
        }
        let normal = if below { Vec3::NEG_Y } else { Vec3::Y };
        Some((position, normal, weight, distance))
    }

    /// Sample only behind the primary mesh. A reflected mesh hit replaces a fraction of
    /// the backdrop like any other visible sample. A reflected miss leaves the backdrop
    /// available for the shadow, including when the environment itself is hidden.
    pub(super) fn sample(
        self,
        scene: &TraceScene,
        ray: texturecraft_geom::Ray,
        settings: &TraceSettings,
        env_rotation: (f32, f32),
        rng: &mut Rng,
    ) -> (Option<Sample>, f32) {
        let Some((point, normal, weight, distance)) = self.hit(ray.origin, ray.dir, scene.eps) else { return (None, 0.0) };

        let reflectance = self.reflectivity.max_element();
        if reflectance > 0.0 && rng.next() < reflectance * weight {
            let mirror = ray.dir - 2.0 * ray.dir.dot(normal) * normal;
            let roughness = 1.0 - self.glossiness;
            let direction = if roughness > 0.0 { mirror.lerp(cosine_around(mirror, rng), roughness * roughness).normalize_or(mirror) } else { mirror };
            let origin = point + normal * scene.eps;
            if direction.dot(normal) > 0.0
                && let Some(mut reflected) = trace(scene, origin, direction, settings, env_rotation, rng)
            {
                let tint = self.reflectivity / reflectance;
                reflected.radiance *= tint;
                reflected.albedo *= tint;
                reflected.normal = normal;
                reflected.depth = distance;
                return (Some(reflected), 0.0);
            }
        }
        // The same top-side contact shadow can be viewed from either side of the ground
        let shadow = if self.shadow_strength > 0.0 && occluded(scene, point + Vec3::Y * scene.eps, cosine_around(Vec3::Y, rng), rng) {
            self.shadow_strength * weight
        } else {
            0.0
        };
        (None, shadow)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use texturecraft_core::project::DisplaySettings;
    use texturecraft_geom::{Bvh, OrbitCamera, Ray, primitives};

    use crate::trace::{TraceDisplay, TracePixel, Tracer};

    fn sphere() -> TraceScene {
        let mesh = Arc::new(primitives::sphere(1.0, 32, 16));
        let bvh = Arc::new(Bvh::new(&mesh));
        TraceScene::new(mesh, bvh, Vec::new(), Arc::new(crate::ibl::environment("Studio Soft", 32)), 0.0)
    }

    #[test]
    fn ground_position_uses_the_traced_bounds_and_all_three_axes() {
        let lo = Vec3::new(2.0, -3.0, 4.0);
        let hi = Vec3::new(6.0, 1.0, 8.0);
        let original = Ground::new(GroundSettings::default(), lo, hi).unwrap();
        let position = Vec3::new(4.0, lo.y + 2.0, 6.0);
        let distance = |ground: Ground| ground.hit(position, Vec3::NEG_Y, 1e-6).unwrap().3;
        assert_eq!(distance(original), position.y - lo.y);
        let ground = |position| Ground::new(GroundSettings { position, ..Default::default() }, lo, hi).unwrap();
        assert!(distance(ground([0.0, 1.0, 0.0])) < distance(original));
        assert!(ground([50.0, 0.0, 0.0]).hit(position, Vec3::NEG_Y, 1e-6).is_none());
        assert!(ground([0.0, 0.0, -50.0]).hit(position, Vec3::NEG_Y, 1e-6).is_none());
        let below = Vec3::new(position.x, lo.y - 1.0, position.z);
        assert!(original.hit(below, Vec3::Y, 1e-6).is_none());
        assert_eq!(Ground { visible_from_below: true, ..original }.hit(below, Vec3::Y, 1e-6).unwrap().1, Vec3::NEG_Y);
    }

    #[test]
    fn catcher_shadows_and_reflections_are_visible_over_both_backdrops() {
        let scene = sphere();
        let (lo, hi) = scene.mesh.bounds();
        let ground = Ground::new(GroundSettings::default(), lo, hi).unwrap();
        let settings = TraceSettings::default();
        let shadow_at = |x| {
            let ray = Ray { origin: Vec3::new(x, lo.y + 0.05, 0.0), dir: Vec3::NEG_Y };
            (0..96).map(|seed| ground.sample(&scene, ray, &settings, (0.0, 1.0), &mut Rng::new(1, 1, seed)).1).sum::<f32>() / 96.0
        };
        let shadow = shadow_at(0.35);
        assert!(shadow > shadow_at(3.0) + 0.3, "the sphere casts a stronger shadow near its contact");
        let under = Ray { origin: Vec3::new(0.35, lo.y - 0.05, 0.0), dir: Vec3::Y };
        let two_sided = Ground { visible_from_below: true, ..ground };
        assert_eq!(ground.sample(&scene, under, &settings, (0.0, 1.0), &mut Rng::new(1, 1, 0)).1, 0.0);
        assert!((0..32).any(|seed| two_sided.sample(&scene, under, &settings, (0.0, 1.0), &mut Rng::new(1, 1, seed)).1 > 0.0));

        let backdrop = Vec3::splat(0.5);
        let unlit = TracePixel { scene: Vec3::ZERO, coverage: 0.0, environment: backdrop, shadow: 0.0 };
        let contact = TracePixel { environment: backdrop * (1.0 - shadow), shadow, ..unlit };
        let point = Vec3::new(0.4, lo.y, 0.0);
        let direction = Vec3::new(-0.4, -1.0, 0.0).normalize();
        let ray = Ray { origin: point - direction * 0.06, dir: direction };
        let mirror = Ground { reflectivity: Vec3::X, ..ground };
        let reflection = (0..16)
            .filter_map(|seed| mirror.sample(&scene, ray, &settings, (0.0, 1.0), &mut Rng::new(1, 1, seed)).0)
            .map(|sample| sample.radiance)
            .sum::<Vec3>()
            / 16.0;
        assert!(reflection.x > 0.0 && reflection.y == 0.0 && reflection.z == 0.0);
        let hits = |ground: Ground| (0..96).filter(|seed| ground.sample(&scene, ray, &settings, (0.0, 1.0), &mut Rng::new(1, 1, *seed)).0.is_some()).count();
        assert!(hits(mirror) > hits(Ground { glossiness: 0.0, ..mirror }), "a broad reflection spreads rays outside the model");
        let reflected = TracePixel { scene: reflection, coverage: 1.0, ..unlit };
        for env_opacity in [0.0, 1.0] {
            let display = TraceDisplay { env_opacity, ..TraceDisplay::from_display(&DisplaySettings::default()) };
            assert!(contact.shade(&display, backdrop, Vec3::ZERO).length() < unlit.shade(&display, backdrop, Vec3::ZERO).length());
            let color = reflected.shade(&display, backdrop, Vec3::ZERO);
            assert!(color.x > color.y && color.x > color.z);
        }
    }

    #[test]
    fn disabled_ground_preserves_the_same_resolved_pixels() {
        let base = sphere();
        let render = |ground| {
            let settings = DisplaySettings { ground, ..Default::default() };
            let scene = TraceScene::for_display_env(base.mesh.clone(), base.bvh.clone(), Vec::new(), &settings, base.env.clone());
            let mut tracer = Tracer::new(24, 16);
            for _ in 0..4 {
                tracer.pass(&scene, &OrbitCamera::default(), &TraceSettings::default());
            }
            tracer.rgba8(&TraceDisplay::from_display(&settings))
        };
        let legacy = render(GroundSettings::default());
        let different = GroundSettings { position: [0.5, 0.0, 0.0], reflectivity: [0.2, 0.5, 0.9], visible_from_below: true, ..Default::default() };
        assert_eq!(legacy, render(different));
        assert_eq!(legacy, render(GroundSettings { enabled: true, shadow_strength: 0.0, ..Default::default() }));
    }
}
