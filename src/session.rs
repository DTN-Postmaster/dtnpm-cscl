//! Async CSCL-02 (`draft-f4jxq-dtn-cscl-02`) session state machine over an arbitrary
//! bidirectional byte stream (`AsyncRead + AsyncWrite`).

use std::collections::hash_map::RandomState;
use std::future::Future;
use std::hash::BuildHasher;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Mutex, Notify, RwLock, mpsc, oneshot};
use tokio::task::JoinHandle;
use tracing::{debug, trace, warn};

use crate::codec::{CSCL_VERSION, CsclDecoderStats, CsclFrame, CsclStreamDecoder, encode_frame};
use crate::config::CsclConfig;

/// Maximum concurrent inbound bundle dispatches before emitting `FRAME_BACKPRESSURE`.
const BACKPRESSURE_HIGH_WATER: usize = 4;

/// Bounded capacity of the inbound dispatch channel.
const INBOUND_CHANNEL_CAPACITY: usize = 32;

/// Minimum interval between outbound `FRAME_HELLO` replies to prevent reflection/amplification.
const HELLO_REPLY_COOLDOWN: Duration = Duration::from_secs(5);

/// Errors returned by [`CsclSession`] operations.
#[derive(Debug, Error)]
pub enum SessionError {
    #[error("CSCL session is closed")]
    Closed,
    #[error("payload is empty")]
    EmptyPayload,
    #[error("payload length {len} exceeds effective MRU {mru}")]
    PayloadTooLarge { len: usize, mru: u16 },
    #[error("timed out waiting for FRAME_ACK (seq={seq})")]
    AckTimeout { seq: u8 },
    #[error("I/O error on CSCL stream: {0}")]
    Io(#[from] std::io::Error),
}

/// Configuration for a [`CsclSession`].
#[derive(Debug, Clone)]
pub struct CsclSessionConfig {
    pub cscl: CsclConfig,
    pub local_node_eid: Option<String>,
    pub session_idle_close: Option<Duration>,
    pub send_initial_hello: bool,
}

impl Default for CsclSessionConfig {
    fn default() -> Self {
        Self {
            cscl: CsclConfig::default(),
            local_node_eid: None,
            session_idle_close: None,
            send_initial_hello: true,
        }
    }
}

/// Snapshot of CSCL session counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CsclSessionStats {
    pub tx_bundles: u64,
    pub rx_bundles: u64,
    pub tx_acks: u64,
    pub rx_acks: u64,
    pub retransmissions: u64,
    pub decoder: CsclDecoderStats,
}

/// Boxed future returned by [`CsclSessionHandler`] methods.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Callback interface invoked by [`CsclSession`] for inbound bundles, peer HELLO, and close.
pub trait CsclSessionHandler: Send + Sync + 'static {
    /// Called when a non-duplicate `FRAME_DATA` payload is received.
    /// Return `true` to confirm durable acceptance (triggers `FRAME_ACK` when `ACK_REQ=1`).
    fn on_bundle(&self, payload: Bytes) -> BoxFuture<'_, bool>;

    /// Called when a valid `FRAME_HELLO` is received from the peer.
    fn on_peer_hello(&self, _node_eid: Option<String>, _peer_mru: u16) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }

    /// Called once when the session closes.
    fn on_close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

enum InboundWork {
    Data {
        ack_req: bool,
        seq: u8,
        payload: Bytes,
    },
    ResetDuplicateCache,
}

struct InFlightAck {
    seq: u8,
    tx: oneshot::Sender<()>,
}

struct SessionShared {
    config: CsclSessionConfig,
    handler: Arc<dyn CsclSessionHandler>,
    closed: AtomicBool,
    closed_notify: Notify,
    hello_received: AtomicBool,
    hello_notify: Notify,
    peer_mru: AtomicU16,
    peer_node_eid: RwLock<Option<String>>,
    next_tx_seq: AtomicU8,
    next_ping_nonce: AtomicU16,
    pending_dispatches: AtomicU64,
    last_rx_activity: Mutex<Instant>,
    last_data_activity: Mutex<Instant>,
    backpressure_until: Mutex<Option<Instant>>,
    last_backpressure_sent: Mutex<Option<Instant>>,
    last_hello_reply: Mutex<Option<Instant>>,
    ping_pending: Mutex<Option<(u16, Instant)>>,
    ping_retries: AtomicU8,
    in_flight: Mutex<Option<InFlightAck>>,
    tx_bundles: AtomicU64,
    rx_bundles: AtomicU64,
    tx_acks: AtomicU64,
    rx_acks: AtomicU64,
    retransmissions: AtomicU64,
    decoder_stats: Mutex<CsclDecoderStats>,
}

