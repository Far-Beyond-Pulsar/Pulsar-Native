"""Local throwaway for blog item 4: paints the bounds of a sample of the drawn clusters over the picture, in the debug views
'cluster' (21: each cluster's own box) and 'triangle' (20: the sphere of its group). Undo with git checkout of the file."""
import sys
p = "D:/pulsar-builds/slots/1/plugins/vendor/meshes/feature/vg-shade/shaders/vg_debug.wgsl"; s = open(p, encoding="utf-8", newline="").read()
fn = '''
// BLOG THROWAWAY: the clusters under a grid of screen points, their bounds as outlines.
fn bl_seg(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let e = b - a;
    return length(p - a - e * clamp(dot(p - a, e) / max(dot(e, e), 1.0e-6), 0.0, 1.0));
}
fn bl_bounds(px: vec2<u32>, box: bool, grid: vec2<u32>, width: f32) -> vec4<f32> {
    let size = vec2<f32>(f32(dp.width), f32(dp.height));
    let at = vec2<f32>(px) + vec2<f32>(0.5);
    let ndc = vgs_pixel_ndc(at, size);
    let ray = normalize(vec3<f32>(ndc.x / cameras[0].proj[0][0], ndc.y / cameras[0].proj[1][1], -1.0));
    var hit = vec4<f32>(0.0);
    for (var k = 0u; k < grid.x * grid.y; k++) {
        let cell = vec2<f32>(f32(k % grid.x), f32(k / grid.x)) + vec2<f32>(0.5);
        let id = textureLoad(payload_tex, vec2<i32>(cell / vec2<f32>(grid) * size), 0).x;
        if id == VGS_INVALID { continue; }
        let index = vg_vis_cluster(id);
        if index >= arrayLength(&visible) { continue; }
        let vis = visible[index];
        let cluster = vgd_load_cluster(vis.cluster_slot);
        let inst = vg_instances[vis.instance];
        if vg_inst_composed(inst) { continue; }
        let row_word = vgs_row(inst, cluster.counts_material >> 16u);
        let model = vgs_obj_mat4(row_word + VGS_OBJ_TRANSFORM);
        let colour = vec4<f32>(dbg_heat(f32(dbg_hash(vis.cluster_slot * 1664525u + vis.instance * 7919u) & 255u) / 255.0), 1.0);
        if box {
            let b = vgd_load_cluster_bounds(vis.cluster_slot);
            var c: array<vec2<f32>, 8>;
            var behind = false;
            for (var i = 0u; i < 8u; i++) {
                let corner = vec3<f32>(f32(i & 1u), f32((i >> 1u) & 1u), f32((i >> 2u) & 1u)) * 2.0 - vec3<f32>(1.0);
                let q = dbg_clip(row_word, model, b.center + corner * b.half);
                behind = behind || q.w <= 0.01;
                c[i] = (q.xy / q.w * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5)) * size;
            }
            if behind { continue; }
            var d = 1.0e9;
            for (var i = 0u; i < 8u; i++) {
                for (var a = 1u; a < 8u; a = a << 1u) {
                    if (i & a) == 0u { d = min(d, bl_seg(at, c[i], c[i | a])); }
                }
            }
            if d < width { hit = colour; } else if d < width + 1.3 && hit.w == 0.0 { hit = vec4<f32>(0.0, 0.0, 0.0, 0.5); }
        } else {
            let scale = max(length(model[0].xyz), max(length(model[1].xyz), length(model[2].xyz)));
            let centre = (cameras[0].view * vec4<f32>(vgs_world_pos(row_word, model, cluster.sphere.xyz), 1.0)).xyz;
            let r = cluster.sphere.w * scale;
            let along = dot(centre, ray);
            if along <= 0.0 || length(centre) <= r { continue; }
            let pixel = along * 2.0 / (cameras[0].proj[1][1] * size.y);
            let d = abs(length(cross(ray, centre)) - r) / pixel;
            if d < width { hit = colour; } else if d < width + 1.3 && hit.w == 0.0 { hit = vec4<f32>(0.0, 0.0, 0.0, 0.5); }
        }
    }
    return hit;
}

@compute @workgroup_size(8, 8, 1)
fn vg_debug('''
old = "@compute @workgroup_size(8, 8, 1)\nfn vg_debug("; nl = "\r\n" if "\r\n" in s else "\n"; s = s.replace("\r\n", "\n")
assert s.count(old) == 1; s = s.replace(old, fn.lstrip("\n"))
old = "    let mode = dp.mode;\n"; assert s.count(old) == 1
s = s.replace(old, old + '''    if mode == VGDBG_CLUSTER || mode == VGDBG_TRIANGLE || mode == VGDBG_LOD || mode == VGDBG_DETAIL {
        let sparse = mode == VGDBG_LOD || mode == VGDBG_DETAIL;
        let line = bl_bounds(px, mode == VGDBG_CLUSTER || mode == VGDBG_DETAIL, select(vec2<u32>(16u, 9u), vec2<u32>(7u, 4u), sparse), select(1.3, 2.2, sparse));
        if line.w > 0.0 { textureStore(out_albedo, px, vec4<f32>(line.xyz, 1.0)); }
        return;
    }
''')
open(p, "w", encoding="utf-8", newline="").write(s.replace("\n", nl)); print("patched", p)
