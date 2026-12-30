//! Wire codec for the distributed-node protocol. Pure data in / bytes out:
//! no sockets, no scheduler, no globals beyond the [`value`] symbol interner
//! (symbols travel by *name* since separate runtimes have independent
//! interners — see [`put_sym`]).
//!
//! Two stacked formats:
//! - **Frame** (`[u32 len][payload]`). The unit of transport; `payload` starts
//!   with a `FRAME_*` tag byte, then variant fields. [`read_frame`] /
//!   [`write_frame`].
//! - **Message** — a deep-copied value, encoded inline inside a
//!   `Frame::Send` (and embedded in `ClosureMsg` for closure shipping).
//!   Symbols travel by name; the receiver re-interns them.
//!
//! Both directions cap nesting at [`MAX_DECODE_DEPTH`] so a small malicious
//! frame can't recurse the receiver's Rust stack into a SIGSEGV.

use std::io::{self, Cursor, Read, Write};

use crate::core::blob::SharedBlob;
use crate::core::value::{self, Symbol};
use crate::process::{Lane, Message};
use crate::syntax::digits;

use super::{MAX_FRAME, Target};

/// Frames travel over the wire as `[u32 len][payload]`. `pub(super)` so the
/// connection-lifecycle code in `dist::mod` can construct and pattern-match
/// them; the codec is otherwise private to this module.
pub(super) enum Frame {
    /// Handshake step 1 & 2: who I am, a fresh nonce I want you to MAC, and the
    /// **address peers should dial to reach me** (`"unix:PATH"` / `"tcp:HOST:PORT"`,
    /// or empty if I'm not listening). The cookie never travels — it's an HMAC
    /// key, not a credential. Both sides send a `Hello` (initiator first,
    /// responder second); each computes its `Auth` over the peer's nonce *and*
    /// its own advertised `addr`, so an on-path attacker can't redirect the
    /// gossiped address without breaking auth (ADR-088). The address feeds the
    /// cluster mesh: a peer stores it so it can later *gossip* us to nodes that
    /// don't know us yet.
    Hello {
        /// The sender's node name, as its raw spelling — deliberately NOT a `Symbol`.
        /// A `Hello` arrives before authentication, so interning it would let any
        /// unauthenticated connection mint a permanent interner entry (and spend the
        /// `MAX_WIRE_SYMBOLS` budget an authenticated link later needs). The
        /// handshake MACs over these bytes and interns only once the peer's `Auth`
        /// verifies.
        node: String,
        nonce: [u8; NONCE_LEN],
        /// An **ephemeral X25519 public key**, fresh per handshake (ADR-089). Both
        /// sides exchange one in their `Hello`; the shared DH secret derives the
        /// session's AEAD keys (forward secrecy — recorded traffic stays secret
        /// even if the long-term cookie later leaks). It is *authenticated* by
        /// being folded into the `Auth` MAC alongside the names + addr, so an
        /// on-path attacker can't substitute their own DH key without the cookie.
        eph_pub: [u8; EPH_PUB_LEN],
        /// The **address peers should dial to reach me** (`"unix:PATH"` /
        /// `"tcp:HOST:PORT"`, or empty if I'm not listening). Authenticated by
        /// being folded into the `Auth` MAC (see `handshake::compute_mac`), so an
        /// on-path attacker can't redirect the gossiped address.
        addr: String,
        /// The sender's **incarnation**: a random id minted once per runtime process
        /// (`dist::local_incarnation`). Two links under one node name with different
        /// incarnations are two different lives of that node, so a new one means the
        /// peer restarted and the older link is a corpse (`dist::establish`). MACed
        /// like the address, so an on-path attacker can't fake a restart to evict a
        /// live link.
        incarnation: u64,
    },
    /// Handshake step 3 & 4: an HMAC-SHA256 over the peer's nonce, both names,
    /// my advertised address, and both ephemeral DH keys — proves possession of
    /// the cookie without disclosing it. The exact, authoritative input layout
    /// lives in `handshake::compute_mac` (don't restate it here — it has drifted
    /// before). Mismatch on either side aborts before the link enters `NODES`.
    Auth { mac: [u8; MAC_LEN] },
    /// Route `msg` to `target` on the receiving node, queued in `lane` (ADR-492): an
    /// ordinary send, `proc/send-priority`'s priority lane, or `proc/send-latest`'s key. A
    /// normal one is written as the `FRAME_SEND` every version knows, the others as
    /// `FRAME_SEND_LANE`, which only a v11 link carries.
    Send {
        target: Target,
        msg: Message,
        lane: Lane,
    },
    /// Liveness probe; the peer answers with `Pong`.
    Ping,
    /// Reply to a `Ping`. (Receiving any frame refreshes liveness; these two carry
    /// no payload, just keep an idle link demonstrably alive.)
    Pong,
    // Security note for the five process-coupling frames below (Monitor /
    // Demonitor / Link / Unlink / Exit): none of them carries the sender's node
    // name on the wire. The receiver always takes the originating node from the
    // *authenticated* link (the `peer` established by the handshake), never from
    // wire data — so a malicious peer can't claim to be node X and inject
    // `[:down …]` / link-exit deliveries to processes coupled with X. So the frame
    // carries no `from_node` field at all.
    /// "Watch local pid `target` for me; deliver `[:down ref pid reason]` to my
    /// `watcher_pid` (on the authenticated peer node) when it dies." The receiver
    /// routes through `process::add_monitor` with a `Watcher::Remote`, reusing
    /// the local "alive? register; dead? fire :noproc" logic — same code path,
    /// just a different watcher variant.
    Monitor {
        watcher_pid: u64,
        target: u64,
        mref: u64,
    },
    /// [`Frame::Monitor`] for a process REGISTERED under `name` on the receiver
    /// (`(monitor {:name n :node peer})`, which `gen/call` makes): the receiver resolves the
    /// name at arrival and watches that pid, or — unregistered — fires `:noproc` at once,
    /// exactly as a local `monitor` of an unregistered name does. The name is resolved
    /// once; a later re-registration is a different process.
    MonitorName {
        watcher_pid: u64,
        name: Symbol,
        mref: u64,
    },
    /// Drop the matching remote watcher (best effort; identified by the
    /// authenticated peer node + pid + mref). Goes through `process::drop_monitor`,
    /// the same dropper local `demonitor` uses.
    Demonitor { watcher_pid: u64, mref: u64 },
    /// "A monitor you registered with me (`Frame::Monitor`) just fired" —
    /// `target_pid` (local to the *sending* node) died with `reason`; deliver
    /// `[:down mref pid reason]` to `watcher_pid`. A dedicated frame rather
    /// than an ordinary `Send` because the receiver needs a hook: the monitor
    /// is one-shot, so its `PENDING_REMOTE` entry must be retired the moment
    /// the DOWN delivers — as a plain message the entry outlived its own DOWN,
    /// leaking per completed monitor and firing a *second*
    /// `[:down mref … :noconnection]` on a later node-down (KI-96). The dying
    /// pid is node-qualified by the authenticated peer on the receiving side,
    /// never by wire data (see the security note above).
    Down {
        watcher_pid: u64,
        mref: u64,
        target_pid: u64,
        reason: Message,
    },
    /// "Link my `from_pid` (on the authenticated peer node) to your local
    /// `to_pid`" (ADR-067). The receiver records its half in `links::REMOTE_LINKS`
    /// so either side's death — or a net-split — reaches the other. Symmetric:
    /// each node keeps `local_pid → (peer_node, peer_pid)`.
    Link { from_pid: u64, to_pid: u64 },
    /// Drop the cross-node link `from_pid@peer ↔ to_pid` (best effort).
    Unlink { from_pid: u64, to_pid: u64 },
    /// An exit signal for local `to_pid`. `link = true` is a **link death**:
    /// `from_pid` (a linked peer on the authenticated peer node) exited with
    /// `reason`, delivered via the trap-or-propagate path (a trapping target gets
    /// `[:EXIT pid reason]`). `link = false` is an explicit remote
    /// `(exit pid reason)` — routed straight to `scheduler::exit` (kill-style,
    /// like the local builtin).
    Exit {
        from_pid: u64,
        to_pid: u64,
        reason: Message,
        link: bool,
    },
    /// Cluster-mesh gossip (ADR-088): "here are the other peers I know about, and
    /// how to reach them." Each entry is a `(node-name, dial-addr)` pair. The
    /// receiver dials any peer it isn't already connected to, so connecting to
    /// one cluster member transitively joins the whole mesh. Sent right after a
    /// *new* link is established (to the new peer and every existing peer), so a
    /// node that joins via any single member learns about all the rest.
    Peers { peers: Vec<(Symbol, String)> },
}

