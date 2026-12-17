// Draw-local parameters of the texture set whose maps are bound in group 1
struct ViewportHeight {
    strength: f32,
    y_factor: f32,
    in_normal: f32,
    use_sobel: f32,
    optics: vec4<f32>, // specular/glossiness, IOR, F0 scale, override enabled
    scatter: vec4<f32>, // diffuse wrap RGB and AO intensity
    flags: vec4<f32>, // parallax, displacement
    radius: vec4<f32>, // scattering mean free path relative to mesh radius
};

@group(1) @binding(10) var<uniform> set_height: ViewportHeight;
