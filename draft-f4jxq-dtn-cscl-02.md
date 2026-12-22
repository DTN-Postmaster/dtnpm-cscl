Network Working Group                                              F4JXQ 
Internet-Draft                                           Independent/DTN
Intended status: Experimental                           25 November 2026
Expires: 29 May 2027


     COBS-Framed Stream Convergence Layer (CSCL) for Bundle Protocol v7
                       draft-f4jxq-dtn-cscl-02

Abstract

   This document specifies the COBS-Framed Stream Convergence Layer
   (CSCL), a lightweight, deterministic framing and link-control
   protocol designed to transport Bundle Protocol Version 7 (BPv7)
   bundles over reliable, bidirectional byte-stream transports such as
   Bluetooth RFCOMM/SPP sockets, VARA/Mercury ARQ data ports, and
   hardware-flow-controlled UART links.

   CSCL uses Consistent Overhead Byte Stuffing (COBS) for self-
   synchronizing frame delineation, a 16-bit Cyclic Redundancy Check
   (CRC-16) for bus integrity, and minimal out-of-band control frames
   for peer identity/MRU advertisement, liveness detection, backpressure
   flow control, and optional bundle-level acknowledgment.  To avoid
   transport-layer reassembly state on constrained nodes, CSCL relies
   on native BPv7 proactive fragmentation (RFC 9171) driven by the
   advertised peer Maximum Receive Unit (MRU).

Status of This Memo

   This Internet-Draft is submitted in full conformance with the
   provisions of BCP 78 and BCP 79.

   Internet-Drafts are working documents of the Internet Engineering
   Task Force (IETF).  Note that other groups may also distribute
   working documents as Internet-Drafts.

   Internet-Drafts are draft documents valid for a maximum of six months
   and may be updated, replaced, or obsoleted by other documents at any
   time.  It is inappropriate to use Internet-Drafts as reference
   material or to cite them other than as "work in progress."

Copyright Notice

   Copyright (c) 2026 IETF Trust and the persons identified as the
   document authors.  All rights reserved.

Table of Contents

   1.  Introduction  . . . . . . . . . . . . . . . . . . . . . . . .   2
     1.1.  Terminology and Conventions . . . . . . . . . . . . . . .   2
     1.2.  Scope and Applicability . . . . . . . . . . . . . . . . .   3
   2.  Architectural Overview  . . . . . . . . . . . . . . . . . . .   3
   3.  Wire Framing and Encapsulation  . . . . . . . . . . . . . . .   4
     3.1.  Unencoded Frame Structure . . . . . . . . . . . . . . . .   4
     3.2.  COBS Encoding and Delimitation  . . . . . . . . . . . . .   4
     3.3.  Integrity Verification (CRC-16/CCITT-FALSE) . . . . . . .   5
   4.  Frame Types and Formats . . . . . . . . . . . . . . . . . . .   6
     4.1.  FRAME_DATA (0x01) . . . . . . . . . . . . . . . . . . . .   6
     4.2.  FRAME_PING (0x02) . . . . . . . . . . . . . . . . . . . .   7
     4.3.  FRAME_PONG (0x03) . . . . . . . . . . . . . . . . . . . .   7
     4.4.  FRAME_BACKPRESSURE (0x04) . . . . . . . . . . . . . . . .   7
     4.5.  FRAME_ACK (0x05)  . . . . . . . . . . . . . . . . . . . .   8
     4.6.  FRAME_HELLO (0x06)  . . . . . . . . . . . . . . . . . . .   8
   5.  Protocol Procedures . . . . . . . . . . . . . . . . . . . . .   9
     5.1.  Connection Establishment, Discovery, and Resync . . . . .   9
     5.2.  Interaction with BPv7 Fragmentation (RFC 9171)  . . . . .  10
     5.3.  Bundle Transmission and Acknowledgment  . . . . . . . . .  10
     5.4.  Liveness Detection (Keepalive)  . . . . . . . . . . . . .  11
     5.5.  Flow Control (Backpressure) . . . . . . . . . . . . . . .  12
     5.6.  Unknown Frame Types . . . . . . . . . . . . . . . . . . .  12
   6.  Security Considerations . . . . . . . . . . . . . . . . . .  12
   7.  IANA Considerations . . . . . . . . . . . . . . . . . . . .  13
   8.  References  . . . . . . . . . . . . . . . . . . . . . . . .  13
     8.1.  Normative References  . . . . . . . . . . . . . . . . . .  13
     8.2.  Informative References  . . . . . . . . . . . . . . . .  13
   Author's Address  . . . . . . . . . . . . . . . . . . . . . . . .  14

