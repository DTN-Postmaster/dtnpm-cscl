# dtnpm-cscl

Shared implementation of the **COBS-Framed Stream Convergence Layer (CSCL-02)** specified in [draft-f4jxq-dtn-cscl-02.md](draft-f4jxq-dtn-cscl-02.md) for DTN Postmaster (`dtnpm`) Convergence Layer Adapters.

## Overview

`dtnpm-cscl` provides:
- **`codec`**: Consistent Overhead Byte Stuffing (COBS) encoder/decoder, CRC-16/CCITT-FALSE integrity verification, bounded `CsclStreamDecoder`, and all 6 CSCL frame types (`FRAME_DATA`, `FRAME_PING`, `FRAME_PONG`, `FRAME_BACKPRESSURE`, `FRAME_ACK`, `FRAME_HELLO`).
- **`config`**: `CsclConfig` (MRU caps, ACK RTO/retries, keepalive idle/retries, backpressure pause duration) with optional `serde` feature gating.
- **`session`**: Symmetric async `CsclSession` over any `tokio::io::AsyncRead + AsyncWrite + Unpin + Send + 'static` stream, including `FRAME_HELLO` handshake & reply cooldown, modulo-128 stop-and-wait ARQ, 1-entry duplicate suppression, keepalive `PING`/`PONG`, `FRAME_BACKPRESSURE`, and `session_idle_close`.

## Consumers

- [`dtnpm-cla-mercury-arq`](https://github.com/DTN-Postmaster/dtnpm-cla-mercury-arq): Mercury HF connected ARQ CLA (`codec` + `CsclConfig`).
- [`dtnpm-cla-cscl-bluetooth`](https://github.com/DTN-Postmaster/dtnpm-cla-cscl-bluetooth): Bluetooth RFCOMM/SPP CLA (`codec` + `CsclConfig` + `CsclSession`).

## Features

- `serde`: Enables `serde::{Serialize, Deserialize}` on `CsclConfig`.

## Verification

```bash
cargo fmt --all -- --check
cargo clippy --workspace --lib -- -D warnings -D clippy::unwrap_used -D clippy::panic
cargo test --all-targets
```
