use super::*;

/// Encode a frame (with its length prefix) and decode it back.
fn read_full(frame: &Frame) -> Frame {
    let bytes = frame_bytes(frame).unwrap();
    read_frame(&mut Cursor::new(bytes)).unwrap()
}

#[test]
fn hello_roundtrips() {
    let nonce = [7u8; NONCE_LEN];
    let eph_pub = [9u8; EPH_PUB_LEN];
    let f = Frame::Hello {
        node: "alpha".to_string(),
        nonce,
        eph_pub,
        addr: "tcp:127.0.0.1:9000".to_string(),
        incarnation: 0x0123_4567_89ab_cdef,
    };
    match read_full(&f) {
        Frame::Hello {
            node,
            nonce: n2,
            eph_pub: e2,
            addr,
            incarnation,
        } => {
            assert_eq!(node, "alpha");
            assert_eq!(n2, nonce);
            assert_eq!(e2, eph_pub);
            assert_eq!(addr, "tcp:127.0.0.1:9000");
            assert_eq!(incarnation, 0x0123_4567_89ab_cdef);
        }
        _ => panic!("wrong frame"),
    }
}

#[test]
fn peers_gossip_roundtrips() {
    // The cluster-mesh frame: a list of (node-name, dial-addr) pairs. Names
    // travel by spelling (re-interned on decode); addresses are plain strings.
    let f = Frame::Peers {
        peers: vec![
            (
                value::intern("b@127.0.0.1"),
                "tcp:127.0.0.1:9002".to_string(),
            ),
            (
                value::intern("c@127.0.0.1"),
                "unix:/run/brood/c.sock".to_string(),
            ),
        ],
    };
    match read_full(&f) {
        Frame::Peers { peers } => {
            assert_eq!(peers.len(), 2);
            assert_eq!(value::symbol_name(peers[0].0), "b@127.0.0.1");
            assert_eq!(peers[0].1, "tcp:127.0.0.1:9002");
            assert_eq!(value::symbol_name(peers[1].0), "c@127.0.0.1");
            assert_eq!(peers[1].1, "unix:/run/brood/c.sock");
        }
        _ => panic!("wrong frame"),
    }
}

#[test]
fn oversized_gossip_count_is_rejected() {
    // A Peers frame claiming more entries than the cap must error at the
    // count check — before the decode loop — so one frame can't fan out into
    // an unbounded number of dial threads.
    let mut payload = vec![FRAME_PEERS];
    payload.extend_from_slice(&(MAX_GOSSIP_PEERS as u32 + 1).to_be_bytes());
    let mut framed = (payload.len() as u32).to_be_bytes().to_vec();
    framed.extend_from_slice(&payload);
    match read_frame(&mut Cursor::new(framed)) {
        Err(e) => assert_eq!(e.kind(), io::ErrorKind::InvalidData),
        Ok(_) => panic!("a gossip frame over the cap should be rejected"),
    }
}

#[test]
fn auth_roundtrips() {
    let mac = [0xabu8; MAC_LEN];
    let f = Frame::Auth { mac };
    match read_full(&f) {
        Frame::Auth { mac: m2 } => assert_eq!(m2, mac),
        _ => panic!("wrong frame"),
    }
}

#[test]
fn down_roundtrips() {
    // The monitor-fired frame (KI-96): three u64 identity fields plus an
    // arbitrary Message reason (an exit reason can be any value, not just a
    // keyword — exercise a structured one).
    let f = Frame::Down {
        watcher_pid: 42,
        mref: u64::MAX - 3,
        target_pid: 7,
        reason: Message::Vector(vec![
            Message::Keyword(value::intern("badmatch")),
            Message::Int(9),
        ]),
    };
    match read_full(&f) {
        Frame::Down {
            watcher_pid,
            mref,
            target_pid,
            reason,
        } => {
            assert_eq!(watcher_pid, 42);
            assert_eq!(mref, u64::MAX - 3);
            assert_eq!(target_pid, 7);
            match &reason {
                Message::Vector(items) => {
                    assert!(
                        matches!(&items[0], Message::Keyword(k) if value::symbol_name(*k) == "badmatch")
                    );
                    assert!(matches!(&items[1], Message::Int(9)));
                }
                _ => panic!("wrong reason"),
            }
        }
        _ => panic!("wrong frame"),
    }
}

