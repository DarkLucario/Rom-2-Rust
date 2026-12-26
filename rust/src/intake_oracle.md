# Universal Oracle & Benchmark Contract

1. **Differential cases (`oracle/cases.jsonl`)** — one JSON object per line:
   ```json
   {"id": "case-001", "fn": "subsystem::entry", "args": [], "expected": {}, "error": null}
   ```
2. **Benchmark baseline/result (`bench/baseline.json` & `bench/rust.json`)**:
   ```json
   {
     "startup_ms": 120.0,
     "frame_time_p95_ms": 16.6,
     "throughput_ops_s": 10000.0,
     "memory_rss_mb": 256.0,
     "binary_size_kb": 4096.0
   }
   ```
3. Compare with:
   ```powershell
   rom2rust bench bench\baseline.json bench\rust.json
   ```
