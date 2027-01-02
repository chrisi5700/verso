// Works out the light on what never moves, by following rays. It is done tile
// by tile, so that no step keeps the graphics card busy for long.

struct Tile {
    // The first sample that is worked out. It can be outside of the picture,
    // as tiles overlap to have smooth light at their edges.
    first: vec2i,
}

// A box with either two halves or a few faces in it.
struct Node {
    low: vec3f,
    // The first face, or where the second half is.
    next: u32,
    high: vec3f,
    // None if it has halves. The first half comes right after it.
    count: u32,
}

struct Face {
    corner: vec3f,
    glow: f32,
    // The two sides from there.
    one: vec3f,
    red: f32,
    two: vec3f,
    green: f32,
    normal: vec3f,
    blue: f32,
    // How the normal changes along the sides.
    normal_one: vec3f,
    normal_two: vec3f,
}

struct Lamp {
    at: vec3f,
    light: vec3f,
}

// What is seen at a sample.
struct Spot {
    at: vec3f,
    near: f32,
    normal: vec3f,
    glow: f32,
    color: vec3f,
    hit: u32,
}

struct Light {
    sky: vec3f,
    // Whether that was worked out here, and not only nearby.
    known: f32,
    sun: f32,
    fire: f32,
}

@group(1) @binding(0) var<uniform> tile: Tile;
@group(1) @binding(1) var<storage, read> nodes: array<Node>;
@group(1) @binding(2) var<storage, read> faces: array<Face>;
@group(1) @binding(3) var<storage, read> lamps: array<Lamp>;

@group(2) @binding(0) var<storage, read_write> spots: array<Spot>;
@group(2) @binding(1) var<storage, read_write> before: array<Light>;
@group(2) @binding(2) var<storage, read_write> after: array<Light>;

@group(3) @binding(0) var skies: texture_storage_2d<rgba16float, write>;
@group(3) @binding(1) var suns: texture_storage_2d<rgba16float, write>;
@group(3) @binding(2) var fires: texture_storage_2d<rgba16float, write>;
@group(3) @binding(3) var normals: texture_storage_2d<rgba16float, write>;
@group(3) @binding(4) var nears: texture_storage_2d<rgba32float, write>;

// The same as in `light.rs`: samples along each side of a tile, and how many
// of them belong to the next one.
const SIDE = 544;
const EDGE = 16;
// Samples along each side of a pixel.
const FINE = 2;

const SKY_RAYS = 20u;
const SUN_RAYS = 4u;
const FIRE_RAYS = 4u;
const FAR_AWAY = 1e9;

// How far apart the samples are that are brought together.
override STEP = 1;

fn index_of(at: vec2i) -> i32 {
    return at.y * SIDE + at.x;
}

// A number from 0 to 1 that looks random, but is the same every time.
fn chance(seed: u32) -> f32 {
    var x = (seed * 0x9E3779B9u) ^ 0x5bd1e995u;
    x = (x ^ (x >> 15u)) * 0x85EBCA6Bu;
    x = (x ^ (x >> 13u)) * 0xC2B2AE35u;
    return f32(x ^ (x >> 16u)) / 4294967296.0;
}

// The same for a sample of the picture, no matter in which tile it is.
fn random(at: vec2i, number: u32) -> f32 {
    let whole = vec2u(at + tile.first + 64);
    return chance((whole.y * 65536u + whole.x) * 131u + number);
}

struct Hit {
    far: f32,
    face: u32,
    // How much the second and third corner count there.
    across: f32,
    along: f32,
}

// How near the box is, or too far away.
fn box_at(node: Node, origin: vec3f, inverse: vec3f, far: f32) -> f32 {
    let a = (node.low - origin) * inverse;
    let b = (node.high - origin) * inverse;
    let first = min(a, b);
    let last = max(a, b);
    let near = max(max(first.x, first.y), max(first.z, 0.0));
    let end = min(min(last.x, last.y), min(last.z, far));
    return select(FAR_AWAY * 2.0, near, near <= end);
}

