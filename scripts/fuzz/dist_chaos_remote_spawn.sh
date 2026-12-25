#!/bin/bash
set -u
BIN=${BROOD:-$(cd "$(dirname "$0")/../.." && pwd)/target/release/brood}
D="$(mktemp -d "${TMPDIR:-/tmp}/brood-chaos.XXXX")"
mkdir -p "$D"; cd "$D"; RUN=$1
rm -f .brood_crash_dump n*.blsp n*.err
CK="chaos-cookie-16-chars+"
base=$(( 27000 + (RUN*20) + RANDOM % 800 ))
declare -A PORT PID EXIT
trap 'kill -9 ${PID[*]} 2>/dev/null' EXIT # the exits below leave nodes running otherwise
for i in $(seq 0 7); do PORT[$i]=$(( base + i )); done
seed=${PORT[0]}
mknode() {
  local i=$1 conn=$2 c=""
  [ "$conn" != "0" ] && c="(node/connect \"x@127.0.0.1:$conn\")"
  cat > "$D/n$i.blsp" <<EOF
(node/start :n$i "127.0.0.1:${PORT[$i]}" "$CK")
(node/serve-spawns)
$c
(proc/register :srv (self))
(defn chaos-each (ns f) (when (not (empty? ns)) (do (try (f (first ns)) (catch e nil)) (chaos-each (rest ns) f))))
(defn chaos-loop (k) (if (= k 0) :done (do
   (chaos-each (node/list) (fn (p) (node/monitor p)))
   (chaos-each (node/list) (fn (p) (node/spawn p (io/puts (str "remote-ran " (+ k 1))))))   ; ships a closure capturing k
   (proc/sleep 20) (chaos-loop (- k 1)))))
(chaos-loop 6000)
EOF
  $BIN "$D/n$i.blsp" > "$D/n$i.err" 2>&1 &
  PID[$i]=$!
}
crashed=0
mknode 0 0; sleep 0.8
for i in 1 2 3 4 5; do mknode $i $seed; sleep 0.1; done
sleep 3
kill -9 ${PID[3]} 2>/dev/null; sleep 0.4
mknode 6 ${PORT[2]}; sleep 0.1                 # n6 via n2
kill -9 ${PID[0]} 2>/dev/null; sleep 0.8       # hub dies mid remote-spawn storm
mknode 7 ${PORT[5]}; sleep 1
kill -9 ${PID[2]} ${PID[5]} 2>/dev/null; sleep 1
kill -9 ${PID[1]} 2>/dev/null; sleep 0.8
# Harness rot is not a finding — it must not look like one. These node programs are
# heredocs inside a shell script, so `nest check` and `make check-corpora` (which scan
# .blsp files) cannot see them: when the v0.9/v0.10 namespacing waves renamed
# `node-start`/`register`/`nodes`/`start-remote-spawn`, every node here died at startup and
# the script kept reporting `crashed=1` — indistinguishable from a real crash, and
# unnoticed for months. An unbound symbol means THIS FILE is stale, not that the runtime is
# broken. Same lesson as KI-42/KI-44 in brood-benchmarks.
#
# Matches the DEFINITION-time error kinds attributed to the harness's own `nN.blsp` —
# unbound symbol, reserved-name collision (`each` became a stdlib name and broke this
# script a second time), arity, syntax. Deliberately NOT `runtime error`: this harness kills
# nodes on purpose, so "connect: Connection refused" is an EXPECTED outcome here, and
# treating it as rot would cry wolf on every healthy run. Anchored to the filename too: the checker's "catch discards the error unread" WARNING contains the words
# "hides an unbound symbol" in its prose, and matching the bare phrase made every clean run
# report rot.
# The checker's own `warning: unbound symbol: …` does count: inside a `try` whose catch drops the
# error it is the only sign. (A warning gives the whole path, an error the file name.)
if grep -qE "^([^ ]*/)?n[0-9]+\.blsp:[0-9]+:[0-9]+: ((unbound|type|arity|syntax|name) error:|warning: unbound symbol:)" n*.err 2>/dev/null; then
  echo ">>> RUN$RUN HARNESS ROT — a node failed to start, so this run tested NOTHING:"
  grep -hE "^([^ ]*/)?n[0-9]+\.blsp:[0-9]+:[0-9]+: ((unbound|type|arity|syntax|name) error:|warning: unbound symbol:)" n*.err 2>/dev/null | sed 's/^/      /' | sort -u | head -5
  echo ">>> fix the node program in $(basename "$0"); the runtime is not implicated."
  exit 2
fi
# The calls above sit in a `try` that drops the error (a peer dies mid-call, on purpose), so ask for
# their effect: `remote-spawn` and `monitor-node` moved under `node/` and this storm spawned nothing
# until 2026-12-25, reporting `crashed=0` throughout.
ran=$(cat n*.err | grep -c '^remote-ran ')
if [ "$ran" -eq 0 ]; then
  echo ">>> RUN$RUN HARNESS ROT — no node ran a process another one sent it, so this run tested NOTHING"
  exit 2
fi
for i in $(seq 0 7); do
  kill -9 ${PID[$i]} 2>/dev/null; wait ${PID[$i]} 2>/dev/null; EXIT[$i]=$?
  # A node slow to boot finds the peer it was to join killed already, as every kill here intends.
  # Only from n6 on: the ones before it join a hub nothing has killed yet.
  [ "$i" -ge 6 ] && [ "${EXIT[$i]}" = 1 ] && grep -q 'node/connect: .*Connection refused' "n$i.err" && { echo "RUN$RUN n$i joined too late: its peer was gone"; continue; }
  case ${EXIT[$i]} in 0|137|143|"") ;; *) echo ">>> RUN$RUN n$i exit=${EXIT[$i]} CRASH"; crashed=1;; esac
done
# (not piped into the loop: `crashed` is set in THIS shell)
while read -r f; do crashed=1; echo ">>> RUN$RUN STDERR $f:"; grep -iE "panic|segv|abort|use-after|cannot unwind" "$f"|head -2; done < <(grep -liE "panic|SIGSEGV|segmentation|use-after|cannot unwind" n*.err 2>/dev/null)
[ -f .brood_crash_dump ] && { echo ">>> RUN$RUN CRASH DUMP"; grep "panicked at" .brood_crash_dump|head; crashed=1; }
echo "RUN$RUN crashed=$crashed remote-ran=$ran exits=${EXIT[*]}"
[ "$crashed" = 0 ] && cd / && rm -rf "${D:?}" # kept when there is something to read
exit 0
