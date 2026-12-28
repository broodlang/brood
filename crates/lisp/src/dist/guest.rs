//! Guest links (ADR-415): a node link authenticated by a GRANT rather than the node's own
//! cookie, which can reach only what it was given and cannot carry code.
//!
//! A grant is a second cookie with limits — the registered names a guest may send to, and
//! an optional identity (`:as`) a server reads instead of trusting the client's claim. The
//! handshake's responder tries the node cookie, then each grant (`handshake.rs`); a link
//! that matched a grant carries a [`GuestLink`] from the moment it is registered, and every
//! frame its reader reads passes [`admit`] against that same `GuestLink`.
//!
//! What a guest can reach is the grant's names plus the local pids this node has SENT to
//! it ([`GuestLink::note_outbound`]) — a capability by introduction: a pid on this node is
//! a small sequential integer, so being able to name one proves nothing, but having been
//! told it does. The same holds for a pid INSIDE what a guest sends: one not of its own node
//! must be one it was sent, or the message is refused. Otherwise a pid it guessed became
//! reach the moment anything here echoed it back (an app broadcasting what participants
//! wrote), and a server that reads who a client is from the pid it attached with
//! (`std/editor/serve`) took a guest naming a full peer's pid for that peer. What a guest can carry is data: a message holding a closure, a native
//! function or a shared function handle is dropped whole, since a closure crossing the
//! wire is code the receiver may run (ADR-033).
//!
//! The standing belongs to the LINK, not to the peer's name (KI-286). A name is what the
//! peer claimed in its `Hello`, and several links can hold it over time — a guest's, a
//! full peer's that reclaims it, a second guest's — while a link's reader is still
//! delivering frames it read before the name moved on. A per-frame lookup by name let
//! those frames be judged by whichever link held the name THEN, so a guest's buffered
//! frames ran with a full peer's privileges.
//!
//! And the NAME belongs to the host (ADR-425). What a guest writes in its `Hello` is a claim
//! the cookie does not vouch for, so it is never a node name here: the link is registered
//! under a name this node mints ([`GuestLink::name`], `guest~<n>.<incarnation>~<claim>`),
//! in a namespace no full link may use. A guest therefore cannot be registered under any
//! full peer's name — connected, down, or one that has never linked here — nor under
//! another guest's, on this node or any other. The guest never learns the minted name: the
//! link translates pids of its node between the two spellings in both directions
//! ([`GuestLink::translate_inbound`] / [`GuestLink::translate_outbound`]), so an unchanged client works.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, RwLock};

use crate::core::value::{self, Symbol};
use crate::process::Message;

use super::wire::Frame;
use super::{Target, is_local};

/// A guest grant: the cookie a guest authenticates with, what it may reach by name, and
/// who it is.
pub(crate) struct Grant {
    pub(crate) cookie: String,
    pub(crate) names: HashSet<Symbol>,
    pub(crate) as_name: Option<String>,
}

/// Every grant this node will accept, newest last.
static GRANTS: LazyLock<RwLock<Vec<Arc<Grant>>>> = LazyLock::new(|| RwLock::new(Vec::new()));

/// One guest link's standing: the grant it authenticated with, and the local pids it has
/// been given. Made once, in `establish`, for the one connection that authenticated with
/// the grant; the link's `Conn` and its reader hold the same `Arc`, so it is gone with the
/// link and nothing else — another link under the same name, a `forget` — can change what
/// that link's frames may do.
pub(crate) struct GuestLink {
    grant: Arc<Grant>,
    /// Every pid this node has sent the guest, as `(node, id)` ([`pid_key`]).
    reachable: Mutex<HashSet<(Symbol, u64)>>,
    /// The node name the guest gave in its `Hello` — its own spelling of itself, which its
    /// pids carry on the wire. Never a key of `NODES`.
    claimed: Symbol,
    /// The node name this node minted for the link ([`mint_name`]): its `NODES` key, the
    /// node of its pids here, what `(node/list)` lists.
    name: Symbol,
}

/// The prefix of every guest link's node name, and of no full peer's (ADR-425):
/// `node/start` refuses it, and a full link claiming it is refused at registration.
pub(crate) const NAME_PREFIX: &str = "guest~";

