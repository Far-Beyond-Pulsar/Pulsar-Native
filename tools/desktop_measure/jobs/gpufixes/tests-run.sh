#!/usr/bin/env bash
# tests-run.sh, inside gpu.sh, from slots/4: the built tests of the changed crates, each from its crate's folder
S=/d/pulsar-builds/slots/4; H=$S/crates/renderer/helio/crates; R=/d/pulsar-builds/results/gpufixes/tests${WGPU_BACKEND:+-$WGPU_BACKEND}; mkdir -p $R; export HELIO_SHADER_HOT_RELOAD=0 RUST_BACKTRACE=1
P0="$(cygpath "$(rustc --print target-libdir)"):$PATH"
t() { K=/d/pulsar-builds/kept/gpufixes-B-tests-$1; cd "$2" || return; shift 2; export PATH="$K:$P0"
  for n in "$@"; do e=$(ls $K/$n-*.exe | head -1); timeout 500 "$e" --nocapture --test-threads=4 > $R/$n.log 2>&1; r=$?; echo "$n: exit $r | $(grep -h '^test result' $R/$n.log | tail -1) | skipped-no-gpu: $(grep -ci 'skipped_no_adapter\|no adapter\|no gpu' $R/$n.log)"; done; }
[ -n "$SKIP_FOG" ] || t fog $S/plugins/vendor/fog/feature helio_pass_volumetric_fog physical_fog scattered_light sun_through_air traced_shafts
t helio $H/passes/3d/helio-pass-postprocess helio_pass_postprocess bloom_invalid_input
t helio $H/helio-frame-api helio_frame_api bsdf_gpu collision far_occlusion_port indirect_occlusion_gpu layouts light_ray_gpu motion_gpu radiance_cache_gpu reservoir_gpu surface_gpu through_furnace
t helio $H/helio helio pipeline_status render_scale scene_db_projection shader_reload status_screen wgsl_validation
