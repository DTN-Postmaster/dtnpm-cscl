//! Shared CSCL (`draft-f4jxq-dtn-cscl-02`) codec, config, and async session.

pub mod codec;
pub mod config;
pub mod session;

pub use codec::{
    CSCL_VERSION, CobsDecodeError, CsclDecoderStats, CsclFrame, CsclStreamDecoder,
    DEFAULT_BT_CSCL_MRU, DEFAULT_CSCL_MRU, FRAME_TYPE_ACK, FRAME_TYPE_BACKPRESSURE,
    FRAME_TYPE_DATA, FRAME_TYPE_HELLO, FRAME_TYPE_PING, FRAME_TYPE_PONG, FRAME_TYPE_RESERVED,
    MAX_CSCL_HELLO_UNENCODED, cobs_decode, cobs_encode, crc16_ccitt_false, encode_frame,
    encode_raw_envelope, max_cobs_wire_len,
};
pub use config::CsclConfig;
pub use session::{
    CsclSession, CsclSessionConfig, CsclSessionHandler, CsclSessionStats, SessionError,
};