/// Whether `name` is in the guest namespace — a name only a host mints, for a guest link.
pub(crate) fn is_guest_name(name: Symbol) -> bool {
    value::symbol_name(name).starts_with(NAME_PREFIX)
}

/// Source of the per-life serial in a minted guest name.
static NEXT_GUEST_NAME: AtomicU64 = AtomicU64::new(0);

/// A fresh guest node name for a link that claimed `claimed`:
/// `guest~<serial>.<this node's incarnation>~<claimed>`. The serial makes it unique on this
/// node's life, the incarnation (random per runtime) unique across nodes and lives, so a
/// pid of it that travels elsewhere names no link there; the claim rides along only so a
/// person reading `(node/list)` can tell who it is.
fn mint_name(claimed: Symbol, incarnation: u64) -> Symbol {
    let serial = NEXT_GUEST_NAME.fetch_add(1, Ordering::Relaxed);
    value::intern(&format!(
        "{NAME_PREFIX}{serial}.{incarnation:016x}~{}",
        value::symbol_name(claimed)
    ))
}

impl GuestLink {
    /// The standing of a link that authenticated with `grant` and claimed to be `claimed`,
    /// under a freshly minted name.
    pub(super) fn new(grant: Arc<Grant>, claimed: Symbol) -> Self {
        GuestLink {
            grant,
            reachable: Mutex::new(HashSet::new()),
            claimed,
            name: mint_name(claimed, super::local_incarnation()),
        }
    }

    /// The grant this link authenticated with.
    pub(crate) fn grant(&self) -> &Arc<Grant> {
        &self.grant
    }

    /// The node name this node gave the link — the one it is registered under.
    pub(crate) fn name(&self) -> Symbol {
        self.name
    }

    /// The node name the guest claimed for itself.
    pub(crate) fn claimed(&self) -> Symbol {
        self.claimed
    }

    /// A frame read from the guest, already admitted: its pids of the guest's own node,
    /// spelled as the guest spells itself, become pids of the minted name, so a reply to
    /// one routes back over this link. A pid naming any other node is left as it is.
    pub(super) fn translate_inbound(&self, frame: &mut Frame) {
        if let Some(msg) = frame_message(frame) {
            rename_pids(msg, self.claimed, self.name);
        }
    }

    /// A frame about to go out to the guest: pids of the minted name go back to the
    /// guest's own spelling, so it recognises its own processes.
    pub(super) fn translate_outbound(&self, frame: &mut Frame) {
        if let Some(msg) = frame_message(frame) {
            rename_pids(msg, self.name, self.claimed);
        }
    }

    /// A message is about to go out over this link: every pid in it becomes reachable by
    /// the guest — it has been told about them.
    pub(super) fn note_outbound(&self, msg: &Message) {
        let mut reachable = crate::core::sync::lock(&self.reachable);
        for_each_pid(msg, |node, id| {
            reachable.insert(pid_key(node, id));
        });
    }

    fn reaches_pid(&self, id: u64) -> bool {
        crate::core::sync::lock(&self.reachable).contains(&(*super::NONODE, id))
    }

    /// Whether every pid in `msg`, read from the guest, is one of its own node's or one it
    /// was sent.
    fn holds_only_known_pids(&self, msg: &Message) -> bool {
        let reachable = crate::core::sync::lock(&self.reachable);
        let mut known = true;
        for_each_pid(msg, |node, id| {
            known &= node == self.claimed || reachable.contains(&pid_key(node, id));
        });
        known
    }
}

/// A pid as [`GuestLink::reachable`] keys it: this node's under `nonode`, whichever of its
/// spellings it came in.
fn pid_key(node: Symbol, id: u64) -> (Symbol, u64) {
    (if is_local(node) { *super::NONODE } else { node }, id)
}

/// Register (or replace) a grant for `cookie`.
pub(crate) fn grant(cookie: String, names: HashSet<Symbol>, as_name: Option<String>) {
    let mut grants = crate::core::sync::write(&GRANTS);
    grants.retain(|existing| existing.cookie != cookie);
    grants.push(Arc::new(Grant {
        cookie,
        names,
        as_name,
    }));
}