#[test]
fn send_with_rich_message_roundtrips() {
    // A message exercising symbols/keywords/pids/maps/nesting — the symbol
    // fields must survive as *names* (re-interned on decode).
    let msg = Message::Vector(vec![
        Message::Keyword(value::intern("pong")),
        Message::Pid {
            node: value::intern("beta"),
            id: 7,
        },
        Message::Map(vec![(
            Message::Keyword(value::intern("status")),
            Message::Sym(value::intern("ok")),
        )]),
        Message::Int(-42),
        Message::Str("hi".to_string()),
    ]);
    let f = Frame::Send {
        target: Target::Name(value::intern("echo")),
        msg,
        lane: crate::process::Lane::Normal,
    };
    match read_full(&f) {
        Frame::Send { target, msg, .. } => {
            match target {
                Target::Name(s) => assert_eq!(value::symbol_name(s), "echo"),
                _ => panic!("wrong target"),
            }
            match &msg {
                Message::Vector(items) => {
                    assert!(
                        matches!(&items[0], Message::Keyword(k) if value::symbol_name(*k) == "pong")
                    );
                    assert!(
                        matches!(&items[1], Message::Pid { node, id } if value::symbol_name(*node) == "beta" && *id == 7)
                    );
                }
                _ => panic!("wrong message"),
            }
        }
        _ => panic!("wrong frame"),
    }
}

#[test]
fn bytes_and_native_roundtrip_through_the_wire() {
    // The two variants ADR-218's startup image added: raw bytes copy inline (non-UTF-8
    // tolerant, unlike the M_STR path), and a builtin travels by the NAME it is bound to
    // (re-interned on decode; the receiver re-resolves it to its own primitive). Exercised
    // here at the wire codec, which the image reuses.
    let msg = Message::Vector(vec![
        Message::Bytes(SharedBlob::new(&[0u8, 1, 0xff, b'h', b'i'])),
        Message::Native(value::intern("string-length")),
    ]);
    let f = Frame::Send {
        target: Target::Name(value::intern("echo")),
        msg,
        lane: crate::process::Lane::Normal,
    };
    match read_full(&f) {
        Frame::Send { msg, .. } => match &msg {
            Message::Vector(items) => {
                match &items[0] {
                    Message::Bytes(b) => {
                        assert_eq!(b.as_bytes().to_vec(), vec![0u8, 1, 0xff, b'h', b'i'])
                    }
                    _ => panic!("bytes did not survive the wire"),
                }
                assert!(
                    matches!(&items[1], Message::Native(s) if value::symbol_name(*s) == "string-length")
                );
            }
            _ => panic!("wrong message"),
        },
        _ => panic!("wrong frame"),
    }
}

#[test]
fn pid_id_survives_above_u32() {
    // The local id is u64 end-to-end (the scheduler counter is u64); a value
    // past u32::MAX must round-trip, not truncate.
    let big = (u32::MAX as u64) + 12345;
    let f = Frame::Send {
        target: Target::Pid(big),
        msg: Message::Pid {
            node: value::intern("n"),
            id: big,
        },
        lane: crate::process::Lane::Normal,
    };
    match read_full(&f) {
        Frame::Send {
            target: Target::Pid(t),
            msg: Message::Pid { id, .. },
            ..
        } => {
            assert_eq!(t, big);
            assert_eq!(id, big);
        }
        _ => panic!("wrong frame"),
    }
}

