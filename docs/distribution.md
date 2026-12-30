# Distribution: connecting two nodes

> Status: **slices 1 + 2 implemented; connect ergonomics per ADR-068, encryption per
> ADR-089, guest links per ADR-415.** Two Brood
> runtimes connect and message each other — on one machine over a Unix-domain
> socket addressed by name, across machines over TCP. Distribution
> falls out of share-nothing + copy-on-send — *the network is just a longer copy*
> (ADR-013, ADR-034). The design intent lives in
> [`concurrency.md` §Distribution](concurrency.md); the ergonomics rationale in
> [`archive/node-connect.md`](archive/node-connect.md); this doc is the as-built reference.

## What you can do

```lisp fragment
;; --- node A (same machine) ------------------------------------------------
(node/start :a)                               ; local Unix-socket node, by name
(proc/register :echo (self))                       ; expose this process by name
(defn serve ()
  (receive
    ([:hi from]   (do (send from [:pong (self)]) (serve)))
    ([:ping from] (do (send from [:pong (self)]) (serve)))))
(serve)

;; --- node B (same machine) ------------------------------------------------
(node/start :b)
(node/connect "a")                                 ; dial A by name — no port, no IP
(send {:name :echo :node :a} [:hi (self)])    ; reach A's :echo by name
(def remote (receive ([:pong p] p)))          ; p is A's pid — a remote pid
(send remote [:ping (self)])                  ; now address it directly
(receive ([:pong _] :done))                   ; location-transparent reply

;; --- across machines: TCP, explicit host:port -----------------------------
(node/start :a "0.0.0.0:9001")                ; listen over TCP (advertised as this
                                              ; node's host — the part after `@`, else
                                              ; localhost — with the port actually bound)
(node/connect "a@10.0.0.4:9001")                   ; dial a remote peer
```

The shared cookie authenticating links lives in `~/.config/brood/cookie`
(auto-generated `0600` on first use; `$BROOD_COOKIE` overrides). All your nodes on
a machine share it — no secret to pass. `nest run --name foo app.blsp` brings a
local node up before running `app.blsp` (the Emacs `--daemon` model).

## Local nodes: the socket, the cookie, `--name` (ADR-068)

A local node binds a Unix socket at `$XDG_RUNTIME_DIR/brood/<name>.sock` (fallback
`/tmp/brood-<uid>/<name>.sock`) in a `0700` directory, so a peer needs only the name. Names
past the ~108-byte `sun_path` limit are hashed. A bind on a used path probes it: a refused
connect means a stale file from a crashed node, which is unlinked and rebound; a live node
is the error "name already in use by a live node". The cookie handshake still runs over the
socket, so there is one protocol.

`node/start` resolves the cookie once, in Brood: `(node/cookie)` reads `$BROOD_COOKIE`, then
`~/.config/brood/cookie`, then generates one and writes it `0600` with `file/spit-private`.
`node/connect` needs a prior `node/start` (`:nonode` otherwise); the handshake has no
empty-cookie fallback.

`nest run --name NAME` calls `(node/start NAME)` before running the file. A file that also
starts a node hits the double-start guard, so the two are mutually exclusive.

A daemon can serve a `ui-run` app to thin clients: `std/editor/serve.blsp` (the client is `std/editor/attach.blsp`) over these
primitives, with `nest attach` as the client (ADR-090, and ADR-519/593/605 for a session
outliving its client).

## Node names are `name@host` (ADR-073)

A node's identity is `name@host` — globally unique, carried in every
pid (`#<pid a@whkbus/3>`). `node/start` qualifies a bare name: a **local** node
takes this machine's short `(os/hostname)` (`:a@whkbus`); a **TCP** node takes its
listen address's host (`:a@127.0.0.1`), so peers and `reconnect` derive the same
name. Pass an explicit `:name@host` for a long/FQDN name. **`connect` returns the
peer's authoritative `name@host`** — address peers with that value (a `let`/`def`
binding, or `(node/list)`), not a bare literal.

## Primitives