1.  Introduction

   Bundle Protocol Version 7 (BPv7) [RFC9171] requires Convergence Layer
   Adapters (CLAs) to transmit and receive serialized bundles over
   underlying transport protocols.  While TCPCLv4 [RFC9174] provides
   comprehensive session management over TCP/IP, it introduces
   substantial state-machine complexity and framing overhead unsuitable
   for constrained embedded systems (e.g., microcontrollers) or low-
   bandwidth HF radio modems.

   Conversely, naive length-prefixed framing ([Length][Bundle]) over
   serial or stream interfaces suffers from catastrophic framing
   desynchronization upon a single dropped byte, silent half-open link
   failures, and lack of receiver backpressure.

   This specification defines CSCL, a stateless-framing Convergence Layer
   providing bounded memory overhead, deterministic synchronization,
   peer Endpoint ID (EID) and Maximum Receive Unit (MRU) advertisement,
   and essential link control over reliable bidirectional byte streams.

1.1.  Terminology and Conventions

   The key words "MUST", "MUST NOT", "REQUIRED", "SHALL", "SHALL NOT",
   "SHOULD", "SHOULD NOT", "RECOMMENDED", "NOT RECOMMENDED", "MAY", and
   "OPTIONAL" in this document are to be interpreted as described in
   BCP 14 [RFC2119] [RFC8174] when, and only when, they appear in all
   capitals, as shown here.

   *  Stream Transport: An underlying bidirectional, ordered byte-stream
      channel (e.g., Bluetooth RFCOMM, TCP data port of a VARA/Mercury
      ARQ modem, or UART).

   *  CLA Payload: The upper-layer data unit configured for the CLA
      instance, typically a CBOR-encoded BPv7 bundle or bundle fragment
      [RFC9171].

   *  MRU (Maximum Receive Unit): The maximum unencoded payload size (in
      octets) that a receiving CSCL endpoint can buffer and accept in a
      single FRAME_DATA frame.

1.2.  Scope and Applicability

   CSCL assumes that the underlying stream transport provides best-effort
   or ARQ-assisted ordered byte delivery.  CSCL intentionally does NOT
   perform transport-level packet segmentation/reassembly, multi-stream
   multiplexing, or cryptographic negotiation:

   *  Large bundle handling and head-of-line blocking mitigation over
      slow links MUST be delegated to native BPv7 proactive
      fragmentation ([RFC9171], Section 5.8) above the CLA, parameterized
      by the peer MRU advertised via FRAME_HELLO.

   *  Confidentiality and peer authentication, if required, MUST be
      provided by the underlying link layer (e.g., Bluetooth encryption,
      modem COMSEC) or Bundle Protocol Security (BPSec) [RFC9172].

2.  Architectural Overview

   CSCL operates directly above a bidirectional byte stream:

      +-------------------------------------------------------+
      |   Bundle Protocol Agent (BPv7 + RFC 9171 Fragmenter)  |
      +-------------------------------------------------------+
                                  |  (Bundles <= Peer MRU)
      +-------------------------------------------------------+
      |   CSCL (Data, Hello, Ping/Pong, Backpressure, ACK)    |
      +-------------------------------------------------------+
                                  |
      +-------------------------------------------------------+
      |          COBS Framing (0x00 Delimited Stream)         |
      +-------------------------------------------------------+
                                  |
      +-------------------------------------------------------+
      |   Stream Transport (BT SPP / VARA-Mercury TCP / UART) |
      +-------------------------------------------------------+

   CSCL is fully symmetric: both peers execute identical framing,
   parsing, and control procedures.  No client/server role negotiation is
   required at the CSCL layer.

3.  Wire Framing and Encapsulation

