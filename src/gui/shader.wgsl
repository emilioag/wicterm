// Instanced quads: solid rects, alpha-mask glyphs and colour (emoji) glyphs.

struct Uniforms {
    screen: vec2<f32>,
    atlas: vec2<f32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var atlas_tex: texture_2d<f32>;
@group(0) @binding(2) var atlas_smp: sampler;

struct Inst {
    @location(0) pos: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) uv: vec4<f32>,
    @location(3) color: vec4<f32>,
    @location(4) kind: u32,
    // x = corner radius, y = edge softness (blur) in px; 0,0 = plain rect.
    @location(5) shape: vec2<f32>,
};

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) kind: u32,
    @location(3) local: vec2<f32>,
    @location(4) @interpolate(flat) size: vec2<f32>,
    @location(5) @interpolate(flat) shape: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) vi: u32, inst: Inst) -> VOut {
    var corners = array<vec2<f32>, 6>(
        vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0),
        vec2(0.0, 1.0), vec2(1.0, 0.0), vec2(1.0, 1.0),
    );
    let c = corners[vi];
    let p = inst.pos + c * inst.size;
    var out: VOut;
    out.pos = vec4(p.x / u.screen.x * 2.0 - 1.0, 1.0 - p.y / u.screen.y * 2.0, 0.0, 1.0);
    out.uv = (inst.uv.xy + c * inst.uv.zw) / u.atlas;
    out.color = inst.color;
    out.kind = inst.kind;
    out.local = c * inst.size;
    out.size = inst.size;
    out.shape = inst.shape;
    return out;
}

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    if (in.kind == 0u) {
        if (in.shape.x <= 0.0 && in.shape.y <= 0.0) {
            return in.color;
        }
        // Rounded box SDF; the quad is inflated by `soft` on every side for blur.
        let soft = in.shape.y;
        let half = in.size * 0.5 - vec2(soft);
        let r = min(in.shape.x, min(half.x, half.y));
        let q = abs(in.local - in.size * 0.5) - (half - vec2(r));
        let d = length(max(q, vec2(0.0))) + min(max(q.x, q.y), 0.0) - r;
        let s = max(soft, 0.5);
        let a = 1.0 - smoothstep(-s, s, d);
        return vec4(in.color.rgb, in.color.a * a);
    }
    let t = textureSample(atlas_tex, atlas_smp, in.uv);
    if (in.kind == 1u) {
        return vec4(in.color.rgb, in.color.a * t.a);
    }
    // Colour glyph: atlas stores straight-alpha RGBA.
    return vec4(t.rgb, t.a * in.color.a);
}