| Primitive | Meaning |
|---|---|
| `(node/start name)` | Start a **local** node (Unix-domain socket, no port; TCP-only on Windows). Returns its `name@host`. |
| `(node/start name "host:port")` | Start a node listening over **TCP** for remote peers. |
| `(node/start name "host:port" cookie)` | …with an explicit cookie (the default is `(node/cookie)`). |
| `(node/also-listen)` / `(node/also-listen "host:port")` | **Dual-listen** (ADR-074): add another front door to this node — the local Unix socket, or a TCP endpoint — sharing its identity + cookie. |
| `(node/connect "name")` | Dial a local peer by name (Unix socket). Returns the peer's `name@host`. |
| `(node/connect "name@host:port")` | Dial a remote peer over TCP. Returns its `name@host`. |
| `(node/spawn node expr)` | Run `expr` in a fresh process on `node` (fire-and-forget, returns nil). |
| `(node/spawn-sync node expr)` | Like `node/spawn` but returns the child's (node-tagged) pid — `monitor`/`link`-able. |
| `(node/cookie)` | The shared link secret: `$BROOD_COOKIE` → `~/.config/brood/cookie` → freshly minted. |
| `(os/hostname)` | This machine's short hostname (used to qualify a local node name). |
| `(proc/register name pid)` | Bind a local name so peers can address this process. Returns the pid. |
| `(node/name)` | This runtime's node name (`:nonode` until `node/start`). |
| `(node/list)` | A list of currently connected peer node names. |
| `(node/monitor name)` | Deliver `[:nodedown name]` to the caller when the link to `name` goes down (clean close or heartbeat timeout). Persistent. |
| `(node/disconnect name)` | Tear the link to `name` down now, without exiting this process. Fires `[:nodedown name]` on both sides, prunes `(node/list)`. Returns `true` if a link existed, else `false`. |
| `(send target msg)` | `target` is a **pid** (local or remote) or a `{:name :node}` address. |
| `(pid? x)` | True if `x` is a process id. |

## The model

### Pids carry node identity
A pid is a first-class value, `Value::Pid { node, id }` (`Tag::Pid`), printing as
`#<pid node/id>`. `self` and `spawn` return one. A **local** pid carries this
node's name; a **remote** pid (received from a peer) carries the peer's. The same
value addresses a process whether it lives here or across a link — `send`
dispatches on the node part:

- node is us (or `:nonode`, i.e. minted before `node/start`) → deliver in-process
  (the existing `process::deliver`);
- node is a connected peer → encode a `Send` frame and forward over its link.

Sending to an unknown name, a disconnected node, or a dead pid is a **silent
no-op** — with one opt-in exception: a process that set
`(proc/flag :send-errors true)` gets a catchable `E0060` noconnection error
when the target **node** is unknown/disconnected (the message would otherwise
drop until a reconnect), so it can queue-and-retry. Process liveness stays
silent either way.

### Bootstrapping vs. location transparency
You can't know a remote pid before someone tells you one. So a process is reached
two ways:

1. **By registered name** — `(proc/register :echo (self))` on the peer, then
   `(send {:name :echo :node :a} msg)`. The bootstrap handle.
2. **By pid** — once a reply carries `(self)`, every later `send` targets that
   remote pid directly. This is the payoff: no special-casing "remote" at the call
   site.

#### Startup invariant: the listener goes up **last**

**Register everything a peer may address *before* calling `node/start`.** `node/start` is the
moment this node becomes reachable, and a peer can connect and send within milliseconds of it —
so any name registered *after* it has a window in which the name does not yet exist. A message
that arrives in that window is **dropped**, not queued: `send` is fire-and-forget, and a
registered name that no process holds is a silent no-op by design (the right semantics — the
name may legitimately be gone).

```brood fragment
;; wrong — the listener is open before :echo exists
(node/start :b "127.0.0.1:9001" cookie)
(proc/register :echo (spawn (serve)))

;; right — the name is live before anyone can reach the node
(proc/register :echo (spawn (serve)))
(node/start :b "127.0.0.1:9001" cookie)
```

The rule is: the dist listener comes up after the supervision tree. It is not
theoretical: violating it is exactly **KI-36**, which cost twelve days and three sightings
because the dropped message left no trace anywhere. It usually hides, because a peer normally
has to *boot* (~150 ms–4 s) before it can send, which is far longer than the register gap. It
bites when the peer is **already running** — a reconnect watcher retrying on a 100–400 ms
backoff will land inside the gap.

Since 2026-08-19 the node that drops such a message **warns once per name** on stderr
(`dist: dropped inbound message for unregistered name :echo …`), so this failure names itself
instead of surfacing as a distant timeout. The drop behaviour is unchanged; only the silence is.
Silence it with `BROOD_NO_DROP_WARN=1`.