// The nearest face up to this far away. With `any`, the first one found.
fn follow(origin: vec3f, to: vec3f, limit: f32, any_face: bool) -> Hit {
    let inverse = 1.0 / to;
    var hit = Hit(limit, 0xffffffffu, 0.0, 0.0);
    var waiting: array<u32, 48>;
    var count = 0;
    var index = 0u;
    if box_at(nodes[0], origin, inverse, limit) > FAR_AWAY {
        return hit;
    }
    loop {
        let node = nodes[index];
        if node.count == 0u {
            let halves = vec2u(index + 1u, node.next);
            let first = box_at(nodes[halves.x], origin, inverse, hit.far);
            let second = box_at(nodes[halves.y], origin, inverse, hit.far);
            if min(first, second) < FAR_AWAY {
                let turned = second < first;
                index = select(halves.x, halves.y, turned);
                if max(first, second) < FAR_AWAY && count < 48 {
                    waiting[count] = select(halves.y, halves.x, turned);
                    count++;
                }
                continue;
            }
        } else {
            for (var at = node.next; at < node.next + node.count; at++) {
                let corner = faces[at].corner;
                let one = faces[at].one;
                let two = faces[at].two;
                let p = cross(to, two);
                let area = dot(one, p);
                if abs(area) < 1e-12 {
                    continue;
                }
                let t = origin - corner;
                let across = dot(t, p) / area;
                let q = cross(t, one);
                let along = dot(to, q) / area;
                let far = dot(two, q) / area;
                if across >= 0.0 && along >= 0.0 && across + along <= 1.0
                    && far > 1e-4 && far < hit.far {
                    hit = Hit(far, at, across, along);
                    if any_face {
                        return hit;
                    }
                }
            }
        }
        if count == 0 {
            break;
        }
        count--;
        index = waiting[count];
    }
    return hit;
}

fn is_blocked(origin: vec3f, to: vec3f, far: f32) -> bool {
    return follow(origin, to, far, true).face != 0xffffffffu;
}

fn color_of(face: u32) -> vec3f {
    return vec3f(faces[face].red, faces[face].green, faces[face].blue);
}

@compute @workgroup_size(8, 8)
fn look(@builtin(global_invocation_id) id: vec3u) {
    let at = vec2i(id.xy);
    let fine = view.scale * f32(FINE);
    let middle = vec2f(view.width, view.height) * f32(FINE) / 2.0;
    let from_middle = (vec2f(at + tile.first) + 0.5 - middle) / fine;
    const AWAY = 60.0;
    let origin = view.center + view.right * from_middle.x - view.up * from_middle.y
        + view.towards * AWAY;
    let hit = follow(origin, -view.towards, FAR_AWAY, false);
    var spot: Spot;
    spot.near = -FAR_AWAY;
    if hit.face != 0xffffffffu {
        let face = faces[hit.face];
        spot.at = origin - view.towards * hit.far;
        spot.near = AWAY - hit.far;
        let normal = face.normal + face.normal_one * hit.across + face.normal_two * hit.along;
        spot.normal = normalize(normal);
        spot.glow = face.glow;
        spot.color = color_of(hit.face);
        spot.hit = 1u;
    }
    spots[index_of(at)] = spot;
}

