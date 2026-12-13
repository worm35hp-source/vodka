# GPU performance audit — VODKA 0.7.0

Baseline: upstream `ad61e45734ef790fe2de3f16e425eb566e48fc2d`.
Target: RTX 3070 (Ampere, 8 GiB), Ryzen 9 5950X, 64 GiB RAM. User reports near-100% GPU load at 30 FPS. Aim for lower native frame time and higher output resolution without reducing image quality or using frame generation. No previous LARP fork patches imported.

## 2026-12-13 — initial static audit

| ID | Evidence | Status |
| --- | --- | --- |
| GPU-001 | `crates/larp-gpu/src/barriers.rs` previously let specific masks cover COMMON (zero) in `access_covers` and removed both equivalent scopes in `dedup_globals_with`. | Fixed in 66341d3484127d97ad7ccb33fcf1cabcf318821b. Both regressions and synthetic GPU validation passed. |
| GPU-002 | `crates/larp-gpu/src/queues.rs:37-62`; `host.rs:10466-10530`: conservative cross-queue waits for bindless texture use and graphics sends. Four guest compute queues map to one host compute queue. | Diagnostics added in b2b2452 for all six WHY reasons. Compare against a GPU timing capture before attributing stalls. Do not remove waits without proving resource lifetimes, aliasing and access dependencies. |
| GPU-003 | `barriers.rs:6-16`: guest buffer barriers translated to global barriers because bytes may be supplied by several host buffers. Existing same-sync merge and subsumption have a kill switch. | Compute layout, access and sync mappings corrected in 7d9a073. Precise host-buffer and range mapping still requires proof before narrowing synchronization. |
| GPU-004 | `rt.rs:3005-3036`: FAST_TRACE promotion restricted to TLAS by default because promoting static BLAS inflated allocations ~1.47x according to upstream comments and caused fixed-slot failures. `size_job` and `prebuild` separately query D3D12 size information. | Profile RT traversal/build/compaction; possible CPU-side prebuild cache only after validating complete size keys. Do not force BLAS promotion. |
| GPU-005 | `larp-shader/src/emit/bitcode/opt.rs:1-98`: existing DEAD, FOLD, REUSE, FACTS, LOADS, FIXED, INT_RANGE, IDIOMS, GUARDS, WIDE and DOM_LOADS passes. | Inventory complete for declared passes, not full optimizer audit. Measure expensive shaders, register pressure, occupancy, memory stalls and Wave32 lowering before changing transforms. Preserve strict FP, lane and memory semantics; new transforms need cache versioning and regression tests. |

## 2026-12-13 — GPU-001 and GPU-003 verification

The fork started at `ebb4277`, three commits ahead of `ad61e45` with no divergence. All 17 original barrier tests passed, including both GPU-001 regressions.