const FRAME_HELLO: u8 = 0;
const FRAME_SEND: u8 = 1;
const FRAME_PING: u8 = 2;
const FRAME_PONG: u8 = 3;
const FRAME_MONITOR: u8 = 4;
const FRAME_DEMONITOR: u8 = 5;
const FRAME_AUTH: u8 = 6;
const FRAME_LINK: u8 = 7;
const FRAME_UNLINK: u8 = 8;
const FRAME_EXIT: u8 = 9;
const FRAME_PEERS: u8 = 10;
const FRAME_DOWN: u8 = 11;
const FRAME_MONITOR_NAME: u8 = 12;
/// A `Send` in a lane other than the normal one (ADR-492): `FRAME_SEND`'s fields, then
/// the lane. Only ever written on a v11 link; a normal send stays a `FRAME_SEND`.
const FRAME_SEND_LANE: u8 = 13;
const TARGET_PID: u8 = 0;
const TARGET_NAME: u8 = 1;
/// The lane a `Send` frame's message is queued in on arrival (ADR-492).
const LANE_NORMAL: u8 = 0;
const LANE_PRIORITY: u8 = 1;
const LANE_LATEST: u8 = 2;

/// Hard cap on entries in a single `Peers` gossip frame, so an (authenticated
/// but possibly buggy/hostile) peer can't make us spawn an unbounded number of
/// dial threads off one frame. Far above any realistic cluster size; the
/// `prealloc` bound already stops a tiny frame from claiming a huge count, this
/// caps the *honest-length* case too.
const MAX_GOSSIP_PEERS: usize = 4096;

/// Protocol magic + version byte sent before any frame. `b"BRD"` lets a
/// `tcpdump` reader recognise the protocol; the trailing version byte gates
/// future wire-format changes — a peer that sees anything else aborts before
/// allocating buffers. Version history (greenfield — no back-compat kept): v1
/// plaintext cookie (retired); v2 HMAC handshake; v3 adds an advertised `addr`
/// to `Hello` + the `Peers` gossip frame for cluster meshing (ADR-088); **v4**
/// adds an ephemeral X25519 pubkey to `Hello` and **encrypts every steady-state
/// frame** (Noise-style session, ADR-089) — so a v3 and v4 node can't interop;
/// **v5** drops the redundant `from_node` field from the link/monitor/exit
/// frames (the reader always used the authenticated peer instead), shifting
/// every later field — a v4 peer would mis-decode them, so the byte bumps;
/// **v6** adds the shipped-closure module list to the `M_CLOSURE` record (KI-55),
/// which a v5 peer would read as the start of `captured` — a silent mis-decode of
/// every closure sent, so again the byte bumps rather than being made optional;
/// **v7** carries a monitor's DOWN in a dedicated `Down` frame instead of an
/// ordinary `Send`, so the watcher's node can retire its `PENDING_REMOTE` entry
/// when the one-shot delivers (KI-96) — to a v6 peer the new tag is a decode
/// error that tears the whole link down on the first monitor to fire, so the
/// byte bumps; **v8** appends a shipped closure's authoring module — its contract
/// boundary (ADR-383) — to the `M_CLOSURE` record, one optional symbol a v7 peer
/// would read as the next frame's bytes, so the byte bumps; **v9** appends the
/// sender's incarnation to `Hello` (and folds it into the `Auth` MAC), so a
/// restarted peer's new link replaces its predecessor's instead of being refused as
/// a duplicate — a v8 peer would fail the handshake on the trailing bytes, so the
/// byte bumps; **v10** adds `M_DOTTED`, an improper list (KI-240) — to a v9 peer the
/// new tag is a decode error that tears the link down on the first one sent, so the
/// byte bumps; **v11** adds `FRAME_SEND_LANE`, a `Send` that carries its message's mailbox
/// lane (ADR-492). The first version a v11 node still links with the one before: a
/// responder answers a v10 dialer in v10 and a dialer redials a v10 responder offering
/// v10 (`handshake::agree_version`), and a v10 link never carries the new frame — a
/// priority or latest send to its peer goes as the plain `Send` v10 knows, so the bytes
/// on a v10 link are exactly v10's. **v12** adds `M_RECORD`, a record (ADR-542) — to a v11
/// peer the new tag is a decode error, so the byte bumps and a v11 node does not link with a
/// v12 one (greenfield, as every bump before lanes). A v12 node still speaks v10 to a v10
/// peer, and a message carrying a record was refused for such a link rather than sent as
/// bytes the peer cannot read. **v13** adds `M_BYTES_NEW` and
/// `M_BYTES_SEEN`: a large bytes value crosses a link once and then by its digest (ADR-695) — to
/// a v12 peer the new tags are a decode error, so the byte bumps and a v12 node does not link
/// with a v13 one (greenfield again). **v14** follows the magic with the Brood `major.minor`
/// (ADR-673 §3, ADR-699): nodes link only within one minor, so the v10 fallback above is
/// gone — a v10 runtime is from an older minor by construction — and a later protocol
/// change needs no byte of its own, since a peer of another minor is refused by version.
/// The byte bumps once more so a v13 node, which would read the version as the start of
/// its `Hello`, is refused as a magic mismatch instead.
pub(super) const PROTOCOL_MAGIC: [u8; 4] = *b"BRD\x0e";
pub(super) const NONCE_LEN: usize = 32;
pub(super) const MAC_LEN: usize = 32;
/// Length of an X25519 public key (the ephemeral DH key in `Hello`, ADR-089).
pub(super) const EPH_PUB_LEN: usize = 32;

