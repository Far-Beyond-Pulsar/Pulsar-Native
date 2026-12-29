# pacein.sh, inside gpu.sh, from slots/7: puts the frame limit into the private home's settings, runs phase_pace, takes it out again
main() { J=/d/pulsar-builds/jobs/editor-fps; S="$(cygpath "$APPDATA")/PulsarEngine/editor"; case "$S" in /d/pulsar-builds/home-2/*) ;; *) echo "not the private home: $S"; return 1 ;; esac
  unset GPUI_PRESENT_MODE GPUI_DISABLE_VSYNC WGPUI_COMPOSITOR_THREAD WGPU_DX12_USE_FRAME_LATENCY_WAITABLE_OBJECT; [ -z "$JOB_FPS" ] || printf 'max_fps = %s.0\n' $JOB_FPS >> "$S/viewport.toml"; grep -Hn "max_fps\|compositor_thread\|limit" "$S"/*.toml
  bash $J/runref.sh pace; r=$?; [ -z "$JOB_FPS" ] || sed -i '/^max_fps = /d' "$S/viewport.toml" 2>/dev/null; return $r; }
main; exit