#[test]
fn oversized_length_prefix_is_rejected_not_allocated() {
    // A 4-byte prefix claiming ~4 GiB must error, never `vec![0; 4e9]`.
    let mut bytes = (u32::MAX).to_be_bytes().to_vec();
    bytes.push(M_NIL); // a token byte of "payload"
    match read_frame(&mut Cursor::new(bytes)) {
        Err(e) => assert_eq!(e.kind(), io::ErrorKind::InvalidData),
        Ok(_) => panic!("oversized frame should be rejected"),
    }
}

#[test]
fn closure_roundtrips_through_the_wire() {
    // A `ClosureMsg` exercising every optional + every list — the kind a
    // real `(fn (a &optional (b 10) &) … )` would serialise to. Captures
    // are stand-ins for free locals copied from the sender's frame; on
    // the receiver they chain onto its global scope.
    use crate::process::{ClosureArmMsg, ClosureMsg};
    // TWO arms, so the round-trip exercises multi-arity dispatch over the
    // wire: a fixed `(a)` arm and a variadic `(a &optional (c 10) & xs)` arm.
    let c = ClosureMsg {
        name: Some(value::intern("worker")),
        arms: vec![
            ClosureArmMsg {
                params: vec![value::intern("a")],
                optionals: vec![],
                rest: None,
                body: vec![Message::Sym(value::intern("a"))],
            },
            ClosureArmMsg {
                params: vec![value::intern("a"), value::intern("b")],
                optionals: vec![(value::intern("c"), Message::Int(10))],
                rest: Some(value::intern("xs")),
                // (a body of `(+ a b c)` — just the *message* form of it, with
                // a source position so the round-trip exercises the optional
                // `pos` trailer on `Message::List` too)
                body: vec![Message::List(
                    vec![
                        Message::Sym(value::intern("+")),
                        Message::Sym(value::intern("a")),
                        Message::Sym(value::intern("b")),
                        Message::Sym(value::intern("c")),
                    ],
                    Some(crate::error::Pos { line: 7, col: 3 }),
                )],
            },
        ],
        doc: Some("add three".to_string()),
        captured: vec![(value::intern("seed"), Message::Int(42))],
        // The modules the receiver must load before this body runs (KI-55) —
        // two of them, so the count + the `(module, probe)` pairing are both
        // exercised, and a mis-encoded list would shift `captured` after it.
        modules: vec![
            crate::process::message::ModuleNeed {
                module: value::intern("math"),
                probe: value::intern("math/sqrt"),
            },
            crate::process::message::ModuleNeed {
                module: value::intern("json"),
                probe: value::intern("json/encode"),
            },
        ],
        // The authoring module (ADR-383) — the record's last field, so a mis-sized
        // `captured` list ahead of it would misread this too.
        module: Some(value::intern("pool")),
        shared_arms: None,
        shared_pins: Vec::new(),
    };
    let f = Frame::Send {
        target: Target::Pid(1),
        msg: Message::Closure(Box::new(c)),
        lane: crate::process::Lane::Normal,
    };
    match &read_full(&f) {
        Frame::Send {
            msg: Message::Closure(c),
            ..
        } => {
            assert_eq!(value::symbol_name(c.name.unwrap()), "worker");
            assert_eq!(c.arms.len(), 2);
            // arm 0: fixed (a)
            assert_eq!(c.arms[0].params.len(), 1);
            assert_eq!(value::symbol_name(c.arms[0].params[0]), "a");
            assert!(c.arms[0].rest.is_none());
            // arm 1: (a b &optional (c 10) & xs)
            let arm = &c.arms[1];
            assert_eq!(arm.params.len(), 2);
            assert_eq!(value::symbol_name(arm.params[0]), "a");
            assert_eq!(arm.optionals.len(), 1);
            assert!(matches!(&arm.optionals[0].1, Message::Int(10)));
            assert_eq!(value::symbol_name(arm.rest.unwrap()), "xs");
            assert_eq!(arm.body.len(), 1);
            // The body form's source position survived the round-trip,
            // so a remote diagnostic can point at the sender's line.
            match &arm.body[0] {
                Message::List(items, pos) => {
                    assert_eq!(items.len(), 4);
                    assert_eq!(*pos, Some(crate::error::Pos { line: 7, col: 3 }));
                }
                _ => panic!("body[0] should be Message::List"),
            }
            assert_eq!(c.doc.as_deref(), Some("add three"));
            // The shipped-module list survived, in order and paired (KI-55).
            assert_eq!(c.modules.len(), 2);
            assert_eq!(value::symbol_name(c.modules[0].module), "math");
            assert_eq!(value::symbol_name(c.modules[0].probe), "math/sqrt");
            assert_eq!(value::symbol_name(c.modules[1].module), "json");
            assert_eq!(value::symbol_name(c.modules[1].probe), "json/encode");
            assert_eq!(c.captured.len(), 1);
            assert!(matches!(&c.captured[0].1, Message::Int(42)));
            // The authoring module — the contract boundary — rode along (ADR-383).
            assert_eq!(value::symbol_name(c.module.unwrap()), "pool");
        }
        other => panic!(
            "wrong frame after round-trip: {:?}",
            std::mem::discriminant(other)
        ),
    }
}

