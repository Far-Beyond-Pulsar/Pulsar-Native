#!/usr/bin/env bash
# Locks shared by every session on this machine. Used through build.sh, gpu.sh and quiet.sh.
# A permit is a folder in locks/ (mkdir is atomic). Its holder refreshes a heartbeat; a permit with no heartbeat for
# 3 minutes is taken over, so a killed session does not block the others.
lock_root=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd); lock_token="$$-$RANDOM$RANDOM"; lock_held=(); lock_hb=
lock_drop() { # <permit folder>: removes the three files of a permit, then the folder
  rm -f "$1/token" "$1/owner" "$1/beat"; rmdir "$1" 2>/dev/null
}
lock_try() { # <permit> <who>
  local dir="$lock_root/$1.lock" beat age old
  if ! mkdir "$dir" 2>/dev/null; then
    beat=$(stat -c %Y "$dir/beat" 2>/dev/null || stat -c %Y "$dir" 2>/dev/null || date +%s); age=$(( $(date +%s) - beat ))
    [ "$age" -gt 180 ] || return 1
    old=$(cat "$dir/token" 2>/dev/null)
    mv "$dir" "$dir.stale-$lock_token" 2>/dev/null || return 1
    if [ "$(cat "$dir.stale-$lock_token/token" 2>/dev/null)" != "$old" ]; then mv "$dir.stale-$lock_token" "$dir" 2>/dev/null; return 1; fi
    echo "[$1 lock] took over from $(cat "$dir.stale-$lock_token/owner" 2>/dev/null), no heartbeat for ${age}s" >&2
    lock_drop "$dir.stale-$lock_token"; mkdir "$dir" 2>/dev/null || return 1
  fi
  echo "$lock_token" > "$dir/token"; echo "$2 since $(date '+%F %T')" > "$dir/owner"; touch "$dir/beat"
  lock_held+=("$dir"); lock_note "took $1 $2"; return 0
}
lock_release() { [ -n "$lock_line" ] && rm -f "$lock_line"; [ -n "$lock_line2" ] && rm -f "$lock_line2"; lock_release_permits; }
lock_release_permits() { local d; [ -n "$lock_hb" ] && kill "$lock_hb" 2>/dev/null; lock_hb=
  for d in "${lock_held[@]}"; do [ "$(cat "$d/token" 2>/dev/null)" = "$lock_token" ] && { lock_note "left $(basename "$d" .lock) $(cat "$d/owner" 2>/dev/null)"; lock_drop "$d"; }; done; lock_held=(); }
lock_note() { # history.log: who held what and when, so a timing can be checked for overlaps later. Kept under about 1 MB.
  echo "$(date '+%F %T') $1" >> "$lock_root/history.log"
  [ "$(stat -c %s "$lock_root/history.log" 2>/dev/null || echo 0)" -lt 1000000 ] || mv -f "$lock_root/history.log" "$lock_root/history.old.log"
}
lock_beat() { # one heartbeat process for everything held; ends with this shell
  [ -n "$lock_hb" ] && kill "$lock_hb" 2>/dev/null
  local self=$$ dirs=("${lock_held[@]}")
  ( while kill -0 "$self" 2>/dev/null; do for d in "${dirs[@]}"; do [ "$(cat "$d/token" 2>/dev/null)" = "$lock_token" ] && touch "$d/beat"; done; sleep 20; done ) >/dev/null 2>&1 &
  lock_hb=$!
}
lock_line= lock_line2= # my ticket while waiting; a measurement has one in each queue
lock_long_s=${LOCK_LONG_S:-600}; lock_cap_s=${LOCK_CAP_S:-7200}; lock_drain_s=${LOCK_DRAIN_S:-600}; lock_gpu_cap_s=${LOCK_GPU_CAP_S:-3600}
lock_queue() { # <queue> <kind: build|measure|gpu> <who>: first come, first served. A ticket not touched for 60 s is dead.
  # LOCK_SINCE="2026-12-23 12:55:37" keeps the place of a job that was queued before and had to be started again.
  local ns; ns=$(date ${LOCK_SINCE:+-d "$LOCK_SINCE"} +%s%N)
  mkdir -p "$lock_root/queue-$1"; lock_line="$lock_root/queue-$1/$ns-$lock_token"
  echo "$3 since $(date ${LOCK_SINCE:+-d "$LOCK_SINCE"} '+%F %T') $2" > "$lock_line"
  unset LOCK_SINCE # only for this ticket, not for locks taken inside the job
}
lock_long() { # does a build hold a permit for so long already that the other one should not stand idle? A measurement does not
  # count, nor a build that passed one: once the long job ends, nothing more passes.
  local p; for p in build build2; do
    [ -f "$lock_root/$p.lock/token" ] && ! grep -qE '\[(measure|passed)\]' "$lock_root/$p.lock/owner" 2>/dev/null \
      && [ $(( $(date +%s) - $(stat -c %Y "$lock_root/$p.lock/token" 2>/dev/null || date +%s) )) -ge "$lock_long_s" ] && return 0
  done; return 1
}
lock_free() { # <permit>: free, or its holder is dead
  local d="$lock_root/$1.lock"; [ -d "$d" ] || return 0
  [ $(( $(date +%s) - $(stat -c %Y "$d/beat" 2>/dev/null || stat -c %Y "$d" 2>/dev/null || date +%s) )) -gt 180 ]
}
lock_gpu_long() { # has one GPU job (an open editor, say) run for so long that a waiting measurement should not hold up the builds?
  ! lock_free gpu && ! grep -q '\[measure\]' "$lock_root/gpu.lock/owner" 2>/dev/null \
    && [ $(( $(date +%s) - $(stat -c %Y "$lock_root/gpu.lock/token" 2>/dev/null || date +%s) )) -ge "$lock_long_s" ]
}
lock_turn() { # <kind>: may I take a permit now?
  # Only the oldest living ticket may, except that builds and GPU runs may pass a waiting measurement, which holds nothing until it
  # can have everything at once. Builds pass it during its first 10 minutes, while a build has held a permit for over 10 minutes (but
  # not once the measurement has waited 2 hours), and while one GPU job has run for over 10 minutes. Otherwise no build passes: the
  # running ones end and the measurement starts. GPU runs pass it as long as a build holds a permit,
  # for its first hour only: after that, long GPU jobs and builds would let each other pass for ever.
  local t now ahead=0 kind; lock_passed=; touch "$lock_line"; now=$(date +%s)
  # A GPU run inside a held build permit goes first: a measurement that waits needs that permit, so waiting behind it would never end.
  [ "$1" = gpu ] && [ -n "$LOCK_BUILD_HELD" ] && return 0
  for t in "$(dirname "$lock_line")"/*; do
    if [ "$t" = "$lock_line" ]; then [ "$ahead" = 0 ] || lock_passed=" [passed]"; return 0; fi
    [ $(( now - $(stat -c %Y "$t" 2>/dev/null || echo "$now") )) -gt 60 ] && { rm -f "$t"; continue; }
    kind=$(awk '{print $NF}' "$t" 2>/dev/null); local base=${t##*/}; [ "$kind" = measure ] || return 1
    local waited=$(( now - ${base:0:10} )); ahead=1
    case $1 in
      build) [ "$waited" -lt "$lock_drain_s" ] || lock_gpu_long || { [ "$waited" -lt "$lock_cap_s" ] && lock_long; } || return 1 ;;
      gpu) [ "$waited" -lt "$lock_gpu_cap_s" ] || return 1; ! lock_free build || ! lock_free build2 || return 1 ;;
      *) return 1 ;;
    esac
  done
}
lock_name() { # <who>: the name the queue shows. locks/names ("<who> <slot> <name>") renames a job whose script already runs with an unclear one
  local n; n=$(awk -v w="$1" -v s="$PULSAR_SLOT" '$1==w && $2==s {print $3; exit}' "$lock_root/names" 2>/dev/null); echo "${n:-$1}"; }
