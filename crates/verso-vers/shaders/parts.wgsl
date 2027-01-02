// What moves: many copies of a few models, each at its own place.

struct Corner {
    @location(0) at: vec3f,
    @location(1) normal: vec3f,
    @location(2) color: vec3f,
    // How much it shines by itself.
    @location(3) glow: f32,
}

struct Part {
    // Its own axes, and how much of the sun and of the fire gets to it.
    @location(4) x: vec3f,
    @location(5) sun: f32,
    @location(6) y: vec3f,
    @location(7) fire: f32,
    @location(8) z: vec3f,
    // For flames: how far along they are, and how much they bend.
    @location(9) bend: vec2f,
    @location(10) origin: vec3f,
    // What gets to it from the lamps, from all sides.
    @location(11) lamps: vec3f,
}

struct Seen {
    @builtin(position) position: vec4f,
    @location(0) at: vec3f,
    @location(1) normal: vec3f,
    @location(2) @interpolate(flat) color: vec3f,
    @location(3) @interpolate(flat) glow: f32,
    @location(4) @interpolate(flat) lamps: vec3f,
    @location(5) @interpolate(flat) sun: f32,
    @location(6) @interpolate(flat) fire: f32,
}

@vertex
fn place(corner: Corner, part: Part) -> Seen {
    var own = corner.at;
    if part.bend.y > 0.0 {
        // The point sways more than what is below it.
        let up = pow(max(own.z, 0.0), 2.0 / 3.0);
        own.x += sin(part.bend.x - up * 2.5) * part.bend.y * up * up;
    }
    let at = part.origin + part.x * own.x + part.y * own.y + part.z * own.z;
    // Stretching changes differently where a surface faces.
    let across = cross(part.y, part.z);
    let normal = across * corner.normal.x
        + cross(part.z, part.x) * corner.normal.y
        + cross(part.x, part.y) * corner.normal.z;
    let to = at - view.center;
    var seen: Seen;
    seen.position = vec4f(
        dot(to, view.right) * view.scale * 2.0 / view.width,
        dot(to, view.up) * view.scale * 2.0 / view.height,
        depth(dot(to, view.towards)),
        1.0,
    );
    seen.at = at;
    // Mirrored things are turned inside out.
    seen.normal = normalize(normal) * sign(dot(part.x, across));
    seen.color = corner.color;
    seen.glow = corner.glow;
    seen.lamps = part.lamps;
    seen.sun = part.sun;
    seen.fire = part.fire;
    return seen;
}

@fragment
fn color(seen: Seen) -> @location(0) vec4f {
    if seen.glow > 0.0 {
        return vec4f(shown(seen.color * seen.glow), 1.0);
    }
    let normal = normalize(seen.normal);
    // The light also gets a little around the edge, as with soft things.
    let sunny = max((dot(normal, view.sun_at) + 0.2) / 1.2, 0.0) * seen.sun;
    let high = normal.z * 0.5 + 0.5;
    let over = high * (1.25 - 0.25 * high);
    let close = smoothstep(-0.1, 0.35, seen.at.z) * 0.35 + 0.65;
    let sky = mix(view.horizon * 0.5, mix(view.sky, view.horizon, 0.35), over) * close;
    let rim = pow(1.0 - max(dot(normal, view.towards), 0.0), 3.0) * 0.3 * over;
    let to_fire = view.fire_at - seen.at;
    let square = dot(to_fire, to_fire);
    let facing = max(dot(normal, normalize(to_fire)) * 0.85 + 0.15, 0.0);
    let fades = 1.0 - smoothstep(2.0, 6.5, sqrt(square));
    let fire = 5.2 * facing / (0.9 + square) * fades * seen.fire * view.fire_strength;
    let light = view.sun * sunny
        + sky * (0.95 + rim)
        + seen.lamps * (0.4 + 0.6 * over)
        + FIRE_LIGHT * fire * view.flame
        + vec3f(1.0, 0.8, 0.72) * view.soft * (0.55 + 0.45 * over);
    return vec4f(shown(seen.color * light), 1.0);
}