#[test]
fn closure_with_all_options_absent_roundtrips() {
    // The minimal case: no name, no rest, no doc, no optionals, no captures —
    // a global-capturing `(fn (x) x)`. Each Option's 0/1 tag has to survive
    // cleanly, otherwise decoding would mis-align.
    use crate::process::{ClosureArmMsg, ClosureMsg};
    let c = ClosureMsg {
        name: None,
        arms: vec![ClosureArmMsg {
            params: vec![value::intern("x")],
            optionals: vec![],
            rest: None,
            body: vec![Message::Sym(value::intern("x"))],
        }],
        doc: None,
        captured: vec![],
        modules: vec![],
        module: None,
        shared_arms: None,
        shared_pins: Vec::new(),
    };
    let f = Frame::Send {
        target: Target::Pid(1),
        msg: Message::Closure(Box::new(c)),
        lane: crate::process::Lane::Normal,
    };
    match &read_full(&f) {
        Frame::Send {
            msg: Message::Closure(c),
            ..
        } => {
            assert!(c.name.is_none());
            assert!(c.doc.is_none());
            assert!(c.captured.is_empty());
            assert!(c.module.is_none());
            assert_eq!(c.arms.len(), 1);
            assert!(c.arms[0].rest.is_none());
            assert!(c.arms[0].optionals.is_empty());
            assert_eq!(c.arms[0].params.len(), 1);
            assert_eq!(c.arms[0].body.len(), 1);
        }
        _ => panic!("wrong frame"),
    }
}

#[test]
fn handshake_cap_rejects_a_frame_over_the_small_ceiling_pre_auth() {
    // A frame whose length prefix is within MAX_FRAME but over the tiny
    // handshake ceiling must be rejected at the length check — never
    // allocated — so an unauthenticated peer can't force a big buffer with
    // a few probe bytes. (8 KiB > the 4 KiB handshake cap, < 64 MiB MAX_FRAME.)
    let mut bytes = (8 * 1024u32).to_be_bytes().to_vec();
    bytes.push(M_NIL); // a token byte; we must fail before reading a body
    match read_frame_capped(&mut Cursor::new(bytes), 4 * 1024) {
        Err(e) => assert_eq!(e.kind(), io::ErrorKind::InvalidData),
        Ok(_) => panic!("a frame over the handshake cap should be rejected"),
    }
    // …and the same bytes are fine under the steady-state ceiling — proving
    // the cap is the gate, not a malformed frame. (It'll EOF on the missing
    // body, not reject on length.)
    let mut bytes = (8 * 1024u32).to_be_bytes().to_vec();
    bytes.push(M_NIL);
    match read_frame_capped(&mut Cursor::new(bytes), MAX_FRAME) {
        Err(e) => assert_eq!(e.kind(), io::ErrorKind::UnexpectedEof),
        Ok(_) => panic!("the truncated body should EOF, not parse"),
    }
}