3.1.  Unencoded Frame Structure

   Prior to COBS encoding, every CSCL frame MUST conform to the
   following contiguous byte layout:

       0                   1                   2                   3
       0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
      +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
      |  Frame Type   |             Frame Body (Variable)             |
      +-+-+-+-+-+-+-+-+                                               +
      |                              ...                              |
      +                               +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
      |                               |       CRC-16 (Big-Endian)     |
      +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+

   Frame Type (1 octet):
      Identifies the structure and semantics of the Frame Body.  Values
      are defined in Section 4.  The value 0x00 is strictly forbidden.

   Frame Body (0 to N octets):
      Type-specific control fields and/or CLA Payload.

   CRC-16 (2 octets):
      A 16-bit Cyclic Redundancy Check computed over the Frame Type and
      Frame Body octets, transmitted in network byte order (big-endian).

3.2.  COBS Encoding and Delimitation

   The entire Unencoded Frame (Frame Type + Frame Body + CRC-16) MUST be
   encoded using Consistent Overhead Byte Stuffing (COBS) [COBS] to
   eliminate all occurrences of the zero octet (0x00).

   On the wire, each COBS-encoded frame MUST be terminated by a single
   Frame Delimiter octet of value 0x00:

      +-----------------------------------+-----------+
      |      COBS-Encoded Frame Data      |   0x00    |
      +-----------------------------------+-----------+

   Implementations MAY emit a leading 0x00 octet prior to the first
   frame upon stream initialization to flush stale buffer state at the
   receiver.

   Empty frames (a 0x00 delimiter immediately following another 0x00
   delimiter, yielding 0 decoded octets) MUST be silently discarded by
   the receiver without error.

   For an Unencoded Frame of length L octets, the maximum wire size
   including the trailing delimiter is L + ceil(L / 254) + 1 octets.
   To ensure that a maximum-length FRAME_HELLO (up to 263 unencoded
   octets: 1-octet Type + 5-octet header + 255-octet Node EID URI +
   2-octet CRC-16) can always be received even when Local MRU is
   configured below 260 octets, the receiver's unencoded reception
   buffer MUST be sized to at least max(Local_MRU + 4, 263) octets
   (with a corresponding COBS-encoded buffer bound).  If an incoming
   encoded stream exceeds the local encoded buffer bound before a 0x00
   delimiter is observed, the receiver MUST discard incoming octets
   until the next 0x00 delimiter is encountered.

3.3.  Integrity Verification (CRC-16/CCITT-FALSE)

   All CSCL frames MUST include a 16-bit CRC calculated using the
   CRC-16/CCITT-FALSE algorithm with the following parameters:

   *  Polynomial: 0x1021 (x^16 + x^12 + x^5 + 1)
   *  Initial Value: 0xFFFF
   *  Reflect Input: False
   *  Reflect Output: False
   *  XOR Output: 0x0000
   *  Check Value (ASCII "123456789"): 0x29B1

   Upon receiving a 0x00 delimiter, the receiver MUST COBS-decode the
   accumulated frame.  If the decoded length is less than 3 octets (1
   octet Frame Type + 2 octets CRC-16), or if COBS decoding fails due to
   a premature 0x00, or if the computed CRC-16 does not match the
   trailing 2 octets, the receiver MUST silently discard the entire frame
   and reset its reception buffer for the next frame.

   Integrity Scaling Note: CRC-16/CCITT-FALSE provides a Hamming Distance
   of 4 for frame lengths up to 4095 octets (32767 bits).  When a link
   is configured with an MRU exceeding 4096 octets, upper-layer BPv7
   bundles SHOULD include a native Primary Block CRC (CRC-16 or CRC-32,
   [RFC9171], Section 4.2.1) to maintain strong end-to-end error
   detection across large payloads.

4.  Frame Types and Formats

   The following Frame Type values are defined:

      +-------+--------------------+---------------------------------+
      | Value | Name               | Purpose                         |
      +-------+--------------------+---------------------------------+
      | 0x00  | RESERVED           | Forbidden (framing delimiter)   |
      | 0x01  | FRAME_DATA         | Transport a CLA Payload         |
      | 0x02  | FRAME_PING         | Link liveness echo request      |
      | 0x03  | FRAME_PONG         | Link liveness echo response     |
      | 0x04  | FRAME_BACKPRESSURE | Receiver congestion pause       |
      | 0x05  | FRAME_ACK          | Bundle persistence/receipt ACK  |
      | 0x06  | FRAME_HELLO        | Peer EID and MRU advertisement  |
      +-------+--------------------+---------------------------------+