/// Forget the grant for `cookie`. A guest already connected under it stays connected —
/// `node/disconnect` is how to end that — but no new link can authenticate with it.
pub(crate) fn revoke(cookie: &str) -> bool {
    let mut grants = crate::core::sync::write(&GRANTS);
    let before = grants.len();
    grants.retain(|existing| existing.cookie != cookie);
    grants.len() != before
}

/// A snapshot of the grants, for the handshake to try in turn.
pub(super) fn grants() -> Vec<Arc<Grant>> {
    crate::core::sync::read(&GRANTS).clone()
}

/// Whether a frame read from a link to `peer` may be acted on. `guest` is THAT link's
/// standing, captured when the link was established — `None` for a full link, whose
/// frames always may; a guest link's only if they reach what it was given and carry no
/// code. `peer` only names the link in the warning.
pub(super) fn admit(peer: Symbol, guest: Option<&GuestLink>, frame: &Frame) -> bool {
    let Some(guest) = guest else {
        return true;
    };
    let reaches = |target: &Target| match target {
        Target::Name(name) => guest.grant.names.contains(name),
        Target::Pid(id) => guest.reaches_pid(*id),
    };
    let admitted = match frame {
        Frame::Send { target, msg, .. } => {
            reaches(target) && !carries_code(msg) && guest.holds_only_known_pids(msg)
        }
        Frame::Monitor { target, .. } => guest.reaches_pid(*target),
        Frame::MonitorName { name, .. } => guest.grant.names.contains(name),
        // Dropping a monitor it holds, or being told one of ITS monitors fired, couples
        // nothing new — as long as the reason introduces no pid it was never given.
        Frame::Demonitor { .. } => true,
        Frame::Down { reason, .. } => guest.holds_only_known_pids(reason),
        // liveness — the reader has already stamped `last_seen`
        Frame::Ping | Frame::Pong => true,
        // A link ties a process here to the guest's fate, and an exit signal is how a peer
        // kills a process: neither is a guest's to send. Nor is the mesh — a guest is
        // never gossiped and its gossip is not followed.
        _ => false,
    };
    if !admitted {
        warn_refused(peer, frame);
    }
    admitted
}

fn warn_refused(peer: Symbol, frame: &Frame) {
    let what = match frame {
        Frame::Send { msg, .. } if carries_code(msg) => "a message carrying code",
        Frame::Send { .. } => "a message to, or naming, something it was not given",
        Frame::Down { .. } => "a down reason naming a pid it was not given",
        _ => "a frame a guest may not send",
    };
    eprintln!(
        "dist: refused {what} from guest {}",
        value::symbol_name(peer)
    );
}

/// The children of a container message, for the two walks below.
fn children(msg: &Message) -> Vec<&Message> {
    match msg {
        Message::List(items, _)
        | Message::Dotted(items)
        | Message::Vector(items)
        | Message::Set(items) => items.iter().collect(),
        Message::Map(pairs)
        | Message::Failure(pairs)
        | Message::Record(_, pairs)
        | Message::Opaque(_, pairs) => pairs.iter().flat_map(|(k, v)| [k, v]).collect(),
        _ => Vec::new(),
    }
}

/// Whether `msg` holds a function anywhere — a closure, a native function or a shared
/// function handle. An explicit stack, so a deeply nested message costs no native stack.
pub(super) fn carries_code(msg: &Message) -> bool {
    let mut stack = vec![msg];
    while let Some(next) = stack.pop() {
        match next {
            Message::Closure(_) | Message::Native(_) | Message::FnShared { .. } => return true,
            _ => stack.extend(children(next)),
        }
    }
    false
}

/// The message a frame carries, if any — a `Send`'s payload, a `Down`'s or an `Exit`'s
/// reason — for the renaming at the guest's edge.
fn frame_message(frame: &mut Frame) -> Option<&mut Message> {
    match frame {
        Frame::Send { msg, .. } => Some(msg),
        Frame::Down { reason, .. } | Frame::Exit { reason, .. } => Some(reason),
        _ => None,
    }
}