#[test]
fn a_dotted_list_roundtrips_and_a_tailless_one_is_refused() {
    let msg = Message::Dotted(vec![Message::Int(1), Message::Int(2), Message::Int(3)]);
    let f = Frame::Send {
        target: Target::Pid(1),
        msg,
        lane: crate::process::Lane::Normal,
    };
    match read_full(&f) {
        Frame::Send {
            msg: Message::Dotted(ref items),
            ..
        } => assert!(matches!(
            items.as_slice(),
            [Message::Int(1), Message::Int(2), Message::Int(3)]
        )),
        _ => panic!("a dotted list should cross as one"),
    }
    // One element is a tail with no item: no pair can hold it.
    let mut payload = vec![FRAME_SEND];
    encode_target(&mut payload, &Target::Pid(1));
    payload.push(M_DOTTED);
    payload.extend_from_slice(&1u32.to_be_bytes());
    payload.push(M_NIL);
    let mut framed = (payload.len() as u32).to_be_bytes().to_vec();
    framed.extend_from_slice(&payload);
    match read_frame(&mut Cursor::new(framed)) {
        Err(e) => assert_eq!(e.kind(), io::ErrorKind::InvalidData),
        Ok(_) => panic!("a dotted list of one element should be refused"),
    }
}

#[test]
fn bogus_collection_count_errors_without_huge_alloc() {
    // A tiny frame whose list claims billions of elements: prealloc is bounded
    // by the remaining bytes, and decoding fails cleanly on EOF (no OOM).
    let mut payload = vec![FRAME_SEND];
    encode_target(&mut payload, &Target::Pid(1));
    payload.push(M_LIST);
    payload.extend_from_slice(&u32::MAX.to_be_bytes()); // claims 4 billion items
    // …but no item bytes follow.
    let mut framed = (payload.len() as u32).to_be_bytes().to_vec();
    framed.extend_from_slice(&payload);
    match read_frame(&mut Cursor::new(framed)) {
        Err(e) => assert_eq!(e.kind(), io::ErrorKind::UnexpectedEof),
        Ok(_) => panic!("a list claiming more items than bytes should fail"),
    }
}

#[test]
fn prealloc_caps_the_reservation_against_element_size_amplification() {
    // The tiny-frame case above is bounded by `remaining`. The remaining gap
    // (kernel audit #5): a LARGE frame (lots of remaining bytes) claiming a
    // huge count must not reserve `remaining` *elements* up front — that's
    // `remaining × size_of::<Element>()` bytes (≈6 GiB for a 64 MiB frame of
    // 96-byte Map entries). `prealloc` caps the reservation at `PREALLOC_CAP`;
    // a genuinely larger collection grows its `Vec` as it decodes.
    let r = Cursor::new(vec![0u8; 16 * 1024 * 1024]); // 16 MiB of "remaining"
    assert_eq!(remaining(&r), 16 * 1024 * 1024);
    assert_eq!(prealloc(&r, usize::MAX), PREALLOC_CAP);
    assert_eq!(prealloc(&r, 10 * 1024 * 1024), PREALLOC_CAP);
    // A small claim is still honoured exactly — prealloc stays useful.
    assert_eq!(prealloc(&r, 7), 7);
    // And a tiny frame is still bounded by its own remaining bytes.
    assert_eq!(prealloc(&Cursor::new(vec![0u8; 5]), usize::MAX), 5);
}