/// Encode a frame to its bare payload (the `FRAME_*` tag byte + variant fields),
/// **without** a length prefix, rejecting anything over [`MAX_FRAME`]. This is the
/// plaintext a steady-state link feeds to the session layer to **seal** (ADR-089):
/// the AEAD ciphertext gets its own `[u32 len]` prefix once it's encrypted, so
/// adding one here would double-frame. The cap is enforced here — symmetric with
/// the read side — so an oversized local `(send pid huge-thing)` errors cleanly.
pub(super) fn encode_payload(frame: &Frame) -> io::Result<Vec<u8>> {
    let mut payload = Vec::new();
    encode_frame(&mut payload, frame)?;
    if payload.len() > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "frame of {} bytes exceeds the {MAX_FRAME}-byte limit",
                payload.len()
            ),
        ));
    }
    Ok(payload)
}

/// Encode a frame with its `[u32 len][payload]` length prefix, ready to write as
/// **plaintext** — used only by the handshake (`write_frame`), which runs before
/// the session keys exist. Steady-state frames go through `encode_payload` + the
/// session's `seal` instead.
pub(super) fn frame_bytes(frame: &Frame) -> io::Result<Vec<u8>> {
    Ok(len_prefixed(&encode_payload(frame)?))
}

/// Prepend the protocol's 4-byte big-endian length prefix to `body`, yielding a
/// `[u32 len][body]` frame ready to write. Shared by the two producers of that
/// framing: this module's plaintext `frame_bytes` (handshake) and the session
/// layer's `seal` (ciphertext, ADR-089) — the *body* differs (plaintext payload
/// vs. AEAD ciphertext+tag) but the on-wire framing is identical, so it lives in
/// one place. `body.len()` is always within `u32` (the payload is capped at
/// `MAX_FRAME` upstream; ciphertext adds only the 16-byte AEAD tag).
pub(super) fn len_prefixed(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 4);
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(body);
    out
}

pub(super) fn write_frame(w: &mut impl Write, frame: &Frame) -> io::Result<()> {
    w.write_all(&frame_bytes(frame)?)
}

/// Read one length-prefixed **plaintext** frame, capped at [`MAX_FRAME`]. Steady-
/// state frames are now sealed (read via `session::OpenKey::open`, ADR-089) and the
/// handshake reads through `read_frame_capped` with its own tiny ceiling — so this
/// convenience wrapper is used only by the wire-codec round-trip tests below.
#[cfg(test)]
pub(super) fn read_frame(r: &mut impl Read) -> io::Result<Frame> {
    read_frame_capped(r, MAX_FRAME)
}

/// Read one frame, rejecting a length prefix over `max` **before** allocating
/// the buffer. The cap is a parameter so the *handshake* can pass a far smaller
/// ceiling than the 64 MiB steady-state one: a `Hello`/`Auth` is only tens of
/// bytes, and an unauthenticated peer must not be able to make us `vec![0u8;
/// 64MiB]` off an 8-byte (magic + length-prefix) probe. See
/// `super::MAX_HANDSHAKE_FRAME`.
pub(super) fn read_frame_capped(r: &mut impl Read, max: usize) -> io::Result<Frame> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame of {len} bytes exceeds the {max}-byte limit"),
        ));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    decode_frame(&mut Cursor::new(buf))
}

fn encode_frame(w: &mut Vec<u8>, frame: &Frame) -> io::Result<()> {
    match frame {
        Frame::Hello {
            node,
            nonce,
            eph_pub,
            addr,
            incarnation,
        } => {
            w.push(FRAME_HELLO);
            put_str(w, node);
            w.extend_from_slice(nonce);
            w.extend_from_slice(eph_pub);
            put_str(w, addr);
            w.extend_from_slice(&incarnation.to_be_bytes());
        }
        Frame::Auth { mac } => {
            w.push(FRAME_AUTH);
            w.extend_from_slice(mac);
        }
        Frame::Send { target, msg, lane } => {
            if *lane == Lane::Normal {
                w.push(FRAME_SEND);
                encode_target(w, target);
                encode_msg(w, msg)?;
            } else {
                w.push(FRAME_SEND_LANE);
                encode_target(w, target);
                encode_msg(w, msg)?;
                encode_lane(w, lane);
            }
        }
        Frame::Ping => w.push(FRAME_PING),
        Frame::Pong => w.push(FRAME_PONG),
        Frame::Monitor {
            watcher_pid,
            target,
            mref,
        } => {
            w.push(FRAME_MONITOR);
            w.extend_from_slice(&watcher_pid.to_be_bytes());
            w.extend_from_slice(&target.to_be_bytes());
            w.extend_from_slice(&mref.to_be_bytes());
        }
        Frame::MonitorName {
            watcher_pid,
            name,
            mref,
        } => {
            w.push(FRAME_MONITOR_NAME);
            w.extend_from_slice(&watcher_pid.to_be_bytes());
            put_sym(w, *name);
            w.extend_from_slice(&mref.to_be_bytes());
        }
        Frame::Demonitor { watcher_pid, mref } => {
            w.push(FRAME_DEMONITOR);
            w.extend_from_slice(&watcher_pid.to_be_bytes());
            w.extend_from_slice(&mref.to_be_bytes());
        }
        Frame::Down {
            watcher_pid,
            mref,
            target_pid,
            reason,
        } => {
            w.push(FRAME_DOWN);
            w.extend_from_slice(&watcher_pid.to_be_bytes());
            w.extend_from_slice(&mref.to_be_bytes());
            w.extend_from_slice(&target_pid.to_be_bytes());
            encode_msg(w, reason)?;
        }
        Frame::Link { from_pid, to_pid } => {
            w.push(FRAME_LINK);
            w.extend_from_slice(&from_pid.to_be_bytes());
            w.extend_from_slice(&to_pid.to_be_bytes());
        }
        Frame::Unlink { from_pid, to_pid } => {
            w.push(FRAME_UNLINK);
            w.extend_from_slice(&from_pid.to_be_bytes());
            w.extend_from_slice(&to_pid.to_be_bytes());
        }
        Frame::Exit {
            from_pid,
            to_pid,
            reason,
            link,
        } => {
            w.push(FRAME_EXIT);
            w.extend_from_slice(&from_pid.to_be_bytes());
            w.extend_from_slice(&to_pid.to_be_bytes());
            w.push(*link as u8);
            encode_msg(w, reason)?;
        }
        Frame::Peers { peers } => {
            w.push(FRAME_PEERS);
            put_u32(w, peers.len() as u32);
            for (node, addr) in peers {
                put_sym(w, *node);
                put_str(w, addr);
            }
        }
    }
    Ok(())
}

