# Replacements kept out of the build (default off)

No build compiles this folder (`apps/larp/build.rs` reads only `shaders/replace/`). A file here is loaded only when its
compiled DXIL is put in a `LARP_SHADER_REPLACE` folder by hand.

| file | program | made by | equivalence on the 5080 | card time vs the translation |
|---|---|---|---|---|
| `915ed81ea580a276.compute.hlsl` | the volumetric scattering gather (compute, 32x1x1, wave 32) | the translation's DXIL decompiled (dxil-spirv, SPIRV-Cross), bindings restored, raw-address guards a valid view never trips dropped, split 1-dword reads joined back into the translation's 317 row reads | every written byte of 10 views equal, except 19 texels within 2 last places (the translation leaves multiply-add fusing to the driver; this file is compiled `-Gis`, IEEE strict); a planted one-constant change is caught | 0.93x (slower): 241.6 vs 225.5 us a dispatch of 4096 groups |

Compile as the build does, plus `-Gis`: `dxc -nologo -T cs_6_6 -E main -HV 2021 -O3 -Gis -Qstrip_reflect -Qstrip_debug
-DLARP_VIEW_HEAP_SIZE=1000000u -I shaders/replace` (and `2097152u` into `heap-2097152\`). Without `-Gis` dxc reassociates
and about 500 texels of 9 views differ. The equivalence test: `emit/equiv_tests.rs` (ignored; named by `LARP_EQUIV_*`).