/// KI-97 item 4: a peer cannot grow this node's symbol interner without limit.
///
/// The interner is append-only by design — `NAMES` is a lock-free `boxcar::Vec` and nothing
/// ever frees an id — which is right for a program's own symbols (bounded by its source) and
/// wrong for wire symbols, whose spellings the *peer* chooses. A stream of distinct names
/// grew `NAMES`, the global id map and every thread's intern cache, permanently.
///
/// Refusing to mint is not available (a legitimate peer may send a symbol we have never
/// seen), so the bound is on the count and reaching it rejects the frame. Driven through
/// `decode_frame`, not `get_sym`, so it guards the path a peer actually reaches.
#[test]
fn a_peer_cannot_mint_symbols_without_limit() {
    // A known name costs nothing and must never be refused, however hot the link.
    let known = value::intern("wire-symbol-cap-known");
    for _ in 0..10_000 {
        let f = Frame::Send {
            target: Target::Name(known),
            msg: Message::Int(1),
            lane: crate::process::Lane::Normal,
        };
        match read_full(&f) {
            Frame::Send {
                target: Target::Name(s),
                ..
            } => assert_eq!(s, known),
            _ => panic!("wrong frame"),
        }
    }

    // And a novel name still decodes normally under the cap — the bound must not break
    // ordinary traffic, which is the whole risk of adding one.
    let fresh = format!("wire-symbol-cap-fresh-{}", std::process::id());
    let mut payload = vec![FRAME_SEND, TARGET_NAME];
    put_str(&mut payload, &fresh);
    encode_msg(&mut payload, &Message::Int(1)).unwrap();
    let mut framed = (payload.len() as u32).to_be_bytes().to_vec();
    framed.extend_from_slice(&payload);
    match read_frame(&mut Cursor::new(framed)) {
        Ok(Frame::Send {
            target: Target::Name(s),
            ..
        }) => {
            assert_eq!(value::symbol_name(s), fresh, "a new name must still decode");
        }
        other => panic!(
            "a novel symbol under the cap must decode, got {:?}",
            other.is_ok()
        ),
    }

    // The bound itself: once the counter is at the ceiling, a NEW name is refused rather
    // than minted. Drive the counter there directly — actually minting 2^20 names would
    // make the test cost what the attack costs.
    WIRE_SYMBOLS_MINTED.store(MAX_WIRE_SYMBOLS, std::sync::atomic::Ordering::Relaxed);
    let over = format!("wire-symbol-cap-over-{}", std::process::id());
    let mut payload = vec![FRAME_SEND, TARGET_NAME];
    put_str(&mut payload, &over);
    encode_msg(&mut payload, &Message::Int(1)).unwrap();
    let mut framed = (payload.len() as u32).to_be_bytes().to_vec();
    framed.extend_from_slice(&payload);
    let err = read_frame(&mut Cursor::new(framed))
        .err()
        .expect("a new symbol past the cap must be refused");
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert!(
        value::intern_existing(&over).is_none(),
        "the refused name must NOT have been interned — that is the leak"
    );

    // A name already known must still decode even at the cap: the bound is on growth, not
    // on traffic, and getting that backwards would break every established link.
    let f = Frame::Send {
        target: Target::Name(known),
        msg: Message::Int(1),
        lane: crate::process::Lane::Normal,
    };
    match read_full(&f) {
        Frame::Send {
            target: Target::Name(s),
            ..
        } => assert_eq!(s, known),
        _ => panic!("a known symbol must still decode at the cap"),
    }
    WIRE_SYMBOLS_MINTED.store(0, std::sync::atomic::Ordering::Relaxed);
}

/// The wire codec walks a message once per nesting level in both directions, on the
/// dist threads' default 2 MiB stack. A message may be nested to the serialiser's
/// million-level sanity bound, so both walks grow the stack as they go.
#[test]
fn a_deeply_nested_message_round_trips_on_a_small_stack() {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            let mut m = Message::Int(7);
            for i in 0..200_000usize {
                m = if i % 2 == 0 {
                    Message::List(vec![m], None)
                } else {
                    Message::Vector(vec![m])
                };
            }
            let mut w = Vec::new();
            encode_msg(&mut w, &m).expect("encode");
            let mut r = Cursor::new(w);
            let back = decode_msg(&mut r).expect("decode");
            // Walk both down to the leaf without recursing here either.
            let (mut a, mut b) = (&m, &back);
            let mut levels = 0usize;
            loop {
                match (a, b) {
                    (Message::List(x, _), Message::List(y, _))
                    | (Message::Vector(x), Message::Vector(y)) => {
                        assert_eq!(x.len(), 1);
                        assert_eq!(y.len(), 1);
                        a = &x[0];
                        b = &y[0];
                        levels += 1;
                    }
                    (Message::Int(x), Message::Int(y)) => {
                        assert_eq!(*x, *y);
                        break;
                    }
                    _ => panic!("shape diverged at level {levels}"),
                }
            }
            assert_eq!(levels, 200_000);
        })
        .expect("spawn")
        .join()
        .expect("the codec must not overflow a 2 MiB stack");
}

