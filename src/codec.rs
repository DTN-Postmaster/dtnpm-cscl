//! CSCL (`draft-f4jxq-dtn-cscl-02`) wire framing, COBS codec, and CRC-16/CCITT-FALSE.
//!
//! Implements the COBS-Framed Stream Convergence Layer (CSCL) for Bundle Protocol v7
//! over reliable bidirectional byte-stream transports such as Mercury ARQ data ports.

use bytes::{BufMut, Bytes, BytesMut};
use thiserror::Error;

/// CSCL protocol version defined by `draft-f4jxq-dtn-cscl-02`.
pub const CSCL_VERSION: u8 = 0x01;

/// Recommended default Maximum Receive Unit (MRU) for HF ARQ links (Section 4.6).
pub const DEFAULT_CSCL_MRU: u16 = 2048;

/// Recommended default Maximum Receive Unit (MRU) for Bluetooth RFCOMM/SPP links.
pub const DEFAULT_BT_CSCL_MRU: u16 = 16384;

/// Maximum unencoded size of a `FRAME_HELLO` frame:
/// 1B Type + 1B Version + 1B Flags + 1B EID Len + 2B MRU + 255B EID + 2B CRC-16.
pub const MAX_CSCL_HELLO_UNENCODED: usize = 1 + 5 + 255 + 2;

/// Forbidden frame type (reserved as COBS frame delimiter `0x00`).
pub const FRAME_TYPE_RESERVED: u8 = 0x00;
/// `FRAME_DATA` (0x01): carries a serialized CLA payload (BPv7 bundle or fragment).
pub const FRAME_TYPE_DATA: u8 = 0x01;
/// `FRAME_PING` (0x02): link liveness echo request.
pub const FRAME_TYPE_PING: u8 = 0x02;
/// `FRAME_PONG` (0x03): link liveness echo response.
pub const FRAME_TYPE_PONG: u8 = 0x03;
/// `FRAME_BACKPRESSURE` (0x04): receiver congestion pause.
pub const FRAME_TYPE_BACKPRESSURE: u8 = 0x04;
/// `FRAME_ACK` (0x05): bundle persistence/receipt acknowledgment.
pub const FRAME_TYPE_ACK: u8 = 0x05;
/// `FRAME_HELLO` (0x06): peer EID and MRU advertisement.
pub const FRAME_TYPE_HELLO: u8 = 0x06;

/// Errors returned by COBS decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum CobsDecodeError {
    #[error("COBS input is empty")]
    EmptyInput,
    #[error("unexpected 0x00 byte inside COBS-encoded frame")]
    UnexpectedZero,
    #[error("truncated COBS block")]
    Truncated,
}

/// Decoded CSCL frame variants (Section 4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CsclFrame {
    /// `FRAME_DATA` (0x01)
    Data {
        ack_req: bool,
        seq: u8,
        payload: Bytes,
    },
    /// `FRAME_PING` (0x02)
    Ping { nonce: u16 },
    /// `FRAME_PONG` (0x03)
    Pong { nonce: u16 },
    /// `FRAME_BACKPRESSURE` (0x04)
    Backpressure { pause_ms: u16 },
    /// `FRAME_ACK` (0x05)
    Ack { seq: u8 },
    /// `FRAME_HELLO` (0x06)
    Hello {
        version: u8,
        reply_req: bool,
        local_mru: u16,
        node_eid: Option<String>,
    },
}

/// Diagnostic counters tracked by [`CsclStreamDecoder`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CsclDecoderStats {
    pub crc_errors: u64,
    pub decode_errors: u64,
    pub overruns: u64,
    pub unknown_frames: u64,
    pub malformed_frames: u64,
}