4.1.  FRAME_DATA (0x01)

   Carries a single serialized CLA Payload (e.g., a BPv7 bundle or
   fragment).

       0                   1                   2                   3
       0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
      +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
      |  Type = 0x01  |  Flags/Seq    |          CLA Payload          |
      +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+                               +
      |                              ...                              |
      +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+

   Flags/Seq (1 octet):
      Bit 7 (MSB, 0x80): ACK_REQ flag.  If set to 1, the sender requests
      that the receiver emit a FRAME_ACK upon durable acceptance of the
      payload.  If set to 0, no FRAME_ACK is expected.

      Bits 6..0 (0x7F): Sequence Number (0 to 127), incremented modulo
      128 for each newly transmitted FRAME_DATA when ACK_REQ is 1.
      MUST be set to 0 when ACK_REQ is 0.  Upon node startup or session
      re-initialization, the initial outbound Sequence Number SHOULD be
      initialized to a pseudo-random value (0..127) rather than a fixed
      constant to prevent sequence number collisions across peer
      reboots.

   CLA Payload (1 or more octets):
      The raw serialized upper-layer PDU.  The length of the CLA Payload
      MUST NOT exceed the peer's advertised MRU (if known) or the
      configured link MRU.  A receiver MUST silently discard any
      FRAME_DATA frame with a 0-octet payload or a payload exceeding its
      configured Local MRU.

4.2.  FRAME_PING (0x02)

   Used to verify active link liveness and measure round-trip time.

       0                   1                   2                   3
       0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
      +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
      |  Type = 0x02  |            Opaque Nonce (16-bit)              |
      +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+

   Opaque Nonce (2 octets):
      An arbitrary 16-bit value chosen by the sender.  The Frame Body
      MUST be exactly 2 octets; frames of any other body length MUST be
      silently discarded.

4.3.  FRAME_PONG (0x03)

   Sent in immediate response to a valid FRAME_PING.

       0                   1                   2                   3
       0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
      +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
      |  Type = 0x03  |            Echoed Nonce (16-bit)              |
      +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+

   Echoed Nonce (2 octets):
      MUST contain the exact 2 octets received in the corresponding
      FRAME_PING.  The Frame Body MUST be exactly 2 octets; frames of
      any other body length MUST be silently discarded.

4.4.  FRAME_BACKPRESSURE (0x04)

   Instructs the peer to temporarily pause transmission of FRAME_DATA
   frames due to local buffer exhaustion or modem queue saturation.

       0                   1                   2                   3
       0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
      +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
      |  Type = 0x04  |          Pause Duration (ms, uint16)          |
      +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+

   Pause Duration (2 octets):
      Unsigned 16-bit integer in big-endian byte order specifying the
      requested hold-off time in milliseconds (1 to 65535).  A value of
      0x0000 explicitly cancels an active pause and allows immediate
      resumption.  The Frame Body MUST be exactly 2 octets; frames of
      any other body length MUST be silently discarded.

4.5.  FRAME_ACK (0x05)

   Confirms that a FRAME_DATA frame with ACK_REQ=1 has been successfully
   parsed and accepted by the local Bundle Protocol Agent.

       0                   1
       0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5
      +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
      |  Type = 0x05  |  Acked Seq    |
      +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+

   Acked Seq (1 octet):
      Bit 7 (MSB): MUST be set to 0.
      Bits 6..0: The 7-bit Sequence Number from the acknowledged
      FRAME_DATA frame.

      The Frame Body MUST be exactly 1 octet with Bit 7 equal to 0;
      frames of any other body length or with Bit 7 set MUST be
      silently discarded.