lock_wait() { # <who> <permit...>: takes the first free one
  local who; who=$(lock_name "$1"); local said=0 p kind=build; shift; [ "$1" = gpu ] && kind=gpu; lock_queue "$kind" "$kind" "$who"
  while :; do
    lock_turn "$kind" && for p in "$@"; do
      # a second build only while memory is really free (settings.sh)
      [ "$p" = build2 ] && [ "$(awk '/^MemFree/{print int($2/1048576)}' /proc/meminfo)" -lt "$QUEUE_SECOND_BUILD_GB" ] && continue
      lock_try "$p" "$who$lock_passed" && { rm -f "$lock_line"; lock_line=; [ "$kind" != build ] || export LOCK_BUILD_HELD=1; lock_beat; return 0; }
    done
    [ "$said" = 0 ] && { said=1; for p in "$@"; do echo "[lock] $who waits, $p: $(cat "$lock_root/$p.lock/owner" 2>/dev/null || echo 'free, others are first')" >&2; done; }
    sleep $(( 2 + RANDOM % 3 ))
  done
}
lock_wait_all() { # <who>: takes both build permits and the GPU at the same moment. Holds nothing before that, so nobody waits for a waiting measurement
  local who; who=$(lock_name "$1"); local said=0 p ok since=$LOCK_SINCE; [ -n "$since" ] || since=$(date '+%F %T')
  LOCK_SINCE=$since; lock_queue gpu measure "$who"; lock_line2=$lock_line; LOCK_SINCE=$since; lock_queue build measure "$who"
  while :; do
    touch "$lock_line" "$lock_line2"
    if lock_free gpu && lock_free build && lock_free build2 && lock_turn measure && ( lock_line=$lock_line2; lock_turn measure ); then
      ok=1; for p in build build2 gpu; do lock_try "$p" "$who [measure]" || { ok=0; break; }; done
      [ "$ok" = 1 ] && break
      lock_release_permits # someone was faster
    fi
    [ "$said" = 0 ] && { said=1; echo "[lock] $who waits for a quiet machine: $(cat "$lock_root"/*.lock/owner 2>/dev/null | paste -sd';')" >&2; }
    sleep $(( 1 + RANDOM % 2 ))
  done
  lock_beat; rm -f "$lock_line" "$lock_line2"; lock_line=; lock_line2=
}
trap lock_release EXIT; trap 'exit 130' INT; trap 'exit 143' TERM
lock_usage() { [ -n "$1" ] && [ $# -ge 2 ] || { echo "usage: $(basename "$0") <who> <command> [args...]" >&2; exit 64; }; }