// The sky as far as it can be seen from there, and the lamps.
fn skylight(spot: Spot, at: vec2i) -> vec3f {
    let origin = spot.at + spot.normal * 2e-3;
    let other = select(vec3f(1.0, 0.0, 0.0), vec3f(0.0, 0.0, 1.0), abs(spot.normal.z) < 0.9);
    let side = normalize(cross(other, spot.normal));
    let side_two = cross(spot.normal, side);
    let turn = random(at, 1u);
    let lift = random(at, 2u);
    var all = vec3f(0.0);
    for (var ray = 0u; ray < SKY_RAYS; ray++) {
        // Spread evenly, but differently at every point.
        let angle = fract(f32(ray) * 0.618034 + turn) * 6.2831853;
        let v = (f32(ray) + lift) / f32(SKY_RAYS);
        let flat_part = (side * cos(angle) + side_two * sin(angle)) * sqrt(v);
        let to = normalize(flat_part + spot.normal * sqrt(max(1.0 - v, 0.0)));
        let hit = follow(origin, to, FAR_AWAY, false);
        if hit.face == 0xffffffffu {
            let up = mix(view.horizon, view.sky, sqrt(max(to.z, 0.0)));
            all += select(view.horizon * 0.55, up, to.z > 0.0);
        } else {
            let sunny = max(dot(faces[hit.face].normal, view.sun_at), 0.0) * 0.45;
            let far = smoothstep(0.0, 3.0, hit.far) * 0.3 + 0.7;
            let glow = vec3f(1.0, 0.8, 0.6) * (min(faces[hit.face].glow, 1.5) * 0.8);
            all += color_of(hit.face) * (view.sky * 0.32 + view.sun * sunny) * far + glow;
        }
    }
    var light = all / f32(SKY_RAYS);
    for (var index = 0u; index < arrayLength(&lamps); index++) {
        let to = lamps[index].at - origin;
        let far = length(to);
        let facing = dot(spot.normal, to / far);
        if far < 4.0 && facing > 0.0 && !is_blocked(origin, to / far, far - 0.16) {
            let fades = 1.0 - smoothstep(1.5, 4.0, far);
            light += lamps[index].light * (view.lamps * facing / (0.25 + far * far) * fades);
        }
    }
    return light;
}

fn spread(at: vec2i, number: u32, much: f32) -> vec3f {
    let all = vec3f(random(at, number), random(at, number + 1u), random(at, number + 2u));
    return (all - 0.5) * much;
}

@compute @workgroup_size(8, 8)
fn shine(@builtin(global_invocation_id) id: vec3u) {
    let at = vec2i(id.xy);
    let spot = spots[index_of(at)];
    var light: Light;
    if spot.hit == 1u && spot.glow <= 0.0 {
        let origin = spot.at + spot.normal * 2e-3;
        let facing = max(dot(spot.normal, view.sun_at), 0.0);
        if facing > 0.0 {
            for (var ray = 0u; ray < SUN_RAYS; ray++) {
                let to = normalize(view.sun_at + spread(at, 10u + ray * 3u, 0.07));
                if !is_blocked(origin, to, 80.0) {
                    light.sun += facing / f32(SUN_RAYS);
                }
            }
        }
        let warm = fire_on(origin, spot.normal);
        if warm > 0.0 {
            for (var ray = 0u; ray < FIRE_RAYS; ray++) {
                let to = view.fire_at + spread(at, 40u + ray * 3u, 0.5) - origin;
                let far = length(to);
                if !is_blocked(origin, to / far, far - 0.05) {
                    light.fire += warm / f32(FIRE_RAYS);
                }
            }
        }
        // That of the sky changes slowly, so every fourth will do.
        let whole = at + tile.first;
        if ((whole.x + ((whole.y >> 1u) & 1)) & 1) == 0 && (whole.y & 1) == 0 {
            light.sky = skylight(spot, at);
            light.known = 1.0;
        }
    }
    before[index_of(at)] = light;
}

fn is_same_side(one: Spot, other: Spot) -> bool {
    let apart = abs(dot(other.at - one.at, one.normal));
    return other.hit == 1u && apart < 0.03 && dot(other.normal, one.normal) > 0.9;
}

fn is_inside(at: vec2i) -> bool {
    return all(at >= vec2i(0)) && all(at < vec2i(SIDE));
}

// Small things may have no light of the sky near them.
@compute @workgroup_size(8, 8)
fn fill(@builtin(global_invocation_id) id: vec3u) {
    let at = vec2i(id.xy);
    let spot = spots[index_of(at)];
    var light = before[index_of(at)];
    if spot.hit == 1u && spot.glow <= 0.0 && light.known == 0.0 {
        var found = false;
        for (var n = 0; n < 25 && !found; n++) {
            let near = at + vec2i(n % 5, n / 5) - 2;
            if is_inside(near) && before[index_of(near)].known > 0.0 {
                found = is_same_side(spot, spots[index_of(near)]);
            }
        }
        if !found {
            light.sky = skylight(spot, at);
            light.known = 1.0;
        }
    }
    after[index_of(at)] = light;
}

