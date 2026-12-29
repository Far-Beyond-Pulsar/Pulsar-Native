#!/usr/bin/env bash
# impostor-dump.sh, inside gpu.sh: the whole impostor program again on DirectX 12 with the fix, its frames saved and every pipeline build logged (the views test failed only after the others)
HELIO_SHADER_HOT_RELOAD=0 ACCEPT_LOG='error,helio::compile=info,helio::pipeline=info,helio=info' ROUND=full bash /d/pulsar-builds/results/gpufixes/accept-run.sh fix dx12 impostor_acceptance