/// Decode one frame's payload (no length prefix — the caller has already read the
/// bytes, whether from the plaintext `read_frame*` path or after the session layer
/// decrypts a sealed frame, ADR-089). `pub(super)` so `dist::session` can decode an
/// opened ciphertext.
pub(super) fn decode_frame(r: &mut Cursor<Vec<u8>>) -> io::Result<Frame> {
    match get_u8(r)? {
        FRAME_HELLO => Ok(Frame::Hello {
            // Pre-auth: the raw spelling, never interned here (see `Frame::Hello`).
            node: get_str(r)?,
            nonce: get_fixed::<NONCE_LEN>(r)?,
            eph_pub: get_fixed::<EPH_PUB_LEN>(r)?,
            addr: get_str(r)?,
            incarnation: get_u64(r)?,
        }),
        FRAME_AUTH => Ok(Frame::Auth {
            mac: get_fixed::<MAC_LEN>(r)?,
        }),
        FRAME_SEND => Ok(Frame::Send {
            target: decode_target(r)?,
            msg: decode_msg(r)?,
            lane: Lane::Normal,
        }),
        FRAME_SEND_LANE => Ok(Frame::Send {
            target: decode_target(r)?,
            msg: decode_msg(r)?,
            lane: decode_lane(r)?,
        }),
        FRAME_PING => Ok(Frame::Ping),
        FRAME_PONG => Ok(Frame::Pong),
        FRAME_MONITOR => Ok(Frame::Monitor {
            watcher_pid: get_u64(r)?,
            target: get_u64(r)?,
            mref: get_u64(r)?,
        }),
        FRAME_MONITOR_NAME => Ok(Frame::MonitorName {
            watcher_pid: get_u64(r)?,
            name: get_sym(r)?,
            mref: get_u64(r)?,
        }),
        FRAME_DEMONITOR => Ok(Frame::Demonitor {
            watcher_pid: get_u64(r)?,
            mref: get_u64(r)?,
        }),
        FRAME_DOWN => Ok(Frame::Down {
            watcher_pid: get_u64(r)?,
            mref: get_u64(r)?,
            target_pid: get_u64(r)?,
            reason: decode_msg(r)?,
        }),
        FRAME_LINK => Ok(Frame::Link {
            from_pid: get_u64(r)?,
            to_pid: get_u64(r)?,
        }),
        FRAME_UNLINK => Ok(Frame::Unlink {
            from_pid: get_u64(r)?,
            to_pid: get_u64(r)?,
        }),
        FRAME_EXIT => Ok(Frame::Exit {
            from_pid: get_u64(r)?,
            to_pid: get_u64(r)?,
            link: get_u8(r)? != 0,
            reason: decode_msg(r)?,
        }),
        FRAME_PEERS => {
            let n = get_u32(r)? as usize;
            if n > MAX_GOSSIP_PEERS {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("gossip frame of {n} peers exceeds the {MAX_GOSSIP_PEERS} limit"),
                ));
            }
            let mut peers = Vec::with_capacity(prealloc(r, n));
            for _ in 0..n {
                let node = get_sym(r)?;
                let addr = get_str(r)?;
                peers.push((node, addr));
            }
            Ok(Frame::Peers { peers })
        }
        t => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unknown frame tag {t}"),
        )),
    }
}

fn encode_target(w: &mut Vec<u8>, target: &Target) {
    match target {
        Target::Pid(id) => {
            w.push(TARGET_PID);
            w.extend_from_slice(&id.to_be_bytes()); // u64
        }
        Target::Name(s) => {
            w.push(TARGET_NAME);
            put_sym(w, *s);
        }
    }
}

fn decode_target(r: &mut Cursor<Vec<u8>>) -> io::Result<Target> {
    match get_u8(r)? {
        TARGET_PID => Ok(Target::Pid(get_u64(r)?)),
        TARGET_NAME => Ok(Target::Name(get_sym(r)?)),
        t => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unknown target tag {t}"),
        )),
    }
}

/// A `Send`'s lane: one tag byte, and for a LATEST message its key's printed form, which
/// the receiving mailbox compares as the sender's own runtime would (ADR-492).
fn encode_lane(w: &mut Vec<u8>, lane: &Lane) {
    match lane {
        Lane::Normal => w.push(LANE_NORMAL),
        Lane::Priority => w.push(LANE_PRIORITY),
        Lane::Latest(key) => {
            w.push(LANE_LATEST);
            put_str(w, key);
        }
    }
}

fn decode_lane(r: &mut Cursor<Vec<u8>>) -> io::Result<Lane> {
    match get_u8(r)? {
        LANE_NORMAL => Ok(Lane::Normal),
        LANE_PRIORITY => Ok(Lane::Priority),
        LANE_LATEST => Ok(Lane::Latest(Box::new(get_str(r)?))),
        t => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unknown lane tag {t}"),
        )),
    }
}

// ----- Message codec (symbols travel by name) --------------------------------

const M_NIL: u8 = 0;
const M_FALSE: u8 = 1;
const M_TRUE: u8 = 2;
const M_INT: u8 = 3;
const M_FLOAT: u8 = 4;
const M_STR: u8 = 5;
const M_SYM: u8 = 6;
const M_KEYWORD: u8 = 7;
const M_LIST: u8 = 8;
const M_VECTOR: u8 = 9;
const M_MAP: u8 = 10;
const M_REF: u8 = 11;
const M_PID: u8 = 12;
/// A serialised closure (ADR-033 closure-as-data path). Body and optionals'
/// defaults are S-expression forms — already messages — so the wire encoding
/// is a flat record: name?, params, optionals, rest?, body, doc?, captured.
/// The receiver's `closure_from_message` chains captured frees onto its own
/// global scope; free globals re-resolve there (the module must be loaded on
/// both nodes).
const M_CLOSURE: u8 = 13;
/// An arbitrary-precision integer, sent as its decimal string (see
/// [`Message::BigInt`]) — portable across nodes with independent heaps.
const M_BIGINT: u8 = 14;
/// An arbitrary-precision base-10 decimal, sent as its canonical decimal string
/// (mirrors [`M_BIGINT`] / [`Message::Decimal`]) — portable across nodes.
const M_DECIMAL: u8 = 15;
/// A set — its element count then each element (values are all `true`, dropped).
/// Portable across nodes; the receiver rebuilds a `Value::Set`.
const M_SET: u8 = 16;
/// An exact rational, sent as its `num/den` string (mirrors [`M_DECIMAL`] /
/// [`Message::Ratio`]) — portable across nodes.
const M_RATIO: u8 = 17;
/// A builtin referenced by name ([`Message::Native`]) — the name travels like any other
/// symbol, and the reader re-resolves it to that runtime's primitive. Only the startup image
/// produces this; a plain message refuses a builtin before it reaches the wire.
const M_NATIVE: u8 = 18;
/// A raw-bytes value ([`Message::Bytes`]), length-prefixed and copied inline. Immutable data,
/// so it crosses by value (the receiver re-`SharedBlob::new`s its own copy — no shared Arc
/// identity, which is why blob lifetimes don't matter here). Carries the startup image's byte
/// literals (`#b"…"`), and a cross-node byte send.
const M_BYTES: u8 = 19;
/// A failure value — its fields, encoded exactly like `M_MAP`'s entries.
const M_FAILURE: u8 = 20;
/// An improper list ([`Message::Dotted`]): a count, then the items with the tail last.
const M_DOTTED: u8 = 21;
/// A record (ADR-542, [`Message::Record`]): its id by name, then its fields encoded exactly
/// like `M_MAP`'s entries. Only a v12 link carries one.
const M_RECORD: u8 = 22;
/// A large bytes value sent WHOLE on a current link (ADR-695): its BLAKE3 digest, then its bytes
/// length-prefixed. The receiver keeps it in the link's ledger (`shared_bytes`) for the
/// references that follow. Only the link writer's splice writes one.
pub(super) const M_BYTES_NEW: u8 = 23;
/// A large bytes value sent BY REFERENCE (ADR-695): its digest alone, naming one the link
/// carried before and both ends' ledgers still hold.
pub(super) const M_BYTES_SEEN: u8 = 24;
/// An opaque record (ADR-1026, [`Message::Opaque`]), encoded exactly like [`M_RECORD`].
const M_OPAQUE: u8 = 25;

