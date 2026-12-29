#!/usr/bin/env bash
# slot.sh list | claim <who> [git ref] | release <n> <who>
# A slot is a checkout (slots/<n>) with its own target directory (target-<n>), held by one thread until released.
base=/d/pulsar-builds; cmd=$1; shift
export GIT_TERMINAL_PROMPT=0
case "$cmd" in
  list) for d in "$base"/slots/*/; do n=$(basename "$d"); echo "slot $n: $(cat "$base/locks/slot-$n/owner" 2>/dev/null || echo free)  at $(git -C "$d" log -1 --format='%h %s' | cut -c1-70)"; done ;;
  claim) who=$1; ref=${2:-origin/main}; [ -n "$who" ] || { echo "usage: slot.sh claim <who> [ref]" >&2; exit 64; }
    free=$(df -BG /d | awk 'NR==2{print int($4)}'); [ "$free" -ge 150 ] || { echo "only ${free} GB free on D:, clean up first (README, Disk)" >&2; exit 75; }
    for d in "$base"/slots/*/; do n=$(basename "$d")
      if mkdir "$base/locks/slot-$n" 2>/dev/null; then
        echo "$who since $(date '+%F %T')" > "$base/locks/slot-$n/owner"; cd "$d" || exit 1
        if [ -n "$(git status --porcelain)" ]; then echo "slot $n has uncommitted changes, look at them first:" >&2; git status --short | head >&2; rm -rf "$base/locks/slot-$n"; continue; fi
        if git fetch -q origin '+refs/heads/*:refs/remotes/origin/*' && git checkout -q --detach "$ref" && git submodule sync -q --recursive && git submodule update -q --init --recursive --jobs 8; then
          echo "D:/pulsar-builds/slots/$n"; exit 0
        fi
        echo "slot $n: could not check out $ref" >&2; rm -rf "$base/locks/slot-$n"; exit 1
      fi
    done; echo "no free slot" >&2; "$0" list >&2; exit 75 ;;
  release) n=$1; who=$2; o=$(cat "$base/locks/slot-$n/owner" 2>/dev/null)
    case "$o" in "$who since "*) rm -rf "$base/locks/slot-$n"; echo "slot $n released" ;; *) echo "slot $n is not yours: ${o:-free}" >&2; exit 1 ;; esac ;;
  *) sed -n 2,3p "$0"; exit 64 ;;
esac