### Transport (off the scheduler)
`node/start` binds a listener — a `UnixListener` for a local name or a
`TcpListener` for `host:port` — and runs an acceptor thread; `connect` dials the
matching carrier. A single `Stream { Tcp | Unix }` enum (ADR-068) carries the
link, so everything below is transport-agnostic. Both ends perform the
authenticated handshake (ADR-034 v2; wire **v14**, ADR-089): an 8-byte greeting, the
magic (`b"BRD\x0e"`) and the Brood `major.minor` (ADR-699) — nodes link only within one
minor (ADR-673 §3), and a node of another minor is refused at both ends with a message
naming both versions, before any key exists — then a `Hello { node, nonce, eph_pub, addr,
incarnation }` exchange (each side a fresh 32-byte nonce, a fresh **ephemeral X25519
pubkey**, the address peers should dial it at, and its **incarnation** — a random id the
runtime process mints once, so a peer can tell a restart from a duplicate link; it is
covered by the MAC, and the node name crosses as bytes, interned only after the MAC
verifies), then an `Auth { mac }` exchange where
each side sends `HMAC-SHA256(cookie, peer_nonce || peer_eph_pub || peer_name ||
my_name || my_addr || my_eph_pub)`. The cookie is **never on the wire** — it's an
HMAC key, so an eavesdropper can't replay either it or a captured `Auth`; folding
both ephemeral pubkeys into the MAC authenticates the DH (a man-in-the-middle can't
swap a key without the cookie). A mismatch on the magic, the MAC, or either Hello
aborts before the link enters `NODES`. On success each connection gets two plain OS
threads:

- a **writer** draining an `mpsc` channel onto the socket;
- a **reader** decoding inbound frames and handing messages to `process::deliver`.

These never touch the green-process coroutine scheduler — an inbound message lands
in a local mailbox exactly as an in-process `send` would.

