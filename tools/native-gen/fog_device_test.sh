#!/usr/bin/env bash
# DC-NATIVE-3: the device differential + offline timing of the three fog-gather natives
# (87df99711607dd60, 915ed81ea580a276, 8bbcbda6008eaa37), each in its two forms:
#   cbank  the `1` variant + its prepass (constants computed once, read from a heap constant buffer)
#   exact  the `exact` variant (hoist.py's group-shared form, LARP-SHADER-1's route), the control
# against the translation as a launch makes it, bit for bit (LARP_EQUIV_ULP=0), with the must-fail forms:
#   planted 2 (first compared store halved; both forms) and planted 1 (prepass values' low bit flipped; cbank).
# Timing: 5 batches of LARP_EQUIV_REPS (256) dispatches each side, median; the cbank side includes its prepass.
#
# Run by the conductor (agents do not compile): it compiles with dxc exactly as build.rs does (all-gis,
# heap 1,000,000) and runs the ignored harness through tools\lock, one program and form at a time.
#   IN   = folder with containers/<hash>.compute.cdxil and fog.equiv-views.txt
#   OUT  = folder for the compiled variants and the logs
#   LOCK = the build lock command (e.g. "python -I <W>/tools/lock.py run --kind test --owner DC-NATIVE-3 --")
#   DXC  = dxc.exe (default: the newest Windows Kits one)
#   ULP  = last places a value may differ and still pass, COUNTED in the log (default 0 = bit for bit; 2 lets a
#          run reach its planted controls and timing past the driver-fusion texels, sec. 4 of the note)
# usage: IN=... OUT=... LOCK="..." tools/native-gen/fog_device_test.sh [hash ...]
set -euo pipefail
here="$(cd "$(dirname "$0")/../.." && pwd)"
: "${IN:?IN names the folder with containers/ and fog.equiv-views.txt}"
: "${OUT:?OUT names the output folder}"
LOCK="${LOCK:-}"
if [ -z "${DXC:-}" ]; then
  DXC="$(ls -d "/c/Program Files (x86)/Windows Kits/10/bin/"10.*/x64/dxc.exe 2>/dev/null | sort -V | tail -1)"
fi
[ -x "$DXC" ] || { echo "no dxc: set DXC"; exit 2; }
mkdir -p "$OUT/dxil" "$OUT/logs"
hashes=("$@")
[ ${#hashes[@]} -gt 0 ] || hashes=(87df99711607dd60 915ed81ea580a276 8bbcbda6008eaa37)

compile() { # hash variant defines...
  local h=$1 v=$2; shift 2
  local args=(-nologo -T cs_6_6 -E main -HV 2021 -enable-16bit-types -O3 -Qstrip_reflect -Qstrip_debug -Gis -DLARP_VIEW_HEAP_SIZE=1000000u)
  for d in "$@"; do args+=("-D$d"); done
  "$DXC" "${args[@]}" "$here/shaders/native/$h.compute.hlsl" -Fo "$OUT/dxil/$h-$v.dxil"
}

for h in "${hashes[@]}"; do
  compile "$h" cbank
  compile "$h" prepass NATIVE_PREPASS
  compile "$h" exact NATIVE_EXACT
  compile "$h" cbank-planted2 NATIVE_PLANTED=2
  compile "$h" exact-planted2 NATIVE_EXACT NATIVE_PLANTED=2
  compile "$h" prepass-planted1 NATIVE_PREPASS NATIVE_PLANTED=1
  echo "compiled $h (6 variants)"
done

run() { # hash form log env...
  local h=$1 form=$2; shift 2
  (cd "$here" && env LARP_EQUIV_CONTAINER="$IN/containers/$h.compute.cdxil" LARP_EQUIV_VIEWS="$IN/fog.equiv-views.txt" \
     LARP_EQUIV_ULP="${ULP:-0}" LARP_EQUIV_RUNS=4 LARP_EQUIV_REPS=256 "$@" \
     $LOCK cargo test -p larp-shader --lib equiv_replacement_writes_what_the_translation_writes -- --ignored --nocapture --test-threads=1) \
     >"$OUT/logs/$h-$form.log" 2>&1 && echo "PASS $h $form" || echo "FAIL $h $form (log $OUT/logs/$h-$form.log)"
}

# Normal inputs: floats in [0, 1). Edge inputs: LARP_EQUIV_FILL=s2, floats in [-2, 2) (negative and
# out-of-unit values: the march's clamps, saturates and sign branches; the 0-tile words stay as listed).
for h in "${hashes[@]}"; do
  for fill in 1 s2; do
    run "$h" "cbank-fill$fill" LARP_EQUIV_FILL=$fill LARP_EQUIV_REPLACEMENT="$OUT/dxil/$h-cbank.dxil" LARP_EQUIV_PLANTED="$OUT/dxil/$h-cbank-planted2.dxil" \
        LARP_EQUIV_PREPASS="$OUT/dxil/$h-prepass.dxil" LARP_EQUIV_PLANTED_PREPASS="$OUT/dxil/$h-prepass-planted1.dxil"
    run "$h" "exact-fill$fill" LARP_EQUIV_FILL=$fill LARP_EQUIV_REPLACEMENT="$OUT/dxil/$h-exact.dxil" LARP_EQUIV_PLANTED="$OUT/dxil/$h-exact-planted2.dxil"
  done
done
echo "logs in $OUT/logs: the lines to read are 'compared ...', 'planted: ...', 'planted prepass: ...', 'card time ...'"