pub(crate) fn encode_msg(w: &mut Vec<u8>, m: &Message) -> io::Result<()> {
    // A container step grows the native stack when it is near its end (see
    // `process::grow`): a message is nested as deep as the sender built it.
    if m.nests() {
        crate::process::grow(|| encode_msg_inner(w, m))
    } else {
        encode_msg_inner(w, m)
    }
}

fn encode_msg_inner(w: &mut Vec<u8>, m: &Message) -> io::Result<()> {
    match m {
        Message::Nil => w.push(M_NIL),
        Message::Bool(false) => w.push(M_FALSE),
        Message::Bool(true) => w.push(M_TRUE),
        Message::Int(n) => {
            w.push(M_INT);
            w.extend_from_slice(&n.to_be_bytes());
        }
        Message::BigInt(n) => {
            w.push(M_BIGINT);
            put_str(w, &n.to_string());
        }
        Message::Decimal(n) => {
            w.push(M_DECIMAL);
            put_str(w, &n.to_string());
        }
        Message::Ratio(n) => {
            w.push(M_RATIO);
            put_str(w, &n.to_string());
        }
        Message::Float(f) => {
            w.push(M_FLOAT);
            w.extend_from_slice(&f.to_bits().to_be_bytes());
        }
        Message::Str(s) => {
            w.push(M_STR);
            put_str(w, s);
        }
        // Shared blobs cannot cross a runtime boundary — a handle means
        // nothing to another runtime. Encode the bytes inline
        // as a plain string; the receiver's `from_message` re-routes through
        // `alloc_string`, so anything still at-or-above
        // `SHARED_BLOB_THRESHOLD` rebecomes Shared on the destination side
        // (with a fresh `Arc`, no shared identity with the sender). The wire
        // format intentionally has no separate tag for shared blobs.
        Message::StrShared(blob) => {
            w.push(M_STR);
            put_str(
                w,
                std::str::from_utf8(blob.as_bytes())
                    .expect("shared blob bytes are valid UTF-8 by construction"),
            );
        }
        Message::Sym(s) => {
            w.push(M_SYM);
            put_sym(w, *s);
        }
        Message::Keyword(s) => {
            w.push(M_KEYWORD);
            put_sym(w, *s);
        }
        Message::Native(s) => {
            w.push(M_NATIVE);
            put_sym(w, *s);
        }
        Message::List(items, pos) => {
            w.push(M_LIST);
            put_u32(w, items.len() as u32);
            for it in items {
                encode_msg(w, it)?;
            }
            // Optional source position trailer — one byte for presence, then
            // line/col as u32 each when set. Trailing so a reader that didn't
            // expect it can stop early on the count, but every encoder/decoder
            // pair after this revision writes it. See `Message::List`'s docs.
            put_opt_pos(w, *pos);
        }
        Message::Dotted(items) => {
            w.push(M_DOTTED);
            put_u32(w, items.len() as u32);
            for it in items {
                encode_msg(w, it)?;
            }
        }
        Message::Vector(items) => {
            w.push(M_VECTOR);
            put_u32(w, items.len() as u32);
            for it in items {
                encode_msg(w, it)?;
            }
        }
        // The bytes a `Vector` of these `Float`s encodes to, so a peer (and the startup
        // image) sees exactly what it always did: the packed form is this runtime's own.
        Message::FloatVector(numbers) => {
            w.push(M_VECTOR);
            put_u32(w, numbers.len() as u32);
            for number in numbers {
                w.push(M_FLOAT);
                w.extend_from_slice(&number.to_bits().to_be_bytes());
            }
        }
        Message::Map(entries) => {
            w.push(M_MAP);
            put_u32(w, entries.len() as u32);
            for (k, v) in entries {
                encode_msg(w, k)?;
                encode_msg(w, v)?;
            }
        }
        Message::Failure(entries) => {
            w.push(M_FAILURE);
            put_u32(w, entries.len() as u32);
            for (k, v) in entries {
                encode_msg(w, k)?;
                encode_msg(w, v)?;
            }
        }
        Message::Record(id, entries) | Message::Opaque(id, entries) => {
            w.push(if matches!(m, Message::Opaque(..)) {
                M_OPAQUE
            } else {
                M_RECORD
            });
            put_sym(w, *id);
            put_u32(w, entries.len() as u32);
            for (k, v) in entries {
                encode_msg(w, k)?;
                encode_msg(w, v)?;
            }
        }
        Message::Set(items) => {
            w.push(M_SET);
            put_u32(w, items.len() as u32);
            for it in items {
                encode_msg(w, it)?;
            }
        }
        Message::Ref(n) => {
            w.push(M_REF);
            w.extend_from_slice(&n.to_be_bytes());
        }
        Message::Pid { node, id } => {
            w.push(M_PID);
            put_sym(w, *node);
            w.extend_from_slice(&id.to_be_bytes());
        }
        Message::Closure(c) => {
            w.push(M_CLOSURE);
            encode_closure(w, c)?;
        }
        Message::Socket(_) => {
            // A socket id is local to one runtime's global registry; it has no
            // meaning on a peer node. Refuse rather than ship a dangling handle.
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cannot send a socket across nodes; it is local to its runtime",
            ));
        }
        Message::Subprocess(_) => {
            // A subprocess id is local to one runtime's global registry (and names
            // an OS process on this host); it has no meaning on a peer node.
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cannot send a subprocess across nodes; it is local to its runtime",
            ));
        }
        Message::Table(_) => {
            // A table id is local to one runtime's global registry; it has no meaning
            // on a peer node. Refuse rather than ship a dangling handle. (Send the
            // table's snapshot — an ordinary map — across nodes instead.)
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cannot send a table across nodes; it is local to its runtime",
            ));
        }
        Message::FnShared { .. } => {
            // A RUNTIME handle names a slot in *this* runtime's shared code region. Another
            // node has its own region, so the handle is meaningless there — and would silently
            // resolve to whatever unrelated code occupies that index. Refuse. `send` only ever
            // produces this variant for a same-runtime local target, so reaching here means a
            // routing bug rather than user error, but it is cheap to make unreachable-by-type.
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cannot send a shared closure handle across nodes; it is local to its runtime",
            ));
        }
        Message::Bytes(blob) => {
            // Immutable bytes, copied inline (a length-prefixed raw blob — it isn't UTF-8, so
            // it can't ride the `M_STR` path). The receiver allocates its own `SharedBlob`, so
            // there is no shared-Arc lifetime to worry about across the boundary. Carries the
            // startup image's `#b"…"` literals and a genuine cross-node byte send alike.
            // On a current link a large one is left out here and spliced in by the link's writer,
            // whole or by reference (`shared_bytes`, ADR-695).
            if !super::shared_bytes::leave_out(w.len(), blob) {
                w.push(M_BYTES);
                put_bytes(w, blob.as_bytes());
            }
        }
    }
    Ok(())
}

