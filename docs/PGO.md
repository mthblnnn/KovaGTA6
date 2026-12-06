# Profile-Guided Optimization (PGO)

`pgo/merged.profdata` is the merged LLVM profile the v1.0.2 release binary was
compiled with. It was captured from a real run, not synthesized:

1. `RUSTFLAGS="-C target-cpu=native -C profile-generate=<dir>"`,
   `CARGO_PROFILE_RELEASE_LTO=fat`, `CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1`
   -> an instrumented `victory.exe` (counter files land in `<dir>`).
2. One real gameplay session, the title launched through the runtime
   (`autotest --game game_scarlett_master.exe --console series-x --sample-secs 45`),
   which instruments `draw.rs`, `descriptor`, `shadow.rs`, `list::thin`,
   `host.rs` and the rest of `victory-gpu` as the frame is produced.
3. `llvm-profdata merge -o pgo/merged.profdata default_*.profraw`

Rebuilding the release binary with it:

```
$env:RUSTFLAGS = "-C target-cpu=native -C profile-use=pgo/merged.profdata -C llvm-args=-inline-threshold=500"
$env:CARGO_PROFILE_RELEASE_LTO = "fat"
$env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = "1"
$env:CARGO_PROFILE_RELEASE_STRIP = "symbols"
cargo build -p victory --release
```

Notes:

- The profile is bound to the LLVM major version that wrote it: counters from
  another toolchain are rejected ("raw profile format version mismatch").
  Regenerate it whenever the Rust toolchain's LLVM moves.
- `-C profile-use` is not an error when the profile misses functions: rustc
  warns and falls back to normal code generation for those.
- Coverage: 209 915 blocks, 16 564 364 counts, 10 421 functions of the
  `victory*` crates (the whole frame path).
