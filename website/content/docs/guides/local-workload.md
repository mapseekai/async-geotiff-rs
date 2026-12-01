---
title: Local workload and benchmarks
description: Run bounded local latency, cancellation, memory-admission, RSS, and resampler benchmarks without external services.
weight: 50
---

Development-only scripts and benchmarks for measuring bounded latency, cancellation, early memory rejection, and peak RSS locally on macOS or Linux without external credentials or datasets. These tools are not invoked when downstream applications depend on the crate.

## How to run {#run}

Build the release binary separately so compiler memory is excluded from RSS measurement:

```sh
cargo build --release --locked --example load_audit --features mosaic
python3 scripts/run_load_audit.py --samples 32 --concurrency 4 --output target/load-audit/results.json
```

- Uses Python's standard library only; default output path is `target/load-audit/results.json` (git-ignored).
- Re-run with `--concurrency 1` or `8` and a distinct `--output` path to compare concurrency levels.
- Guardrails: accepts 4–128 samples and concurrency 1–16; kills the child process after **120 s**.
- All HTTP traffic hits an ephemeral loopback server inside the workload process. The driver invokes library tile APIs directly (not the example server's Axum routes).

## Workload and metrics {#workload}

- **Synthetic fixture:** 64 × 64 Deflate TIFF with a 32 × 32 overview, 3 bands, 4 base blocks, and a NoData corner. The loopback server adds **2 ms** per GET. Outputs are 64 × 64 PNGs.
- **Scenarios:**
  - **Cold:** includes reader/client creation and metadata reads.
  - **Warm:** reuses an existing reader and cached decoded blocks.
  - **Mosaic:** 3 separately identified URLs serving identical fixture pixels with the `Mean` reducer.
- **Recorded metrics:**
  - Nearest-rank P50/P95/P99 latency (with 32 samples, P99 equals the maximum sample and is not a stable production tail estimate).
  - Cache counters before/after, per-cold cache snapshots, GET counts, prepared response bytes (server-side payloads prepared, not bytes proven delivered to a cancelled client), max active server handlers, and cumulative global `WorkBudget` peak across scenarios.
  - Metadata: UTC timestamp, OS/arch, logical CPUs, Rust version, Git commit/dirty state, binary and fixture SHA256, build profile, child user/system CPU time, and whole-run peak RSS via `wait4` `ru_maxrss` (bytes on macOS; KiB converted to bytes on Linux).

## Cancellation and memory-admission cases {#cases}

- **Cancellation (100 ms server delay):**
  - Covers future abort, explicit `RequestCancellation` (**20 ms**), and deadline expiration (**10 ms**).
  - Explicit cancel and deadline cases launch **8 requests** against an admission limit of **2** and record all rejection and termination outcomes.
  - Single-source readers open beforehand to isolate in-flight tile reads; cold mosaic cases also cover client/metadata setup.
  - Counters (admitted permits and work-budget bytes) are sampled at return and after a **250 ms** settling window. Remote server handlers may still finish after client cancellation.
- **Memory admission:**
  - Submits **8** 1024 × 1024 renders against a **64 KiB** work budget.
  - Asserts 8 `ResourceLimit` errors, 0 pixel GETs, and 0 retained work bytes afterward.

## Measurement limitations {#limitations}

- Bounded batches include batch barriers and do not model open-loop arrival rates.
- Whole-run `ru_maxrss` is a process peak across all scenarios, not a per-scenario peak or process-tree total.
- Cancellation counters do not track every background TLS initialization job or prove OS thread preemption of a running decoder.
- The 64 KiB memory case checks early rejection, not peak memory under a full budget.
- Single-machine synthetic runs do not establish production capacity, adversarial codec memory bounds, or behavior under unbounded request streams. Regenerated Deflate fixture bytes also depend on the system `zlib` implementation.

## Resampler microbenchmark {#resampler}

```sh
cargo bench --locked --bench resampler_bench
```

Compares 6 kernel cases: contiguous and strided bilinear sampling (masked and unmasked), plus masked and unmasked average downsampling. Measures kernel cost only (not HTTP latency or cross-CRS pipeline throughput). `criterion` is a dev-dependency only.