GPU-003, fixed in [7d9a073](https://github.com/worm35hp-source/vodka/commit/7d9a0736c63305e4842cc293b46da6bbc5ad9e81). Three SDK-based checks failed before the patch. In `barriers.rs`, `compute_layout` translated DIRECT layouts 16–21 by adding eight. The SDK defines 18–23 and corresponding COMPUTE layouts 24–29. `compute_texture_side` also used the wrong access masks for five compute layouts. For example, GENERIC_READ became SHADER_RESOURCE while retaining COPY_SOURCE. The new tests use the Windows bindings as the reference. Generic COMMON and queue-specific COMMON have different UAV permissions. `written_layout` now counts compute UAV and COPY_DEST as writes for `Touch`.

`compute_global_side` accepted video bits as RTAS accesses and stripped real RTAS accesses. `compute_sync` lost ray tracing, postbuild, clear and aggregate scopes. Both now follow the [D3D12 queue and layout compatibility tables](https://microsoft.github.io/DirectX-Specs/d3d/D3D12EnhancedBarriers.html#command-queue-access-compatibility). The guest buffer allowlist in `Global::known` still maps out-of-image values, including SPLIT and RTAS, to FULL. Classic split globals cannot be submitted to D3D12. The different helper behavior for synthetic split globals under `LARP_BARRIER_MERGE=0` is unreachable through `Read::take`. No buffer range narrowing or changes to cross-queue ownership. A same-queue validation run cannot establish that a layout tracked by `HostList::stated` before compute conversion is suitable for a later graphics handoff.

Windows 10, RTX 3070, driver 621.40, Rust 1.98.1. All 19 CPU barrier tests passed. The system D3D12 runtime failed the existing mesh root signature serialization test with `0x80070057`. Linking the test harness with the application's Agility exports and SDK 1.620.2 passed all 566 enabled GPU crate tests at this revision. Two opt-in tests passed separately. `barriers/gpu_tests.rs` submitted texture layout round trips and deduplicated globals on DIRECT and COMPUTE, waited for completion and checked the debug layer for errors. `gpu_matches_cpu_detile_byte_for_byte` compared GPU output with CPU data. Neither test runs a game scene.

To reproduce on Windows 10, place the matching x64 `D3D12Core.dll` and `d3d12SDKLayers.dll` from the package pinned in `scripts/get-runtimes.ps1` under `target/debug/deps/D3D12`. From the checkout root with the default Cargo target directory, run the following in PowerShell.

```powershell
rustc --edition 2024 --crate-type=lib --emit=obj=target/agility.obj apps/larp/src/agility.rs
$obj = (Resolve-Path target/agility.obj).Path
$build = cargo rustc --locked -p larp-gpu --lib --profile test --message-format=json-render-diagnostics -- -C "link-arg=$obj" -C 'link-arg=/EXPORT:D3D12SDKVersion,DATA' -C 'link-arg=/EXPORT:D3D12SDKPath,DATA'
if ($LASTEXITCODE) { throw 'Test build failed' }
$exe = ($build | ForEach-Object { $_ | ConvertFrom-Json } | Where-Object { $_.executable -and $_.target.name -eq 'larp_gpu' }).executable
& $exe
& $exe --ignored validate_barriers_on_direct_and_compute_queues
& $exe --ignored gpu_matches_cpu_detile_byte_for_byte
```

## 2026-12-13 — GPU-002 queue diagnostics

[b2b2452](https://github.com/worm35hp-source/vodka/commit/b2b2452d0b3396d4dde3936f541eebd0c4e07b5b) records fence observer time by reason in diagnostics. Queue ordering is unchanged.

| Stage in `crates/larp-gpu/src/host.rs` | Dependencies and limits |
| --- | --- |
| `Host::submit`, `title_ordered`, `sends_signal` | The submission lock orders preparation. Graphics honors title and setup waits before sends. A separate graphics signal, or the first coalesced group mark, publishes `sends_at`. A CPU settle or relay wait can precede this work. |
| `Touch::of`, `FlightTouch::Pending`, `Host::flights` | Build eagerly when necessary or once on demand. Filter the other queue by completed and title-ordered fences. Named textures carry write and copyback layout flags. Host copies carry joined byte ranges for reads, writes and layer copies, plus whole-copy fill and compare sets. Computed bindless reads are unknown. |
| `across`, `meet`, `untold`, `bracketed` | Overlapping writes, texture hazards, fills, compares and coarse RT read/write hazards require ordering. Held buffer identity alone does not classify access. Unknown flights are conservative. A mark inside a flight need not cover its trailing copyback. |
| `graphics_lists`, `compute_lists`, `Host::order` | Graphics checks shared and unknown dependencies in sequence. Compute takes the furthest of title, setup, sends, shared and unknown values, in that tie order. Skip zero, already ordered or completed fences. Only issued waits are counted. The cause is the selected dependency, which can hide other simultaneous hazards. |
| `behind_fetch`, `behind_copies`, `send_groups`, `signal` | Relay fetch uses its own fence under `QUEUE_ORDER`. Copy-queue staging lifetime and `residency::gate` use other fences outside these six reasons. Group signals may satisfy title waits ahead of the final flight signal. |

Use the `diagnostics` feature and `LARP_LOG=info,larp_gpu::queues=debug,larp_gpu::host=debug`. `queues::line` prints **issued waits / observed ms per frame** for WHY_TITLE, WHY_SHARED, WHY_SEND, WHY_UNTOLD, WHY_SETUP and WHY_FETCH on each queue. `card_clock_held` observes the preceding clock signal and the target fence from a CPU thread. A wait already complete when sampled contributes zero time. OS wakeup latency, other work between signals, and report boundaries affect these estimates. Counts accrue on issue and time on completion. Fetch remains separate from the original host-fence overlap totals. Do not sum queues or interpret the samples as exact GPU stalls. Correlate with a timing capture.

The diagnostics hardware test `fence_observer_attributes_issued_waits_once` gated each producer, verified a single issued wait despite duplicate requests, and observed all six reasons on the RTX 3070. Delays were artificial. CPU tests cover overlapping and adjacent ranges, RT conflicts, unknown flights, mid-flight marks, copyback, per-queue attribution and counter reset. The original guest wait, sparse unmap, readback, staging, stride table, guide texture and indirect clamp hardware tests also passed in individual processes. Set `LARP_DEFER_LISTS=0` for `wait32_mask_on_guest_queues`.

## Capture preparation for GPU-004 and GPU-005

`cardzones.rs::report` with `LARP_CARD_TIMES=1` uses GPU timestamps, lists the heaviest zones and aggregates draws by the last stage hash. Zones can include following clears, copies and barriers. Record lost marks and gaps too. Leave `LARP_GPU_TIMING` **unset** even for the diagnostic pass. Its presence, including a value of 0, disables deferred submissions in `host.rs::late`.

* **GPU-004.** Capture build and refit counts separately. In `rt.rs`, `size_job` clears the update bit for sizing and supplies placeholder addresses. `update_compatible` checks level, updatability, flags and geometry signature. A refit keeps the prior compactability without allocating a postbuild buffer. `BuildBatch::push` separates levels and overlapping scratch or result ranges. Inspect these boundaries and the guarded candidate loops in `emit/rayquery.rs` before proposing a change. No RT flags changed.
* **GPU-005.** `emit/shader.rs::finish` sets strict outputs, calls `Module::optimise`, then derives usage flags. The default mask already includes FAST_FP and FAST_MUL_LEGACY. FIRST runs during lowering. Up to six rounds run merge (including dominance, facts, integer ranges and memory regions), select/CFG simplification, wide load coalescing, hoisting, wave folds and interval scans as their masks permit. A WIDE-only path coalesces once. The tail runs guard cleanup, descriptor placement, diamond folding, float joins and quad idioms, guarded contraction, linear block merging, read coalescing, late reuse, load narrowing and final DCE/barrier deduplication. Without DEAD it can prune unused declarations. Existing tests exercise divergent PHIs, guarded scans, strict outputs and invalidating writes. All 171 enabled shader tests passed. No hot hashes from gameplay yet.
* `shader_cache.rs::build` hashes normalized translator sources (including `opt.rs` and `rayquery.rs`), limits, device properties, switches and the mask. `pipeline/manifest.rs::identity_now` and `translation_settings_for` also include executable, replacements, runtime modules and translation settings. Check the actual PSO path when changing generated DXIL. This revision changes no translation or PSO keys.

## 2026-12-13 — Windows builds and validation

Built the x64 MSVC runtime with Rust 1.98.1, the lockfile and `-C target-cpu=x86-64-v3`. Both release builds used `cargo build --locked --release -p larp`. The diagnostic build used `cargo build --locked --profile diag -p larp --features diagnostics`.

| Local build | Revision | Use |
| --- | --- | --- |
| base | ad61e45 | Clean 0.7.0 release control |
| audit | b2b2452 | Release with barrier fixes |
| diag | b2b2452 | Queue observations and GPU timestamps only for diagnosis |

The stock runtime check stopped at the Windows 10 serialization failure described above. The split runs at b2b2452 passed 693 library tests outside `larp-gpu`, 51 CLI tests and 568 `larp-gpu` tests using Agility (1,312 passed, 32 ignored by default). A separate `larp-gpu` run with `--features diagnostics` passed 569 with 21 ignored. Ten opt-in hardware tests from the diagnostic binary passed individually, including the two GPU-001/003 checks, the GPU-002 fence observer and the seven existing checks listed above. These suites overlap. The Windows GitHub Actions workflow runs on a pull request or manual dispatch and was not run here.

Preflight found the game and runtime dependencies for all three builds without launching the title. SHA-256 checks matched all 203 companion files across variants. The local harness takes a profile snapshot on first launch, creates per-run data copies and keeps a separate warm cache per build. The CSV exporter parsed a synthetic six-reason sample and detected active frame generation in historical logs. Actual launcher behavior, image quality and performance in these builds remain untested.

## Baseline measurement

The installed launcher is configured for Series S, hardware RT and async compute. Its last recorded session used DLSS Quality, 1280×720 to 1920×1080, VSync off, Reflex on, Ray Reconstruction enabled with some logged fallback frames. The title requested 16.667 ms (60 FPS). DLSS frame generation was running at 2×. This session cannot serve as a native FPS control. Several late card-memory reports show 7712–7833 MiB against a 7232–7249 MiB budget. Check residency and memory movement in a controlled run before attributing stalls to VRAM.

Use identical game version, save, scene, camera route, driver, Series profile, output/internal resolution, RT, DLSS and quality settings. Disable frame generation. The prepared runs retain the same 60 FPS target. If they reach the cap, repeat with an independently verified higher limit before drawing throughput conclusions. Warm shaders and allow streaming to settle. Run repeated 120 s city passes and record median frame time, p99 frame time, VRAM usage / DXGI budget and GPU engine utilization. Compare the candidate against clean 0.7.0 on the same machine and settings. Record artifacts as well as performance.

Built-in PIX loader: set LARP_PIX=1 before launching, after installing Microsoft PIX. GPU capture / timing capture is diagnostic; do not compare instrumented FPS with uninstrumented FPS. In diagnostics, `queues::line` reports host queue waits by reason. Hitch reports include copy and copyback metrics. Capture top GPU passes and durations, RTAS builds, barriers, waits and async overlap. NVIDIA Nsight Graphics can complement PIX with hardware metrics.

## Next steps

1. Once gameplay testing is authorized, check GPU-001 and GPU-003 in identical scenes, including texture handoffs between queues.
2. Compare the per-reason observations with GPU timing captures and residency pressure before optimizing GPU-002/003.
3. Audit shader lowering and optimizer passes by invariants; prioritize hot shader hashes from profiling.
4. Audit RT build, refit, compaction, scratch and ray query lowering; preserve visual output.
5. Keep main pristine; all experimental changes isolated and measured. Consult LARP only for an identified mechanism, not bulk imports.

No gameplay was launched for this verification. No measured FPS improvement or visual equivalence claim.