4.6.  FRAME_HELLO (0x06)

   Advertises the local CSCL protocol version, local Maximum Receive
   Unit (MRU), and local Bundle Protocol Node Endpoint ID (EID) URI to
   the connected peer.

       0                   1                   2                   3
       0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
      +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
      |  Type = 0x06  |    Version    |    Flags      |  EID Length   |
      +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
      |          Local MRU (uint16)   |       Node EID URI (UTF-8)    |
      +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+                               +
      |                              ...                              |
      +-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+

   Version (1 octet):
      CSCL protocol version.  MUST be set to 0x01 for this specification.

   Flags (1 octet):
      Bit 7 (MSB, 0x80): REPLY_REQ flag.  If set to 1, the sender
      requests that the peer respond with its own FRAME_HELLO (with
      REPLY_REQ = 0) if it has not already transmitted one on this
      session.

      Bits 6..0: Reserved.  MUST be set to 0 on transmission and ignored
      on reception.

   EID Length (1 octet):
      Length in octets of the Node EID URI field (0 to 255).  A value of
      0 indicates that the node EID is omitted (e.g., statically
      configured out-of-band).

   Local MRU (2 octets):
      Unsigned 16-bit integer in big-endian byte order indicating the
      maximum CLA Payload length (in octets, excluding CSCL headers and
      CRC-16) that this node can accept in a single FRAME_DATA frame.
      Recommended defaults: 2048 for HF ARQ links, 16384 for Bluetooth
      SPP, 4096 for memory-constrained microcontrollers.  A value of
      0x0000 indicates that the default configured MRU applies.

   Node EID URI (0 to 255 octets):
      UTF-8 encoded Endpoint ID URI of the local Bundle Protocol Agent
      (e.g., "ipn:42.0" or "dtn://esp32-relay/"), NOT null-terminated.

   Validation: The Frame Body MUST be at least 5 octets, Version MUST be
   0x01, and the Frame Body length MUST equal 5 + EID Length.  If EID
   Length > 0, Node EID URI MUST be valid UTF-8 and a syntactically
   valid BPv7 Endpoint ID URI.  Any FRAME_HELLO violating these rules or
   carrying an unsupported Version MUST be silently discarded without
   closing the stream or clearing existing session state.

5.  Protocol Procedures

5.1.  Connection Establishment, Discovery, and Resync

   CSCL is non-blocking at startup: a node MAY transmit FRAME_DATA
   immediately upon link establishment without waiting for a handshake
   (critical for high-latency half-duplex HF links).

   However, upon stream transport establishment (e.g., Bluetooth RFCOMM
   socket open or VARA/Mercury session connect):

   1.  The initiating peer SHOULD transmit a single 0x00 delimiter
       octet followed by a FRAME_HELLO with REPLY_REQ = 1.
   2.  Upon receiving a FRAME_HELLO:
       *  The receiver MUST invalidate/clear any cached duplicate-
          detection Sequence Number state associated with that peer
          session (preventing false duplicate drops after a peer
          reboot).
       *  The receiver updates its link state with the peer's Node EID
          (if EID Length > 0) and Peer MRU (if Local MRU > 0), notifying
          the local BPA that a neighbor link to that EID is active.
       *  If REPLY_REQ = 1 and the receiver has not already transmitted a
          FRAME_HELLO on this session (or, on sessionless transports
          such as raw UART, within a local cooldown window of e.g. 10
          seconds), it MUST emit its own FRAME_HELLO with REPLY_REQ = 0.
   3.  Backward Compatibility: If a legacy peer does not implement
       FRAME_HELLO (0x06), it will silently discard the frame per
       Section 5.6.  The sender falls back to its statically configured
       default MRU and routing table without disrupting the session.

   4.  Graceful Link Teardown (Deferred Drain): When a node initiates a
       graceful teardown of the underlying stream transport (e.g., an
       ARQ modem performing a deferred TX queue drain before closing),
       the CSCL endpoint MUST stop initiating new outbound FRAME_DATA
       transfers, but SHOULD continue receiving and processing inbound
       FRAME_DATA frames (including emitting FRAME_ACK) as well as
       inbound FRAME_ACK frames for already in-flight transfers until
       the underlying transport confirms disconnection or a teardown
       timeout expires.

