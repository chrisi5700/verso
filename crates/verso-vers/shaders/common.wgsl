// What all shaders share. It is put in front of each of them.

struct View {
    // Where right, up and towards the viewer are.
    right: vec3f,
    // Pixels for each unit.
    scale: f32,
    up: vec3f,
    towards: vec3f,
    flame: f32,
    // The point in the middle of the picture.
    center: vec3f,
    soft: f32,
    sun: vec3f,
    fire_strength: f32,
    sky: vec3f,
    width: f32,
    horizon: vec3f,
    height: f32,
    sun_at: vec3f,
    // How bright what people have lit is.
    lamps: f32,
    fire_at: vec3f,
    // The colour behind everything, as it is shown.
    under: vec3f,
}

@group(0) @binding(0) var<uniform> view: View;

const FIRE_LIGHT = vec3f(1.0, 0.42, 0.12);

// The light of the fire on a place that faces `normal`, if nothing is between.
fn fire_on(at: vec3f, normal: vec3f) -> f32 {
    let to = view.fire_at - at;
    let square = dot(to, to);
    let facing = max(dot(normal, normalize(to)) * 0.85 + 0.15, 0.0);
    let fades = 1.0 - smoothstep(2.0, 6.5, sqrt(square));
    return 5.2 * facing / (0.9 + square) * fades * view.fire_strength;
}

// How near something is, as depths from 0 to 1.
fn depth(near: f32) -> f32 {
    return clamp(near / 80.0 + 0.5, 0.0, 1.0);
}

// How an amount of light is shown.
fn shown(light: vec3f) -> vec3f {
    let part = light * 0.92;
    // Bright things keep their colour.
    let bright = 0.62 + 0.38 * (1.0 - exp(-(part - 0.62) / 0.38));
    let kept = select(bright, part, part < vec3f(0.62));
    let curved = 1.055 * pow(max(kept, vec3f(0.0)), vec3f(1.0 / 2.4)) - 0.055;
    return select(curved, kept * 12.92, kept <= vec3f(0.0031308));
}
