// Example skybox fragment shader shown in the configuration reference. The
// production renderer consumes WGSL through naga; the headless CPU renderer
// uses the deterministic gradient in crates/tridim-compositor/src/render.rs.
struct SkyParams {
    top: vec3<f32>,
    horizon: vec3<f32>,
    bottom: vec3<f32>,
};

@group(0) @binding(0) var<uniform> sky: SkyParams;

@fragment
fn fs_main(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let t = clamp(frag.y / 1080.0, 0.0, 1.0);
    let upper = mix(sky.top, sky.horizon, smoothstep(0.0, 0.6, t));
    return vec4<f32>(mix(upper, sky.bottom, smoothstep(0.55, 1.0, t)), 1.0);
}
