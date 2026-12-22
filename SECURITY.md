# Security Policy — `dtnpm-cscl`

## Framing & Session Hardening

- **Bounded Decoder**: `CsclStreamDecoder` enforces `max(local_mru + 4, MAX_CSCL_HELLO_UNENCODED)` and discards overruns until the next `0x00` delimiter without allocating based on wire-read lengths.
- **Strict Validation**: Enforces CRC-16/CCITT-FALSE, strict frame lengths, `FRAME_ACK` reserved bit checks, and BPv7 `NodeId` syntax + 255-byte URI limits on `FRAME_HELLO`.
- **Amplification & Idle-Bypass Protection**: `CsclSession` enforces a 5s cooldown on `FRAME_HELLO` replies and updates `session_idle_close` activity only on initial handshake or `FRAME_DATA`.
- **Zero-Panic Policy**: Production library code forbids `unwrap()` and `panic!()`.

## Reporting a Vulnerability

Please report security issues privately to the `dtn-postmaster` maintainers before public disclosure.
