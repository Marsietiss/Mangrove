#!/usr/bin/env bash
# GPU-RECOMPILE-2: device differentials + offline timing of the occupancy / latency routes
# (LARP_REMAT, LARP_LOAD_SPEC, LARP_LOOP_PREFETCH), of GPU-RECOMPILE-1's exact rewrites re-timed
# at a dispatch the size of the game's, and of their combinations (the candidates of
# LARP_RECOMPILE=best), every arm against the translation with every switch off, bit for bit.
#
#   FOG  = folder with containers/<hash>.{compute,mesh,pixel}.cdxil and fog.equiv-views.txt (W\builds\larp-dc-native-3)
#   DC2  = folder of <hash>.cdxil for 34fb51b8, 940c2635, 2dc364df (W\builds\larp-dc-native-2\cont)
#   OUT  = folder for the logs
#   LOCK = the build lock command (e.g. "python -I <W>/tools/lock.py run --kind test --owner GPU-RECOMPILE-2 --")
#   FOG_GROUPS (default 4096: ~0.9 ms of 87df a dispatch, the game's row; NOT `GROUPS`, which bash
#   sets to the user's group ids: 197121 here, the size run4's fog arms ran at and ran out of memory with)
#   REPS (fog, default 64), MESH_GROUPS (default 256), MESH_REPS (default 16), ONLY (a regex of step names),
#   SKIP_DONE (set: steps whose log has a finished cargo result are not run again)
# The game must not be up (the timing shares the card).
set -uo pipefail
here="$(cd "$(dirname "$0")/../.." && pwd)"
: "${FOG:?FOG names the fog folder}"; : "${DC2:?DC2 names the DC-NATIVE-2 container folder}"; : "${OUT:?OUT names the log folder}"
LOCK="${LOCK:-}"
mkdir -p "$OUT"
cd "$here"
FOGW=$(cygpath -m "$FOG" 2>/dev/null || echo "$FOG")

step() { # name, command...
  local name=$1; shift
  if [ -n "${ONLY:-}" ] && ! [[ "$name" =~ $ONLY ]]; then return; fi
  # SKIP_DONE=1: a step whose log holds a finished cargo result is not run again (a restarted runner)
  if [ -n "${SKIP_DONE:-}" ] && grep -q "^test result:" "$OUT/$name.log" 2>/dev/null; then echo "DONE $name"; return; fi
  if "$@" >"$OUT/$name.log" 2>&1; then echo "PASS $name"; else echo "FAIL $name (log $OUT/$name.log)"; fi
}

MINE=("remat" "remat=2" "loadspec" "prefetch" "prefetch=2" "loadspec,prefetch" "loadspec,prefetch=2")
PF3=("prefetch=3" "loadspec,prefetch=3" "ir,loads=all,loadspec,prefetch=3")
COMBOS=("ir,loads=all,remat=2" "ir,loads=all,prefetch" "ir,loads=all,prefetch=2" "ir,loads=all,remat=2,prefetch=2" "ir,loads=all,loadspec" "ir,loads=all,remat=2,prefetch" "uniform,remat=2" "uniform,prefetch")
# LARP_SINK (route 2, live-range shortening + load reordering) and its stacks (12-11 13:xx)
SINK=("sink" "sink=2" "sink=2,remat=2" "ir,loads=all,sink=2" "ir,loads=all,loadspec,remat=2" "loadspec,remat=2")
ONE=("legacy" "maxmin" "clamp" "uniform" "ir" "ir,loads=all" "probe-legacy" "probe-maxmin")

# 1. Mesh + pixel pairs (amendment a: the pixel program drawn on its own under a full-target
#    triangle with inputs that differ per pixel, besides the mesh draw).
JOBS="$OUT/graphics-jobs.txt"
{
  echo "terrain ms $FOGW/containers/df4b2c7798c14c90.mesh.cdxil $FOGW/containers/d9fcb8a4425fc59b.pixel.cdxil"
  echo "terrain-b ms $FOGW/containers/a6a6702e5c2a8ba9.mesh.cdxil $FOGW/containers/43fc2af1f70920f1.pixel.cdxil"
  echo "livery ms $FOGW/containers/0a2ea81ca59d6510.mesh.cdxil $FOGW/containers/19acd330dacc8f32.pixel.cdxil"
} > "$JOBS"
for set in "legacy" "maxmin" "clamp" "uniform" "ir" "${MINE[@]}" "uniform,remat=2" "ir,remat=2" "${SINK[@]}" "${PF3[@]}"; do
  step "gfx-${set//,/+}" env LARP_OCC_JOBS="$(cygpath -m "$JOBS" 2>/dev/null || echo "$JOBS")" LARP_EQUIV_SWITCHES="$set" LARP_OCC_FILL=pattern \
    LARP_OCC_GROUPS="${MESH_GROUPS:-256}" LARP_OCC_SEEDS="${MESH_SEEDS:-12}" LARP_OCC_REPS="${MESH_REPS:-16}" \
    $LOCK cargo test -p larp-shader --lib occ_switches_graphics_equivalence -- --ignored --nocapture --test-threads=1
done

# 2. Fog gathers: GPU-RECOMPILE-1's sets re-timed at FOG_GROUPS (fill 1; their s2 exactness is in
#    run4), the new routes and the combinations at both fills.
fog() { # hash set fill
  local tag="fog-$1-${2//,/+}-$3"
  step "$tag" env LARP_EQUIV_CONTAINER="$FOG/containers/$1.compute.cdxil" LARP_EQUIV_VIEWS="$FOG/fog.equiv-views.txt" \
    LARP_EQUIV_SWITCHES="$2" LARP_EQUIV_FILL="$3" LARP_EQUIV_GROUPS="${FOG_GROUPS:-4096}" LARP_EQUIV_REPS="${REPS:-64}" \
    $LOCK cargo test -p larp-shader --lib equiv_switches_write_what_the_translation_writes -- --ignored --nocapture --test-threads=1
}
for h in 87df99711607dd60 915ed81ea580a276 8bbcbda6008eaa37; do
  for set in "${ONE[@]}"; do fog "$h" "$set" 1; done
  for set in "${MINE[@]}" "${COMBOS[@]}" "${SINK[@]}" "${PF3[@]}"; do fog "$h" "$set" 1; fog "$h" "$set" s2; done
done

# 3. GI gathers + probe resolve (DC-NATIVE-2's harness and cases).
for t in switches_34fb51b8_on_the_device switches_940c2635_on_the_device switches_2dc364df_on_the_device; do
  for set in "${MINE[@]}" "ir,loads=all,remat=2" "ir,loads=all,prefetch" "${SINK[@]}" "${PF3[@]}"; do
    step "dc2-$t-${set//,/+}" env LARP_NATIVE_DIR="$DC2" LARP_EQUIV_SWITCHES="$set" \
      $LOCK cargo test -p larp-shader --lib "$t" -- --ignored --nocapture --test-threads=1
  done
done

grep -H -E "card time|switches .*: legacy|uniform reads|remat|latency|sink|graphics switches|EXERCISED|NOT OBSERVED|NOT COUNTED|differ|NO EVENT|planted|PIXEL" "$OUT"/*.log > "$OUT/summary.txt" || true
echo "summary: $OUT/summary.txt"
