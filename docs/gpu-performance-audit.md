# GPU performance audit — VODKA 0.7.0

Baseline: upstream `ad61e45734ef790fe2de3f16e425eb566e48fc2d`.
Target: RTX 3070 (Ampere, 8 GiB), Ryzen 9 5950X, 64 GiB RAM. User reports near-100% GPU load at 30 FPS; resolution/preset, RT and frame limiter still unconfirmed. Aim for lower native frame time and higher output resolution without reducing image quality or using frame generation. No previous LARP fork patches imported.

## 2026-12-13 — initial static audit

| ID | Evidence | Status |
| --- | --- | --- |
| GPU-001 | `crates/larp-gpu/src/barriers.rs`: `access_covers` treats specific masks as covering COMMON (zero), and `dedup_globals_with` can remove both mutually covering entries with different raw sync masks. | Fixed in 66341d3484127d97ad7ccb33fcf1cabcf318821b; regression tests added, not executed. |
| GPU-002 | `crates/larp-gpu/src/queues.rs:37-62`; `host.rs:10466-10530`: conservative cross-queue waits for bindless texture use and graphics sends. Four guest compute queues map to one host compute queue. | Candidate for profiling, not a confirmed bottleneck. Use WHY_UNTOLD, WHY_SEND and timing capture. Do not remove waits without proving resource lifetimes, aliasing and access dependencies. |
| GPU-003 | `barriers.rs:6-16`: guest buffer barriers translated to global barriers because bytes may be supplied by several host buffers. Existing same-sync merge and subsumption have a kill switch. | Candidate: prove precise host-buffer/range mapping before narrowing synchronization; no unsafe blanket barrier deletion. |
| GPU-004 | `rt.rs:3005-3036`: FAST_TRACE promotion restricted to TLAS by default because promoting static BLAS inflated allocations ~1.47x according to upstream comments and caused fixed-slot failures. `size_job` and `prebuild` separately query D3D12 size information. | Profile RT traversal/build/compaction; possible CPU-side prebuild cache only after validating complete size keys. Do not force BLAS promotion. |
| GPU-005 | `larp-shader/src/emit/bitcode/opt.rs:1-98`: existing DEAD, FOLD, REUSE, FACTS, LOADS, FIXED, INT_RANGE, IDIOMS, GUARDS, WIDE and DOM_LOADS passes. | Inventory complete for declared passes, not full optimizer audit. Measure expensive shaders, register pressure, occupancy, memory stalls and Wave32 lowering before changing transforms. Preserve strict FP, lane and memory semantics; new transforms need cache versioning and regression tests. |

## Baseline measurement

Use identical game version, save, scene, camera route, driver, Series profile, output/internal resolution, RT, DLSS and quality settings. Disable frame generation and frame cap for throughput tests. Warm shaders and allow streaming to settle. Run repeated 120 s city passes; record median frame time, p99 frame time, VRAM usage / DXGI budget and GPU engine utilization. Compare candidate against clean 0.7.0 on the same machine and settings. Record artifacts as well as performance.

Built-in PIX loader: set LARP_PIX=1 before launching, after installing Microsoft PIX. GPU capture / timing capture is diagnostic; do not compare instrumented FPS with uninstrumented FPS. Existing diagnostics build reports host queue waits by reason (queues.rs:413), and hitch reports include copy and copyback metrics. Capture top GPU passes and durations, RTAS builds, barriers, waits and async overlap. NVIDIA Nsight Graphics can complement PIX with hardware metrics.

## Next steps

1. Verify GPU-001 with Rust unit tests and Windows GPU validation before merging.
2. Trace the queue dependency model and inspect per-reason counts; classify actual GPU wait duration before optimizing GPU-002/003.
3. Audit shader lowering and optimizer passes by invariants; prioritize hot shader hashes from profiling.
4. Audit RT build, refit, compaction, scratch and ray query lowering; preserve visual output.
5. Keep main pristine; all experimental changes isolated and measured. Consult LARP only for an identified mechanism, not bulk imports.

No compilation, gameplay testing or measured FPS improvement in this initial static review.