5.2.  Interaction with BPv7 Fragmentation (RFC 9171)

   Because CSCL frames are atomic and non-fragmented at the wire layer,
   transmitting large bundles over slow links (such as HF ARQ) can cause
   head-of-line blocking and full-bundle retransmission upon link drop.

   To prevent this, the CLA and BPA MUST enforce the following rules:

   1.  Effective Link MTU Calculation: For an active CSCL link, the
       effective maximum bundle size M_eff is determined as:
       M_eff = min(Local_Configured_Max_TX, Peer_Advertised_MRU)

   2.  Proactive Fragmentation: Whenever the BPA routes an outbound
       bundle of serialized size S > M_eff to a CSCL instance:
       *  If the bundle's "Bundle must not be fragmented" flag
          ([RFC9171], Section 4.2.3) is 0, the BPA MUST proactively
          fragment the bundle into N autonomous BPv7 fragment bundles
          ([RFC9171], Section 5.8), each having a serialized CBOR size
          <= M_eff.
       *  Each fragment is then enqueued and transmitted independently
          as a standard FRAME_DATA frame.
       *  If the bundle's "Bundle must not be fragmented" flag is 1 and
          S > M_eff, the CLA MUST reject the transmission back to the
          BPA (which may hold the bundle for a higher-MRU CLA such as
          TCPCLv4 or Bluetooth).

   3.  Persistence and Multi-Path Recovery: Because each fragment is a
       valid, self-contained BPv7 bundle acknowledged individually via
       FRAME_ACK, an interrupted transfer over HF or Bluetooth resumes
       naturally at the next contact from the first unacknowledged
       fragment, or across an alternate CLA, without maintaining
       reassembly state inside CSCL.

5.3.  Bundle Transmission and Acknowledgment

   CSCL supports two reliability modes per outbound bundle:

   *  Unacknowledged Mode (ACK_REQ = 0): Suitable for best-effort
      traffic or when higher-layer Custody Transfer is active.  The CLA
      transmits FRAME_DATA with Flags/Seq = 0x00 and considers the
      transmission complete once written to the stream transport.

   *  Acknowledged Mode (ACK_REQ = 1): Recommended over ARQ radio ports
      (e.g., VARA/Mercury) and mobile Bluetooth links to guarantee the
      remote BPA has committed the bundle/fragment to non-volatile
      storage before local deletion.
      -  The sender sets Bit 7 of Flags/Seq to 1 and assigns a 7-bit
         Sequence Number (0..127), independent per transmission
         direction.  Senders SHOULD operate in stop-and-wait mode
         (window size = 1) per direction when ACK_REQ = 1 so that a
         1-entry duplicate cache remains unambiguous; pipelining multiple
         unacknowledged frames requires a correspondingly larger
         duplicate cache at the receiver.
      -  Upon receiving a valid FRAME_DATA with ACK_REQ = 1 and passing
         the payload to the BPA, the receiver MUST transmit a FRAME_ACK
         carrying the matching 7-bit Sequence Number only if the BPA
         accepts the bundle.  If the BPA refuses the bundle (e.g., due
         to policy rejection, expiration, malformed CBOR, or storage
         exhaustion), the receiver MUST NOT transmit FRAME_ACK (and MAY
         emit FRAME_BACKPRESSURE if refusal is due to transient queue
         congestion).
      -  Retransmission Timer (RTO) and Retry Limit: On links with
         underlying hardware ARQ (e.g., VARA/Mercury), the RTO SHOULD be
         set conservatively (e.g., 60 to 180 seconds) or suppressed
         until transport buffer drain/reconnection to avoid injecting
         duplicate frames into the modem's TX queue while physical ARQ
         is actively retrying.  While FRAME_BACKPRESSURE pause is active
         (Section 5.5), RTO retransmissions MUST be deferred.  After
         N_max_retries consecutive RTO expirations without a matching
         FRAME_ACK (RECOMMENDED: 3), the CLA MUST declare the transfer
         failed to the BPA.
      -  Duplicate Suppression: Receivers SHOULD maintain a 1-entry
         duplicate cache per peer to discard retransmitted FRAME_DATA
         frames whose Sequence Number matches the most recently
         acknowledged frame, while still re-emitting the FRAME_ACK.
         This cache MUST be cleared whenever the underlying stream
         transport disconnects/reconnects or upon receiving a valid
         FRAME_HELLO (Section 5.1).

