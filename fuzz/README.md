# Debug sidecar checks

Run from the repository root with the pinned Rust toolchain and cargo-fuzz.

```sh
(cd fuzz && cargo run --locked -p debug198x-seedgen)
for target in read lookup write; do
    cargo fuzz run "$target" --sanitizer none "$PWD/fuzz/seeds/$target" -- -runs=0 || exit 1
done
```

The generator writes synthetic absolute and relocatable sidecars. It checks
the text and binary encodings against the original records before saving them.

* `read` takes UTF-8 NDJSON and checks error line numbers, header precedence
  and round trips.
* `lookup` prefixes the text with 16 bytes for base overrides and addresses.
  It checks symbol and line lookups against the records.
* `write` decodes a structured input and checks serialization, write errors
  and lookups. See `shape.rs` for the treatment of unknown address spaces.

The shared workflow replays seeds and regressions on pull requests and
explores daily. Keep reduced reproductions under `regressions/<target>/`.