/// Wire form of a `ClosureMsg`. Same field order as the struct; symbols travel
/// by name (separate runtimes have independent interners — see [`put_sym`]).
/// Two callouts:
///   - Symbol/string optionals carry a 1-byte `0`/`1` tag, then the value
///     when present. Cheap and unambiguous in a stream codec.
///   - Body/optional-default *forms* are already `Message`s (S-expression
///     data), so they recurse through [`encode_msg`] — code travels exactly
///     like any other data.
fn encode_closure(w: &mut Vec<u8>, c: &crate::process::ClosureMsg) -> io::Result<()> {
    // Shared arms are handles into THIS runtime's code region, valid nowhere else. Only
    // `copy_closure_into` produces them, and its message never leaves the process.
    if c.shared_arms.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a closure carrying shared code by handle cannot cross the wire",
        ));
    }
    put_opt_sym(w, c.name);
    // One block per arity arm: params, optionals (sym + default), rest, body.
    put_u32(w, c.arms.len() as u32);
    for arm in &c.arms {
        put_u32(w, arm.params.len() as u32);
        for &s in &arm.params {
            put_sym(w, s);
        }
        put_u32(w, arm.optionals.len() as u32);
        for (s, m) in &arm.optionals {
            put_sym(w, *s);
            encode_msg(w, m)?;
        }
        put_opt_sym(w, arm.rest);
        put_u32(w, arm.body.len() as u32);
        for m in &arm.body {
            encode_msg(w, m)?;
        }
    }
    put_opt_str(w, c.doc.as_deref());
    // Modules the receiver must load before this body can run (KI-55): `(module, probe)`
    // symbol pairs, by name like every other symbol here. Almost always zero-length, which
    // costs the four bytes of the count.
    put_u32(w, c.modules.len() as u32);
    for need in &c.modules {
        put_sym(w, need.module);
        put_sym(w, need.probe);
    }
    put_u32(w, c.captured.len() as u32);
    for (s, m) in &c.captured {
        put_sym(w, *s);
        encode_msg(w, m)?;
    }
    // The authoring module — the contract boundary (ADR-383). Last, after everything a v7
    // record held, so the record reads as v7 plus one optional symbol.
    put_opt_sym(w, c.module);
    Ok(())
}

/// Maximum nesting depth the wire decoder will descend into. Past this we
/// reject the frame as `InvalidData` — a peer (already authenticated, but
/// possibly malicious) can otherwise send a deeply nested `M_LIST` chain in a
/// small frame and overflow the receiver thread's native Rust stack. Defined in
/// terms of the serialiser's cap (`process::MAX_MESSAGE_DEPTH`) so the encode
/// and decode sides can't drift apart — round-trip stays symmetric.
const MAX_DECODE_DEPTH: u32 = crate::process::MAX_MESSAGE_DEPTH;

pub(crate) fn decode_msg(r: &mut Cursor<Vec<u8>>) -> io::Result<Message> {
    decode_msg_at(r, 0)
}

/// The decoder checks the stack every 32nd level, so `process::grow`'s red zone must
/// hold 32 levels of `decode_msg_at_inner` — it does at 64 KiB in an ordinary build,
/// and `crate::stack` raises it for AddressSanitizer's larger frames, which would
/// otherwise overflow a 2 MiB stack between two checks.
fn decode_msg_at(r: &mut Cursor<Vec<u8>>, depth: u32) -> io::Result<Message> {
    if depth % 32 == 31 {
        crate::process::grow(|| decode_msg_at_inner(r, depth))
    } else {
        decode_msg_at_inner(r, depth)
    }
}

/// A number read from its text. Text that is no number comes only from a corrupt or forged
/// frame, and is 0, not a panic of the receiver.
fn number_or_zero<T>(number: Option<T>, wrap: impl FnOnce(Box<T>) -> Message) -> Message {
    number.map_or(Message::Int(0), |number| wrap(Box::new(number)))
}

fn decode_msg_at_inner(r: &mut Cursor<Vec<u8>>, depth: u32) -> io::Result<Message> {
    if depth >= MAX_DECODE_DEPTH {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("message nested deeper than {MAX_DECODE_DEPTH} levels"),
        ));
    }
    Ok(match get_u8(r)? {
        M_NIL => Message::Nil,
        M_FALSE => Message::Bool(false),
        M_TRUE => Message::Bool(true),
        M_INT => Message::Int(get_i64(r)?),
        M_BIGINT => number_or_zero(digits::integer(&get_str(r)?, 10), Message::BigInt),
        M_DECIMAL => number_or_zero(digits::decimal(&get_str(r)?), Message::Decimal),
        M_RATIO => number_or_zero(digits::ratio(&get_str(r)?), Message::Ratio),
        M_FLOAT => Message::Float(f64::from_bits(get_u64(r)?)),
        M_STR => Message::Str(get_str(r)?),
        M_SYM => Message::Sym(get_sym(r)?),
        M_KEYWORD => Message::Keyword(get_sym(r)?),
        M_NATIVE => Message::Native(get_sym(r)?),
        M_BYTES => Message::Bytes(SharedBlob::new(&get_bytes(r)?)),
        M_BYTES_NEW => {
            let digest = get_fixed::<32>(r)?;
            Message::Bytes(super::shared_bytes::received_new(digest, &get_bytes(r)?)?)
        }
        M_BYTES_SEEN => Message::Bytes(super::shared_bytes::received_seen(get_fixed::<32>(r)?)?),
        M_LIST => {
            let n = get_u32(r)? as usize;
            let mut items = Vec::with_capacity(prealloc(r, n));
            for _ in 0..n {
                items.push(decode_msg_at(r, depth + 1)?);
            }
            let pos = get_opt_pos(r)?;
            Message::List(items, pos)
        }
        M_DOTTED => {
            let n = get_u32(r)? as usize;
            if n < 2 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("a dotted list needs an item and a tail, got {n} elements"),
                ));
            }
            let mut items = Vec::with_capacity(prealloc(r, n));
            for _ in 0..n {
                items.push(decode_msg_at(r, depth + 1)?);
            }
            Message::Dotted(items)
        }
        M_VECTOR => {
            let n = get_u32(r)? as usize;
            let mut items = Vec::with_capacity(prealloc(r, n));
            for _ in 0..n {
                items.push(decode_msg_at(r, depth + 1)?);
            }
            Message::Vector(items)
        }
        M_MAP => {
            let n = get_u32(r)? as usize;
            let mut entries = Vec::with_capacity(prealloc(r, n));
            for _ in 0..n {
                let k = decode_msg_at(r, depth + 1)?;
                let v = decode_msg_at(r, depth + 1)?;
                entries.push((k, v));
            }
            Message::Map(entries)
        }
        kind @ (M_RECORD | M_OPAQUE) => {
            let id = get_sym(r)?;
            let n = get_u32(r)? as usize;
            let mut entries = Vec::with_capacity(prealloc(r, n));
            for _ in 0..n {
                let k = decode_msg_at(r, depth + 1)?;
                let v = decode_msg_at(r, depth + 1)?;
                entries.push((k, v));
            }
            if kind == M_OPAQUE {
                Message::Opaque(id, entries)
            } else {
                Message::Record(id, entries)
            }
        }
        M_FAILURE => {
            let n = get_u32(r)? as usize;
            let mut entries = Vec::with_capacity(prealloc(r, n));
            for _ in 0..n {
                let k = decode_msg_at(r, depth + 1)?;
                let v = decode_msg_at(r, depth + 1)?;
                entries.push((k, v));
            }
            Message::Failure(entries)
        }
        M_SET => {
            let n = get_u32(r)? as usize;
            let mut items = Vec::with_capacity(prealloc(r, n));
            for _ in 0..n {
                items.push(decode_msg_at(r, depth + 1)?);
            }
            Message::Set(items)
        }
        M_REF => Message::Ref(get_u64(r)?),
        M_PID => Message::Pid {
            node: get_sym(r)?,
            id: get_u64(r)?,
        },
        M_CLOSURE => Message::Closure(Box::new(decode_closure_at(r, depth + 1)?)),
        t => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unknown message tag {t}"),
            ));
        }
    })
}

