# Agent Guidelines — `dtnpm-cscl`

- Keep `dtnpm-cscl` transport-agnostic (`AsyncRead + AsyncWrite` only; no BlueZ or Mercury TNC specifics).
- Conform strictly to `draft-f4jxq-dtn-cscl-02.md`.
- Zero `unwrap()` or `panic!()` in library code (`-D clippy::unwrap_used -D clippy::panic`).
- Run `cargo fmt --all -- --check`, `cargo clippy --workspace --lib -- -D warnings -D clippy::unwrap_used -D clippy::panic`, and `cargo test --all-targets` before finishing changes.