// Takes the noise out of the light, but not across corners and edges.
@compute @workgroup_size(8, 8)
fn calm(@builtin(global_invocation_id) id: vec3u) {
    var weights = array(0.0625, 0.25, 0.375, 0.25, 0.0625);
    let at = vec2i(id.xy);
    let spot = spots[index_of(at)];
    var light = before[index_of(at)];
    if spot.hit == 1u {
        var sum: Light;
        var total = 0.0;
        for (var n = 0; n < 25; n++) {
            let part = vec2i(n % 5, n / 5);
            let near = at + (part - 2) * STEP;
            if !is_inside(near) || !is_same_side(spot, spots[index_of(near)]) {
                continue;
            }
            let other = before[index_of(near)];
            let weight = weights[part.x] * weights[part.y];
            sum.sky += other.sky * weight * other.known;
            sum.known += weight * other.known;
            sum.sun += other.sun * weight;
            sum.fire += other.fire * weight;
            total += weight;
        }
        if sum.known > 0.0 {
            light.sky = sum.sky / sum.known;
            light.known = 1.0;
        }
        // Shadows keep their edges.
        if STEP < 4 && total > 0.0 {
            light.sun = sum.sun / total;
            light.fire = sum.fire / total;
        }
    }
    after[index_of(at)] = light;
}

// Brings the samples of each pixel together.
@compute @workgroup_size(8, 8)
fn gather(@builtin(global_invocation_id) id: vec3u) {
    let pixel = vec2i(id.xy) + (tile.first + EDGE) / FINE;
    if pixel.x >= i32(view.width) || pixel.y >= i32(view.height) {
        return;
    }
    var at = vec3f(0.0);
    var normal = vec3f(0.0);
    var sky = vec3f(0.0);
    var sun = vec3f(0.0);
    var fire = vec3f(0.0);
    var near = vec4f(0.0);
    var count = 0.0;
    for (var sample = 0; sample < FINE * FINE; sample++) {
        let part = vec2i(sample % FINE, sample / FINE);
        let index = index_of(vec2i(id.xy) * FINE + EDGE + part);
        let spot = spots[index];
        near[sample] = spot.near;
        if spot.hit == 0u {
            continue;
        }
        let light = after[index];
        count += 1.0;
        at += spot.at;
        normal += spot.normal;
        sky += spot.color * (light.sky + spot.glow);
        sun += spot.color * view.sun * light.sun;
        fire += spot.color * FIRE_LIGHT * light.fire;
    }
    if count > 0.0 {
        at /= count;
        sky /= count;
        sun /= count;
        fire /= count;
        normal = normalize(normal);
    }
    // The air around lamps shines a little.
    for (var index = 0u; index < arrayLength(&lamps); index++) {
        let to = lamps[index].at - view.center;
        let seen = vec2f(view.width, view.height) / 2.0
            + vec2f(dot(to, view.right), -dot(to, view.up)) * view.scale;
        let far = length(vec2f(pixel) - seen) / (0.34 * view.scale);
        if far < 1.0 {
            let own = lamps[index].light;
            let light = mix(own, vec3f(own.r), 0.15) * (0.9 / (own.r + 0.35));
            sky += light * (pow(1.0 - far, 3.0) * (view.lamps - 0.6) * 0.55);
        }
    }
    textureStore(skies, pixel, vec4f(sky, count / f32(FINE * FINE)));
    textureStore(suns, pixel, vec4f(sun, 0.0));
    textureStore(fires, pixel, vec4f(fire, 0.0));
    textureStore(normals, pixel, vec4f(normal, dot(at - view.center, view.towards)));
    textureStore(nears, pixel, near);
}
