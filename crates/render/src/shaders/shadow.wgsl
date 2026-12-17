// Depth-only key-light shadow map pass, displaced like the 3D view when it displaces.

struct ShadowPass {
    light_vp: mat4x4<f32>,
    disp: vec4<f32>,
    visibility: vec4<f32>,
};

@group(0) @binding(0) var<uniform> sp: ShadowPass;

// Use the same base color, height and sampler as the scene draw
@group(1) @binding(0) var t_base: texture_2d<f32>;
@group(1) @binding(3) var t_height: texture_2d<f32>;
@group(1) @binding(9) var samp: sampler;

struct ShadowVertex {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_shadow(@location(0) pos: vec3<f32>, @location(1) nrm: vec3<f32>, @location(3) uv: vec2<f32>) -> ShadowVertex {
    var p = pos;
    if (sp.disp.x > 0.5) {
        p = displace_by_height(pos, nrm, uv, t_height, samp, set_height.strength * sp.disp.y, sp.disp.z);
    }
    return ShadowVertex(sp.light_vp * vec4<f32>(p, 1.0), uv);
}

@fragment
fn fs_shadow(i: ShadowVertex, @builtin(front_facing) front: bool) {
    if (sp.visibility.x > 0.5 || sp.visibility.w > 0.5) {
        let alpha = textureSampleLevel(t_base, samp, i.uv, 0.0).a;
        let noise = fract(52.982 * fract(dot(i.clip.xy, vec2<f32>(0.06711, 0.00584))));
        if (surface_hidden(alpha, front, noise, sp.visibility)) {
            discard;
        }
    }
}
