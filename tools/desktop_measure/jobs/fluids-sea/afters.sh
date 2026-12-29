#!/usr/bin/env bash
# afters.sh: all of fluids_render on both APIs, one GPU turn. Through gpu.sh from slots/6
S=/d/pulsar-builds/fluids-sea
bash $S/run.sh after fluids_render vulkan after-vulkan run-after-vulkan
bash $S/run.sh after fluids_render dx12 after-dx12 run-after-dx12