impl SessionShared {
    fn new(config: CsclSessionConfig, handler: Arc<dyn CsclSessionHandler>) -> Self {
        let now = Instant::now();
        let seed = RandomState::new().hash_one(now);
        Self {
            config,
            handler,
            closed: AtomicBool::new(false),
            closed_notify: Notify::new(),
            hello_received: AtomicBool::new(false),
            hello_notify: Notify::new(),
            peer_mru: AtomicU16::new(0),
            peer_node_eid: RwLock::new(None),
            next_tx_seq: AtomicU8::new((seed as u8) & 0x7F),
            next_ping_nonce: AtomicU16::new(((seed >> 16) as u16) | 1),
            pending_dispatches: AtomicU64::new(0),
            last_rx_activity: Mutex::new(now),
            last_data_activity: Mutex::new(now),
            backpressure_until: Mutex::new(None),
            last_backpressure_sent: Mutex::new(None),
            last_hello_reply: Mutex::new(None),
            ping_pending: Mutex::new(None),
            ping_retries: AtomicU8::new(0),
            in_flight: Mutex::new(None),
            tx_bundles: AtomicU64::new(0),
            rx_bundles: AtomicU64::new(0),
            tx_acks: AtomicU64::new(0),
            rx_acks: AtomicU64::new(0),
            retransmissions: AtomicU64::new(0),
            decoder_stats: Mutex::new(CsclDecoderStats::default()),
        }
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    fn next_seq(&self) -> u8 {
        self.next_tx_seq
            .try_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                Some(cur.wrapping_add(1) & 0x7F)
            })
            .unwrap_or(0)
    }

    fn next_nonce(&self) -> u16 {
        self.next_ping_nonce
            .try_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                Some(cur.wrapping_add(1).max(1))
            })
            .unwrap_or(1)
    }
}

/// Symmetric async CSCL-02 session over an `AsyncRead + AsyncWrite` byte stream.
pub struct CsclSession {
    shared: Arc<SessionShared>,
    writer: Arc<Mutex<Box<dyn AsyncWrite + Unpin + Send>>>,
    send_lock: Mutex<()>,
    tasks: std::sync::Mutex<Vec<JoinHandle<()>>>,
}

impl CsclSession {
    /// Starts a new [`CsclSession`] over `stream`.
    pub fn start<S>(
        stream: S,
        config: CsclSessionConfig,
        handler: Arc<dyn CsclSessionHandler>,
    ) -> Arc<Self>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (read_half, write_half) = tokio::io::split(stream);
        let shared = Arc::new(SessionShared::new(config, handler));
        let writer: Arc<Mutex<Box<dyn AsyncWrite + Unpin + Send>>> =
            Arc::new(Mutex::new(Box::new(write_half)));

        let session = Arc::new(Self {
            shared: Arc::clone(&shared),
            writer,
            send_lock: Mutex::new(()),
            tasks: std::sync::Mutex::new(Vec::with_capacity(3)),
        });

        let (inbound_tx, inbound_rx) = mpsc::channel::<InboundWork>(INBOUND_CHANNEL_CAPACITY);

        if let Ok(mut guard) = session.tasks.lock() {
            let dispatch_session = Arc::clone(&session);
            guard.push(tokio::spawn(async move {
                dispatch_session.run_dispatch_loop(inbound_rx).await;
            }));

            let read_session = Arc::clone(&session);
            guard.push(tokio::spawn(async move {
                read_session.run_read_loop(read_half, inbound_tx).await;
            }));

            let timer_session = Arc::clone(&session);
            guard.push(tokio::spawn(async move {
                timer_session.run_timer_loop().await;
            }));
        }