5.4.  Liveness Detection (Keepalive)

   To detect silent link drops (common in Bluetooth RFCOMM and serial
   ports), a peer SHOULD transmit a FRAME_PING if no frames have been
   received from the peer within an idle interval T_idle (RECOMMENDED:
   15 seconds on Bluetooth, 120 seconds on HF ARQ).

   Upon receiving a valid FRAME_PING, a node MUST transmit a FRAME_PONG
   with the same 16-bit nonce within 1 second (or at the next available
   TX opportunity on half-duplex modems).

   If a node transmits N_retry consecutive FRAME_PING frames (RECOMMENDED:
   3) without receiving any frame from the peer, the CLA MUST declare the
   link down, close the underlying stream transport, and notify the
   Bundle Protocol Agent.

   Half-Duplex Link Gating: On slow or half-duplex links (e.g., HF ARQ),
   nodes SHOULD reset the idle keepalive timer upon any inbound byte
   activity on the stream (not solely on completed frames) and SHOULD
   defer sending FRAME_PING while the local modem is actively
   transmitting or draining its TX buffer (e.g., PTT active or non-zero
   modem buffer).

5.5.  Flow Control (Backpressure)

   When a receiver's inbound bundle queue approaches capacity, it SHOULD
   transmit a FRAME_BACKPRESSURE specifying a Pause Duration.  On
   half-duplex links, Pause Duration SHOULD exceed at least one link
   turnaround interval (RECOMMENDED: 15000 ms on HF ARQ, 1000 to
   5000 ms on Bluetooth/UART).

   Upon receiving FRAME_BACKPRESSURE with Pause Duration D > 0:
   1.  The sender MUST immediately suspend transmitting new FRAME_DATA
       frames for D milliseconds.
   2.  Control frames (FRAME_PING, FRAME_PONG, FRAME_ACK, FRAME_HELLO,
       and FRAME_BACKPRESSURE) MAY still be transmitted during a pause.
   3.  If a subsequent FRAME_BACKPRESSURE is received, its Pause
       Duration overwrites the remaining timer (a value of 0 resumes
       transmission immediately).

5.6.  Unknown Frame Types

   If a receiver decodes a frame with a valid CRC-16 but an unrecognized
   Frame Type, it MUST silently discard the frame and MUST NOT close the
   stream connection.  This ensures forward compatibility with future
   frame extensions and backward compatibility when a CSCL v01 node sends
   FRAME_HELLO (0x06) to a legacy peer that does not implement
   FRAME_HELLO.

6.  Security Considerations

   CSCL provides framing integrity (CRC-16) to detect accidental bit
   errors and buffer overruns, NOT cryptographic authentication or
   confidentiality.  A malicious actor with write access to the stream
   can spoof Node EIDs in FRAME_HELLO, forge frames, replay FRAME_DATA,
   or induce denial-of-service via FRAME_BACKPRESSURE.

   Deployments requiring confidentiality, integrity protection against
   tampering, or peer authentication MUST either:
   *  Enable link-layer security on the underlying transport (e.g.,
      Bluetooth Secure Simple Pairing with encryption, or radio COMSEC),
      OR
   *  Protect bundles end-to-end using Bundle Protocol Security (BPSec)
      [RFC9172].

7.  IANA Considerations

   This document has no IANA actions.  Frame Type allocations are managed
   within this specification.

8.  References

8.1.  Normative References

   [RFC2119]  Bradner, S., "Key words for use in RFCs to Indicate
              Requirement Levels", BCP 14, RFC 2119,
              DOI 10.17487/RFC2119, March 1997.

   [RFC8174]  Leiba, B., "Ambiguity of Uppercase vs Lowercase in RFC
              2119 Key Words", BCP 14, RFC 8174, DOI 10.17487/RFC8174,
              May 2017.

   [RFC9171]  Burleigh, S., Fall, K., and E. Birrane, III, "Bundle
              Protocol Version 7", RFC 9171, DOI 10.17487/RFC9171,
              January 2022.

8.2.  Informative References

   [COBS]     Cheshire, S. and M. Baker, "Consistent Overhead Byte
              Stuffing", IEEE/ACM Transactions on Networking, Vol. 7,
              No. 2, pp. 159-172, April 1999.

   [RFC9172]  Birrane, III, E. and K. McKeever, "Bundle Protocol
              Security (BPSec)", RFC 9172, DOI 10.17487/RFC9172,
              January 2022.

   [RFC9174]  Sipos, B., Demel, S., and J. Deaton, "Delay-Tolerant
              Networking TCP Convergence-Layer Protocol Version 4",
              RFC 9174, DOI 10.17487/RFC9174, January 2022.

Author's Address

   F4JXQ
   Independent DTN Working Group
