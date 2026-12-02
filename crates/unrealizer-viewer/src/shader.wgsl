// Mesh + line shaders for the Unrealizer viewport.

struct Frame {
    view_proj: mat4x4<f32>,
    // xyz = direction towards the key light (render space), w = mode
    // mode: 0 lit, 1 unlit, 2 normals, 3 clay
    light_dir: vec4<f32>,
    eye: vec4<f32>,
    // rgb = key colour x intensity, w = specular strength
    key: vec4<f32>,
    // rgb = sky ambient, w = toon bands (0 = smooth)
    sky: vec4<f32>,
    // rgb = ground ambient, w = soft camera-axis fill light strength
    ground: vec4<f32>,
    // rgb = rim colour x intensity, w = viewport exposure multiplier
    rim: vec4<f32>,
};

struct Model {
    model: mat4x4<f32>,
    normal_matrix: mat4x4<f32>,
};

struct Material {
    base_color: vec4<f32>,
    // x = has texture, y = masked, z = one-sided, w = normal map scale
    flags: vec4<f32>,
    // x = blend_mode (0=opaque, 1=masked, 2=translucent, 3=additive, 4=modulate),
    // y = unlit (0/1), z = alpha_cutoff
    params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> frame: Frame;
@group(1) @binding(0) var<uniform> model: Model;
@group(2) @binding(0) var<uniform> material: Material;
@group(2) @binding(1) var base_tex: texture_2d<f32>;
@group(2) @binding(2) var base_sampler: sampler;
@group(2) @binding(3) var normal_tex: texture_2d<f32>;

struct MeshIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
};

struct MeshOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
};

@vertex
fn vs_mesh(v: MeshIn) -> MeshOut {
    var out: MeshOut;
    let world = model.model * vec4<f32>(v.position, 1.0);
    out.clip = frame.view_proj * world;
    out.world = world.xyz;
    out.normal = (model.normal_matrix * vec4<f32>(v.normal, 0.0)).xyz;
    out.uv = v.uv;
    return out;
}

@fragment
fn fs_mesh(in: MeshOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let surface_normal = normalize(in.normal);
    var n = surface_normal;
    if (material.flags.w != 0.0) {
        let world_dx = dpdx(in.world);
        let world_dy = dpdy(in.world);
        let uv_dx = dpdx(in.uv);
        let uv_dy = dpdy(in.uv);
        let texel = textureSample(normal_tex, base_sampler, in.uv).xyz * 2.0 - vec3<f32>(1.0);
        let local_normal = vec3<f32>(texel.xy * material.flags.w, texel.z);
        // Reconstruct the tangent frame from position and UV derivatives so
        // it also works for animated meshes, mirrored UVs and missing tangents.
        let det = uv_dx.x * uv_dy.y - uv_dx.y * uv_dy.x;
        if (abs(det) > 1e-12) {
            let tangent_u = (world_dx * uv_dy.y - world_dy * uv_dx.y) * sign(det);
            let tangent_v = (world_dy * uv_dx.x - world_dx * uv_dy.x) * sign(det);
            let tangent_plane = tangent_u - surface_normal * dot(tangent_u, surface_normal);
            if (dot(tangent_plane, tangent_plane) > 1e-16) {
                let tangent = normalize(tangent_plane);
                let bitangent = cross(surface_normal, tangent);
                let orientation = select(-1.0, 1.0, dot(bitangent, tangent_v) >= 0.0);
                n = normalize(mat3x3<f32>(tangent, bitangent * orientation, surface_normal) * local_normal);
            }
        }
    }
    var albedo = material.base_color;
    if (material.flags.x > 0.5) {
        albedo = albedo * textureSample(base_tex, base_sampler, in.uv);
    }
    let cutoff = material.params.z;
    if (material.flags.y > 0.5 && albedo.a < cutoff) {
        discard;
    }
    // Legacy meshes are two-sided and mirrored for display; light the side we see.
    let to_eye = normalize(frame.eye.xyz - in.world);
    if (material.flags.z > 0.5 && dot(surface_normal, to_eye) < 0.0) {
        discard;
    }
    if (dot(surface_normal, to_eye) < 0.0) {
        n = -n;
    }
    let blend = material.params.x;
    let is_translucent = blend > 1.5 && blend < 2.5;
    let is_additive = blend > 2.5 && blend < 3.5;
    let is_modulate = blend > 3.5;
    let glow_alpha = max(albedo.r, max(albedo.g, albedo.b));
    let out_alpha = select(select(1.0, albedo.a, is_translucent), glow_alpha, is_additive);
    let mode = frame.light_dir.w;
    let exposure = max(frame.rim.w, 0.01);
    if (mode > 2.5) {
        // Clay mode: uniform neutral sculptor surface so geometry & details stand out clearly.
        albedo = vec4<f32>(0.68, 0.69, 0.71, albedo.a);
    } else if (mode > 1.5) {
        return vec4<f32>(n * 0.5 + vec3<f32>(0.5), 1.0);
    } else if (mode > 0.5 || material.params.y > 0.5 || is_modulate) {
        return vec4<f32>(albedo.rgb, out_alpha);
    }
    let l = normalize(frame.light_dir.xyz);
    var diffuse = max(dot(n, l), 0.0);
    var spec = pow(max(dot(n, normalize(l + to_eye)), 0.0), 48.0) * frame.key.w;
    var rim = pow(1.0 - max(dot(n, to_eye), 0.0), 3.0);
    let bands = frame.sky.w;
    if (bands > 0.5) {
        // Cel shading: hard light bands, a hard highlight and a hard rim.
        diffuse = min(floor(diffuse * bands + 0.5) / bands, 1.0);
        spec = step(0.5, spec / max(frame.key.w, 1e-4) * 4.0) * frame.key.w;
        rim = step(0.55, rim);
    }
    // Soft camera-axis fill light keeps crevices and dark undersides readable when orbiting.
    let headlight = max(dot(n, to_eye), 0.0) * frame.ground.w;
    // Sky/ground hemisphere ambient, like the editor's default lighting.
    let hemi = mix(frame.ground.rgb, frame.sky.rgb, n.z * 0.5 + 0.5);
    let color = (albedo.rgb * (hemi + frame.key.rgb * diffuse + vec3<f32>(headlight)) + vec3<f32>(spec) + frame.rim.rgb * rim) * exposure;
    return vec4<f32>(color, out_alpha);
}

struct LineIn {
    @location(0) position: vec3<f32>,
    @location(1) color: vec4<f32>,
};

struct LineOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_line(v: LineIn) -> LineOut {
    var out: LineOut;
    out.clip = frame.view_proj * vec4<f32>(v.position, 1.0);
    out.color = v.color;
    return out;
}

@fragment
fn fs_line(in: LineOut) -> @location(0) vec4<f32> {
    return in.color;
}