#[test]
fn exact_numbers_cross_the_wire_into_another_heap() {
    // BigInt, Decimal and Ratio travel as their canonical text (`M_BIGINT` / `M_DECIMAL` /
    // `M_RATIO`) and are re-parsed into the receiving node's heap: the far side must read
    // back the same value — equal by its own reading of the source, and printing the same.
    // Negative, sub-unit and trailing-zero decimals, and exact values nested as map keys.
    let src = "[340282366920938463463374607431768211457 -98765432109876543210 \
               12345.6789M -0.000100M 22/7 -5/12 {1.50M [7/3 18446744073709551616]}]";
    let mut sender = crate::Interp::new();
    let sent = crate::syntax::reader::read_one_complete(&mut sender.heap, src).unwrap();
    let msg = crate::process::message::to_message(&sender.heap, sent).unwrap();
    let frame = Frame::Send {
        target: Target::Name(value::intern("echo")),
        msg,
        lane: crate::process::Lane::Normal,
    };
    let Frame::Send { msg, .. } = read_full(&frame) else {
        panic!("wrong frame");
    };
    let mut receiver = crate::Interp::new();
    let got = crate::process::message::from_message(&mut receiver.heap, &msg);
    let expected = crate::syntax::reader::read_one_complete(&mut receiver.heap, src).unwrap();
    assert!(
        receiver.heap.equal(got, expected),
        "{} != {}",
        crate::syntax::printer::print(&receiver.heap, got),
        crate::syntax::printer::print(&receiver.heap, expected)
    );
    assert_eq!(
        crate::syntax::printer::print(&receiver.heap, got),
        crate::syntax::printer::print(&sender.heap, sent)
    );
}

/// A number's text is the PEER's spelling, which a forged or careless one may leave unreduced.
/// It lands on the canonical value: `4/2` is the integer 2 (a `Value::Ratio` is never
/// integer-valued), `-3/6` is `-1/2`; text that is no number is 0, not a panic of the receiver.
#[test]
fn an_oddly_spelled_wire_number_decodes_canonically() {
    let mut heap = crate::core::heap::Heap::new();
    for (tag, text, expected) in [
        (M_RATIO, "4/2", "2"),
        (M_RATIO, "-3/6", "-1/2"),
        (M_BIGINT, "7", "7"),
        (M_RATIO, "1/0", "0"),
        (M_RATIO, "-3/-6", "0"),
        (M_RATIO, "1", "0"),
        (M_BIGINT, "12x", "0"),
        (M_DECIMAL, "", "0"),
    ] {
        let mut frame = vec![tag];
        put_str(&mut frame, text);
        let message = decode_msg_at(&mut Cursor::new(frame), 0).unwrap();
        let number = crate::process::message::from_message(&mut heap, &message);
        assert_eq!(
            crate::syntax::printer::print(&heap, number),
            expected,
            "{text:?}"
        );
        // an integer is an `Int`, whichever tag it came under
        assert_eq!(
            matches!(number, crate::core::value::Value::Int(_)),
            !expected.contains('/'),
            "{text:?}"
        );
    }
}

#[test]
fn monitor_name_roundtrips() {
    // The name crosses as a NAME and is re-interned on decode, like a `Send` target.
    let f = Frame::MonitorName {
        watcher_pid: 9,
        name: value::intern("ledger"),
        mref: 1 << 40,
    };
    match read_full(&f) {
        Frame::MonitorName {
            watcher_pid,
            name,
            mref,
        } => {
            assert_eq!(watcher_pid, 9);
            assert_eq!(value::symbol_name(name), "ledger");
            assert_eq!(mref, 1 << 40);
        }
        _ => panic!("wrong frame"),
    }
}

