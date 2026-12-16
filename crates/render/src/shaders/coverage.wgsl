// visibility = cutout, threshold, transition width, single sided
// Match SurfaceVisibility::coverage in the CPU tracer
fn material_coverage(alpha: f32, visibility: vec4<f32>) -> f32 {
    if (visibility.x < 0.5 || alpha <= 0.0 || alpha >= 1.0) {
        return clamp(alpha, 0.0, 1.0);
    }
    if (visibility.z <= 0.0) {
        return step(visibility.y, alpha);
    }
    let t = clamp((alpha - visibility.y) / visibility.z + 0.5, 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

fn surface_hidden(alpha: f32, front: bool, noise: f32, visibility: vec4<f32>) -> bool {
    if (visibility.w > 0.5 && !front) {
        return true;
    }
    let coverage = material_coverage(alpha, visibility);
    return coverage < noise || ((visibility.x > 0.5 || visibility.w > 0.5) && coverage <= 0.0);
}
