# Notes

## iOS link fails: undefined `.llvm.<hash>` symbols

**Symptom:** `bun exact.mjs ios --run …` exits 1 after about 8 s, with `ld: symbol(s) not found for architecture arm64`. The undefined names are `_anon.….llvm.<hash>` and `…flashcard_apple.llvm.<hash>`.

**Cause:** the cached Rust static lib `target/aarch64-apple-ios-sim/host-dev/libflashcard_apple.a` is corrupt, and cargo still treats it as fresh. Exact also keeps a copy under `target/clients/…/capture/`.

**Fix:** clean the crate, then delete the `.a` files. Exact builds the crate as a `staticlib` with `cargo rustc`, so `cargo clean` misses the `.a` files.

```sh
cargo clean -p flashcard-apple --target aarch64-apple-ios-sim \
  --profile host-dev --config 'profile.host-dev.inherits="release"'
rm -f target/aarch64-apple-ios-sim/host-dev/libflashcard_apple.a \
  target/aarch64-apple-ios-sim/host-dev/deps/libflashcard_apple-*.a
```

The next `ios` run rebuilds the crate (about 30 s).

- `host-dev` is a profile Exact passes in at build time, which is why `--config` has to define it.
- In zsh, a glob that matches nothing cancels the whole `rm`. Run `setopt nullglob` first.
