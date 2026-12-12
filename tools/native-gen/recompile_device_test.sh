#!/usr/bin/env bash
# GPU-RECOMPILE-1: one build, the module tests, and the device differentials + offline timing of
# the translator's exact passes (LARP_LEGACY_MUL_PROVE, LARP_MAXMIN_PROVE, LARP_CLAMP_PROVE, and
# their union = the LARP_NATIVE_IR form) on the title's hot programs, against the translation
# with every switch off, bit for bit. Run by the conductor (agents do not compile).
#
#   FOG  = folder with containers/<hash>.compute.cdxil and fog.equiv-views.txt (W\builds\larp-dc-native-3)
#   DC2  = folder of <hash>.cdxil for 34fb51b8, 940c2635, 2dc364df (W\builds\larp-dc-native-2\cont)
#   OUT  = folder for the logs
#   LOCK = the build lock command (e.g. "python -I <W>/tools/lock.py run --kind test --owner GPU-RECOMPILE-1 --")
#   FOG_GROUPS (fog, default 4096; not GROUPS: bash sets that to the user's group ids, 197121 here, which ran run4's fog arms at 197121 groups), REPS (fog, default 256)
# The game must not be up (the timing shares the card; DC-NATIVE-3 run1/run2 were bimodal with it).
# usage: FOG=... DC2=... OUT=... LOCK="..." tools/native-gen/recompile_device_test.sh
set -uo pipefail
here="$(cd "$(dirname "$0")/../.." && pwd)"
: "${FOG:?FOG names the fog folder}"; : "${DC2:?DC2 names the DC-NATIVE-2 container folder}"; : "${OUT:?OUT names the log folder}"
LOCK="${LOCK:-}"
mkdir -p "$OUT"
cd "$here"

step() { # name, command...
  local name=$1; shift
  if "$@" >"$OUT/$name.log" 2>&1; then echo "PASS $name"; else echo "FAIL $name (log $OUT/$name.log)"; fi
}

# 1. Module tests (host + device; the device ones take the GPU test lock themselves).
step unit-spec    $LOCK cargo test -p larp-shader --lib bitcode::spec -- --test-threads=1
step unit-legacy  $LOCK cargo test -p larp-shader --lib bitcode::legacy -- --test-threads=1
step unit-uniform $LOCK cargo test -p larp-shader --lib bitcode::uniform -- --test-threads=1
step unit-xcost   $LOCK cargo test -p larp-shader --lib xcost -- --test-threads=1
step sources      $LOCK cargo test -p larp-shader --test sources -- --test-threads=1
step check-gpu    $LOCK cargo check -p larp-gpu -p larp

# 2. Sets: each pass alone; `uniform` (LARP_UNIFORM: the console's scalar work recovered);
#    `ir` = the LARP_NATIVE_IR form (legacy, maxmin, clamp, uniform, dominated rereads, f16 add);
#    `ir,loads=all` = that plus the joined reads (LARP_XLATE_LOADS=wide, which has no plant of
#    its own: its exactness is read off this arm against `ir`); the two test-only probes
#    (NOT exact: every site of the pattern left out, the upper bound of what it costs).
SETS=("legacy" "maxmin" "clamp" "uniform" "ir" "ir,loads=all" "probe-legacy" "probe-maxmin")
FOGW=$(cygpath -m "$FOG" 2>/dev/null || echo "$FOG")

# 3. Fog gathers (equiv harness; views from DC-NATIVE-3), normal and edge inputs.
for h in 87df99711607dd60 915ed81ea580a276 8bbcbda6008eaa37; do
  for set in "${SETS[@]}"; do
    for fill in 1 s2; do
      tag="fog-$h-${set//,/+}-$fill"
      step "$tag" env LARP_EQUIV_CONTAINER="$FOG/containers/$h.compute.cdxil" LARP_EQUIV_VIEWS="$FOG/fog.equiv-views.txt" \
        LARP_EQUIV_SWITCHES="$set" LARP_EQUIV_FILL="$fill" LARP_EQUIV_GROUPS="${FOG_GROUPS:-4096}" LARP_EQUIV_REPS="${REPS:-256}" \
        $LOCK cargo test -p larp-shader --lib equiv_switches_write_what_the_translation_writes -- --ignored --nocapture --test-threads=1
    done
  done
done

# 4. GI gathers + probe resolve (DC-NATIVE-2's harness and cases).
for t in switches_34fb51b8_on_the_device switches_940c2635_on_the_device switches_2dc364df_on_the_device; do
  for set in "${SETS[@]}"; do
    step "dc2-$t-${set//,/+}" env LARP_NATIVE_DIR="$DC2" LARP_EQUIV_SWITCHES="$set" \
      $LOCK cargo test -p larp-shader --lib "$t" -- --ignored --nocapture --test-threads=1
  done
done

# 4b. Terrain (and the two next mesh + pixel pairs): both stages translated off / with the set /
#     planted, drawn into the same targets, every byte + depth + mesh output + statistics compared
#     at zero tolerance, then timed (occ_switches_graphics_equivalence).
JOBS="$OUT/graphics-jobs.txt"
{
  echo "terrain ms $FOGW/containers/df4b2c7798c14c90.mesh.cdxil $FOGW/containers/d9fcb8a4425fc59b.pixel.cdxil"
  echo "terrain-b ms $FOGW/containers/a6a6702e5c2a8ba9.mesh.cdxil $FOGW/containers/43fc2af1f70920f1.pixel.cdxil"
  echo "livery ms $FOGW/containers/0a2ea81ca59d6510.mesh.cdxil $FOGW/containers/19acd330dacc8f32.pixel.cdxil"
} > "$JOBS"
for set in "${SETS[@]}"; do
  step "gfx-${set//,/+}" env LARP_OCC_JOBS="$(cygpath -m "$JOBS" 2>/dev/null || echo "$JOBS")" LARP_EQUIV_SWITCHES="$set" LARP_OCC_FILL=pattern     LARP_OCC_GROUPS="${MESH_GROUPS:-256}" LARP_OCC_SEEDS=4 LARP_OCC_REPS="${MESH_REPS:-16}"     $LOCK cargo test -p larp-shader --lib occ_switches_graphics_equivalence -- --ignored --nocapture --test-threads=1
done

# 5. Item 4: DC-NATIVE-2's three natives at zero tolerance, with the size of every difference.
step dc2-natives-zero-tolerance env LARP_NATIVE_DIR="$DC2" \
  $LOCK cargo test -p larp-shader --lib natives_dc2_exactness_at_zero_tolerance -- --ignored --nocapture --test-threads=1

# Summary: the card-time and comparison lines of every log.
grep -H -E "card time|switches .*: legacy|uniform reads|graphics switches|EXERCISED|NOT OBSERVED|NOT COUNTED|differ|NO EVENT|planted" "$OUT"/*.log > "$OUT/summary.txt" || true
echo "summary: $OUT/summary.txt"
