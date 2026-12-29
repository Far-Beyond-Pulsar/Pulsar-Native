cd /d/pulsar-builds/slots/3; export LOCK_SINCE='2026-12-28 04:01:05' # built already: kept/bench-main-srgb of 04:06
bash ../../locks/gpu.sh desktop bash ../../jobs/baseline/lit.sh; cd ../../results/baseline-efcfe2ee5/bench; S=/d/pulsar-builds/results/dots/sheets
python ../../../tools/sheet.py $S/lit.png 3 3 all lit-{sponza,ivy,trees,curtains,jungle}-720-vulkan/native.png lit-jungle-720-vulkan/native-view62.png; python ../../../tools/sheet.py $S/lit-pt.png 2 2 all lit-sponza-720-vulkan/native{,-view62,-view23,-view63}.png; grep '^BRIGHT' lit-*/log.txt