/// Inverse of [`encode_closure`]. Each `Vec`'s length is bounded by the
/// frame's remaining bytes (via [`prealloc`]) so a tiny frame claiming a huge
/// count can't trigger a large allocation up front — the decode loop fails
/// cleanly on EOF instead.
fn decode_closure_at(
    r: &mut Cursor<Vec<u8>>,
    depth: u32,
) -> io::Result<crate::process::ClosureMsg> {
    let name = get_opt_sym(r)?;
    let n_arms = get_u32(r)? as usize;
    let mut arms = Vec::with_capacity(prealloc(r, n_arms));
    for _ in 0..n_arms {
        let n = get_u32(r)? as usize;
        let mut params = Vec::with_capacity(prealloc(r, n));
        for _ in 0..n {
            params.push(get_sym(r)?);
        }
        let n = get_u32(r)? as usize;
        let mut optionals = Vec::with_capacity(prealloc(r, n));
        for _ in 0..n {
            let s = get_sym(r)?;
            let m = decode_msg_at(r, depth)?;
            optionals.push((s, m));
        }
        let rest = get_opt_sym(r)?;
        let n = get_u32(r)? as usize;
        let mut body = Vec::with_capacity(prealloc(r, n));
        for _ in 0..n {
            body.push(decode_msg_at(r, depth)?);
        }
        arms.push(crate::process::ClosureArmMsg {
            params,
            optionals,
            rest,
            body,
        });
    }
    let doc = get_opt_str(r)?;
    let n = get_u32(r)? as usize;
    let mut modules = Vec::with_capacity(prealloc(r, n));
    for _ in 0..n {
        let module = get_sym(r)?;
        let probe = get_sym(r)?;
        modules.push(crate::process::message::ModuleNeed { module, probe });
    }
    let n = get_u32(r)? as usize;
    let mut captured = Vec::with_capacity(prealloc(r, n));
    for _ in 0..n {
        let s = get_sym(r)?;
        let m = decode_msg_at(r, depth)?;
        captured.push((s, m));
    }
    let module = get_opt_sym(r)?;
    Ok(crate::process::ClosureMsg {
        name,
        arms,
        doc,
        captured,
        modules,
        module,
        shared_arms: None,
        shared_pins: Vec::new(),
    })
}

// ----- byte helpers ----------------------------------------------------------

fn put_u32(w: &mut Vec<u8>, n: u32) {
    w.extend_from_slice(&n.to_be_bytes());
}

fn put_str(w: &mut Vec<u8>, s: &str) {
    put_u32(w, s.len() as u32);
    w.extend_from_slice(s.as_bytes());
}

/// Length-prefixed raw bytes (mirror of [`put_str`] without the UTF-8 assumption).
fn put_bytes(w: &mut Vec<u8>, b: &[u8]) {
    put_u32(w, b.len() as u32);
    w.extend_from_slice(b);
}

/// A symbol is encoded **by name** — separate runtimes have independent
/// interners, so the id is meaningless across the wire. Inside an image section
/// ([`SymbolTableScope`]) it is an index into the section's table instead.
fn put_sym(w: &mut Vec<u8>, s: Symbol) {
    let indexed = SYMBOL_TABLE.with(|table| match &mut *table.borrow_mut() {
        Some(SymbolTable::Writing { index, order }) => {
            let next = order.len() as u32;
            let at = *index.entry(s).or_insert_with(|| {
                order.push(s);
                next
            });
            Some(at)
        }
        _ => None,
    });
    match indexed {
        Some(at) => put_u32(w, at),
        None => put_str(w, &value::symbol_name(s)),
    }
}

/// A startup-image section's symbol table (ADR-769). Code-as-data is mostly symbols, and by
/// name each occurrence cost a string allocation and an interner lookup to decode — 336 000
/// of them to start bedit. A section writes each distinct symbol once, ahead of its entries,
/// and every occurrence as a `u32` index into it.
enum SymbolTable {
    Writing {
        index: std::collections::HashMap<Symbol, u32>,
        order: Vec<Symbol>,
    },
    Reading(Vec<Symbol>),
}

thread_local! {
    static SYMBOL_TABLE: std::cell::RefCell<Option<SymbolTable>> =
        const { std::cell::RefCell::new(None) };
}

/// While alive, [`encode_msg`] / [`decode_msg`] on this thread write and read symbols through
/// one image section's table; dropping it restores what was there. Only the image codec opens
/// one, around a single section — a node link never sees a table, and its encoding is unchanged.
pub(crate) struct SymbolTableScope(Option<SymbolTable>);

impl SymbolTableScope {
    /// Collect the symbols a section's entries write; [`Self::finish_writing`] hands them back.
    pub(crate) fn writing() -> Self {
        Self::install(SymbolTable::Writing {
            index: std::collections::HashMap::new(),
            order: Vec::new(),
        })
    }

    /// Read the section's entries against `symbols`, its table as written.
    pub(crate) fn reading(symbols: Vec<Symbol>) -> Self {
        Self::install(SymbolTable::Reading(symbols))
    }

    fn install(table: SymbolTable) -> Self {
        SymbolTableScope(SYMBOL_TABLE.with(|slot| slot.borrow_mut().replace(table)))
    }

    /// The symbols written since [`Self::writing`], in index order.
    pub(crate) fn finish_writing(self) -> Vec<Symbol> {
        let table = SYMBOL_TABLE.with(|slot| slot.borrow_mut().take());
        match table {
            Some(SymbolTable::Writing { order, .. }) => order,
            _ => Vec::new(),
        }
        // `self` drops here and puts back the table it displaced.
    }
}

impl Drop for SymbolTableScope {
    fn drop(&mut self) {
        let previous = self.0.take();
        SYMBOL_TABLE.with(|slot| *slot.borrow_mut() = previous);
    }
}

/// `Option<Symbol>` as a `0`/`1` presence tag + the symbol's name when set.
/// One byte cheaper than encoding `nil` as a sentinel name, and unambiguous
/// in a stream codec.
fn put_opt_sym(w: &mut Vec<u8>, s: Option<Symbol>) {
    match s {
        Some(s) => {
            w.push(1);
            put_sym(w, s);
        }
        None => w.push(0),
    }
}

/// `Option<&str>` with the same `0`/`1` tag shape as [`put_opt_sym`].
fn put_opt_str(w: &mut Vec<u8>, s: Option<&str>) {
    match s {
        Some(s) => {
            w.push(1);
            put_str(w, s);
        }
        None => w.push(0),
    }
}

