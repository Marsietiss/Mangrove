# native-gen: constant-bank natives generated from a program's translation (DC-NATIVE-3)

A native program here is the translation's own arithmetic, statement for statement (decompiled from the
DXIL the translator emits), with one structural change: the program's dispatch-uniform values are
computed once per dispatch by a one-thread prepass into a 4 KiB region of a ring, and the main program
reads them from a heap ConstantBuffer at literal offsets instead of recomputing them per thread (the
`1` / `check` variants). hoist.py's group-shared form, LARP-SHADER-1's route, is kept as the
`exact` / `check-exact` control. Every variant is compiled -Gis (`// native: all-gis`): without
it about 500 texels of 915ed81e differ (LARP-SHADER-1, MEASURED).

The title's containers and the decompile tools stay outside the tree. Steps, per program `<h>` (16 hex):

1. Container. From a known-shaders book, by the program's name (DXBC block around the name):
   `python -I extract_by_name.py <book.bin> <out dir> <name> ...` writes `<name>.cdxil`.
2. Translation as DXIL. `LARP_SHADER_REPLACE=0 LARP_EMIT_DUMP=<dir> larp translate <h>.cdxil`
   (a release `larp.exe` used as a command-line tool; no game).
3. Decompile. `dxil-spirv <h>.dxil --ssbo-srv --ssbo-uav --typed-uav-read-without-format --output <h>.spv`,
   then `spirv-cross <h>.spv --hlsl --shader-model 66 --output <h>.decompiled.hlsl`.
4. Interface. `python -I restore.py <h>.decompiled.hlsl <h>.restored.hlsl --wave 32 --hash <h> --name "<program name>"`
   (the root layout the layer binds: user data b0, table lists t252/t253 space1, samplers s0..s7).
5. Launch form. `python -I launchform.py <h>.restored.hlsl <h>.launch.hlsl`: `larp translate` sets no
   view-heap limits; a launch does (`set_view_heap_limit` / `set_view_title_limit`). This puts back the
   heap-view select (`HEAP_VIEW_SLOT`) and the null-slot clamp on every heap index. It asserts no select
   is left (the assert's pattern was `_d+`, which never matched; fixed to `_\d+` here, same outputs).
6. Hoist. `python -I hoist.py <h>.launch.hlsl <h>.hoisted-lds.hlsl` (LARP-SHADER-1's tool: the
   dispatch-uniform prologue into `groupshared uint march_k[N]`).
7. Generate. `python -I native_cbank.py <h>.hoisted-lds.hlsl ../../shaders/native/<h>.compute.hlsl --hash <h>
   --name "<program name>" --class <N>`. Prints the dword count and the stores compared in check mode.

The device differential and offline timing: `fog_device_test.sh` (run by the conductor; it compiles the
six variants per program with build.rs's flags and runs `equiv_replacement_writes_what_the_translation_writes`
in `crates/larp-shader/src/emit/equiv_tests.rs` with the prepass). Pass = every stable byte of every written
view equal (ULP 0), planted 2 caught in both forms, planted 1 (prepass) caught for the constant-bank form.