/// Computes CRC-16/CCITT-FALSE over `data` (Section 3.3).
///
/// Parameters: poly `0x1021`, init `0xFFFF`, no input/output reflection, xorout `0x0000`.
/// Check value for `b"123456789"` is `0x29B1`.
#[must_use]
pub fn crc16_ccitt_false(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

/// Returns the maximum COBS-encoded wire length (including the trailing `0x00` delimiter)
/// for an unencoded frame of `unencoded_len` octets (Section 3.2).
#[must_use]
pub const fn max_cobs_wire_len(unencoded_len: usize) -> usize {
    if unencoded_len == 0 {
        // 1 overhead byte + 1 trailing 0x00 delimiter
        2
    } else {
        unencoded_len + unencoded_len.div_ceil(254) + 1
    }
}

/// Encodes `input` using Consistent Overhead Byte Stuffing (COBS), appending to `out`.
///
/// The appended output contains no `0x00` octets. Callers append the `0x00` frame delimiter.
pub fn cobs_encode(input: &[u8], out: &mut BytesMut) {
    let start = out.len();
    out.reserve(input.len() + input.len().div_ceil(254) + 1);

    let mut code_idx = start;
    out.put_u8(0);
    let mut code: u8 = 1;

    for (idx, &byte) in input.iter().enumerate() {
        if byte == 0 {
            if let Some(slot) = out.get_mut(code_idx) {
                *slot = code;
            }
            code_idx = out.len();
            out.put_u8(0);
            code = 1;
        } else {
            out.put_u8(byte);
            code = code.saturating_add(1);
            if code == 0xFF && idx + 1 < input.len() {
                if let Some(slot) = out.get_mut(code_idx) {
                    *slot = code;
                }
                code_idx = out.len();
                out.put_u8(0);
                code = 1;
            }
        }
    }

    if let Some(slot) = out.get_mut(code_idx) {
        *slot = code;
    }
}

/// Decodes a COBS-encoded slice (without the trailing `0x00` delimiter).
pub fn cobs_decode(input: &[u8]) -> Result<Vec<u8>, CobsDecodeError> {
    if input.is_empty() {
        return Err(CobsDecodeError::EmptyInput);
    }

    let mut out = Vec::with_capacity(input.len());
    let mut idx = 0usize;

    while let Some(&code) = input.get(idx) {
        if code == 0 {
            return Err(CobsDecodeError::UnexpectedZero);
        }
        idx += 1;
        let data_len = usize::from(code - 1);
        let end = idx
            .checked_add(data_len)
            .ok_or(CobsDecodeError::Truncated)?;
        let chunk = input.get(idx..end).ok_or(CobsDecodeError::Truncated)?;
        out.extend_from_slice(chunk);
        idx = end;
        if code < 0xFF && idx < input.len() {
            out.push(0);
        }
    }

    Ok(out)
}

/// Builds a valid CSCL wire frame (COBS-encoded `[type_byte][body][CRC-16 BE]` + `0x00`).
///
/// Exposed for both [`encode_frame`] and valid-envelope / invalid-content testing.
#[must_use]
pub fn encode_raw_envelope(type_byte: u8, body: &[u8]) -> Bytes {
    let mut unencoded = Vec::with_capacity(1 + body.len() + 2);
    unencoded.push(type_byte);
    unencoded.extend_from_slice(body);
    let crc = crc16_ccitt_false(&unencoded);
    unencoded.extend_from_slice(&crc.to_be_bytes());

    let mut wire = BytesMut::with_capacity(max_cobs_wire_len(unencoded.len()));
    cobs_encode(&unencoded, &mut wire);
    wire.put_u8(0x00);
    wire.freeze()
}

/// Encodes a [`CsclFrame`] into a COBS-framed, `0x00`-terminated wire buffer.
#[must_use]
pub fn encode_frame(frame: &CsclFrame) -> Bytes {
    match frame {
        CsclFrame::Data {
            ack_req,
            seq,
            payload,
        } => {
            let flags_seq = if *ack_req { 0x80 | (*seq & 0x7F) } else { 0x00 };
            let mut body = Vec::with_capacity(1 + payload.len());
            body.push(flags_seq);
            body.extend_from_slice(payload);
            encode_raw_envelope(FRAME_TYPE_DATA, &body)
        }
        CsclFrame::Ping { nonce } => encode_raw_envelope(FRAME_TYPE_PING, &nonce.to_be_bytes()),
        CsclFrame::Pong { nonce } => encode_raw_envelope(FRAME_TYPE_PONG, &nonce.to_be_bytes()),
        CsclFrame::Backpressure { pause_ms } => {
            encode_raw_envelope(FRAME_TYPE_BACKPRESSURE, &pause_ms.to_be_bytes())
        }
        CsclFrame::Ack { seq } => encode_raw_envelope(FRAME_TYPE_ACK, &[*seq & 0x7F]),
        CsclFrame::Hello {
            version,
            reply_req,
            local_mru,
            node_eid,
        } => {
            let raw_eid = node_eid.as_deref().unwrap_or("").as_bytes();
            let eid_len = raw_eid.len().min(usize::from(u8::MAX));
            let mut body = Vec::with_capacity(5 + eid_len);
            body.push(*version);
            body.push(if *reply_req { 0x80 } else { 0x00 });
            body.push(eid_len as u8);
            body.extend_from_slice(&local_mru.to_be_bytes());
            if let Some(slice) = raw_eid.get(..eid_len) {
                body.extend_from_slice(slice);
            }
            encode_raw_envelope(FRAME_TYPE_HELLO, &body)
        }
    }
}

/// Bounded, self-synchronizing streaming decoder for CSCL frames.
pub struct CsclStreamDecoder {
    buf: Vec<u8>,
    max_encoded_body: usize,
    max_payload_len: usize,
    overflowed: bool,
    stats: CsclDecoderStats,
}

impl CsclStreamDecoder {
    /// Creates a new decoder bounded by `local_mru` (with room for maximum `FRAME_HELLO`).
    #[must_use]
    pub fn new(local_mru: u16) -> Self {
        let max_payload_len = usize::from(if local_mru == 0 {
            DEFAULT_CSCL_MRU
        } else {
            local_mru
        });
        // FRAME_DATA overhead: 1B Type + 1B Flags/Seq + 2B CRC-16 = 4B.
        let max_unencoded = max_payload_len
            .saturating_add(4)
            .max(MAX_CSCL_HELLO_UNENCODED);
        // `max_cobs_wire_len` includes the trailing 0x00 delimiter; `buf` holds pre-delimiter bytes.
        let max_encoded_body = max_cobs_wire_len(max_unencoded).saturating_sub(1);

        Self {
            buf: Vec::with_capacity(max_encoded_body.min(4096)),
            max_encoded_body,
            max_payload_len,
            overflowed: false,
            stats: CsclDecoderStats::default(),
        }
    }

    /// Resets the reception buffer and overflow state (e.g., on link reconnect).
    pub fn reset(&mut self) {
        self.buf.clear();
        self.overflowed = false;
    }

    /// Returns the number of encoded bytes currently buffered for an in-progress frame.
    #[must_use]
    pub fn buffered_len(&self) -> usize {
        self.buf.len()
    }

    /// Returns the hard upper bound (in encoded pre-delimiter octets) enforced on the internal
    /// reception buffer.
    #[must_use]
    pub const fn max_encoded_body(&self) -> usize {
        self.max_encoded_body
    }

    /// Returns the maximum accepted `FRAME_DATA` payload length in octets.
    #[must_use]
    pub const fn max_payload_len(&self) -> usize {
        self.max_payload_len
    }

    /// Returns current diagnostic error counters.
    #[must_use]
    pub fn stats(&self) -> CsclDecoderStats {
        self.stats
    }

    /// Feeds an arbitrary chunk of bytes from the stream and returns all valid decoded frames.
    pub fn push_bytes(&mut self, chunk: &[u8]) -> Vec<CsclFrame> {
        let mut frames = Vec::new();
        for &byte in chunk {
            if byte == 0x00 {
                if self.overflowed {
                    self.overflowed = false;
                    self.buf.clear();
                    continue;
                }
                if self.buf.is_empty() {
                    // Empty frame (0x00 following 0x00): silently discard (Section 3.2).
                    continue;
                }
                if let Some(frame) = self.decode_current_buf() {
                    frames.push(frame);
                }
                self.buf.clear();
            } else if self.overflowed {
                // Discard incoming octets until the next 0x00 delimiter (Section 3.2).
                continue;
            } else if self.buf.len() >= self.max_encoded_body {
                self.overflowed = true;
                self.buf.clear();
                self.stats.overruns = self.stats.overruns.saturating_add(1);
            } else {
                self.buf.push(byte);
            }
        }
        frames
    }

    fn decode_current_buf(&mut self) -> Option<CsclFrame> {
        let Ok(decoded) = cobs_decode(&self.buf) else {
            self.stats.decode_errors = self.stats.decode_errors.saturating_add(1);
            return None;
        };

        // Minimum unencoded frame: 1B Type + 2B CRC-16 = 3 octets (Section 3.3).
        if decoded.len() < 3 {
            self.stats.decode_errors = self.stats.decode_errors.saturating_add(1);
            return None;
        }

        let crc_offset = decoded.len() - 2;
        let (frame_bytes, crc_bytes) = decoded.split_at(crc_offset);
        let [crc_hi, crc_lo] = *crc_bytes else {
            self.stats.decode_errors = self.stats.decode_errors.saturating_add(1);
            return None;
        };
        let rx_crc = u16::from_be_bytes([crc_hi, crc_lo]);
        let calc_crc = crc16_ccitt_false(frame_bytes);
        if rx_crc != calc_crc {
            self.stats.crc_errors = self.stats.crc_errors.saturating_add(1);
            return None;
        }

        let Some((&frame_type, body)) = frame_bytes.split_first() else {
            self.stats.decode_errors = self.stats.decode_errors.saturating_add(1);
            return None;
        };

        self.parse_frame(frame_type, body)
    }

    fn parse_frame(&mut self, frame_type: u8, body: &[u8]) -> Option<CsclFrame> {
        match frame_type {
            FRAME_TYPE_RESERVED => {
                self.stats.malformed_frames = self.stats.malformed_frames.saturating_add(1);
                None
            }
            FRAME_TYPE_DATA => {
                let Some((&flags_seq, payload)) = body.split_first() else {
                    self.stats.malformed_frames = self.stats.malformed_frames.saturating_add(1);
                    return None;
                };
                if payload.is_empty() || payload.len() > self.max_payload_len {
                    self.stats.malformed_frames = self.stats.malformed_frames.saturating_add(1);
                    return None;
                }
                let ack_req = (flags_seq & 0x80) != 0;
                let seq = if ack_req { flags_seq & 0x7F } else { 0 };
                Some(CsclFrame::Data {
                    ack_req,
                    seq,
                    payload: Bytes::copy_from_slice(payload),
                })
            }
            FRAME_TYPE_PING => {
                let [hi, lo] = *body else {
                    self.stats.malformed_frames = self.stats.malformed_frames.saturating_add(1);
                    return None;
                };
                Some(CsclFrame::Ping {
                    nonce: u16::from_be_bytes([hi, lo]),
                })
            }
            FRAME_TYPE_PONG => {
                let [hi, lo] = *body else {
                    self.stats.malformed_frames = self.stats.malformed_frames.saturating_add(1);
                    return None;
                };
                Some(CsclFrame::Pong {
                    nonce: u16::from_be_bytes([hi, lo]),
                })
            }
            FRAME_TYPE_BACKPRESSURE => {
                let [hi, lo] = *body else {
                    self.stats.malformed_frames = self.stats.malformed_frames.saturating_add(1);
                    return None;
                };
                Some(CsclFrame::Backpressure {
                    pause_ms: u16::from_be_bytes([hi, lo]),
                })
            }
            FRAME_TYPE_ACK => {
                let [ack_byte] = *body else {
                    self.stats.malformed_frames = self.stats.malformed_frames.saturating_add(1);
                    return None;
                };
                // Bit 7 MUST be 0 (Section 4.5).
                if (ack_byte & 0x80) != 0 {
                    self.stats.malformed_frames = self.stats.malformed_frames.saturating_add(1);
                    return None;
                }
                Some(CsclFrame::Ack {
                    seq: ack_byte & 0x7F,
                })
            }
            FRAME_TYPE_HELLO => {
                if body.len() < 5 {
                    self.stats.malformed_frames = self.stats.malformed_frames.saturating_add(1);
                    return None;
                }
                let [version, flags, eid_len_u8, mru_hi, mru_lo, rest @ ..] = body else {
                    self.stats.malformed_frames = self.stats.malformed_frames.saturating_add(1);
                    return None;
                };
                if *version != CSCL_VERSION {
                    self.stats.malformed_frames = self.stats.malformed_frames.saturating_add(1);
                    return None;
                }
                let eid_len = usize::from(*eid_len_u8);
                if rest.len() != eid_len {
                    self.stats.malformed_frames = self.stats.malformed_frames.saturating_add(1);
                    return None;
                }
                let node_eid = if eid_len == 0 {
                    None
                } else {
                    let Ok(s) = std::str::from_utf8(rest) else {
                        self.stats.malformed_frames = self.stats.malformed_frames.saturating_add(1);
                        return None;
                    };
                    if s.parse::<hardy_bpv7::eid::NodeId>().is_err() {
                        self.stats.malformed_frames = self.stats.malformed_frames.saturating_add(1);
                        return None;
                    }
                    Some(s.to_string())
                };
                Some(CsclFrame::Hello {
                    version: *version,
                    reply_req: (*flags & 0x80) != 0,
                    local_mru: u16::from_be_bytes([*mru_hi, *mru_lo]),
                    node_eid,
                })
            }
            _ => {
                // Unknown frame types with valid CRC-16 MUST be silently discarded (Section 5.6).
                self.stats.unknown_frames = self.stats.unknown_frames.saturating_add(1);
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_crc16_ccitt_false_check_value() {
        assert_eq!(crc16_ccitt_false(b"123456789"), 0x29B1);
    }

    #[test]
    fn test_cobs_roundtrip_edge_cases() {
        let cases: Vec<Vec<u8>> = vec![
            vec![],
            vec![0x00],
            vec![0x00, 0x00, 0x00],
            vec![0x11, 0x22, 0x00, 0x33],
            vec![0xAA; 253],
            vec![0xAA; 254],
            vec![0xAA; 255],
            [vec![0xAA; 254], vec![0x00], vec![0xBB; 254]].concat(),
        ];

        for input in cases {
            let mut enc = BytesMut::new();
            cobs_encode(&input, &mut enc);
            assert!(!enc.contains(&0x00), "COBS output must contain no 0x00");
            let dec = cobs_decode(&enc).expect("decode should succeed");
            assert_eq!(dec, input);
        }

        assert_eq!(cobs_decode(&[]), Err(CobsDecodeError::EmptyInput));
        assert_eq!(cobs_decode(&[0x00]), Err(CobsDecodeError::UnexpectedZero));
        assert_eq!(cobs_decode(&[0x05, 0x01]), Err(CobsDecodeError::Truncated));
    }

    #[test]
    fn test_all_six_frame_types_roundtrip() {
        let frames = vec![
            CsclFrame::Data {
                ack_req: false,
                seq: 0,
                payload: Bytes::from_static(b"\x00\x01\x02\x00hello"),
            },
            CsclFrame::Data {
                ack_req: true,
                seq: 127,
                payload: Bytes::from(vec![0x55; 2048]),
            },
            CsclFrame::Ping { nonce: 0xBEEF },
            CsclFrame::Pong { nonce: 0xCAFE },
            CsclFrame::Backpressure { pause_ms: 5000 },
            CsclFrame::Backpressure { pause_ms: 0 },
            CsclFrame::Ack { seq: 42 },
            CsclFrame::Hello {
                version: CSCL_VERSION,
                reply_req: true,
                local_mru: 2048,
                node_eid: Some("dtn://f4jxq/".to_string()),
            },
            CsclFrame::Hello {
                version: CSCL_VERSION,
                reply_req: false,
                local_mru: 0,
                node_eid: None,
            },
        ];

        let mut decoder = CsclStreamDecoder::new(2048);
        for frame in &frames {
            let wire = encode_frame(frame);
            assert_eq!(wire.last(), Some(&0x00));
            assert!(!wire[..wire.len() - 1].contains(&0x00));
            let decoded = decoder.push_bytes(&wire);
            assert_eq!(decoded, vec![frame.clone()]);
        }
        assert_eq!(decoder.stats(), CsclDecoderStats::default());
    }

    #[test]
    fn test_stream_resync_and_validation() {
        let mut decoder = CsclStreamDecoder::new(64);

        // Leading and consecutive 0x00 delimiters are silently ignored.
        assert!(decoder.push_bytes(&[0x00, 0x00, 0x00]).is_empty());
        assert_eq!(decoder.stats(), CsclDecoderStats::default());

        // Valid envelope with unknown frame type 0x7F -> silently discarded, stats.unknown_frames == 1
        let unknown = encode_raw_envelope(0x7F, &[1, 2, 3, 4]);
        assert!(decoder.push_bytes(&unknown).is_empty());
        assert_eq!(decoder.stats().unknown_frames, 1);

        // Valid envelope with FRAME_ACK bit 7 set -> malformed_frames == 1
        let bad_ack = encode_raw_envelope(FRAME_TYPE_ACK, &[0x85]);
        assert!(decoder.push_bytes(&bad_ack).is_empty());
        assert_eq!(decoder.stats().malformed_frames, 1);

        // Valid envelope with FRAME_HELLO bad version -> malformed_frames == 2
        let bad_hello = encode_raw_envelope(FRAME_TYPE_HELLO, &[0x02, 0x00, 0x00, 0x08, 0x00]);
        assert!(decoder.push_bytes(&bad_hello).is_empty());
        assert_eq!(decoder.stats().malformed_frames, 2);

        // Overrun followed by 0x00 delimiter and a valid PING -> resynchronizes cleanly
        let big = vec![0x42; 500];
        assert!(decoder.push_bytes(&big).is_empty());
        assert_eq!(decoder.stats().overruns, 1);
        assert!(decoder.push_bytes(&[0x00]).is_empty());

        let ping = encode_frame(&CsclFrame::Ping { nonce: 0x1234 });
        assert_eq!(
            decoder.push_bytes(&ping),
            vec![CsclFrame::Ping { nonce: 0x1234 }]
        );
    }

    #[test]
    fn test_small_mru_still_decodes_max_size_hello() {
        let mut decoder = CsclStreamDecoder::new(64);
        // 255-byte valid BPv7 EID URI: "dtn://" (6) + 248 'a's + "/" (1) = 255
        let max_eid = format!("dtn://{}/", "a".repeat(248));
        assert_eq!(max_eid.len(), 255);

        let hello = CsclFrame::Hello {
            version: CSCL_VERSION,
            reply_req: true,
            local_mru: 64,
            node_eid: Some(max_eid),
        };
        let wire = encode_frame(&hello);
        assert_eq!(decoder.push_bytes(&wire), vec![hello]);
        assert_eq!(decoder.stats(), CsclDecoderStats::default());
    }

    #[test]
    fn test_strict_frame_length_and_hello_eid_validation() {
        let mut decoder = CsclStreamDecoder::new(32);

        let invalid_envelopes = vec![
            // FRAME_DATA: 0-byte payload (only flags/seq) or > local_mru (33 bytes)
            encode_raw_envelope(FRAME_TYPE_DATA, &[0x00]),
            encode_raw_envelope(FRAME_TYPE_DATA, &[&[0x00][..], &[0x41; 33]].concat()),
            // FRAME_PING / PONG / BACKPRESSURE: body != 2 octets
            encode_raw_envelope(FRAME_TYPE_PING, &[]),
            encode_raw_envelope(FRAME_TYPE_PING, &[0x01]),
            encode_raw_envelope(FRAME_TYPE_PING, &[0x01, 0x02, 0x03]),
            encode_raw_envelope(FRAME_TYPE_PONG, &[0x01]),
            encode_raw_envelope(FRAME_TYPE_BACKPRESSURE, &[0x01, 0x02, 0x03]),
            // FRAME_ACK: body != 1 octet or bit 7 set
            encode_raw_envelope(FRAME_TYPE_ACK, &[]),
            encode_raw_envelope(FRAME_TYPE_ACK, &[0x01, 0x02]),
            encode_raw_envelope(FRAME_TYPE_ACK, &[0x80]),
            // FRAME_HELLO: truncated, wrong version, mismatched eid_len, invalid UTF-8, invalid BPv7 EID
            encode_raw_envelope(FRAME_TYPE_HELLO, &[0x01, 0x00, 0x00, 0x08]),
            encode_raw_envelope(FRAME_TYPE_HELLO, &[0x02, 0x00, 0x00, 0x08, 0x00]),
            encode_raw_envelope(FRAME_TYPE_HELLO, &[0x01, 0x00, 0x05, 0x08, 0x00, b'a']),
            encode_raw_envelope(
                FRAME_TYPE_HELLO,
                &[0x01, 0x00, 0x02, 0x08, 0x00, 0xFF, 0xFE],
            ),
            encode_raw_envelope(
                FRAME_TYPE_HELLO,
                &[&[0x01, 0x00, 15, 0x08, 0x00][..], b"not-a-valid-eid"].concat(),
            ),
        ];

        for wire in &invalid_envelopes {
            assert!(
                decoder.push_bytes(wire).is_empty(),
                "invalid envelope should be discarded"
            );
        }
        assert_eq!(
            decoder.stats().malformed_frames,
            invalid_envelopes.len() as u64
        );
    }

    #[test]
    fn test_zero_free_254k_frame_does_not_overrun_decoder() {
        // local_mru = 504 -> max_unencoded = 508 = 2 * 254 (no 0x00 bytes).
        let mut decoder = CsclStreamDecoder::new(504);
        let payload = Bytes::from(vec![0xAA; 504]);
        let frame = CsclFrame::Data {
            ack_req: true,
            seq: 1,
            payload: payload.clone(),
        };
        let wire = encode_frame(&frame);
        assert_eq!(wire.len(), max_cobs_wire_len(508));
        assert_eq!(decoder.push_bytes(&wire), vec![frame]);
        assert_eq!(decoder.stats().overruns, 0);
        assert_eq!(decoder.buffered_len(), 0);
    }

    #[test]
    fn test_decoder_buffer_stays_strictly_bounded_under_overrun() {
        let mut decoder = CsclStreamDecoder::new(64);
        let max_buf = decoder.max_encoded_body();
        assert!(max_buf >= MAX_CSCL_HELLO_UNENCODED);
        assert_eq!(decoder.max_payload_len(), 64);

        let junk = vec![0x7F; max_buf.saturating_mul(4)];
        for chunk in junk.chunks(13) {
            let frames = decoder.push_bytes(chunk);
            assert!(frames.is_empty());
            assert!(decoder.buffered_len() <= max_buf);
        }
        assert!(decoder.stats().overruns >= 1);

        let mut recovery = vec![0x00];
        let sentinel = CsclFrame::Ping { nonce: 0x4242 };
        recovery.extend_from_slice(&encode_frame(&sentinel));
        assert_eq!(decoder.push_bytes(&recovery), vec![sentinel]);
        assert_eq!(decoder.buffered_len(), 0);
    }
}
