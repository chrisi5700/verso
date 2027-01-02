// What never moves. Its light is known already, and only the shadows of what
// moves and the flicker of the fire are added.

@group(1) @binding(0) var skies: texture_2d<f32>;
@group(1) @binding(1) var suns: texture_2d<f32>;
@group(1) @binding(2) var fires: texture_2d<f32>;
@group(1) @binding(3) var normals: texture_2d<f32>;
@group(1) @binding(4) var nears: texture_2d<f32>;

// Somebody who throws a shadow.
struct Body {
    // The part of the picture that it can reach: left, top, right and bottom.
    area: vec4f,
    // Which of the balls are its own.
    first: u32,
    end: u32,
}

@group(2) @binding(0) var<storage, read> bodies: array<Body>;
// Where each is, and its radius.
@group(2) @binding(1) var<storage, read> balls: array<vec4f>;

// How many times its own size a ball keeps the light of the sky away.
const REACH = 2.4;

// One triangle that covers everything.
@vertex
fn everywhere(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let corner = vec2f(f32(index & 1u), f32(index >> 1u));
    return vec4f(corner * 4.0 - 1.0, 0.0, 1.0);
}

// How much of the sun and the sky a ball leaves for a place.
fn shade(at: vec3f, normal: vec3f, ball: vec4f) -> vec2f {
    let radius = ball.w;
    let to = ball.xyz - at;
    let square = dot(to, to);
    let along = dot(to, view.sun_at);
    var left = vec2f(1.0);
    if along > 0.0 {
        let beside = sqrt(max(square - along * along, 0.0));
        // Softer the further away it falls.
        let soft = radius * (0.12 + 0.1 * along);
        left.x -= (1.0 - smoothstep(radius - soft, radius + soft, beside)) * 0.96;
    }
    let reach = radius * REACH;
    if square < reach * reach {
        let far = sqrt(square);
        let facing = max(dot(normal, to) / far * 0.7 + 0.3, 0.0);
        let close = min(radius / far, 1.0);
        let fades = 1.0 - smoothstep(radius * 1.4, reach, far);
        left.y -= facing * close * close * close * 0.8 * fades;
    }
    return left;
}

@fragment
fn color(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let pixel = vec2i(position.xy);
    let sky = textureLoad(skies, pixel, 0);
    let cover = sky.a;
    if cover == 0.0 {
        return vec4f(view.under, 1.0);
    }
    let surface = textureLoad(normals, pixel, 0);
    let side = (position.x - view.width / 2.0) / view.scale;
    let rise = (view.height / 2.0 - position.y) / view.scale;
    let at = view.center + view.right * side + view.up * rise + view.towards * surface.w;
    var left = vec2f(1.0);
    for (var who = 0u; who < arrayLength(&bodies); who++) {
        let body = bodies[who];
        if any(position.xy < body.area.xy) || any(position.xy > body.area.zw) {
            continue;
        }
        for (var ball = body.first; ball < body.end; ball++) {
            left *= shade(at, surface.xyz, balls[ball]);
        }
    }
    let sun = textureLoad(suns, pixel, 0).rgb;
    let fire = textureLoad(fires, pixel, 0).rgb;
    let light = sky.rgb * left.y + sun * left.x + fire * view.flame * (0.4 + 0.6 * left.y);
    return vec4f(mix(view.under, shown(light), cover), 1.0);
}

// How near it is, more finely than one pixel, so that what moves goes behind
// it with smooth edges.
@fragment
fn near(
    @builtin(position) position: vec4f,
    @builtin(sample_index) index: u32,
) -> @builtin(frag_depth) f32 {
    // The first two of the four samples are above the others.
    let fine = i32(view.fine);
    let part = vec2i(vec2u(index & 1u, index >> 1u)) * fine / 2;
    return depth(textureLoad(nears, vec2i(position.xy) * fine + part, 0).r);
}
