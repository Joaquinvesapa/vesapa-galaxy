# Test run FEAT-001

| Field | Value |
|---|---|
| Runner | cargo test (cargo 1.100.1) |
| Command | `cargo test --workspace --no-fail-fast` |
| Total | 319 |
| Passed | 319 |
| Failed | 0 |
| Skipped | 0 |
| Line coverage | 97% |
| Branch coverage | 84% |
| Function coverage | 99% |
| Coverage floor | 80% (method default — .daw/rules/testing.instructions.md) |
| Lint | `cargo clippy --workspace --all-targets --no-deps -- -D warnings` y `cargo fmt --check` — clean, 0 findings |

La cobertura es la del código nuevo, `crates/cli/src/herdr/` (líneas 801/821, ramas 95/112,
funciones 133/134), medida con `cargo llvm-cov --branch -p vesapa-galaxy`. Incluye los tests
unitarios que viven en esos archivos.

## Failures
(none)

## Skips
(none)
