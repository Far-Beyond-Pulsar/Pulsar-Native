#!/usr/bin/env bash
# hazy.sh <folder>: is canal.png tinted or specked? Clean: no step above 1 on the dry land, and the open sea as red as in canal-pit.png (Vulkan: +3)
pwsh -NoProfile -Command "& D:/pulsar-builds/fluids-sea/parts.ps1 -Folders '$1' -Files canal-pit.png,canal.png" | awk '/land/{if($10+0>m)m=$10+0} /open sea/{s[++n]=$5} END{d=s[2]-s[1]; printf "largest step on the dry land %d, red of the open sea %+.1f after the canal filled: %s\n",m,d,(m>4||d>10)?"hazy":"clean"}'