/// Rewrite every pid of node `from` in `msg` to a pid of node `to`, in place. An explicit
/// stack, so a deeply nested message costs no native stack.
fn rename_pids(msg: &mut Message, from: Symbol, to: Symbol) {
    let mut stack = vec![msg];
    while let Some(next) = stack.pop() {
        match next {
            Message::Pid { node, .. } => {
                if *node == from {
                    *node = to;
                }
            }
            other => other.for_each_child_mut(|child| stack.push(child)),
        }
    }
}

/// `f(node, id)` for every pid in `msg`. An explicit stack, so a deeply nested message
/// costs no native stack.
fn for_each_pid(msg: &Message, mut f: impl FnMut(Symbol, u64)) {
    let mut stack = vec![msg];
    while let Some(next) = stack.pop() {
        match next {
            Message::Pid { node, id } => f(*node, *id),
            _ => stack.extend(children(next)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keyword(name: &str) -> Message {
        Message::Keyword(value::intern(name))
    }

    #[test]
    fn plain_data_carries_no_code_however_deep() {
        let nested = Message::Vector(vec![
            keyword("key"),
            Message::Map(vec![(
                keyword("a"),
                Message::List(vec![Message::Int(1)], None),
            )]),
        ]);
        assert!(!carries_code(&nested));
    }

    #[test]
    fn a_function_anywhere_in_a_message_is_code() {
        let native = Message::Native(value::intern("os/cmd"));
        assert!(carries_code(&native));
        let buried = Message::Vector(vec![
            keyword("key"),
            Message::Map(vec![(keyword("run"), Message::Set(vec![native]))]),
        ]);
        assert!(carries_code(&buried));
    }

    /// KI-471: a record's fields were not looked into, so a function a record held, or a pid
    /// it named, passed the link's edge.
    #[test]
    fn a_record_hides_neither_code_nor_a_pid() {
        let id = value::intern("geo/point");
        let native = || Message::Native(value::intern("os/cmd"));
        let pid = Message::Pid {
            node: *super::super::NONODE,
            id: 42,
        };
        for wrap in [Message::Record, Message::Opaque] {
            assert!(carries_code(&wrap(id, vec![(keyword("run"), native())])));
            let holding = wrap(id, vec![(keyword("who"), pid.clone())]);
            assert_eq!(children(&holding).len(), 2);
        }
    }

    #[test]
    fn a_pid_of_this_node_is_keyed_alike_in_either_spelling() {
        let elsewhere = value::intern("elsewhere@nowhere");
        assert_eq!(
            pid_key(*super::super::NONODE, 7),
            (*super::super::NONODE, 7)
        );
        assert_eq!(pid_key(elsewhere, 8), (elsewhere, 8));
    }

    #[test]
    fn a_guest_reaches_its_names_and_the_pids_it_was_sent_and_nothing_else() {
        let peer = value::intern("guest-test@nowhere");
        let link = GuestLink::new(
            Arc::new(Grant {
                cookie: "unit-test-guest-cookie".to_string(),
                names: HashSet::from([value::intern("docs")]),
                as_name: Some("alice".to_string()),
            }),
            peer,
        );
        let guest = Some(&link);
        let send = |target, msg| Frame::Send {
            target,
            msg,
            lane: crate::process::Lane::Normal,
        };
        assert!(admit(
            peer,
            guest,
            &send(Target::Name(value::intern("docs")), keyword("hi"))
        ));
        assert!(!admit(
            peer,
            guest,
            &send(Target::Name(value::intern("remote-spawn")), keyword("hi"))
        ));
        assert!(!admit(peer, guest, &send(Target::Pid(42), keyword("hi"))));
        link.note_outbound(&Message::Pid {
            node: *super::super::NONODE,
            id: 42,
        });
        assert!(admit(peer, guest, &send(Target::Pid(42), keyword("hi"))));
        assert!(!admit(
            peer,
            guest,
            &send(Target::Pid(42), Message::Native(value::intern("os/cmd")))
        ));
        assert!(!admit(
            peer,
            guest,
            &Frame::Exit {
                from_pid: 1,
                to_pid: 42,
                reason: keyword("kill"),
                link: false,
            }
        ));
        assert_eq!(
            link.grant().as_name.as_deref(),
            Some("alice"),
            "the link carries who it is"
        );
        assert!(
            admit(peer, None, &send(Target::Pid(99), keyword("hi"))),
            "a full link is unfiltered"
        );

        // A pid inside a message: its own node's always; any other only once it was sent one.
        let pid = |node, id| Message::Pid { node, id };
        let full_peer = value::intern("full-peer@cluster");
        let docs = || Target::Name(value::intern("docs"));
        assert!(
            admit(peer, guest, &send(docs(), pid(peer, 3))),
            "its own pids"
        );
        assert!(
            !admit(
                peer,
                guest,
                &send(
                    docs(),
                    Message::Vector(vec![pid(*super::super::NONODE, 77)])
                )
            ),
            "a local pid it guessed — echoed back, it would have become reach"
        );
        assert!(
            !admit(
                peer,
                guest,
                &send(
                    docs(),
                    Message::Map(vec![(keyword("client"), pid(full_peer, 5))])
                )
            ),
            "a full peer's pid it guessed — a server would take it for that peer"
        );
        assert!(admit(
            peer,
            guest,
            &send(docs(), pid(*super::super::NONODE, 42))
        ));
        link.note_outbound(&pid(full_peer, 5));
        assert!(admit(peer, guest, &send(docs(), pid(full_peer, 5))));
        assert!(!admit(
            peer,
            guest,
            &Frame::Down {
                watcher_pid: 1,
                mref: 2,
                target_pid: 3,
                reason: pid(*super::super::NONODE, 78),
            }
        ));
    }

    /// ADR-425: a guest link's name is minted here, in a namespace no full peer may use,
    /// and the pids of the guest's node cross the link in its own spelling one way and the
    /// minted one the other — while a pid of any other node, the claimed name's real owner
    /// among them, is never touched.
    #[test]
    fn a_guest_link_is_named_by_the_host_and_its_pids_are_translated_at_the_edge() {
        let claimed = value::intern("full-peer-elsewhere@cluster");
        let grant = Arc::new(Grant {
            cookie: "unit-test-guest-cookie".to_string(),
            names: HashSet::new(),
            as_name: None,
        });
        let link = GuestLink::new(Arc::clone(&grant), claimed);
        let again = GuestLink::new(grant, claimed);
        assert_ne!(
            link.name(),
            claimed,
            "a guest is never registered under its claim"
        );
        assert!(is_guest_name(link.name()));
        assert!(!is_guest_name(claimed));
        assert_ne!(
            link.name(),
            again.name(),
            "two guests claiming one name get two names"
        );
        assert_eq!(link.claimed(), claimed);

        let pid = |node, id| Message::Pid { node, id };
        let third = value::intern("third-node@cluster");
        let mut inbound = Frame::Send {
            target: Target::Pid(1),
            msg: Message::Vector(vec![
                pid(claimed, 5),
                Message::Map(vec![(keyword("from"), pid(third, 6))]),
            ]),
            lane: crate::process::Lane::Normal,
        };
        link.translate_inbound(&mut inbound);
        let Frame::Send { msg, .. } = &inbound else {
            unreachable!()
        };
        let Message::Vector(items) = msg else {
            unreachable!()
        };
        assert!(
            matches!(items[0], Message::Pid { node, id: 5 } if node == link.name()),
            "the guest's own pid becomes a pid of its minted name"
        );
        assert!(
            matches!(&items[1], Message::Map(pairs)
                if matches!(pairs[0].1, Message::Pid { node, id: 6 } if node == third)),
            "a pid of another node is left alone"
        );

        let mut outbound = Frame::Down {
            watcher_pid: 1,
            mref: 2,
            target_pid: 3,
            reason: Message::List(vec![pid(link.name(), 5), pid(claimed, 7)], None),
        };
        link.translate_outbound(&mut outbound);
        let Frame::Down {
            reason: Message::List(items, _),
            ..
        } = &outbound
        else {
            unreachable!()
        };
        assert!(
            matches!(items[0], Message::Pid { node, id: 5 } if node == claimed),
            "a pid of the minted name reaches the guest in its own spelling"
        );
    }
}