/// A `Send` carries its mailbox lane (ADR-492): the receiving node queues a
/// `proc/send-priority` message on the priority lane and a `proc/send-latest` one under its
/// key, so both decode as they were encoded — and a lane tag nobody defined is refused
/// rather than read as the next field.
#[test]
fn a_send_carries_its_lane_across_the_wire() {
    use crate::process::Lane;
    for lane in [
        Lane::Normal,
        Lane::Priority,
        Lane::Latest(Box::new(":frame".to_string())),
    ] {
        let f = Frame::Send {
            target: Target::Pid(7),
            msg: Message::Int(1),
            lane: lane.clone(),
        };
        match read_full(&f) {
            Frame::Send { lane: decoded, .. } => assert_eq!(decoded, lane),
            _ => panic!("wrong frame"),
        }
    }
    let mut payload = vec![FRAME_SEND_LANE];
    encode_target(&mut payload, &Target::Pid(7));
    encode_msg(&mut payload, &Message::Int(1)).unwrap();
    payload.push(9);
    let mut framed = (payload.len() as u32).to_be_bytes().to_vec();
    framed.extend_from_slice(&payload);
    match read_frame(&mut Cursor::new(framed)) {
        Err(e) => assert_eq!(e.kind(), io::ErrorKind::InvalidData),
        Ok(_) => panic!("an unknown lane tag must be refused"),
    }
}

/// A normal send is the plain `FRAME_SEND`, with no lane byte: a lane costs a byte only on
/// the sends that have one (ADR-492).
#[test]
fn a_normal_send_carries_no_lane_byte() {
    let f = Frame::Send {
        target: Target::Pid(7),
        msg: Message::Int(1),
        lane: crate::process::Lane::Normal,
    };
    let mut plain = vec![FRAME_SEND];
    encode_target(&mut plain, &Target::Pid(7));
    encode_msg(&mut plain, &Message::Int(1)).unwrap();
    assert_eq!(encode_payload(&f).unwrap(), plain);
}

/// An opaque record crosses as an opaque record, never as one whose fields can be read (ADR-1026).
#[test]
fn an_opaque_record_round_trips_opaque() {
    let id = crate::core::value::intern("bank/account");
    let balance = crate::core::value::intern("balance");
    let sent = Message::Opaque(id, vec![(Message::Keyword(balance), Message::Int(3))]);
    let mut wire = Vec::new();
    encode_msg(&mut wire, &sent).expect("it encodes");
    match decode_msg(&mut Cursor::new(wire)).expect("and decodes") {
        Message::Opaque(back, ref entries) => {
            assert_eq!(back, id);
            assert!(
                matches!(entries[..], [(Message::Keyword(key), Message::Int(3))] if key == balance)
            );
        }
        _ => panic!("an opaque record came back as another kind"),
    }
}

/// A record crosses a v12 link as itself (ADR-542): its id by name and its fields. Before
/// the `M_RECORD` tag the encoder refused one outright.
#[test]
fn a_record_round_trips_with_its_id_and_fields() {
    let id = crate::core::value::intern("geo/point");
    let x = crate::core::value::intern("x");
    let m = Message::Record(id, vec![(Message::Keyword(x), Message::Int(3))]);
    let mut w = Vec::new();
    encode_msg(&mut w, &m).expect("a record encodes");
    let back = decode_msg(&mut Cursor::new(w)).expect("and decodes");
    match &back {
        Message::Record(back_id, entries) => {
            assert_eq!(crate::core::value::symbol_name(*back_id), "geo/point");
            assert_eq!(entries.len(), 1);
            assert!(matches!(entries[0], (Message::Keyword(k), Message::Int(3)) if k == x));
        }
        _ => panic!("a record came back as another kind"),
    }
}
