# Series X DLSS SR

Series X uses a separate, opt-in replacement for the main-image temporal upscale.
Series S continues to use its existing FidelityFX-dispatch integration. The Series X
profile below is not a Series S profile and does not support frame generation.

## Build and dependencies

Install DLSS with Mangrove's usual `play-coolfox/Get-DLSS.cmd` step. Download the
[Microsoft DirectX Shader Compiler v1.9.2602 release](https://github.com/microsoft/DirectXShaderCompiler/releases/tag/v1.9.2602)
(`dxc_2026_02_20.zip`). Its SHA-256 is
`a1e89031421cf3c1fca6627766ab3020ca4f962ac7e2caa7fab2b33a8436151e`.
The compiler and the validator must come from the same archive. No game or
vendor binaries are included with this source.

Set `VICTORY_PC_DXC` to the full path to the archive's extracted
`bin/x64/dxc.exe` and build the diagnostics renderer:

```powershell
$env:VICTORY_PC_DXC = 'C:\path\to\dxc\bin\x64\dxc.exe'
cargo build --locked --release -p victory --features diagnostics --bin victory
```

Use that `victory.exe` in a separate Mangrove play folder with the usual D3D12
Agility runtime. Next to the executable, create a `dxc-runtime` directory
containing the release's x64 `dxcompiler.dll` and `dxil.dll`. The renderer
accepts the downloaded pair only if both match the expected hashes. Do not
replace Windows SDK files. Keep game data, settings and caches outside the source
tree.

## Run

In the Mangrove launcher window, choose **X**, turn off ray-traced lighting,
and enable **DLSS Super Resolution** under **Picture**. The toggle is off by
default for Series X and requires the normal Play preset, the NVIDIA SR files,
and the app-local Microsoft DXC pair. Frame generation is unavailable in
Series X in the launcher; opting into Series X DLSS also turns off fast copy.
These restrictions do not change your saved choices.
Series S keeps its separate setting (on by default); turning it off restores
the title's own upscaler.

If you launch by command line instead, use the normal Series X launcher option
with the [experimental settings profile](series-x-dlss-settings.txt).
The command launcher reads settings files with CRLF line endings; this example
writes a new private copy with Windows line endings:

```powershell
$srSettings = Join-Path $env:TEMP ('mangrove-series-x-' + [guid]::NewGuid() + '.txt')
[IO.File]::WriteAllText($srSettings, ((Get-Content .\docs\series-x-dlss-settings.txt) -join "`r`n") + "`r`n", [Text.Encoding]::ASCII)
$env:MANGROVE_SETTINGS_FILE = $srSettings
try { & 'C:\path\to\play-coolfox\Play-mangrove.cmd' x - - }
finally { Remove-Item Env:MANGROVE_SETTINGS_FILE -ErrorAction SilentlyContinue }
```

Don't add `fg` or `fastcopy`. Leave FG disabled in F8 and disable any NVIDIA App FG override for this executable. This route requires a 3840x2160 renderer output, not a 4K desktop.
The profile requests DLSS Quality, frame generation
off, 32 lists, and full copyback. The feature keeps the title's existing rendering
path for frames that cannot enter the protected route; it doesn't try to mix both
routes after committing the protected frame. Test the feature separately from
other launcher changes.

In gameplay the diagnostics renderer reports GPU-completed DLSS frames accepted
by the matching DXGI Present in `strict_primary.dxgi_accepted_gpu_completed_total`.
With the control port enabled (`VICTORY_CONTROL=1`), send
`{"id":1,"cmd":"get_stats"}` followed by a newline to loopback port 47800. Read
the counter under `result.strict_primary` in the JSON response while in-world.
A loaded DLL, a 4K window, or an evaluation-attempt count is not proof. The
verified Series X case is 2560x1440 into 3840x2160. The separate stock Series S
case was tested at 1280x720 into 1920x1080 with its original FidelityFX
fallback available when DLSS is off.
