//! CSCL (`draft-f4jxq-dtn-cscl-02`) configuration types.

use std::time::Duration;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::codec::DEFAULT_CSCL_MRU;

fn default_local_mru() -> u16 {
    DEFAULT_CSCL_MRU
}

fn default_true() -> bool {
    true
}

fn default_ack_rto() -> Duration {
    Duration::from_secs(180)
}

fn default_ack_max_retries() -> u8 {
    3
}

fn default_keepalive_idle() -> Option<Duration> {
    Some(Duration::from_secs(120))
}

fn default_keepalive_max_retries() -> u8 {
    3
}

fn default_backpressure_pause_ms() -> u16 {
    15_000
}

/// Configuration for the CSCL (`draft-f4jxq-dtn-cscl-02`) framing and link-control layer.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde",
    derive(Serialize, Deserialize),
    serde(default, rename_all = "kebab-case")
)]
pub struct CsclConfig {
    /// Local Maximum Receive Unit advertised in `FRAME_HELLO` (default: 2048 bytes).
    #[cfg_attr(feature = "serde", serde(default = "default_local_mru"))]
    pub local_mru: u16,

    /// Optional local maximum outbound payload cap (defaults to `local_mru`).
    #[cfg_attr(feature = "serde", serde(default))]
    pub max_tx_mru: Option<u16>,

    /// Request bundle-level `FRAME_ACK` (`ACK_REQ = 1`) for outbound bundles (default: true).
    #[cfg_attr(feature = "serde", serde(default = "default_true"))]
    pub ack_enabled: bool,

    /// Retransmission timeout for unacknowledged `FRAME_DATA` frames (default: 180s).
    #[cfg_attr(
        feature = "serde",
        serde(
            with = "dtnpm_core::duration::serde_duration",
            default = "default_ack_rto"
        )
    )]
    pub ack_rto: Duration,

    /// Maximum retransmissions before failing an unacknowledged bundle (default: 3).
    #[cfg_attr(feature = "serde", serde(default = "default_ack_max_retries"))]
    pub ack_max_retries: u8,

    /// Idle interval before sending `FRAME_PING` keepalive (default: 120s; `None` disables).
    #[cfg_attr(
        feature = "serde",
        serde(
            with = "dtnpm_core::duration::serde_duration_opt",
            default = "default_keepalive_idle"
        )
    )]
    pub keepalive_idle: Option<Duration>,

    /// Consecutive unanswered `FRAME_PING`s before declaring the link down (default: 3).
    #[cfg_attr(feature = "serde", serde(default = "default_keepalive_max_retries"))]
    pub keepalive_max_retries: u8,

    /// Pause duration (ms) advertised in `FRAME_BACKPRESSURE` when inbound queue nears capacity (default: 15000ms).
    #[cfg_attr(feature = "serde", serde(default = "default_backpressure_pause_ms"))]
    pub backpressure_pause_ms: u16,
}

impl Default for CsclConfig {
    fn default() -> Self {
        Self {
            local_mru: default_local_mru(),
            max_tx_mru: None,
            ack_enabled: default_true(),
            ack_rto: default_ack_rto(),
            ack_max_retries: default_ack_max_retries(),
            keepalive_idle: default_keepalive_idle(),
            keepalive_max_retries: default_keepalive_max_retries(),
            backpressure_pause_ms: default_backpressure_pause_ms(),
        }
    }
}

impl CsclConfig {
    /// Returns the effective local MRU (falling back to [`DEFAULT_CSCL_MRU`] if 0).
    #[must_use]
    pub const fn effective_local_mru(&self) -> u16 {
        if self.local_mru == 0 {
            DEFAULT_CSCL_MRU
        } else {
            self.local_mru
        }
    }

    /// Returns the effective local outbound maximum payload size.
    #[must_use]
    pub const fn effective_max_tx_mru(&self) -> u16 {
        match self.max_tx_mru {
            Some(v) if v > 0 => v,
            _ => self.effective_local_mru(),
        }
    }
}
