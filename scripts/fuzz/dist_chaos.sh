#!/bin/bash
set -u
BIN=${BROOD:-$(cd "$(dirname "$0")/../.." && pwd)/target/release/brood}
D="$(mktemp -d "${TMPDIR:-/tmp}/brood-chaos.XXXX")"
mkdir -p "$D"; cd "$D"
CK="chaos-cookie-16-chars+"
RUN=$1
rm -f .brood_crash_dump n*.blsp n*.err
base=$(( 24000 + (RUN*20) + RANDOM % 1000 ))
declare -A PORT PID EXIT
trap 'kill -9 ${PID[*]} 2>/dev/null' EXIT # the exits below leave nodes running otherwise
for i in $(seq 0 9); do PORT[$i]=$(( base + i )); done
seed=${PORT[0]}
mknode() {  # idx connectport extra
  local i=$1 conn=$2 cookie=${3:-$CK} c=""
  [ "$conn" != "0" ] && c="(node/connect \"x@127.0.0.1:$conn\")"
  cat > "$D/n$i.blsp" <<EOF
(node/start :n$i "127.0.0.1:${PORT[$i]}" "$cookie")
$c
(proc/register :srv (self))
(defn pa (ns) (when (not (empty? ns)) (do (try (send {:name :srv :node (first ns)} [:ping]) (catch e nil)) (pa (rest ns)))))
(defn pg (k) (if (= k 0) :done (do (pa (node/list)) (proc/sleep 20) (pg (- k 1)))))
(spawn (pg 6000))
(defn drain () (receive ([:ping] (drain)) (after 120000 :done)))
(drain)
EOF
  $BIN "$D/n$i.blsp" > "$D/n$i.err" 2>&1 &
  PID[$i]=$!
}
crashed=0
mknode 0 0; sleep 0.8
for i in 1 2 3 4 5; do mknode $i $seed; sleep 0.1; done
sleep 3
# wrong-cookie attacker hammering the seed's handshake
( for j in $(seq 1 40); do echo "(try (do (node/start :atk$j \"127.0.0.1:$((base+50+j))\" \"WRONG-cookie-16+x\") (node/connect \"x@127.0.0.1:$seed\") (proc/sleep 50)) (catch e nil))" | $BIN /dev/stdin >/dev/null 2>&1 & done; wait ) &
# churn: several kill+rejoin cycles
kill -9 ${PID[2]} ${PID[4]} 2>/dev/null; sleep 0.5
mknode 6 $seed; sleep 0.1; mknode 7 ${PORT[3]}; sleep 1.5   # n7 joins via n3 (not seed)
kill -9 ${PID[0]} 2>/dev/null; sleep 1                       # hub dies
mknode 8 ${PORT[5]}; sleep 0.1; mknode 9 ${PORT[1]}; sleep 1.5
kill -9 ${PID[6]} ${PID[1]} 2>/dev/null; sleep 1
kill -9 ${PID[3]} 2>/dev/null; sleep 1
# Harness rot is not a finding — it must not look like one. These node programs are
# heredocs inside a shell script, so `nest check` and `make check-corpora` (which scan
# .blsp files) cannot see them: when the v0.9/v0.10 namespacing waves renamed
# `node-start`/`register`/`nodes`, every node here died at startup and the script kept
# reporting `crashed=1` — indistinguishable from a real crash, and unnoticed for months.
# An unbound symbol means THIS FILE is stale, not that the runtime is broken. Same lesson
# as KI-42/KI-44 in brood-benchmarks, whose smoke gate checks for exactly this string.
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
# collect ALL exit codes (distinguish my SIGKILL=137 from crashes 134/139/132/101)
for i in $(seq 0 9); do
  kill -9 ${PID[$i]} 2>/dev/null
  wait ${PID[$i]} 2>/dev/null; EXIT[$i]=$?
  # A node slow to boot finds the peer it was to join killed already, as every kill here intends.
  # Only from n6 on: the ones before it join a hub nothing has killed yet.
  [ "$i" -ge 6 ] && [ "${EXIT[$i]}" = 1 ] && grep -q 'node/connect: .*Connection refused' "n$i.err" && { echo "RUN$RUN n$i joined too late: its peer was gone"; continue; }
  case ${EXIT[$i]} in 0|137|143|"") ;; *) echo ">>> RUN$RUN n$i exit=${EXIT[$i]} (CRASH?)"; crashed=1;; esac
done
# (not piped into the loop: `crashed` is set in THIS shell)
while read -r f; do crashed=1; echo ">>> RUN$RUN STDERR $f"; grep -iE "panic|segv|abort|use-after" "$f"|head -2; done < <(grep -liE "panic|SIGSEGV|segmentation|use-after|cannot unwind|RUST_BACKTRACE" n*.err 2>/dev/null)
[ -f .brood_crash_dump ] && { echo ">>> RUN$RUN CRASH DUMP"; grep "panicked at" .brood_crash_dump|head; crashed=1; }
echo "RUN$RUN crashed=$crashed exits=${EXIT[*]}"
[ "$crashed" = 0 ] && cd / && rm -rf "${D:?}" # kept when there is something to read
exit 0