### Channel encryption (ADR-089)
The handshake authenticates the peer; the **session encrypts the link**. After the
MAC verifies, both ends derive a shared secret from the exchanged ephemeral X25519
keys (forward secrecy — recorded traffic stays secret even if the cookie later
leaks), run it through HKDF-SHA256 to two **directional keys**, and from then on
**every steady-state frame is sealed with ChaCha20-Poly1305** (the Poly1305 tag is
a per-frame MAC). The writer owns the send key + a monotonic counter nonce, the
reader the receive key + counter — so the per-direction AEAD maps cleanly onto the
reader/writer thread split (a single TLS connection couldn't be driven from both,
which is *why* it's a Noise-style session rather than TLS). A forged, tampered,
replayed, or reordered frame fails to open and tears the link down — so a
post-handshake `Send`-carrying-a-closure injection (→ RCE) is impossible without the
cookie. Handshake metadata (names, nonces, pubkeys) stays plaintext (none secret);
only the steady-state frames — including shipped closure source — are encrypted.
Uniform over TCP **and** Unix. **A TCP node is now safe on an untrusted network**
(closure-shipping between *trusting* nodes is still RCE-by-design;
a mutually-distrusting/multi-tenant boundary is a separate future ADR).

### Wire codec
Hand-rolled and length-prefixed (`[u32 len][payload]`), reusing the `Message`
deep-copy that already crosses per-process heaps. The one cross-process subtlety:
**symbols travel by name** — a pid's `node`, keywords, and symbols are written as
their spelling and **re-interned on arrival**, because separate runtimes have
independent symbol interners. (In-process messages keep the interned id.)

A send in a lane other than the normal one is a `FRAME_SEND_LANE`, which carries the
**mailbox lane** (ADR-492): priority (`proc/send-priority`) or latest with its key's
printed form (`proc/send-latest`), and the receiving node queues the message in it, so a
lane means the same thing to a remote pid as to a local one. A `send-latest` frame not
yet written to the socket is also replaced in the link's writer queue by the next one to
the same target and key. (Until ADR-699 a node still linked with a v10 one, which knew no
lanes; a v10 runtime is from an older minor, so it is refused now.)
`BROOD_DIST_VERSION=0.0` makes a runtime say another `major.minor`, for testing the refusal.

## Scope & limitations (slice 1)

- **One node per OS process.** Node identity, the connection/name tables, and the
  interner are process-global, so a "node" *is* the OS process. Two nodes = two
  `brood` processes (typically over loopback). Testing reflects this: see the
  two-process end-to-end test in `crates/cli/tests/distribution.rs`.
- **Built since slice 1:**
  - **Closure-as-data path** (ADR-033) — `(send target fn)` and the `[:run f x
    …]` pattern work cross-node. The wire codec's `M_CLOSURE` encodes every
    `ClosureMsg` field (name, params, optionals + default *forms*, rest, body
    forms, doc, captured free locals); the receiver's `closure_from_message`
    rebuilds against its own prelude, so free globals re-resolve there.
  - **The modules a shipped body needs ride with it** (KI-55). A *namespaced*
    free global (`math/sqrt`, `reflect/form-pos`) does not re-resolve by itself:
    auto-require (ADR-227/229) fires when a form is **compiled**, and a shipped
    closure arrives already compiled. So `M_CLOSURE` also carries the modules the
    sender's body references — one `(module, probe)` pair each — and the receiver
    weaves `(if (bound? 'probe) nil (require-one 'module))` into the rebuilt body
    for each one it lacks, loading it at the closure's first call. A module the
    receiving node cannot find raises there, naming the module and the fact that
    the closure was shipped. Nothing is asked for that the *sender* does not have
    loaded, and quoted data (`'json/x`) drags nothing along.
  - **`(node/spawn node expr)`** macro (`std/node.blsp`) — the surface
    convenience over the `[:run …]` pattern; ships the closure to a
    `:remote-spawn` server on `node` (lazily started via `(node/serve-spawns)`).
    See `remote_spawn_runs_a_thunk_on_a_peer`.
  - **Source positions across the wire** — `Message::List` carries an optional
    trailing `Pos`; on rebuild the receiver's `set_form_pos` re-stamps it, so
    `(reflect/form-pos …)` and the eval loop's `or_form_pos` work on remote-shipped
    code. See `source_positions_survive_a_cross_node_send`.
  - **Distributed pid monitors** — `(monitor remote-pid)` ships a
    `Frame::Monitor` to the peer, which routes through the same shared
    `process::add_monitor` core the local monitor uses (one `Watcher` enum,
    one `MONITORS` table). On the watched process's death the peer ships the
    DOWN as a dedicated `Frame::Down`; the watcher's node retires its
    sender-side `PENDING_REMOTE` entry, then delivers `[:down …]` — the
    dedicated frame is what gives it that hook, so a completed monitor can't
    leak its entry or replay the mref on a later node-down (KI-96). Net-split
    fires `[:down mref pid :noconnection]` via `PENDING_REMOTE` and
    `handle_node_down`. See `cross_node_pid_monitor_fires_down`,
    `remote_monitor_fires_noconnection_on_node_down`, and
    `a_delivered_remote_monitor_does_not_fire_again_on_node_down`.
  - **Monitoring a remote registered name** (ADR-411) — `(monitor {:name n :node
    peer})`, the monitor `gen/call` holds on a `{:name :node}` address, ships a
    `Frame::MonitorName`; the peer resolves the name on arrival and watches that pid,
    or fires `:noproc` for an unregistered name, as a local `monitor` does. Until the
    pid is known, the pending entry (and an unreachable node's `:noconnection`) names
    the placeholder pid the local unregistered-name path uses. See
    `gen_call_round_trips_across_nodes_by_pid_and_by_name`.
  - **Distributed links** (ADR-067) — the symmetric cousin of monitors.
    `(link remote-pid)` ships a `Frame::Link`; each node keeps its half in
    `links::REMOTE_LINKS` (`local_pid → (node, remote_pid)`). A linked process's
    death ships a `Frame::Exit { link: true }` routed through the trap-or-propagate
    path (a trapping peer gets `[:EXIT remote-pid reason]`); `(exit remote-pid
    reason)` ships `Frame::Exit { link: false }` → `scheduler::exit`. Net-split
    fires `:noconnection` to local peers via `links::handle_node_down` (wired into
    `fire_nodedown` beside the monitor path). This is what makes cross-node
    supervision work (`std/proc/supervisor.blsp`). See the `remote_link_death_*`,
    `remote_exit_kills_*`, and `supervisor_restarts_a_remote_child` tests.
  - **Auto-reconnect** — `(reconnect/watch "name@host:port")` (Brood policy
    in `std/net/reconnect.blsp`, `(require 'reconnect)`; superseded the
    prelude's `ensure-link`, 2026-07-18) maintains a peer link across restarts:
    a named, idempotent watcher `node/monitor`s the peer and retries `connect`
    with exponential backoff (`:min-ms` 500 → `:max-ms` 30000) on every
    `[:nodedown …]`; `reconnect/subscribe` delivers `[:nodeup name]` /
    `[:nodedown name]` to your mailbox (pair with
    `(proc/flag :send-errors true)` for queue-and-retry senders). See
    `ensure_link_reconnects_across_a_node_restart` and
    `reconnect_watcher_heals_a_fallen_link`.
  - **Handshake v2 + encrypted session** (ADR-034 v2 + ADR-089) — magic+version
    prefix, nonce + ephemeral-pubkey `Hello`s, HMAC-SHA256 `Auth` (cookie never on
    the wire), then a forward-secret ChaCha20-Poly1305 channel (see *Channel
    encryption* above). See `non_brood_peer_is_rejected_at_magic_prefix`,
    `mismatched_cookie_is_rejected`, the `dist::handshake::tests` (MAC symmetry +
    key agreement) and `dist::session::tests` (seal/open, tamper/replay rejection).
- **Still deferred** (later): standards TLS *on the wire* as a third transport —
  open only if some external, non-Brood client must ever speak the node protocol
  (none does; brood-to-brood links are already encrypted via ADR-089).

## Slice 2 — connection lifecycle + liveness (built)

Slice 1 was a working trusted-peer link; slice 2 makes it sturdy enough to leave
running. **De-dup + tie-break**, **node-down detection**, and the
**generation-checked teardown** they rest on are implemented, and so is handshake v2
(§3).

### 1. Duplicate / crossing connections (de-dup + tie-break) ✅

`connect` first checks `NODES` for an existing live link to the claimed name and
**reuses it** instead of dialing a redundant socket. For a genuine
simultaneous-connect race, `establish` resolves it under the `NODES` write lock
with a deterministic tie-break: **the link whose connector has the
lexicographically smaller node name wins** — comparing the *spelling*
(`value::symbol_name`), not the interned id, since ids differ per process but
the names match on both ends. A second link from the same connector loses, so a
redundant dial never disturbs a live link. The two ends could disagree about which
came first, so gossip is held while a program's `node/connect` is under way, and a
node does not dial one peer twice that way (KI-372). The loser's socket is `shutdown` and never
registered; the winner replaces any prior entry under a new generation id, and
the displaced link tears down via the shared path (§4).

**A restart is not a duplicate (2026-10-09).** The tie-break applies only between two
links from the SAME incarnation. A link from a NEW incarnation of a linked node — the peer
restarted, possibly after its host vanished without a FIN, so our side still holds the
dead link — always replaces the old one, and the old life's node-down fires at once
(`[:nodedown]` to node monitors, `:noconnection` to pid monitors and links over it)
instead of waiting for the heartbeat (§2). Before, the restarted peer's `node/connect`
returned and was immediately refused as a duplicate, on every retry, until heartbeat
expiry. `connect`'s reuse check also answers from a dial-address → name table, so
`(node/connect "ed")` to a peer that calls itself `ed@127.0.0.1` reuses the live link.
Two live runtimes misconfigured with the SAME node name now replace each other's links
on each dial rather than the second being refused; node names must be unique.

**Perf.** Cold path: the tie-break runs only at connection setup. The hot
`send` path is unchanged — still one uncontended `RwLock` read on `NODES` plus a
channel send. The lock-free `local_node()` atomic cache is preserved.

**Resources.** The losing side never spawns threads; the displaced link's reader
runs the single generation-checked teardown (§4), so no socket or thread leaks
across reconnects.

### 2. Node-down detection ✅

Two new wire frames — **`Ping`** and **`Pong`** (5 bytes each) — plus a single
shared **heartbeat thread** started lazily on the first link. Every
`HEARTBEAT_INTERVAL` (2 s) it snapshots `NODES` under the read lock and, for each
link, either declares it **down** (silent past `DOWN_AFTER` = 6 s, not counting
silence from before this node was itself stopped, KI-482) by
`shutdown`ing the socket, or sends a `Ping`. The peer's reader answers with a
`Pong`. Every inbound frame — `Send`, `Ping`, or `Pong` — refreshes the link's
`last_seen` atomic, so an idle-but-alive link stays healthy on its heartbeats and
a dead one is detected within a couple of intervals.

Down detection funnels into the same generation-checked teardown (§4), which
fires **`[:nodedown name]`** to every process that called
**`(node/monitor name)`** — the new Brood primitive (persistent, fires on each
down event; mirrors process `monitor` in spirit).

**Perf.** One thread total for all links, not per-link. Probes are idle-gated:
a `Ping` is sent only on the tick, never per-message; an active link's regular
traffic refreshes `last_seen` and the probes are pure no-ops on the receiver.
Snapshotting `NODES` once per tick avoids holding the lock across the actual
`shutdown`/`send`.

**Resources.** Detection is the *trigger* for the §4 teardown — a down node
frees its socket, both threads, and its table entry exactly once. Clean peer
exits (the test exercises this via `[:bye …]`) fire `nodedown` immediately via
reader EOF; heartbeat covers the hard-down (no FIN) case.

**Deliberate teardown — `(node/disconnect name)`.** The three triggers above are all
*involuntary* (a peer left, or the link died). `node/disconnect` is the *voluntary*
one. It `shutdown`s the peer's socket (so the
peer's reader hits EOF and fires its own node-down) and runs the same §4
`drop_link` on our side, firing `[:nodedown name]` to our monitors and pruning
`(node/list)` — all without exiting the process. It is the clean way to **leave a
node cluster while staying alive** (a server dropping one client; a node bowing
out of a multi-node group), so an application no longer needs an ad-hoc
`[:bye]`-broadcast convention to get prompt pruning. Our own reader also hits
EOF and calls `drop_link` again, but the generation-id guard (§4) makes that a
no-op — `nodedown` fires exactly once. Returns `true` if a link existed.

### 3. Handshake v2 (versioned + authenticated) ✅

**Problem it solved.** The first `Hello` was a plaintext node name + cookie compared
non-constant-time, with no protocol-version field, so a wire change couldn't
be negotiated and a wrong-version peer failed opaquely.

**As built** (*Transport* above; ADR-034 v2, ADR-089).
- A magic and the Brood `major.minor` ahead of everything else; a mismatch of either
  aborts with a clear error naming both sides (ADR-699).
- A **challenge–response** in place of the plaintext cookie: each side sends a nonce and
  the other returns a MAC of it keyed by the shared cookie, so the secret never crosses
  the wire and a constant-time compare removes the timing channel.

**Perf.** Handshake is one-time per connection (cold path) — correctness over
speed. Keep the existing handshake **read timeout** so a stalled/﻿malicious peer
can't pin a thread during negotiation.

**Resources.** A failed/timed-out handshake must close the socket and not spawn
link threads (slice 1 already does this; preserve it).

### 4. Resource cleanup (cross-cutting — no leaks) ✅

Every link funnels through one teardown path. Each `Conn` carries a generation
id and a shared handle to its `Stream` for `shutdown`. Any trigger — peer close, read
or write error, tie-break eviction (§1), heartbeat down (§2) — `shutdown`s the
socket; the reader unblocks and calls `drop_link(peer, id)`, which removes the
`NODES` entry **iff** the stored generation still matches (so an evicted link
can't clobber its replacement). Removal drops the `Conn`, which drops the
writer's channel sender and ends its `for … in rx`, and then fires `nodedown` to
watchers. Each exit frees: one socket, one reader thread, one writer thread —
exactly once.

**Still to do:** a churn test that opens/closes thousands of links under load
and asserts thread/fd counts return to baseline (the e2e covers the common
cases; the long-soak test is its own thing).

**Perf.** Teardown is cold. Hot-path lookups are unchanged — one uncontended
`NODES` read for a remote `send`, plus a lock-free atomic for `local_node()`.

### Sequencing
Built in the planned order: §4 (generation-checked teardown) → §1 (de-dup +
tie-break) → §2 (node-down + `node/monitor`) → §3 (handshake v2).

## Cluster mesh — connecting transitively (ADR-088)

Nodes form a **full mesh** by default: connecting to *one* member
of a cluster transitively connects you to **every** node it knows. So with nodes
A, B, C where A connects to hub B and C connects to hub B, A and C end up linked
to each other too — you don't have to dial every peer by hand.

**How it works.**
- The handshake's `Hello` now carries each node's **advertised dial address**
  (`unix:PATH` / `tcp:HOST:PORT`) — how a *third* node should reach it. It's
  folded into the auth MAC, so a man-in-the-middle can't rewrite it without the
  cookie. Each link stores its peer's address (`Conn.addr`).
- When a **new** peer joins, the node broadcasts a `Frame::Peers` gossip frame —
  its table of `(node-name, dial-addr)` pairs — to every connected peer. The new
  peer learns the incumbents; the incumbents learn the newcomer.
- On receiving gossip, a node **dials any peer it isn't already connected to**
  (each on a short-lived thread; a `PENDING_DIALS` set dedupes concurrent gossip
  naming the same peer). Each new link re-gossips, so the mesh closes
  transitively and then goes quiet (a reconnect/duplicate doesn't re-broadcast).
- Simultaneous cross-dials (A dials C while C dials A) collapse to one link via
  the existing **connector tie-break** (§1). `(node/list)` reflects the full mesh.

**Address chosen to advertise:** the first TCP listener if any (reachable
locally over loopback *and* remotely), else the local Unix socket. A dual-listen
node therefore advertises its TCP endpoint.

**Opt out:** `BROOD_NO_MESH=1` keeps links strictly point-to-point — you connect
to exactly the nodes you dial, with no transitive discovery.

**Limitations (v1, ADR-011 — additive when a consumer needs more).**
- *No auto-reconnect / re-heal.* The mesh forms on join; a transient link drop
  isn't re-dialed on its own. Use
  `reconnect/watch` for a persistently-maintained link.
- *Address must be routable from the discoverer.* A node advertises its own
  listen address; meshing assumes peers can route to it (the same assumption
  `name@host` already makes). A unix-only node gossiped to a different machine
  can't be reached — use TCP nodes for cross-machine clusters. A wrong/
  unreachable advertised address fails the dial harmlessly (and the cookie gate
  means only same-cluster nodes ever link).
- *Trust:* gossip comes from an already-authenticated peer (it holds the cookie),
  so meshing crosses no new trust boundary — it dials with our cookie, and only
  same-cookie nodes link.

## Guest links — a credential that is not the machine's (ADR-415)

A link authenticated with the node cookie can send anything anywhere: a registered name,
a pid (which here is a small integer anyone can guess), a closure (ADR-033) for a process
that calls what it receives, a `node/spawn`. Between your own nodes that is the point.
For someone you are sharing a session with, hand out a GUEST cookie instead:

```clojure
(node/grant-guest "a-long-random-session-cookie" {:names [:ui] :as "alice"})
```

A peer that authenticates with that cookie (its node started with it — `node/start`'s
cookie argument) gets a guest link:

- it can send to the grant's `:names`, and to the pids this node has SENT it — a pid
  becomes reachable by being introduced, never by being guessed;
- a message carrying a closure, a native function or a function handle is dropped whole;
- it cannot link, unlink or send an exit signal, and is never part of the mesh;
- `(node/peer-grant pid-or-node)` tells a server who it is (`:as`), so identity is the
  host's choice rather than the client's claim — `editor/serve` uses it for an attaching
  client's name;
- its NODE name is the host's choice too (ADR-425): whatever the guest called itself, the
  host registers the link as `guest~<n>.<host incarnation>~<claim>` — that is what
  `(node/list)` lists and what the guest's pids carry here — and translates the guest's pids
  between the two spellings at the link, so the guest needs no change and never sees it.
  No full node may use a `guest~` name (`node/start` refuses one), so a guest can never
  stand in for a full peer, connected or not. `peer-grant`'s `:claimed` is the name the
  guest gave itself.

`(node/revoke-guest cookie)` refuses the cookie to new links; `node/disconnect` ends one
already open. A refused frame is logged on stderr (`dist: refused …`). What a guest link
does NOT make safe is what the processes it can reach do with the data they are sent: a
guest attached to an editor session can still drive that editor.

## Where it lives
- `crates/lisp/src/dist.rs` — node state, transport threads, routing,
  **cluster-mesh gossip** (`broadcast_peer_table`/`mesh_consider`).
- `crates/lisp/src/dist/` — `handshake.rs`, `heartbeat.rs`, `session.rs` (the encrypted
  session), `wire.rs` (the codec), `guest.rs` (guest links).
- `crates/lisp/src/core/value.rs` — `Value::Pid` + `Tag::Pid`.
- `crates/lisp/src/process.rs` + `process/` — `Message::Pid`, `send` dispatch,
  `pid_value`, `deliver` (the shared local-delivery tail).
- `crates/lisp/src/builtins/nodes.rs` — the `%node-*` primitives.
- `std/node.blsp` — `node/start`, `node/connect`, `node/cookie`, `node/spawn` and the guest API.
- `std/prelude/predicates.blsp` — `pid?`.