fn get_opt_sym(r: &mut Cursor<Vec<u8>>) -> io::Result<Option<Symbol>> {
    match get_u8(r)? {
        0 => Ok(None),
        1 => Ok(Some(get_sym(r)?)),
        t => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("bad Option<Symbol> tag {t}"),
        )),
    }
}

fn get_opt_str(r: &mut Cursor<Vec<u8>>) -> io::Result<Option<String>> {
    match get_u8(r)? {
        0 => Ok(None),
        1 => Ok(Some(get_str(r)?)),
        t => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("bad Option<String> tag {t}"),
        )),
    }
}

/// `Option<Pos>` for the trailing source-position on `Message::List`. Same
/// `0`/`1` presence tag as the other `put_opt_*` helpers; on `1` the body is
/// two `u32`s (1-based line and column, as the reader records them).
fn put_opt_pos(w: &mut Vec<u8>, p: Option<crate::error::Pos>) {
    match p {
        Some(p) => {
            w.push(1);
            put_u32(w, p.line);
            put_u32(w, p.col);
        }
        None => w.push(0),
    }
}

fn get_opt_pos(r: &mut Cursor<Vec<u8>>) -> io::Result<Option<crate::error::Pos>> {
    match get_u8(r)? {
        0 => Ok(None),
        1 => Ok(Some(crate::error::Pos {
            line: get_u32(r)?,
            col: get_u32(r)?,
        })),
        t => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("bad Option<Pos> tag {t}"),
        )),
    }
}

/// Bytes left in the frame buffer. Used to bound allocations by what the frame
/// could actually contain — a count/length field is attacker-controlled, but the
/// buffer is already capped at [`MAX_FRAME`], so an element can't be smaller than
/// one byte and `n` items need at least `n` bytes.
fn remaining(r: &Cursor<Vec<u8>>) -> usize {
    (r.get_ref().len() as u64).saturating_sub(r.position()) as usize
}

/// Upper bound on a single up-front collection reservation. `remaining()` bounds
/// the claimed *count* (an item needs ≥1 wire byte), but [`prealloc`]'s result is
/// fed to `Vec::with_capacity`, which allocates `cap × size_of::<Element>()` bytes
/// — elements are 48–96 B (`Message`, `(Message, Message)`, …), so capping by the
/// byte count alone still lets a near-[`MAX_FRAME`] (64 MiB) frame reserve
/// gigabytes (64M × 96 B ≈ 6 GiB) up front. Capping the *reservation* to a small
/// constant removes that amplification: a genuinely large collection just grows
/// the `Vec` (amortized doubling) as its items are actually decoded.
const PREALLOC_CAP: usize = 4096;

/// A safe pre-allocation size for a claimed count of `n` items: never reserve more
/// than the frame's remaining bytes can hold (a tiny frame claiming a huge count
/// can't pre-reserve past its own length) *and* never more than [`PREALLOC_CAP`]
/// elements up front (so a large frame can't be amplified by the element size into
/// a multi-GiB reservation). A larger real collection grows the `Vec` as it
/// decodes; an over-claimed count still fails cleanly on EOF.
fn prealloc(r: &Cursor<Vec<u8>>, n: usize) -> usize {
    n.min(remaining(r)).min(PREALLOC_CAP)
}

fn get_u8(r: &mut Cursor<Vec<u8>>) -> io::Result<u8> {
    let mut b = [0u8; 1];
    r.read_exact(&mut b)?;
    Ok(b[0])
}

fn get_u32(r: &mut Cursor<Vec<u8>>) -> io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_be_bytes(b))
}

fn get_u64(r: &mut Cursor<Vec<u8>>) -> io::Result<u64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_be_bytes(b))
}

fn get_i64(r: &mut Cursor<Vec<u8>>) -> io::Result<i64> {
    Ok(get_u64(r)? as i64)
}

fn get_str(r: &mut Cursor<Vec<u8>>) -> io::Result<String> {
    let n = get_u32(r)? as usize;
    // A string can't be longer than the bytes left in the frame; reject before
    // allocating, so a small frame claiming a huge length can't OOM us.
    if n > remaining(r) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "string length exceeds frame",
        ));
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf)?;
    String::from_utf8(buf).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad utf8"))
}

/// Read length-prefixed raw bytes (mirror of [`get_str`] without the UTF-8 check). Bounds the
/// claimed length against the frame first, so a small frame can't force a huge allocation.
fn get_bytes(r: &mut Cursor<Vec<u8>>) -> io::Result<Vec<u8>> {
    let n = get_u32(r)? as usize;
    if n > remaining(r) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "bytes length exceeds frame",
        ));
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf)?;
    Ok(buf)
}

/// Read a fixed-size byte array from the frame. Used by the handshake for the
/// nonce + MAC fields (both 32 bytes). Errors cleanly on EOF — no allocation
/// past `N` even on a malformed frame.
pub(super) fn get_fixed<const N: usize>(r: &mut Cursor<Vec<u8>>) -> io::Result<[u8; N]> {
    let mut buf = [0u8; N];
    r.read_exact(&mut buf)?;
    Ok(buf)
}

/// Read a symbol name and re-intern it into *this* runtime's interner.
/// Ceiling on how many **new** symbol spellings this node will mint from the wire.
///
/// The interner is append-only by design (`NAMES` is a lock-free `boxcar::Vec`; nothing
/// ever frees an id), which is right for a program's own symbols — they are bounded by its
/// source. Wire symbols are not: the *peer* chooses the spellings, so a stream of distinct
/// names grows `NAMES`, the global `IDS` map and every thread's intern cache without limit
/// and without ever returning the memory. Refusing to mint is not an option — a legitimate
/// peer may genuinely send a symbol we have never seen — so the bound is on the count.
///
/// Far above any real workload: a program's whole symbol table is typically thousands, and
/// this is per-runtime across every link for the life of the process. Reaching it means a
/// peer is minting names, which is a protocol abuse rather than traffic, so the frame is
/// rejected and the reader tears that link down. KI-97 item 4.
const MAX_WIRE_SYMBOLS: usize = 1 << 20;

/// New spellings minted from wire data so far (never decremented — neither is the interner).
static WIRE_SYMBOLS_MINTED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn get_sym(r: &mut Cursor<Vec<u8>>) -> io::Result<Symbol> {
    // In an image section, a symbol is its index into the section's table.
    if let Some(found) = SYMBOL_TABLE.with(|table| match &*table.borrow() {
        Some(SymbolTable::Reading(symbols)) => Some(get_u32(r).and_then(|index| {
            symbols.get(index as usize).copied().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "symbol index outside the section's table",
                )
            })
        })),
        _ => None,
    }) {
        return found;
    }
    let name = get_str(r)?;
    // Already known: no growth, no accounting — the overwhelmingly common case, and it
    // keeps a busy link off the counter entirely.
    if let Some(id) = value::intern_existing(&name) {
        return Ok(id);
    }
    if WIRE_SYMBOLS_MINTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) >= MAX_WIRE_SYMBOLS {
        // Roll the count back so a rejected frame does not itself advance the counter.
        WIRE_SYMBOLS_MINTED.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "peer has minted {MAX_WIRE_SYMBOLS} distinct symbol names; refusing to grow \
                 the interner further"
            ),
        ));
    }
    Ok(value::intern(&name))
}

#[cfg(test)]
#[path = "wire_tests.rs"]
mod tests;