        session
    }

    /// Returns `true` while the session is open.
    #[must_use]
    pub fn is_active(&self) -> bool {
        !self.shared.is_closed()
    }

    /// Returns the peer's advertised MRU, if `FRAME_HELLO` has been received with `local_mru > 0`.
    #[must_use]
    pub fn peer_mru(&self) -> Option<u16> {
        let mru = self.shared.peer_mru.load(Ordering::Acquire);
        if mru == 0 { None } else { Some(mru) }
    }

    /// Returns the peer's advertised Node EID, if any.
    pub async fn peer_node_eid(&self) -> Option<String> {
        self.shared.peer_node_eid.read().await.clone()
    }

    /// Waits up to `timeout` for a `FRAME_HELLO` from the peer.
    /// Returns `true` if `FRAME_HELLO` was received, `false` on timeout or close.
    pub async fn await_hello(&self, timeout: Duration) -> bool {
        let hello_fut = self.shared.hello_notify.notified();
        let closed_fut = self.shared.closed_notify.notified();
        tokio::pin!(hello_fut);
        tokio::pin!(closed_fut);
        hello_fut.as_mut().enable();
        closed_fut.as_mut().enable();

        if self.shared.hello_received.load(Ordering::Acquire) {
            return true;
        }
        if self.shared.is_closed() {
            return false;
        }
        tokio::select! {
            _ = &mut hello_fut => true,
            _ = &mut closed_fut => self.shared.hello_received.load(Ordering::Acquire),
            _ = tokio::time::sleep(timeout) => self.shared.hello_received.load(Ordering::Acquire),
        }
    }

    /// Sends a `FRAME_HELLO` frame to the peer.
    pub async fn send_hello(
        &self,
        reply_req: bool,
        emit_flush_zero: bool,
    ) -> Result<(), SessionError> {
        let validated_eid = self
            .shared
            .config
            .local_node_eid
            .as_deref()
            .and_then(|eid| {
                if eid.len() > usize::from(u8::MAX) {
                    warn!(
                        len = eid.len(),
                        "Omitting local_node_eid from FRAME_HELLO: exceeds 255-byte CSCL limit"
                    );
                    None
                } else if eid.parse::<hardy_bpv7::eid::NodeId>().is_err() {
                    warn!(eid = %eid, "Omitting invalid local_node_eid from FRAME_HELLO");
                    None
                } else {
                    Some(eid.to_string())
                }
            });
        let frame = CsclFrame::Hello {
            version: CSCL_VERSION,
            reply_req,
            local_mru: self.shared.config.cscl.effective_local_mru(),
            node_eid: validated_eid,
        };
        let wire = encode_frame(&frame);
        if emit_flush_zero {
            let mut buf = Vec::with_capacity(1 + wire.len());
            buf.push(0x00);
            buf.extend_from_slice(&wire);
            self.write_raw(&buf).await
        } else {
            self.write_raw(&wire).await
        }
    }

    /// Sends a single serialized BPv7 bundle (or fragment) over the CSCL session.
    pub async fn send_bundle(&self, payload: Bytes) -> Result<(), SessionError> {
        if self.shared.is_closed() {
            return Err(SessionError::Closed);
        }
        if payload.is_empty() {
            return Err(SessionError::EmptyPayload);
        }

        let _send_guard = self.send_lock.lock().await;
        if self.shared.is_closed() {
            return Err(SessionError::Closed);
        }

        let local_max = self.shared.config.cscl.effective_max_tx_mru();
        let effective_mru = match self.peer_mru() {
            Some(peer) => local_max.min(peer),
            None => local_max,
        };
        if payload.len() > usize::from(effective_mru) {
            return Err(SessionError::PayloadTooLarge {
                len: payload.len(),
                mru: effective_mru,
            });
        }

        self.wait_backpressure().await?;

        {
            let mut guard = self.shared.last_data_activity.lock().await;
            *guard = Instant::now();
        }

        if !self.shared.config.cscl.ack_enabled {
            let wire = encode_frame(&CsclFrame::Data {
                ack_req: false,
                seq: 0,
                payload,
            });
            self.write_raw(&wire).await?;
            self.shared.tx_bundles.fetch_add(1, Ordering::Relaxed);
            return Ok(());
        }

        let seq = self.shared.next_seq();
        let wire = encode_frame(&CsclFrame::Data {
            ack_req: true,
            seq,
            payload,
        });

        let max_attempts = usize::from(self.shared.config.cscl.ack_max_retries).saturating_add(1);
        let rto = self.shared.config.cscl.ack_rto;

        for attempt in 0..max_attempts {
            if self.shared.is_closed() {
                return Err(SessionError::Closed);
            }
            if attempt > 0 {
                self.shared.retransmissions.fetch_add(1, Ordering::Relaxed);
                self.wait_backpressure().await?;
                debug!(seq, attempt, "Retransmitting CSCL FRAME_DATA");
            }

            let (ack_tx, ack_rx) = oneshot::channel();
            {
                let mut in_flight = self.shared.in_flight.lock().await;
                *in_flight = Some(InFlightAck { seq, tx: ack_tx });
            }

            if let Err(e) = self.write_raw(&wire).await {
                let mut in_flight = self.shared.in_flight.lock().await;
                *in_flight = None;
                return Err(e);
            }

            let wait_res = tokio::select! {
                res = tokio::time::timeout(rto, ack_rx) => {
                    match res {
                        Ok(Ok(())) => Ok(true),
                        Ok(Err(_)) => Err(SessionError::Closed),
                        Err(_) => Ok(false),
                    }
                }
                _ = self.shared.closed_notify.notified() => Err(SessionError::Closed),
            };

            match wait_res {
                Ok(true) => {
                    self.shared.tx_bundles.fetch_add(1, Ordering::Relaxed);
                    return Ok(());
                }
                Ok(false) => {
                    let mut in_flight = self.shared.in_flight.lock().await;
                    *in_flight = None;
                    continue;
                }
                Err(e) => {
                    let mut in_flight = self.shared.in_flight.lock().await;
                    *in_flight = None;
                    return Err(e);
                }
            }
        }

        Err(SessionError::AckTimeout { seq })
    }

    /// Returns a snapshot of session statistics.
    pub async fn stats(&self) -> CsclSessionStats {
        let decoder = *self.shared.decoder_stats.lock().await;
        CsclSessionStats {
            tx_bundles: self.shared.tx_bundles.load(Ordering::Relaxed),
            rx_bundles: self.shared.rx_bundles.load(Ordering::Relaxed),
            tx_acks: self.shared.tx_acks.load(Ordering::Relaxed),
            rx_acks: self.shared.rx_acks.load(Ordering::Relaxed),
            retransmissions: self.shared.retransmissions.load(Ordering::Relaxed),
            decoder,
        }
    }

    /// Closes the session and aborts background tasks.
    pub async fn close(&self) {
        if self.shared.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        self.shared.closed_notify.notify_waiters();
        {
            let mut in_flight = self.shared.in_flight.lock().await;
            *in_flight = None;
        }
        {
            let mut w = self.writer.lock().await;
            let _ = w.shutdown().await;
        }
        self.shared.handler.on_close().await;
        let current_task_id = tokio::task::try_id();
        if let Ok(mut guard) = self.tasks.lock() {
            for handle in guard.drain(..) {
                if current_task_id != Some(handle.id()) {
                    handle.abort();
                }
            }
        }
    }

    async fn wait_backpressure(&self) -> Result<(), SessionError> {
        loop {
            let closed_fut = self.shared.closed_notify.notified();
            tokio::pin!(closed_fut);
            closed_fut.as_mut().enable();
            if self.shared.is_closed() {
                return Err(SessionError::Closed);
            }
            let remaining = {
                let bp = self.shared.backpressure_until.lock().await;
                bp.and_then(|until| until.checked_duration_since(Instant::now()))
            };
            match remaining {
                Some(dur) if !dur.is_zero() => {
                    tokio::select! {
                        _ = tokio::time::sleep(dur) => {}
                        _ = &mut closed_fut => return Err(SessionError::Closed),
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    async fn write_raw(&self, bytes: &[u8]) -> Result<(), SessionError> {
        if self.shared.is_closed() {
            return Err(SessionError::Closed);
        }
        let mut w = self.writer.lock().await;
        if let Err(e) = w.write_all(bytes).await {
            drop(w);
            self.close().await;
            return Err(SessionError::Io(e));
        }
        if let Err(e) = w.flush().await {
            drop(w);
            self.close().await;
            return Err(SessionError::Io(e));
        }
        Ok(())
    }

    async fn run_read_loop<R: AsyncRead + Unpin>(
        self: Arc<Self>,
        mut reader: R,
        inbound_tx: mpsc::Sender<InboundWork>,
    ) {
        let mut decoder = CsclStreamDecoder::new(self.shared.config.cscl.effective_local_mru());
        let mut buf = [0u8; 4096];

        if self.shared.config.send_initial_hello
            && let Err(e) = self.send_hello(true, true).await
        {
            debug!("Failed to send initial CSCL FRAME_HELLO: {e}");
            self.close().await;
            return;
        }

        'read_loop: loop {
            let closed_fut = self.shared.closed_notify.notified();
            tokio::pin!(closed_fut);
            closed_fut.as_mut().enable();
            if self.shared.is_closed() {
                break 'read_loop;
            }

            let n = tokio::select! {
                res = reader.read(&mut buf) => match res {
                    Ok(0) => {
                        debug!("CSCL stream EOF");
                        break 'read_loop;
                    }
                    Ok(n) => n,
                    Err(e) => {
                        debug!("CSCL stream read error: {e}");
                        break 'read_loop;
                    }
                },
                _ = &mut closed_fut => break 'read_loop,
            };

            {
                let mut rx_act = self.shared.last_rx_activity.lock().await;
                *rx_act = Instant::now();
            }

            let frames = decoder.push_bytes(&buf[..n]);
            {
                let mut stats_guard = self.shared.decoder_stats.lock().await;
                *stats_guard = decoder.stats();
            }

            for frame in frames {
                if self.shared.is_closed() {
                    break 'read_loop;
                }
                if !self.handle_inbound_frame(frame, &inbound_tx).await {
                    break 'read_loop;
                }
            }
        }

        self.close().await;
    }

    async fn handle_inbound_frame(
        &self,
        frame: CsclFrame,
        inbound_tx: &mpsc::Sender<InboundWork>,
    ) -> bool {
        if !matches!(frame, CsclFrame::Pong { .. }) {
            self.shared.ping_retries.store(0, Ordering::Release);
            let mut pp = self.shared.ping_pending.lock().await;
            *pp = None;
        }

        match frame {
            CsclFrame::Hello {
                version: _,
                reply_req,
                local_mru,
                node_eid,
            } => {
                let is_initial = !self.shared.hello_received.swap(true, Ordering::AcqRel);
                if is_initial {
                    let mut da = self.shared.last_data_activity.lock().await;
                    *da = Instant::now();
                }
                let _ = inbound_tx.send(InboundWork::ResetDuplicateCache).await;
                if local_mru > 0 {
                    self.shared.peer_mru.store(local_mru, Ordering::Release);
                }
                if let Some(ref eid) = node_eid {
                    let mut guard = self.shared.peer_node_eid.write().await;
                    *guard = Some(eid.clone());
                }
                self.shared.hello_notify.notify_waiters();
                self.shared.handler.on_peer_hello(node_eid, local_mru).await;
                if reply_req {
                    let should_reply = {
                        let now = Instant::now();
                        let mut last = self.shared.last_hello_reply.lock().await;
                        match *last {
                            Some(prev) if now.duration_since(prev) < HELLO_REPLY_COOLDOWN => false,
                            _ => {
                                *last = Some(now);
                                true
                            }
                        }
                    };
                    if should_reply && let Err(e) = self.send_hello(false, false).await {
                        warn!("Failed to reply to CSCL FRAME_HELLO: {e}");
                        return false;
                    }
                }
            }
            CsclFrame::Data {
                ack_req,
                seq,
                payload,
            } => {
                {
                    let mut da = self.shared.last_data_activity.lock().await;
                    *da = Instant::now();
                }
                let pending = self
                    .shared
                    .pending_dispatches
                    .fetch_add(1, Ordering::AcqRel)
                    + 1;
                if pending >= BACKPRESSURE_HIGH_WATER as u64 {
                    self.maybe_send_backpressure().await;
                }
                if inbound_tx
                    .send(InboundWork::Data {
                        ack_req,
                        seq,
                        payload,
                    })
                    .await
                    .is_err()
                {
                    self.shared
                        .pending_dispatches
                        .fetch_sub(1, Ordering::AcqRel);
                    return false;
                }
            }
            CsclFrame::Ping { nonce } => {
                let wire = encode_frame(&CsclFrame::Pong { nonce });
                if let Err(e) = self.write_raw(&wire).await {
                    debug!("Failed to send CSCL FRAME_PONG: {e}");
                    return false;
                }
            }
            CsclFrame::Pong { nonce } => {
                let mut pp = self.shared.ping_pending.lock().await;
                if let Some((expected, _)) = *pp
                    && expected == nonce
                {
                    *pp = None;
                    self.shared.ping_retries.store(0, Ordering::Release);
                }
            }
            CsclFrame::Backpressure { pause_ms } => {
                let mut bp = self.shared.backpressure_until.lock().await;
                if pause_ms == 0 {
                    *bp = None;
                } else {
                    let until = Instant::now() + Duration::from_millis(u64::from(pause_ms));
                    *bp = Some(until);
                }
            }
            CsclFrame::Ack { seq } => {
                let mut in_flight = self.shared.in_flight.lock().await;
                if let Some(flight) = in_flight.as_ref()
                    && flight.seq == seq
                    && let Some(taken) = in_flight.take()
                {
                    self.shared.rx_acks.fetch_add(1, Ordering::Relaxed);
                    let _ = taken.tx.send(());
                }
            }
        }
        true
    }

    async fn maybe_send_backpressure(&self) {
        let pause_ms = self.shared.config.cscl.backpressure_pause_ms;
        if pause_ms == 0 {
            return;
        }
        let min_interval = Duration::from_millis(u64::from(pause_ms) / 2);
        let now = Instant::now();
        {
            let mut last = self.shared.last_backpressure_sent.lock().await;
            if let Some(prev) = *last
                && now.duration_since(prev) < min_interval
            {
                return;
            }
            *last = Some(now);
        }
        let wire = encode_frame(&CsclFrame::Backpressure { pause_ms });
        let _ = self.write_raw(&wire).await;
    }

    async fn run_dispatch_loop(self: Arc<Self>, mut rx: mpsc::Receiver<InboundWork>) {
        let mut last_acked_rx_seq: Option<u8> = None;

        while let Some(work) = rx.recv().await {
            if self.shared.is_closed() {
                break;
            }
            match work {
                InboundWork::ResetDuplicateCache => {
                    last_acked_rx_seq = None;
                }
                InboundWork::Data {
                    ack_req,
                    seq,
                    payload,
                } => {
                    if ack_req && last_acked_rx_seq == Some(seq) {
                        trace!(seq, "Duplicate CSCL FRAME_DATA; re-sending FRAME_ACK");
                        let wire = encode_frame(&CsclFrame::Ack { seq });
                        if self.write_raw(&wire).await.is_ok() {
                            self.shared.tx_acks.fetch_add(1, Ordering::Relaxed);
                        }
                        self.shared
                            .pending_dispatches
                            .fetch_sub(1, Ordering::AcqRel);
                        continue;
                    }

                    let accepted = self.shared.handler.on_bundle(payload).await;
                    self.shared
                        .pending_dispatches
                        .fetch_sub(1, Ordering::AcqRel);

                    if accepted {
                        self.shared.rx_bundles.fetch_add(1, Ordering::Relaxed);
                        if ack_req {
                            last_acked_rx_seq = Some(seq);
                            let wire = encode_frame(&CsclFrame::Ack { seq });
                            if self.write_raw(&wire).await.is_ok() {
                                self.shared.tx_acks.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    } else {
                        debug!(seq, "Inbound CSCL bundle refused; withholding FRAME_ACK");
                    }
                }
            }
        }
    }

    async fn run_timer_loop(self: Arc<Self>) {
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                _ = interval.tick() => {}
                _ = self.shared.closed_notify.notified() => break,
            }
            if self.shared.is_closed() {
                break;
            }
            let now = Instant::now();

            if let Some(keepalive_idle) = self.shared.config.cscl.keepalive_idle {
                let pending = *self.shared.ping_pending.lock().await;
                match pending {
                    Some((_, sent_at)) if now.duration_since(sent_at) >= keepalive_idle => {
                        let retries = self.shared.ping_retries.fetch_add(1, Ordering::AcqRel) + 1;
                        if retries > self.shared.config.cscl.keepalive_max_retries {
                            warn!("CSCL keepalive retries exhausted; closing session");
                            self.close().await;
                            break;
                        }
                        let nonce = self.shared.next_nonce();
                        {
                            let mut pp = self.shared.ping_pending.lock().await;
                            *pp = Some((nonce, now));
                        }
                        let wire = encode_frame(&CsclFrame::Ping { nonce });
                        if self.write_raw(&wire).await.is_err() {
                            break;
                        }
                    }
                    None => {
                        let last_rx = *self.shared.last_rx_activity.lock().await;
                        if now.duration_since(last_rx) >= keepalive_idle {
                            let nonce = self.shared.next_nonce();
                            {
                                let mut pp = self.shared.ping_pending.lock().await;
                                *pp = Some((nonce, now));
                            }
                            let wire = encode_frame(&CsclFrame::Ping { nonce });
                            if self.write_raw(&wire).await.is_err() {
                                break;
                            }
                        }
                    }
                    _ => {}
                }
            }

            if let Some(idle_close) = self.shared.config.session_idle_close {
                let last_data = *self.shared.last_data_activity.lock().await;
                let has_in_flight = self.shared.in_flight.lock().await.is_some();
                let pending = self.shared.pending_dispatches.load(Ordering::Acquire) > 0;
                if !has_in_flight && !pending && now.duration_since(last_data) >= idle_close {
                    debug!("CSCL session idle close timeout reached");
                    self.close().await;
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::Mutex as TokioMutex;

    struct RecordingHandler {
        received: TokioMutex<Vec<Bytes>>,
        hellos: TokioMutex<Vec<(Option<String>, u16)>>,
        accept: AtomicBool,
    }

    impl RecordingHandler {
        fn new(accept: bool) -> Arc<Self> {
            Arc::new(Self {
                received: TokioMutex::new(Vec::new()),
                hellos: TokioMutex::new(Vec::new()),
                accept: AtomicBool::new(accept),
            })
        }
    }

    impl CsclSessionHandler for RecordingHandler {
        fn on_bundle(&self, payload: Bytes) -> BoxFuture<'_, bool> {
            Box::pin(async move {
                if self.accept.load(Ordering::Acquire) {
                    self.received.lock().await.push(payload);
                    true
                } else {
                    false
                }
            })
        }

        fn on_peer_hello(&self, node_eid: Option<String>, peer_mru: u16) -> BoxFuture<'_, ()> {
            Box::pin(async move {
                self.hellos.lock().await.push((node_eid, peer_mru));
            })
        }
    }

    #[tokio::test]
    async fn test_two_peer_hello_and_bidirectional_bundle_exchange() {
        let (a_stream, b_stream) = tokio::io::duplex(64 * 1024);
        let h_a = RecordingHandler::new(true);
        let h_b = RecordingHandler::new(true);

        let cfg_a = CsclSessionConfig {
            cscl: CsclConfig {
                local_mru: 16384,
                ack_rto: Duration::from_secs(2),
                keepalive_idle: None,
                ..Default::default()
            },
            local_node_eid: Some("dtn://node-a/".to_string()),
            session_idle_close: None,
            send_initial_hello: true,
        };
        let cfg_b = CsclSessionConfig {
            cscl: CsclConfig {
                local_mru: 8192,
                ack_rto: Duration::from_secs(2),
                keepalive_idle: None,
                ..Default::default()
            },
            local_node_eid: Some("dtn://node-b/".to_string()),
            session_idle_close: None,
            send_initial_hello: true,
        };

        let sess_a = CsclSession::start(
            a_stream,
            cfg_a,
            Arc::clone(&h_a) as Arc<dyn CsclSessionHandler>,
        );
        let sess_b = CsclSession::start(
            b_stream,
            cfg_b,
            Arc::clone(&h_b) as Arc<dyn CsclSessionHandler>,
        );

        assert!(sess_a.await_hello(Duration::from_secs(2)).await);
        assert!(sess_b.await_hello(Duration::from_secs(2)).await);
        assert_eq!(sess_a.peer_mru(), Some(8192));
        assert_eq!(sess_b.peer_mru(), Some(16384));
        assert_eq!(
            sess_a.peer_node_eid().await.as_deref(),
            Some("dtn://node-b/")
        );
        assert_eq!(
            sess_b.peer_node_eid().await.as_deref(),
            Some("dtn://node-a/")
        );

        let payload_ab = Bytes::from_static(b"hello from A to B with \x00 zero");
        let payload_ba = Bytes::from_static(b"hello from B to A");

        sess_a
            .send_bundle(payload_ab.clone())
            .await
            .expect("A->B send should succeed");
        sess_b
            .send_bundle(payload_ba.clone())
            .await
            .expect("B->A send should succeed");

        assert_eq!(h_b.received.lock().await.as_slice(), &[payload_ab]);
        assert_eq!(h_a.received.lock().await.as_slice(), &[payload_ba]);

        sess_a.close().await;
        sess_b.close().await;
    }

    #[tokio::test]
    async fn test_payload_exceeding_peer_mru_is_rejected() {
        let (a_stream, b_stream) = tokio::io::duplex(64 * 1024);
        let h_a = RecordingHandler::new(true);
        let h_b = RecordingHandler::new(true);

        let cfg_a = CsclSessionConfig {
            cscl: CsclConfig {
                local_mru: 2048,
                keepalive_idle: None,
                ..Default::default()
            },
            ..Default::default()
        };
        let cfg_b = CsclSessionConfig {
            cscl: CsclConfig {
                local_mru: 128,
                keepalive_idle: None,
                ..Default::default()
            },
            ..Default::default()
        };

        let sess_a = CsclSession::start(a_stream, cfg_a, h_a);
        let sess_b = CsclSession::start(b_stream, cfg_b, h_b);

        assert!(sess_a.await_hello(Duration::from_secs(2)).await);
        let err = sess_a
            .send_bundle(Bytes::from(vec![0xAB; 200]))
            .await
            .expect_err("payload > peer MRU should fail");
        assert!(matches!(
            err,
            SessionError::PayloadTooLarge { len: 200, mru: 128 }
        ));

        sess_a.close().await;
        sess_b.close().await;
    }

    #[tokio::test]
    async fn test_ack_retransmission_and_timeout_when_refused() {
        let (a_stream, b_stream) = tokio::io::duplex(64 * 1024);
        let h_a = RecordingHandler::new(true);
        let h_b = RecordingHandler::new(false);

        let cfg_a = CsclSessionConfig {
            cscl: CsclConfig {
                local_mru: 1024,
                ack_enabled: true,
                ack_rto: Duration::from_millis(80),
                ack_max_retries: 2,
                keepalive_idle: None,
                ..Default::default()
            },
            ..Default::default()
        };
        let cfg_b = CsclSessionConfig {
            cscl: CsclConfig {
                local_mru: 1024,
                keepalive_idle: None,
                ..Default::default()
            },
            ..Default::default()
        };

        let sess_a = CsclSession::start(a_stream, cfg_a, h_a);
        let sess_b = CsclSession::start(
            b_stream,
            cfg_b,
            Arc::clone(&h_b) as Arc<dyn CsclSessionHandler>,
        );
        assert!(sess_a.await_hello(Duration::from_secs(2)).await);

        let err = sess_a
            .send_bundle(Bytes::from_static(b"refused"))
            .await
            .expect_err("should time out when peer withholds ACK");
        assert!(matches!(err, SessionError::AckTimeout { .. }));
        assert_eq!(sess_a.stats().await.retransmissions, 2);

        sess_a.close().await;
        sess_b.close().await;
    }

    #[tokio::test]
    async fn test_ping_pong_and_keepalive_exhaustion() {
        let (a_stream, b_stream) = tokio::io::duplex(64 * 1024);
        let h_a = RecordingHandler::new(true);
        let sess_a = CsclSession::start(
            a_stream,
            CsclSessionConfig {
                cscl: CsclConfig {
                    keepalive_idle: Some(Duration::from_millis(60)),
                    keepalive_max_retries: 1,
                    ..Default::default()
                },
                send_initial_hello: false,
                ..Default::default()
            },
            h_a,
        );

        // Read FRAME_PING from a_stream and reply with FRAME_PONG, then go silent to trigger exhaustion.
        let (mut b_read, mut b_write) = tokio::io::split(b_stream);
        let mut decoder = CsclStreamDecoder::new(2048);
        let mut buf = [0u8; 512];
        let mut got_ping = false;
        for _ in 0..10 {
            let n = tokio::time::timeout(Duration::from_millis(1500), b_read.read(&mut buf))
                .await
                .expect("should read ping")
                .expect("read ok");
            for frame in decoder.push_bytes(&buf[..n]) {
                if let CsclFrame::Ping { nonce } = frame {
                    let pong = encode_frame(&CsclFrame::Pong { nonce });
                    b_write.write_all(&pong).await.expect("write pong");
                    got_ping = true;
                    break;
                }
            }
            if got_ping {
                break;
            }
        }
        assert!(got_ping, "expected FRAME_PING from keepalive");
        assert!(sess_a.is_active());

        // Wait for keepalive_idle * (1 + max_retries) + timer ticks without replying -> session closes.
        tokio::time::sleep(Duration::from_millis(3500)).await;
        assert!(!sess_a.is_active());
    }

    #[tokio::test]
    async fn test_duplicate_data_suppression_and_hello_cache_reset() {
        let (a_stream, b_stream) = tokio::io::duplex(64 * 1024);
        let h_a = RecordingHandler::new(true);
        let sess_a = CsclSession::start(
            a_stream,
            CsclSessionConfig {
                cscl: CsclConfig {
                    keepalive_idle: None,
                    ..Default::default()
                },
                send_initial_hello: false,
                ..Default::default()
            },
            Arc::clone(&h_a) as Arc<dyn CsclSessionHandler>,
        );

        let (mut b_read, mut b_write) = tokio::io::split(b_stream);
        let payload = Bytes::from_static(b"dup-test");
        let frame = encode_frame(&CsclFrame::Data {
            ack_req: true,
            seq: 7,
            payload: payload.clone(),
        });

        // Send seq=7 twice -> delivered once, ACKed twice.
        b_write.write_all(&frame).await.expect("write 1");
        b_write.write_all(&frame).await.expect("write 2");

        let mut decoder = CsclStreamDecoder::new(2048);
        let mut acks = 0usize;
        let mut buf = [0u8; 512];
        let deadline = Instant::now() + Duration::from_secs(2);
        while acks < 2 && Instant::now() < deadline {
            if let Ok(Ok(n)) =
                tokio::time::timeout(Duration::from_millis(300), b_read.read(&mut buf)).await
                && n > 0
            {
                for f in decoder.push_bytes(&buf[..n]) {
                    if matches!(f, CsclFrame::Ack { seq: 7 }) {
                        acks += 1;
                    }
                }
            }
        }
        assert_eq!(acks, 2);
        assert_eq!(h_a.received.lock().await.len(), 1);

        // Send FRAME_HELLO to reset duplicate cache, then re-send seq=7 -> delivered again.
        let hello = encode_frame(&CsclFrame::Hello {
            version: CSCL_VERSION,
            reply_req: false,
            local_mru: 2048,
            node_eid: None,
        });
        b_write.write_all(&hello).await.expect("write hello");
        b_write.write_all(&frame).await.expect("write 3");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(h_a.received.lock().await.len(), 2);

        sess_a.close().await;
    }

    #[tokio::test]
    async fn test_backpressure_unacked_idle_close_and_errors() {
        let (a_stream, b_stream) = tokio::io::duplex(64 * 1024);
        let h_a = RecordingHandler::new(true);
        let h_b = RecordingHandler::new(true);

        let sess_a = CsclSession::start(
            a_stream,
            CsclSessionConfig {
                cscl: CsclConfig {
                    ack_enabled: false,
                    keepalive_idle: None,
                    ..Default::default()
                },
                session_idle_close: Some(Duration::from_millis(200)),
                send_initial_hello: true,
                ..Default::default()
            },
            h_a,
        );
        let sess_b = CsclSession::start(
            b_stream,
            CsclSessionConfig {
                cscl: CsclConfig {
                    keepalive_idle: None,
                    ..Default::default()
                },
                send_initial_hello: true,
                ..Default::default()
            },
            Arc::clone(&h_b) as Arc<dyn CsclSessionHandler>,
        );

        assert!(sess_a.await_hello(Duration::from_secs(2)).await);
        assert!(matches!(
            sess_a.send_bundle(Bytes::new()).await,
            Err(SessionError::EmptyPayload)
        ));
        sess_a
            .send_bundle(Bytes::from_static(b"fire-and-forget"))
            .await
            .expect("unacked send should succeed");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            h_b.received.lock().await.as_slice(),
            &[Bytes::from_static(b"fire-and-forget")]
        );

        // Wait for session_idle_close + 1s timer tick.
        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert!(!sess_a.is_active());
        assert!(matches!(
            sess_a.send_bundle(Bytes::from_static(b"after-close")).await,
            Err(SessionError::Closed)
        ));

        sess_b.close().await;
    }

    #[tokio::test]
    async fn test_backpressure_pause_and_hello_cooldown_and_invalid_eid() {
        let (a_stream, b_stream) = tokio::io::duplex(64 * 1024);
        let h_a = RecordingHandler::new(true);

        let sess_a = CsclSession::start(
            a_stream,
            CsclSessionConfig {
                cscl: CsclConfig {
                    ack_enabled: false,
                    keepalive_idle: None,
                    ..Default::default()
                },
                local_node_eid: Some("not a valid eid".to_string()),
                send_initial_hello: true,
                ..Default::default()
            },
            h_a,
        );

        let (mut b_read, mut b_write) = tokio::io::split(b_stream);
        let mut decoder = CsclStreamDecoder::new(2048);
        let mut buf = [0u8; 512];

        // Initial HELLO should omit the invalid local_node_eid.
        let n = tokio::time::timeout(Duration::from_secs(1), b_read.read(&mut buf))
            .await
            .expect("read hello")
            .expect("read ok");
        let frames = decoder.push_bytes(&buf[..n]);
        assert!(matches!(
            frames.as_slice(),
            [CsclFrame::Hello { node_eid: None, .. }]
        ));

        // Send two rapid FRAME_HELLO(reply_req=true) frames -> only 1 reply due to cooldown.
        let hello_req = encode_frame(&CsclFrame::Hello {
            version: CSCL_VERSION,
            reply_req: true,
            local_mru: 2048,
            node_eid: Some("dtn://peer/".to_string()),
        });
        b_write.write_all(&hello_req).await.expect("write hello 1");
        tokio::time::sleep(Duration::from_millis(40)).await;
        b_write.write_all(&hello_req).await.expect("write hello 2");
        tokio::time::sleep(Duration::from_millis(80)).await;

        let mut hello_replies = 0usize;
        while let Ok(Ok(n)) =
            tokio::time::timeout(Duration::from_millis(60), b_read.read(&mut buf)).await
            && n > 0
        {
            for f in decoder.push_bytes(&buf[..n]) {
                if matches!(
                    f,
                    CsclFrame::Hello {
                        reply_req: false,
                        ..
                    }
                ) {
                    hello_replies += 1;
                }
            }
        }
        assert_eq!(hello_replies, 1);

        // Send FRAME_BACKPRESSURE(pause_ms = 200) -> outbound send_bundle waits >= 150ms.
        let bp = encode_frame(&CsclFrame::Backpressure { pause_ms: 200 });
        b_write.write_all(&bp).await.expect("write backpressure");
        tokio::time::sleep(Duration::from_millis(40)).await;
        let t0 = Instant::now();
        sess_a
            .send_bundle(Bytes::from_static(b"after-bp"))
            .await
            .expect("send after backpressure");
        assert!(t0.elapsed() >= Duration::from_millis(120));

        sess_a.close().await;
    }
}
