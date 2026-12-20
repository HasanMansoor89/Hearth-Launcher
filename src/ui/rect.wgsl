struct Uniforms {
    viewport_size: vec2<f32>,
    _pad: vec2<f32>,
};

@group(0) @binding(0)
var<uniform> uniforms: Uniforms;

struct InstanceInput {
    @location(0) rect: vec4<f32>,
    @location(1) clip: vec4<f32>,
    @location(2) fill_color: vec4<f32>,
    @location(3) border_color: vec4<f32>,
    @location(4) params: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) pixel_pos: vec2<f32>,
    @location(1) rect: vec4<f32>,
    @location(2) clip: vec4<f32>,
    @location(3) fill_color: vec4<f32>,
    @location(4) border_color: vec4<f32>,
    @location(5) params: vec4<f32>,
};

@vertex
fn vs_main(
    @builtin(vertex_index) vertex_index: u32,
    inst: InstanceInput,
) -> VertexOutput {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 1.0),
    );

    let uv = corners[vertex_index];
    // Expand by 1px on each side for smooth SDF edge anti-aliasing.
    let expanded_origin = inst.rect.xy - vec2<f32>(1.0, 1.0);
    let expanded_size = inst.rect.zw + vec2<f32>(2.0, 2.0);
    let pixel_pos = expanded_origin + uv * expanded_size;

    let ndc_x = (pixel_pos.x / uniforms.viewport_size.x) * 2.0 - 1.0;
    let ndc_y = 1.0 - (pixel_pos.y / uniforms.viewport_size.y) * 2.0;

    var out: VertexOutput;
    out.clip_position = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.pixel_pos = pixel_pos;
    out.rect = inst.rect;
    out.clip = inst.clip;
    out.fill_color = inst.fill_color;
    out.border_color = inst.border_color;
    out.params = inst.params;
    return out;
}

fn sd_rounded_box(p: vec2<f32>, half_size: vec2<f32>, radius: f32) -> f32 {
    let r = min(radius, min(half_size.x, half_size.y));
    let q = abs(p) - half_size + vec2<f32>(r, r);
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0, 0.0))) - r;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    if (in.pixel_pos.x < in.clip.x || in.pixel_pos.x > in.clip.z ||
        in.pixel_pos.y < in.clip.y || in.pixel_pos.y > in.clip.w) {
        discard;
    }

    let half_size = in.rect.zw * 0.5;
    let center = in.rect.xy + half_size;
    let local = in.pixel_pos - center;

    let dist = sd_rounded_box(local, half_size, in.params.x);
    let outer_alpha = 1.0 - smoothstep(-0.75, 0.75, dist);
    if (outer_alpha <= 0.001) {
        discard;
    }

    let border_w = in.params.y;
    let fill_rgb = in.fill_color.rgb;
    let fill_a = in.fill_color.a;
    let over_rgb = mix(fill_rgb, in.border_color.rgb, in.border_color.a);
    let over_a = max(fill_a, in.border_color.a);
    let border_factor = select(
        0.0,
        smoothstep(-border_w - 0.75, -border_w + 0.75, dist),
        border_w > 0.0,
    );

    let out_rgb = mix(fill_rgb, over_rgb, border_factor);
    let out_a = mix(fill_a, over_a, border_factor) * outer_alpha;
    if (out_a <= 0.001) {
        discard;
    }

    return vec4<f32>(out_rgb, out_a);
}
