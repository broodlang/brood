# Changelog

All notable changes to the Brood toolchain (`brood`, `nest`, `brood-lsp`) are
recorded here. Versions follow [semver](https://semver.org); the full
engineering narrative lives in [`docs/devlog.md`](docs/devlog.md).

## v0.62.1 — windows that do not hold up other processes, quicker field reads, and fixes

Nothing in an existing program has to change, and 0.62.1 and 0.62.0 nodes link.

### Fixed

- **`gui/kernel` holds up only the process that calls it.** A program that sent its models to the window from many processes
  at once stopped every other process until the window had taken them. (ADR-1049)
- **`nest run --watch` waits for a save to be over.** A look at a file that was emptied and not yet written took its
  definitions from the running program until the next look. (KI-518)
- **An error out of `proc/offload` or `io/read-line` is the error that was raised**, not `[:error map]`, so `error-message`
  and `(get e :code)` answer as they do for any other. (KI-517)
- **`seq/pmap` raises when one of its workers is stopped** before it answered; it waited for good. (KI-516)
- **A `defdyn` name bound before its module is loaded keeps its definition** in a released program. (KI-515)
- **Under memory pressure the process that holds the most is the one stopped.** Memory that many values share was counted
  once for each of them. (KI-514)
- **A construct Brood does not have gets its hint inside a module too**, and the one for `loop` shows a named `fn`.

### Faster

- **`(get m :key)` with the key written in the source** takes about a third of the time on a map of 74 fields.
- **`<`, `>`, `<=`, `>=` and `=` of three arguments** make no list: 5 to 8 ns, where it was about 400.
- **A decimal number in a `table`** is stored in 44 ns, where it was 89, and read in 139, where it was about 205. Processes that
  read at once do not wait for each other. (ADR-1047)
- `seq/pmap` costs about a quarter more for each item, for watching its workers.

## v0.62.0 — deploy into a running program and take it back, opaque records, failures that are not branched on

### What an existing program has to change

`nest check` finds most of these, and an old name is an error that says the new one.

- **A search that finds nothing answers `nil`**, where it answered `-1`: `index-of`, `string/last-index-of`,
  `bytes/index-of` and `seq/index-where`. An index is true, 0 included, so `(when (index-of text "x") …)` now says what
  it reads as. `(< i 0)` and `(+ i 1)` on a search that failed raise; `(= i -1)` is a finding of `nest check`. (ADR-1015)
- **Branching on a failure is an error.** `if`, and with it `when`, `cond`, `and`, `or`, `not` and a predicate for
  `seq/filter`, raise on a failure instead of taking it for true: `(or (parse text) 0)` handed on the failure as if it
  were the number. Ask `failure?`. (ADR-1012)
- **Three calls that answered wrongly in silence are errors:** `(assoc m :k)` without a value, `index-of` or `includes?`
  on a map, and a `let` that names a dynamic variable (`binding` is what reaches it). `(cons 1 [2 3])` is the list
  `(1 2 3)`. (ADR-1013)
- **`deftype` is `type-alias`.** It names a type and makes none; `defrecord` makes one. (ADR-1019)
- **`sig!` is gone.** `:enforced` after a function's parameters, or in its `sig`, has its types checked at every call.
  (ADR-1021)
- **`defmulti` and `defmethod` are gone.** An ability looks at several arguments with
  `(defability Blend :dispatch [0 1] …)`. (ADR-1022)
- **`<`, `<=`, `math/min` and `math/max` compare a float with an exact number by their values**, as `sort` does. The float
  `0.1` is a little more than a tenth, so `(<= 0.1 0.1M)` is false. (ADR-1034)
- **A `(?` that opens no group raises** in a regular expression: lookaround, `(?m)` and a malformed group name matched
  nothing and said nothing. `regex/problem` says what is wrong with a pattern somebody is typing. (ADR-1011)
- **A map, a set and a record are printed in key order**, by `pr-str`, `str`, the REPL and `json/encode`. A test that
  compares printed maps may need its text again. The order `keys` and `map` walk in is not specified, as before. (ADR-1016)
- **The HTTP server refuses a body that is cut short**, 400 when it ends early and 408 when it stops coming. The handler
  saw it as if it were whole. In the client, an answer that stops short is a failure.
- **`nest new` asks before it overwrites a file, and `nest publish` before it sends what git does not have.** In a script
  both answer no: `--allow-dirty` publishes all the same. (ADR-1038, ADR-1039)
- **`std/sdf` is gone**, the native evaluator of signed-distance shapes. (ADR-1037)
- **Linked nodes upgrade together:** 0.62 and 0.61 refuse each other, as any two minor versions do. The first start of a
  project makes its startup image again.

### Added

- **`nest deploy NAME`** checks the project and loads what changed into the program started with `nest run --name NAME`.
  The servers it touches pause, change their state through `code-change`, and go on; no message is lost. It names the
  changes only a restart takes. **`nest deploy NAME --undo`** takes the last deploy back, a server's state through its
  `downgrade` clause. (ADR-1024, ADR-1025, ADR-1043)
- **A reload is all or nothing:** a file that raises while it loads changes nothing, and a function deleted from a file is
  gone from the program. (ADR-1018)
- **`(defrecord account (…) :opaque)`**, a value only its own module can build and look into. (ADR-1026)
- **A named `let` is a local loop:** `(let go (index 0) … (go (inc index)))`. (ADR-1017)
- **A type alias can have parameters:** `(type-alias (tree ?A) …)`. (ADR-1023)
- **`math/mod` takes any two numbers**, not integers alone. (ADR-1027)
- **`nest check --explain`** says under a finding about types who declares what was wanted, and how the value got the type
  it has. (ADR-1044)
- **`nest check` knows more:** a `=` that can never be true (ADR-1014), and the type of the impl a call of an ability's op
  runs (ADR-1045).
- **Windows:** `gui/presents` says where each paint's time went and when its picture was on the screen (ADR-1028,
  ADR-1042), the screens there are can be listed and full screen put on one of them, and a texture can be packed as BC7, a
  quarter of the card's memory (ADR-1040).

### Faster and smaller

- **The large parts of a startup image are packed**, to about a third of the disk; `./configure
  --without-image-compression` leaves them plain. (ADR-1041)
- **Native loops keep their values in registers** and read their facts once (ADR-1008), and exact arithmetic is answered
  without a call.
- **Discarded shared data is collected on its own**, without moving code, and the collector works harder as a memory limit
  comes near, so a program is not stopped for what it had already let go of. (ADR-1031, ADR-1033)

### Fixed

- **With `:frames-in-flight 2` a key waited for the graphics card**, up to a whole frame, in every window of the program.
  It reaches the program at once now, and its frame the screen about one frame sooner. (ADR-1046)
- **A damaged startup image could be read as if it were whole.** Each part has a checksum; a damaged image is made again,
  or named and deleted. (KI-513)
- **Native code:** wrong answers, aborts and lost parallelism found by the fuzzers and by use (KI-436, 439, 440, 442, 444,
  446, 476, 477, 481, 487, 496, 508).
- **Packages:** a `:path` dependency of a dependency, a module in a folder of one, and `nest native build` with either
  (KI-499, KI-500).
- **A full graphics card no longer ends every window**: the app is told which texture had no room. (KI-485)
- **The HTTP client sends a request again only when none of it was written**, and holds every response of a kept
  connection to the size limit (KI-484).
- **`nest mcp`, `brood-lsp` and the REPL:** renames and callers reach every spelling of a name, and what they answer is
  cut, named or refused where it hung or misled (KI-509 to KI-512).

The full list is in [`docs/devlog.md`](docs/devlog.md) and [`docs/known-issues.md`](docs/known-issues.md).

## v0.61.0 — Linux binaries for glibc 2.39, registry rows that reload their readers, named fn frames

**Fixed: the Linux x86_64 release starts on Ubuntu 24.04 and Debian 13 again.** v0.60.0's was built on
a runner with glibc 2.43 and needed it; a system with an older one printed `GLIBC_2.43 not found`. The
release is built on glibc 2.39 now (as the aarch64 one already was). `install.sh` reads the system's
glibc and installs the static build where it is older, fails if the `brood` it installed does not start
(it said `done` before), and finds the newest release without GitHub's rate-limited API. Each release
now ends by running the README's install line on clean machines: Ubuntu 24.04 and latest, Ubuntu arm64,
macOS arm64 and x86_64, and bare Debian, Fedora and Alpine containers.

**Fixed: a run with `BROOD_LINMAP=0` no longer shares cached code with default runs** (KI-435). The
expanded prelude, the stdlib image and the project image are keyed by the switches that change what
expansion makes, as the project image already was by the contract mode, so each mode has caches of its
own. `%expansion-modes` names the switches set. Default runs keep the caches they had.

**Added: `%levers` and `BROOD_LEVERS=1`**, what each optimisation lever did in a process: the
source rewrites it applied, the native arms the JIT installed, and whether the JIT's code
generator panicked (which turns the JIT off). `BROOD_LEVERS=1` prints them at exit. `ab-bench`
reads them on both sides: it aborts if either side's JIT panicked, and prints `levers differ:` under
a row whose rewrite counts changed, the check that a change reached the code it was meant for.
`ab-bench --switch VAR=VAL` A/Bs an environment variable on one binary.

**Changed: the profiler names an anonymous `fn`**, as `fn@MODULE:LINE` where it is written, so a
callback's time is its own and not the combinator's that called it (ADR-1004). Profiles of code that
hands closures to `seq/mapv`, `fold` or `into` read differently: less in the combinators, the rest in
the callbacks.

**Added: `(proc/flag :apart true)`**, for a helper process whose sender works on after its `send`: woken,
it goes to the least-loaded worker, which is woken for it, instead of waiting behind its sender on the
sender's worker (ADR-1003). `%sched-stats` counts such wakes as `:apart-wakes`.

**Fixed: a partial rebuild now reloads a module that read another module's registry rows.** A load
like `(def labels (vals (registry/entries :app/menu)))` reads no global of the module that registered
the rows, so editing that module used to leave the reader holding the old rows from the image. The rows
a load reads through `registry/entries`, `lookup`, `ranked`, `remove` or the face readers are now
recorded, and a reload that changes them (a row's value, a row added or gone) reloads their readers. The
first build after upgrading rebuilds the whole project once.

**Added: `registry/previous id key`**, the entry a reload took out from under `key`, while the module
that wrote it loads again (nil otherwise): a module that places what it registers by the order it came
in can keep a row's place across its reload. `settings/define` uses it, so **a setting declared without
a `:rank` keeps its place when its module reloads** instead of moving to the end of the default config
file.

**Added: `math/wrap`**, any number brought into `[0, span)` by whole spans (an angle into a turn, a
distance into a lap), where `math/mod` takes integers only.

**Fixed: `nest check` on a multi-clause function.** A macro call the expander had left as written inside
`(defn f ((a) …) ((a b) …))` no longer made the checker decline the file, as it does anywhere else (0.60.0
alone; KI-433's fix read the first clause as a parameter list).

**Changed: `tcp/controlling-process` answers whether the claim took**, `false` for a socket already
gone (closed, or closed with the process that owned it), and `tcp/set-binary` leaves a gone socket alone
instead of raising. The http server's worker for a connection its stopped accept loop still held now
exits quietly instead of dying at `tcp/set-binary`.

**Changed: `nest eval` runs the tests it is given only with `--test`.** Without it they have no scratch
home and would run against your real config, so they are refused (exit 2) with the flag named.

## v0.60.0 — b3d draws its own 3D scenes, the package manager split, Unicode 18

**Changed: a package's GPU library must be rebuilt.** wgpu is 31, and the table a kernel draws through is
version 3: brood refuses a library built for version 2, and an older brood refuses one built for 3. Build
it on this release's `brood-gpu-table`; for `b3d`, take its newest commit and run `make -C native`.

**Fixed: an abort in native code** ("a native activation the preempt unwound through could not be named"):
a program of several busy processes could die whole when one of them was preempted inside recursive
compiled calls while another defined something (KI-434).

**Changed: Unicode 18**, for grapheme clusters as for normalisation and width. **Updated:** every other
dependency, among them wasmtime 51.0.2 (three advisories), cranelift and rustls; a TLS client now offers
a post-quantum key share beside the classical one.

**Fixed: `nest check`.** A guard on an optional field is no longer called dead because the file's own
callers always pass it (KI-430); a function read before its argument's type was known no longer stays
"never returns" (KI-432); a call of a local named like a macro no longer makes the checker give up on the
file (KI-433). A `defn` with a docstring and no parameter list is an error, not a hang (KI-431).

**Removed: the 3D renderer** (ADR-992). The `b3d` package draws its own scenes now, through `[:kernel …]`. Gone: the
`[:scene …]` op, `gui/mesh` and the rest of its family, `gui/posed`, `gui/path-trace`, `gui/probe-*`, the
`gui/scene-*` functions and `editor/frontend/display-mesh`. `gui/scene-refusal` is `gui/kernel-refusal`, and a texture's
`:filter` is `:nearest` or `:smooth`. Move to `b3d-scene/display` and `b3d-scene/upload-mesh`.

**Faster: a program of a few long-lived processes** (ADR-993). Up to eight processes each collect as a lone
process does; before, they shared one process's budget, and nine workers each collected every 7K objects.
A wide fan-out is divided as before.

**Fixed: reading a list by index in a callback** (`(map (range (count xs)) (fn (at) (nth xs at)))`, or a `fold`)
is no longer reported as maybe `nil` under `--strict`, a `fold`'s accumulator is no longer trusted as
an index, and a local named `each` or `fold` is not taken for the prelude's (ADR-988, KI-429).

**Fixed: an early return at the top of a function** (`(defn f (x) (when (nil? x) (error …)) …)`) narrows the rest
of the body, and the result callers see, as it did inside a `let` or a `do` (ADR-986).

**Fixed: false warnings on a function that calls itself from both branches of an inner `if`**
(KI-428), and a declared result after an early return inside `try` (ADR-985).

**Fixed: the checker reads a `let` the same way everywhere** (ADR-984, KI-427). A test stored in a name
now narrows a function's result as well as its body, an early return (`(when (nil? x) (error …))`) counts
for a declared result under `--strict`, and a local function called by one bound before it is
checked for that call too.

**Added: `nest check --watch`** stays up with the project loaded and checks again on every save
(ADR-980). **`os/exec`** replaces the process with another program.

**Fixed: `nest check` after an edit** kept warnings that a changed deprecation, type, privacy or
foreign signature had made wrong, and could fail on a `circular (:use …)` that is not there (KI-425).

**Faster: a `receive` whose clauses share tags.** The filter that passes over messages no clause can
take, without rebuilding them, holds eight tags and was switched off by a `receive` with more than
eight clauses. It counts different tags now, so thirteen clauses on `:api` and a few others keep it: a
large message waiting in the mailbox is no longer rebuilt each time another one arrives.

**Added: `http/request`, `fetch` and `post` take `:timeout-ms`**, how long the server may say
nothing; the default is the new setting `http/*response-timeout-ms*` (30 s, as before, when it was
fixed in the code). A call that works for minutes before it answers can be waited for.

**Changed: `sse/connect` sends `[:sse-open status headers]`**, not `[:sse-open status]`: the response
head's headers (names in lower case) were read and dropped, and an API's request id or rate limits are
only there. A `receive` that matches `[:sse-open status]` needs a third place. `with-events` passes
it on.

**Changed: the package manager is six modules (ADR-975).** Public names that moved:
`package/registry-install`, `registry-enhancers` and `registry-latest-version` are
`package-install/install`, `enhancers` and `latest-version`; `package/fetch-bytes` and `tree-hash`
are in `package-cache`, `module-files` and `record-ns-packages` in `package-roots`,
`signature-verdict` in `package-registry`. `nest check --fix-renames` rewrites them. Also fixed: a
failed download or a wrong checksum no longer deletes the copy already in `_deps/`.

**Added: `nest new` and `nest update-tooling` install the `brood-debug` skill** beside
`writing-brood`. Also new: `seq/list-chunks`, `vcs/git-tracked-files`, `project/read-manifest`,
`project/manifest-options` and `project/source-module`.

**Fixed, in the tools:** `nest rename` no longer skips a directory that holds a `.gitignore`;
`nest publish` leaves out tracked files deleted from the work tree; `nest test FILE --cover-lines`
counts code that never ran; the debugger takes breakpoints changed while the program runs;
structural edits know `#{…}`; `nest update-brood` offers a release over its own pre-release. A
remote observer and the program it watches must run the same build: their replies changed shape.
`./configure --without-jit` and `--without-stdimage` now reach `nest` and `brood-lsp`, not only
`brood`.

**Added: `file/stat` gives `:ino`, `:dev` and `:mtime-ns`.** The inode and device numbers say
which file a path names (the same pair before and after a write: it was written into; a new one:
it was replaced by a rename), and `:mtime-ns` is the last-modified time in epoch nanoseconds, as
fine as the file system keeps it, so two writes inside one millisecond are told apart. Off unix
`:ino` and `:dev` are nil.

**Added: bracket errors say where the bracket belongs (ADR-789).** An unclosed delimiter names
the later line its body was left at, read from the indentation: ``unclosed list: `(let` opened at
2:3 is still open when line 5 starts `(defn b` at column 1 — `))` are missing before line 5``.
A wrong closer names the expected one and its opener (`unexpected ')' — expected ']' to close the
vector opened at 2:8`), and an extra closer at top level the form it falls after.

**Added: edit Brood by whole top-level form (ADR-789).** `nest mcp` serves `list-forms`,
`read-form`, `replace-form`, `insert-form` and `delete-form`, and `nest form list|read|replace|
insert|delete` does the same from a shell (the new form on stdin). A form is named by what it
defines (`parse`, or `defn parse`); a new form must read as exactly one form, is formatted, and a
refusal writes nothing. **Changed:** `nest mcp`'s `write` and `edit` refuse to leave a `.blsp`
that read unreadable, with the reader's message and its position in the new text.

**Added: `nest check-syntax FILE…` (ADR-789).** The reader alone, no project load: silent and 0
when every file reads, the first read error of each that does not and exit 1 otherwise.
`--claude-hook` reads a Claude Code hook payload on stdin and exits 2 with the message on stderr.
`nest new` and `nest update-tooling` now merge the `brood` server into `.mcp.json` and that hook
into `.claude/settings.json`, keeping what is there; a second run changes nothing.

**Changed: `nest test --watch` waits on the OS.** It watches each directory holding a source or
test file (`file/watch`, ADR-782) and reruns when a save is reported, instead of reading every
file's mtime five times a second; a slow look every 5 s is the backstop.
**Added: the profiler attributes time to Brood functions (ADR-791).** `(profile/run thunk)` runs a
thunk under the sampling profiler and returns its profile; `(profile/report profile)` prints the
top functions by self and by total time, `(profile/functions profile)` gives the same as data and
`(profile/folded profile)` folded stacks for flamegraph.pl, inferno and speedscope.
`(profile/start)` … `(profile/stop session)` profile any region, and `(profile/sample ms {:pid
pid})` a running program from outside it. `nest profile FILE` now prints the report too. The
samples themselves are fixed: a stack now holds every frame around the running code — native
(JIT) callers, and the frames outside a builtin that called back into Brood — and a sample is
worth the ticks since the process's last one, where code reached through a nested driver used to
be sampled once per call. **Breaking:** `dev/profile->folded` is `profile/folded`, which takes a
profile (`{:stacks histogram}` for a bare `dev/profile-stop` result).

**Added: signed-distance scenes evaluated natively (ADR-787).** The `sdf` module takes a model of
shapes and joins LOWERED to flat records (`sdf/record`, `sdf/material`, `sdf/field`), checks it
(`sdf/check`), evaluates its distance, region and material at points (`sdf/probe`) and marches it
into a G-buffer on every core, off the scheduler (`sdf/bake`). The arithmetic is b2d-sculpt's, bit
for bit, so a native bake is byte for byte the Brood one and does not depend on the thread count;
b2d's `gbuffer` uses it when the model lowers and marches in Brood otherwise.

**Added: a headless window the GPU draws, `BROOD_GUI_HEADLESS=gpu` (ADR-798).** A program that
opens a window gets none, as under `=paint`, but its frames are drawn by the GPU painter (the
pipelines and passes a window's frames go through) into a texture of the window's size on the
machine's own GPU: no display server, compositor, focus or unlocked screen. `gui/capture` reads
that frame back and `BROOD_GUI_DUMP` writes every painted one, as from a window. The adapter is
named once on stderr; with no hardware GPU (or without `gui-gpu`) `gui/open` fails rather than
hand back the CPU painter's picture (`BROOD_GUI_GPU=1` accepts a software adapter, as a window
does). Nothing is presented, so nothing waits for a vertical blank, and no input arrives.

## v0.59.0 — shadow like other languages, named fn, smooth textures, 3D meshes

**Added: smooth textures (ADR-783).** `(gui/texture id image {:filter :smooth})` — and the same
options map on the `rgba w h` form and on `editor/frontend/display-texture` — makes a texture's
sprites filter bilinearly, so a painted or photographic sprite drawn scaled or turned keeps
clean edges; edges fade by coverage, never fringing dark. `:nearest` stays the default, for
pixel art. Both window painters and the browser page honour it. **Breaking:** a display map's
`:texture` entry is now called `(f tex rgba w h filter)`, the attach protocol's `[:texture …]`
message carries the filter, and `%gui-texture` takes it as a sixth argument.

**Added: 3D meshes in a frame (ADR-786).** `(gui/mesh id spec)` uploads a skinned, morphable mesh
as the little-endian attribute bytes a glTF buffer holds (positions, normals, uvs, tangents,
joints and weights, indices, morph targets), and a `[:scene x y w h spec]` op draws meshes into a
pixel rect with a camera, directional lights, joint palettes and a fixed skin, standard, cutout or
blend material, composited in op order with the 2D ops around it. Both window painters draw it
(the GPU with depth and 4× multisampling, the CPU painter in software); the browser tab does not
yet. A display map's `:mesh` entry and the wire's `[:mesh …]` / `[:mesh-free …]` messages carry
meshes to a served app's window.

**Changed: a module's own definition shadows a name the language ships, with no declaration
(ADR-784).** `(defn drop …)` in a module just works: bare `drop` there is yours, `/drop` the
language's. The `(:shadow …)` header clause is gone (a header that writes one is refused, saying
why). An imported name the language also ships is used bare once it is named:
`(:use version :only [compare])`.

**Added: named `fn` (ADR-785).** `(fn name (params) body…)` calls itself by `name`:
`((fn fact (n) (if (= n 0) 1 (* n (fact (dec n))))) 5)` is 120. A local loop no longer needs
`letrec`.

**Removed: `editor/treesit/block-entry-holds?`** (deprecated in v0.57, ADR-766). Ask
`indent-entry-holds?` with the chain: `(indent-entry-holds? entries [parent node] 1)`.

**Fixed: a lambda parameter named like a macro (`(fn (match) …)`) no longer makes the checker give
up on the whole file.** The caller-derived pass read the parameter list as a macro call, declined
every derivation in the file, and `--strict` then reported a widened type in an unrelated function.

## v0.58.0 — file/watch, faster contracts, words by syntax

**Added: `file/watch` and `file/unwatch` (ADR-782).** A process watches a file or a directory and
receives `[:file-watch handle path kind]` (`:created`, `:modified`, `:removed`) as it changes,
instead of polling `file/size`. A file is watched through its directory, so one that does not exist
yet can be watched and a delete-and-recreate or a save-by-rename is seen; bursts coalesce to one
unreceived message per kind; the watch ends with its process. One OS watcher serves the runtime.

**Added: `file/slurp-bytes-from` (ADR-781).** A file's bytes from a byte offset, at most a
limit of them: what a follower of a growing log reads, instead of the whole file each time.

**Dependencies: wasmtime 51 and cranelift 0.138**, plus every semver-compatible update. The
wasmtime release fixes eight advisories, among them a guest aborting the host through a stale GC
heap pointer (GHSA-43j2-gcp4-m22g) and unbounded memory growth from empty WASI writes
(GHSA-5m8g-xhq4-4h93). regex 1.13.2 fixes wrong match offsets for alternations whose branches
start with the same repetition. num-bigint stays at 0.4, since bigdecimal and num-rational are
built on it, and skrifa stays at swash's version.

**Added: `vcs/*untrusted*`.** Bound true, the git backend asks its questions with the
repository's `core.fsmonitor` switched off, so a checkout that arrived as an archive cannot run
a program its `.git/config` names when a tool lists its files or reads its status. Unbound, a
builtin fsmonitor still speeds `status` up. `vcs/changed`'s diff also passes `--no-ext-diff`.

**Changed: a word is letters and digits plus what a word syntax adds (ADR-774).** As in Emacs,
`editor/buffer/forward-word` and `backward-word` now stop at `_`, `-`, `.`, `'` and every other
character that is not a Unicode letter, number or combining mark, unless the word syntax passed to
them declares it: `(forward-word buf {:word-chars "'"})`. Both take the syntax as a new required
argument (nil adds nothing). New: `text/word-char?`, `text/forward-word`, `text/backward-word`,
`text/word-bounds` over a rope or a string, on the native `%skip-word`. The REPL's line editor
moves by the same notion (`lineedit-init`'s `:word-syntax` option), so `foo-bar` is two words
there too; `:word-mode :path` still moves and kills by whole path component.

**Changed: `editor/buffer/buffer-markers` answers the stored marker map** when every position is
already in range (edits keep them so), not a fresh copy each call, so a memo keyed on it hits.
It still clamps a position past the end.

**Faster: an armed contract costs a bedit key ~0.5 ms, down from ~2.3 ms (ADR-773).** A call
site caches a contracted function's original behind its shim, so a call whose arguments the
kernel vouches for skips the dispatcher, and native code links to the original the same way;
the result is still checked, with the same errors and blame. The kernel now reads the whole
type grammar but `rec` — a `defrecord` name, a sealed ability, `tuple`, `map`, `set`,
`seqable`, `len`, `(int lo hi)`, `and`/`not`, and a value's parts all the way down — so a
record-typed argument no longer runs the Brood `type-matches?` walk (~90 000 instructions a
call before). bedit's key at 213×49: ~5.6–7.0 ms → ~4.0–4.2 ms armed, ~3.4–3.8 ms unarmed.
**Added: `BROOD_CONTRACT_WALK_TRACE=1`** names each declared type a contracted call could not
have decided natively, and `scripts/contract-cost.sh` (Diagnose `what=contract-cost`) counts
instructions per armed call per declared shape.

**Fixed: `nest test FILE:LINE` on a test's `(test "…"` header line runs that test,** not the one
before it. A test's recorded line is its first body form's, so its header sat above it; the
selector now reads the file and maps a line inside a `(test …)` form to that test.

**Fixed: `nest format` dropped a comment between a clause's pattern and its `:when`.** The
formatter now decides a clause by context, so `(:error …)` and `(_ …)` clauses lay out like the
others; run `nest format` once. **Fixed: `(str "v" 1)` compiled a clause that never matches** — a
literal that is not a string in a string pattern is refused, naming `"1"` and `^1`.

## v0.57.0 — string patterns, and a dead string clause fails compilation

**Added: string patterns, `(str "GET " path)` (ADR-770).** A pattern written like the `str` call
that builds the string: literal ends, and at most one part — the slot — matched against what
lies between them. `(str stem ".blsp")`, `(str "<" tag ">")`, `(str "exact")`; a pin is an end
known when the match runs, `(str ^marker body)`, and a nil pin matches nothing. It works in
`match`, `fn` heads, refutable `let` and `receive`. **A clause an earlier string pattern makes
unreachable fails compilation** — `(str "+" _)` before `(str "+++" _)`, the ordering mistake a
`cond` over `string/starts-with?` cannot catch — at the top of a clause, in an `fn` head, inside a
message vector or between `(or …)` alternatives. A second slot, `&`, and `(str (or "a" "b") _)`
are refused naming the spelling that works.

**Changed: the formatter lays a clause's body under its pattern** when it does not fit after it,
and keeps `:when guard` on the pattern's line. Run `nest format` once after upgrading.

**Fixed: re-indenting leaves no one-line string at column 0.** A string that begins a line (a
TOML array element, once indentation is stripped) was read as verbatim content, like a heredoc's
body, and not indented. **Fixed: `test/purge-stale-temp` skips a leftover it cannot remove**
instead of failing the test file's load.

**The tree-sitter indenter reads a half-typed buffer (ADR-762).** Typed a line at a time, a
block is still unclosed and the parse broken; RET after an unclosed `{`, `(` or `[` landed a level
short, a closing `}` stayed a level deep and keyword blocks indented by luck. What is still open
is now read off the parse's tokens (new primitives `%tree-sitter-tokens` and
`%tree-sitter-tree-tokens`) and matched as a stack: the delimiters always, and a language's
keyword `:pairs`, `:clauses` and `:modifiers` when its indent spec names them. A `\` continuation
adds its level once. **Fixed: `%tree-sitter-spans` reports no empty span** for a node the parser
inserted while recovering.

**Five capabilities a language mode was missing.** `sexp/enclosing` descends through a quote,
quasiquote or unquote, so a backquoted body indents from its own paren (ADR-763).
`highlight-spans` and `lisp-line-lexer` take a dialect's docstring places, `:docs` (ADR-764). A
face selector's `:has` asks for a child, so Rust's `///` can be a doc (ADR-765). An indent
spec's `:blocks` and `:brackets` take a kind in a context, `{:kind :then :parent-not :rescue}`
(ADR-766). `:token-blocks` counts keyword `:pairs` on a clean parse, for blocks bounded by sibling
directives like HEEx's `<% … do %>` … `<% end %>` (ADR-767).

## v0.56.0 — one contract mechanism, checked across modules

**Removed: `defbehaviour` and the `(:implements …)` header clause (ADR-761).** `defability` is
the one contract mechanism: a module contract is an ability over a value the module defines,
and its bodyless ops are required, checked at the `impl`. `reflect/behaviour-ops` and the
`*protocols*` registry go with them; `(:implements …)` in a header is refused with a message
naming `defability`.

**Fixed: an `impl` is checked against an ability declared in another module.** A missing
required op or a wrong arity is reported where the contract is implemented, per dispatch id: an
op another `impl` provides for the same id, in the file or a loaded module, is not missing.

**Fixed: an `impl` that names its ability qualified dispatches.** `(impl web/session/SessionStore
…)` registered its methods under a key dispatch never read, so every call raised "no impl".

**Fixed: `system/reload-defs` re-runs a top-level `impl`,** so an edited method takes effect on
save.

**Fixed: checker false positives.** `(get m :k)` types a parameter as `(:k m)` does; a field
guard narrows under `and`; a bare truthiness test leaves an unknown field unknown; a private
helper is typed under each call's own arguments; two same-named records in one file keep their
own types.

**Added: `:skip-unless` on `describe`/`test`** — a test a runtime fact skips still registers,
with its reason. **`map/shape-problems`** reports a map's missing, unknown and invalid keys with
a "did you mean"; **`text/after-line->char`** names a line's end. `%gui-size` answers `(tuple int
int)` and `%image-thumb` its decoded shape.

**Changed: the indenter** hangs brackets, indents a heredoc's first line, and tree-sitter nodes
carry the field they fill.

**Added: `nest check` flags a literal whose own space doubles `io/puts`'s separator.**
`io/puts` and `io/write` put one space between their arguments, so `(io/puts "count = " n)`
prints `count =  5`; the finding is `:suspicious`. Two or more spaces read as layout and pass.

**Fixed: four false checker findings on pattern clauses (KI-402, KI-403).** A clause-style
`defn` no longer reports "no clause accepts" for a record passed to a map pattern, `nil` passed to
`(& r)`, or bytes passed to a `(bytes …)` pattern. `((:a) 1) ((n) :when (int? n) n)` no longer
reports its guard as "can never be true". In the editor, an `&optional` default and a bytes
segment's size are references, not binders, for goto and rename.

**Changed: two malformed patterns are compile errors (KI-404).** `&optional` in a vector pattern
(`[a &optional b]`, which never matched) and anything after a record pattern's field map
(`(record p {:a a} extra)`, which was ignored) are refused by name.

## v0.55.0 — recursion as deep as memory allows, a project cut into contexts, a slick terminal

**Fixed: a deprecated name is reported whether its module came from source or an image.** A
module materialised from a startup image lost every `(meta …)` fact, so `nest check` reported a
call to a deprecated function only on a cold check.

**Fixed: a cold `nest check` loads each project module once.** It loaded them twice, printing
`[reload] macro … redefined` for each project macro (every package CI run of `store` did).

**Fixed: `nest publish --bump` says `bumped to v0.9.7`**, and nest's other messages lose their
doubled spaces.

**Added: a project read and cut as contexts (ADR-752, ADR-753, ADR-754).**
- `nest deps` reads the project's module graph as contexts by name — `display` is a context,
  `display/panebody` one of its details — and lists every reference from outside a context into
  its details, the groups of contexts that reach each other, and the busiest context edges.
  `--check` exits 1 on a reference into another context's detail.
- `(defdelegate name (params) target)` defines `name` to call `target/name` with the same
  arguments (`:as other` for `target/other`); optional and rest parameters are forwarded, and
  the call stays late-bound.
- `nest rename-module FROM TO` renames a module wherever it is named — qualified references in
  code and quoted data, header clauses, `` `FROM/…` `` and `[[FROM/…]]` in prose — leaves a
  local of the same bare name alone, and moves the file to the new name's path.

**Fixed: a module's functions keep their module through the startup image (KI-399).** A
function a module defined on the VM recorded no authoring module, so a contracted std function
loaded from the image had no contract boundary of its own and, on the tree-walker, a contract
error was reported at a line of `std/contract.blsp` instead of the caller's call.

**Changed: a module is not told about its own deprecated names (KI-400).** `nest check` reported
a use of a name the same file deprecates only on its cached path; now neither path does. A use
from another module is reported as before.

**Removed: `BROOD_TRACE_GCBLOCK`.** The GC-block depth it traced is gone; nothing read it.

**Changed: recursion is as deep as memory allows, and the non-tail lint is gone (ADR-751).** A
non-tail recursion used to stop at fixed caps — about a million VM frames, half that on the
tree-walker, and far fewer through `map`/`fold` callbacks or a `try` body. Now each process's
call stack (its frames, and the native stack callbacks grow onto heap-backed segments) may
hold a quarter of the memory the runtime may use, or the process's `:max-heap`; past it,
`recursion too deep` (`E0044`) names what it held. A runtime with no memory limit takes a soft
one from its machine. The `:non-tail-recursion` checker category is deleted: remove
`(check-allow :non-tail-recursion …)` wrappers (the form inside stays) and the category from
any `:check` policy or `(:check-allow …)` clause. `BROOD_STACK_BUDGET` is gone.

**Fixed: `nest rename mod/old mod/new` renames the global, not only the token.** A bare
`nest rename old new` renamed the definition and left every `linkview/old` in other modules
calling a name that was gone; renaming the qualified token did the opposite. A qualified OLD
now renames that module's global: its definition and bare references in its own file (a local
spelled the same stays), the bare references and the `:only`/`:exclude` entry in a file that
`:use`s it, and every `mod/old` — quoted, under an `:alias`, project-rooted, and in prose. A NEW
in another module is refused, pointing at `nest move`. And `nest move` takes a definition made
by a definer reached qualified, `(theme/defchrome face …)`, as it does a bare `def…`.

**Fixed: `if-let`, `when-let`, `if-some`, `when-some` and `with` refuse a malformed
binding.** They took `first` and `second` of it, so `(when-let (a 1 b) …)` dropped `b`,
`(if-let (a) …)` bound `a` to nil and `(with (a) …)` ran its body; `let` already refused all
three. Each now fails at expansion, naming the form and the binding it got. In the same
way an `&optional` parameter `(a 1 2)` dropped its `2` and `(sig f)` declared nothing; both
now fail, naming what they got.

**Fixed: errors name the function as its caller writes it.** `string/format`'s errors began
`format:` (the source formatter's name, which its own docstring says it avoids), and twelve
module functions began theirs with the bare name — `stream/fold` said `fold:`, the prelude's
different `fold`; likewise `stream/each`, `task/await`, `math/mod`/`pow`/`sqrt`,
`seq/reduce-while`/`sample` and others. And `(receive … (after -5 …))` was told its timeout
"must be an integer"; it now says non-negative.

**Fixed: `csv/encode` keeps a row of one empty field.** It was written as an empty line,
which `csv/decode` skips as no row, so `[["a"] [""]]` came back `(["a"])`. It is now written
`""`. Found by encoding and decoding 3,000 random tables; the datetime round trip
(epoch → ISO 8601 → parse) held at every instant tried.

**Fixed: `encoding/base64-decode`, `base64-url-decode` and `hex-decode` answer a failure
for bytes that are not text.** Valid Base64 or hex of a binary payload raised
`%utf8-bytes->string: invalid UTF-8` from inside them, though each promises a string or a
failure; it is now a failure naming the decoder and pointing at its `-bytes` twin. And
`string/bytes->`'s own error names `string/bytes->` and the `:lossy` option. Found by a
battery of hostile texts through every std parser (22 of them), which found nothing else.

**Fixed: `json/decode` names a character that starts no value.** A stray `}`, a trailing
comma's `]`, `NaN` or a NUL each read as `json: invalid number ''` — the number parser was
the dispatcher's last resort and had consumed nothing. They now read
`json: unexpected "}" at index 0`. A JSON fuzz (5,000 round trips, 37 hostile texts, 100,000
levels of nesting) found nothing else.

**Fixed: `string/->number` reads a ratio.** It is documented as the inverse of `str`, yet
`(string/->number (str 1/2))` was a failure. Text in the reader's ratio shape (`-7/3`, a
signed integer over a positive one) now parses, `4/2` to `2`; the checker types such a
literal as a number. Found by a numeric-identity oracle, which also caught `math/mod`'s
docstring contradicting itself (the code is Euclidean — never negative — and the comment
said the sign follows the divisor).

**Fixed: `brood-lsp` survives a message that is not JSON-RPC.** One well-framed but
unparseable message ended the session (`malformed JSON-RPC message`), and the editor lost its
language server. The frame is read to its length, so the stream is still in step: the message
is now skipped with a note on stderr. A broken header still ends it, since nothing after one
can be read. Found by driving the server with hostile documents, positions and frames; every
other request in that drive was answered.

**Fixed: a nest refusal names the command, not nest's source.** `nest doc no-such-module`
printed `std/tool/docs.blsp:583:59: error: doc: cannot find module …`, a place in the tool's
own source; `nest new` and `nest eval --in` did the same. A refusal the tool raises now reads
`nest doc: cannot find module …` (exit 1); a fault in the tool, or an error in the user's own
code under `nest eval` or `nest run`, keeps its location.

**Fixed: `brood file.blsp` reports a parse error once.** The pre-run check read the file
first and reported it, then the run read it again and reported it a second time.

**Fixed: an error in `reflect/eval-string`'s source is located in `<string>`.** Its forms
took the name of whatever file was loading, so an error reported the caller's file with the
string's line and column — `caller.blsp:1:25`, a place where nothing failed — and under
`nest eval` some errors pointed into `std/tool/nest.blsp`. They now read `<string>:1:25`, as
`reflect/read-string`'s parse errors already did; one raised inside a std function keeps
that function's file.

**Fixed: a keyword reducer fits a multi-clause callee.** `(reduce xs {} :a)` was "no clause
accepts these arguments": `reduce`'s call is matched against its two clauses, where a keyword
literal read only as a keyword, though `(:a acc item)` is a lookup with a default. It now
reads as keyword-or-function there, and still rules out a clause that wants an int.

**Fixed: a string where a sequence belongs is refused by the function called.** `(into ""
xs)` answered a list and `(append "" xs)` or `(reverse "")` treated `""` as an empty list,
while a non-empty string failed inside `rest`, `apply`, `%map-into` or `%raise`, naming a
function the caller never called. `into`, `vec`, `reverse`, `append`, `fold`, `reduce`,
`map` and `seq/filter` now each raise `NAME: expected a sequence, got string`, with the hint
to walk it through `string/->list`; so do `take`, `drop`, `any?`, `every?`,
`seq/take-while` and `sort` (`(every? "" f)` was `true`), `last`, and the `seq/`
walkers that answered an empty value for `""` (`partition`, `zip`, `interleave`, `flatten`,
`find`, `dedupe`, `pmap`, `split-at`; `drop-while` handed the string back) or named an
inner function (`distinct` said `fold`, `sort-by` `map`, `max-by` `rest`); `set/union` and
`set/difference` refuse a base that is not a set. And what is not a map is refused
by `merge`, `keys` and `vals` — `(merge [1 2] {:a 1})` answered `[1 2 [:a 1]]` — and a map
by `sort`, which answered `nil` for `{}`. Found by a checker-soundness oracle: random expressions
that run must draw no type finding, and these ran where the checker said they could not.

**Fixed: two formatter bugs found by formatting random readable text.** `~ @z` — unquote
of the symbol `@z`, since `@` is a symbol character — was printed `~@z`, which reads as a
splice of `z`: formatting changed the code's meaning. And a list opening with a comment laid
out differently with a space before the comment than without, so `( ;c` formatted to `(;c`
and that formatted differently again. Each pass now reads back to the same forms and a second
pass changes nothing, over 8,000 random inputs.

**Fixed: `doseq` and `fold-for` errors name `doseq` and `fold-for`, and `for` refuses
`:let`.** An unpaired binding in either reported `for: binding … has no collection`, naming
the check they share rather than the form written. And a keyword clause `for` does not have
(`:let`, `:while`) bound as a literal pattern over its "collection", so it surfaced as an
unbound name or an empty result; it now fails, naming the two clauses there are.

**Fixed: `(check-allow :typo …)` is reported.** A category the checker does not know
suppressed nothing and said nothing, so a misspelt `:type-mismach` left its lint on with no
explanation; the header's `(:check-allow …)` clause already reported one. The form now does
too, as does a `(check-allow)` with no category. One test used `:arity`, which never existed
(an arity finding is a `:type-mismatch`).

**Fixed: the checker no longer dies on a malformed form.** A bare `(let)` or `(letrec)`, a
`match` with an empty clause and a top-level `(check-allow)` indexed past the end of a form,
so the whole advisory pass ended in "checker internal error" and reported nothing else in the
file. And a caught checker panic with stderr piped to a reader that had already exited
(`brood --check f | grep -q …`) aborted the process with a core dump, from the crash
reporter's own `eprintln!`; that line is now written best-effort.

**Fixed: `nest fetch`, `nest update` and `nest tree` cover `:dev-dependencies`.** A project
with only dev dependencies answered "no dependencies declared" and locked nothing, and
`nest update` in a project with both wrote a lock without the dev ones (setup re-added them
on the next run).

**Fixed: a compile error inside a module a qualified reference loads names the module's
line.** `(lazylib/ok 1)` loading a `lazylib` that does not compile reported the error at the
caller's `(lazylib/ok 1)`; it now reports `lazylib.blsp:6:8`, and the pre-flight check's
finding, at the referencing form, names that line in its message.

**Changed (breaking): a bare use of an import spelled like a language name declares it
(ADR-750).** `(defmodule m (:use version))` then a bare `(compare …)` used to call
`version/compare` with a warning on stderr; now it fails compilation, naming both meanings,
until the header adds `(:shadow compare)`. A module that never writes the name bare is
unaffected; `:exclude` keeps the language's. `BROOD_NO_SHADOW_WARN` is gone with the warning.

**Changed (breaking): a module that defines a name the language ships declares it (ADR-735).**
`(defmodule m) (defn get …)` now fails compilation, naming the clause to add; with
`(defmodule m (:shadow get))` it works as before — the module's `get` inside `m`, `/get` for the
root one. This replaces ADR-423's warning, which covered only macros. 47 std definitions now
declare theirs; a downstream module that owns `get`, `keys`, `fields` or `update` adds one line
to its header.

**Changed (breaking): a local binding shadows a macro (ADR-734).** `(let (when f) (when x))`
and a parameter named `cond` called as `(cond …)` now call the local, as a local named like a
function always did; before, the macro ran and the local was silently ignored. **Binding one of
the eight evaluator forms** (`def do fn if let letrec quote quasiquote`) **fails compilation**,
naming it — such a local could never have been called.

**Added: `url/resolve` (ADR-733).** `(url/resolve base reference)` is the absolute URL a
relative reference names, by RFC 3986 §5 (the strict reading): what a client does with a
relative `Location` header. A base without a scheme raises.

**Fixed: an anonymous `fn`'s typed parameters are checked.** `(fn (x:int -> string) …)`
bound its parameters and was checked by nothing, though typed parameters were documented for
`fn`. Its body is now checked under `x : int`, its result held to `string`, and the lambda is
the value `(int -> string)` wherever it is bound or passed: `(fn (x:int) (string/upper x))`
and `(let (f (fn (x:int) …)) (f "s"))` are reported. Passed to a combinator, it is held to
what the combinator hands it, as a named callback is: `(map strings (fn (x:number) …))` and a
two-parameter typed `fn` given to `map` are reported. No runtime contract guards an anonymous
`fn`; it expands to `(%typed-fn 'SIG (fn …))`, an identity the compiler drops, so a typed
`letrec` loop compiles as before.

**Fixed: a helper from another module is typed by its call.** A loaded function whose
inferred result says little — a bare `number`, or a cover like `ordered` — is re-typed under
each call's arguments, as one in the same file already was. pong's `(defn clamp (x lo hi)
(max lo (min hi x)))` read `ordered` from its tests whatever went in; `(clamp 1.5 0.0 2.0)`
is now `float`. pong's strict findings drop from 38 to 32.

**Fixed: types shown as written.**
- `reflect/type-signature`, and so hover and `nest mcp`'s `lookup`, shows a polymorphic
  declaration with its type variables: `math/clamp` is `(?A ?A ?A -> ?A)`, where it read
  `(any any any -> any)`, and `math/min` is `(& ?A -> ?A)`, where it read
  `(& ordered -> ordered)`. Pasted back, the old text declared a weaker function.
- `reflect/expr-type`, and the live type hint an editor shows for an expression, reads an
  anonymous `fn`'s typed parameters: `(fn (x:int -> string) …)` is `(int -> string)`, where
  it read `(any any any -> string)` (each typed binder was taken as a variable named
  `x:int`, and `->` and `string` as two more parameters).

**Added: named regex groups (ADR-732).** `(?<name>…)` and `(?P<name>…)` in a pattern; a match
from `regex/find`, `find-all`, `rope-find` and `rope-find-backward` carries `:named`, each
name's keyword to its group; `regex/replace` templates read `${name}` (and `${12}` for a group
past 9).

**Added.**
- `memo/defmemo-by`: one remembered answer per key, valid while that key's input is unchanged — a hash of a small key and one `=`, and no key evicts another (ADR-741).
- `table/tally`: several integer counters under one key, bumped under one lock (ADR-742).
- `reflect/bound-value`: a name's value found as `bound?` finds it, or a default, in one lookup (ADR-743).
- `term/title` (OSC 2, the shell's title saved and given back) and `editor/frontend/display-configure`, one way to set a title in a window, a terminal or a thin client (ADR-736).
- `editor/display/chunk-ops` and `splice-inline`: highlighted text laid out at the line's tab stops and cell widths, inline hints as virtual chunks (ADR-737).
- `reflect/internal-name?`: a `%`-name, bare or qualified (ADR-737).
- The terminal's answers (DA1, kitty flags, DECRPM, XTVERSION, DECRQSS, OSC 10/11/12) are read as replies, never keys; M-], M-P and M-_ are keys again (ADR-740).
- `term/preferences`, `term/reported-colors` and `term/color-scheme-of`: the terminal's own colours as it reported them and the light or dark scheme its background asks for, in the shape of `gui/desktop-preferences` (ADR-744).
- A keymap names itself and groups its keys: `editor/keymap/keymap-describe`, `keymap-bind`'s optional group, `keymap-name` / `keymap-groups` / `keymap-entries`; the merges carry them (ADR-745).
- `std/vt` plays left and right margins: DECLRMM (mode 69), DECSLRM (`CSI l;r s` in it), and SU/SD, IND/RI, a line feed at the bottom margin and IL/DL confined to them; it answers DECRQM (`CSI ? n $ p`) for every mode it has, 0 for the rest. Cross-checked against the terminal tests' model on the same bytes (ADR-747).

**Faster.**
- `registry/ranked` keeps one order per registry: a hit 2.6 → 1.3 µs, sixty-one registries read in turn ~200 → ~90 µs (ADR-741). `reflect/call-if-bound` resolves its name once (ADR-743). `table/incr` copies its key only to insert it.
- The CPU painter blends text by table: a full 1080p redraw 19 → 9 ms grayscale, 39 → 12 ms subpixel; a scroll copies its rows in place (ADR-737).
- The CPU painter keeps its canvas through a resize and draws only what moved or is new (a 1080p configure 22 → 5 ms); one pane of a side-by-side split scrolls by copying its columns (5.5 → 1.2 ms); a keystroke in a zoomed pane draws the cells it changed (8.7 → 0.2 ms); a large draw is split into row bands on up to 8 threads (a full 1080p redraw 9.9 → 2.5 ms, 4K 41 → 12 ms; `BROOD_GUI_THREADS=1` turns it off); the glyph cache hashes with FxHash (ADR-739).
- The CPU painter copies two panes of a split scrolled opposite ways in one frame, each its own move (1080p, one thread: 8.1 → 1.4 ms), and a scroll inside a zoomed pane (3.4 → 0.9 ms); a large draw holding a picture stays on its threads, the GUI thread drawing only the picture's rows after them (eight threads: 10.8 → 6.2 ms) (ADR-746).
- The CPU painter copies by a two-way offset: a pane scrolled sideways (1080p, one thread: the whole window 9.2 → 2.4 ms, one pane of a split 5.0 → 2.1 ms, down and sideways at once 9.2 → 2.6 ms), and a zoomed pane moved or resized, its old pixels anchored at its new top-left as a resized window's are (1.4 M → 40–84 k px drawn) (ADR-749).
- The terminal writes only the colour slots that change and erases blank runs: ~40% fewer bytes a session; an idle terminal no longer wakes every 20 ms (ADR-736).
- The terminal asks everything at startup in one write ending with DA1: 2.65 → 1.03 s to the first frame on a terminal that answers nothing (ADR-740).
- Rows that moved are moved by the terminal (`DECSTBM` + `SU`/`SD`): a wheel notch in a 120×40 terminal 6.5 → 0.55 KB (ADR-740).
- One pane of a side-by-side split scrolls in its own columns (`DECSLRM`) where the terminal has left and right margins (xterm) (ADR-744).

**Changed.**
- The terminal takes the theme's colours for its own padding and cursor at true colour, and gives them back on exit (ADR-736).
- A lone ESC waits 30 ms for the key it makes Meta; a double click selects a word in the terminal too (ADR-736).
- brood-lsp's completion no longer offers qualified `%`-names (`map/%orig%merge-with`).
- A terminal card has `│` side edges in its border colour.
- Where the terminal has grapheme clustering (mode 2027) it is turned on, and a cluster is drawn whole; elsewhere a cluster whose code points measure otherwise (a ZWJ family, an emoji with VS16) is drawn as its first code point in the cells it was laid out in, so the text after it stays in place (ADR-744).
- True colour is read from the terminal's answers (a 24-bit colour asked back, its XTVERSION name), not only `COLORTERM`, which ssh drops (ADR-740).
- A parse error in a std module names the std file, not the project file that required it (ADR-740).
- An armed contracted call whose arguments the kernel vouches for no longer runs the shim's frame: the dispatcher calls the original in its place and checks the declared result on return (a return handler on the bytecode driver), with the same errors and blame; base type names are tag sets read once. `string/char-at` armed ~8 400 → ~6 200 instructions a call, a bedit key ~6.1 → ~5.6 ms at 213×49; `BROOD_NO_CONTRACT_DISPATCH=1` restores the old path (ADR-748).

**Fixed.**
- Alt-] then a digit typed in one read is M-] and the digit, not the start of an OSC answer that swallowed the keys after it: a string sequence is a terminal's answer only while its bytes fit an answer's shape (`REPLY_SHAPES`), a part-read one waits the Meta key's 30 ms unless a question is outstanding, and one that fails is re-read as the Meta key and what was typed (ADR-747).
- `bound?` of a name whose module another process is loading waits for that load instead of answering false mid-publish — a parallel test run's "unbound" flake (ADR-738).

## v0.54.0 — a window that feels native: paced to the compositor, hinted like the desktop, edits that stay O(log n)

**Added: the window keeps the desktop's time and draws its text the desktop's way (ADR-726, ADR-730).**
- The window steps by its monitor's refresh rate and paints on the compositor's clock (Wayland
  frame callbacks), so a burst of frames paints once per refresh instead of queueing. The
  kinetic scroll coast covers the same distance at 60 Hz or 144 Hz. Installed fonts are
  scanned in the background after the first paint.
- `gui/desktop-preferences` answers the desktop's colour scheme, reduced motion, text
  rendering and caret blink, from GNOME's gsettings or KDE's kdeglobals.
  `gui/text-rendering-from` and `gui/cursor-blink-from` are the pure readers behind it.
- `gui/text-hinting` (`:auto`, the default, is slight at 1× and none on HiDPI, as GTK 4 does it;
  also `:slight`, `:medium`, `:full` and `:none`) and `:text-hinting` in a `render-frame` spec. Slight
  hinting matches FreeType's hintslight to the byte, so text in a Brood window is drawn like
  text in every other app on a GNOME desktop. `gui/follow-text-rendering` applies a
  desktop's anti-aliasing and hinting in one call.
- `proc/priority-pending?` (O(1), takes nothing) and `editor/ui/ui-input-pending?` let long work
  inside one turn ask whether a key is waiting.

**Added: pieces any app can build on.**
- `editor/span-tree` (ADR-731): ascending `[start end value]` spans as a persistent balanced
  tree. Inserting, deleting, replacing or clipping costs O(log n) whatever the span count.
  Text properties use it: a key at the top of 10,000 spans went from 5.3 ms to 0.23 ms.
  `span-properties` gains `properties->data`, `properties-same?`, `properties-in` and
  `properties-spans`. `buffer-property-map` still answers plain data, and
  `buffer-property-store` is the stored map.
- `[:translate drow dcol ops]` render op and `editor/ui/ui-memo-at` (ADR-728): a memoised fragment
  moves with a scroll instead of being rebuilt. The GUI shifts it natively, and terminals
  and served clients get it flattened.
- `reflect/scan-bracket-partner` (ADR-729): a bracket's partner, read with the reader's lexer.
  bracket-match after `(` went from 1.7 ms to 0.23 ms.
- `settings/declare-file`, `file-claim` and `file-diagnostics` (ADR-428 addendum): an editor
  checks a config file's keys while it is open.

**Faster.**
- A process collects garbage as it parks when its next collection is near (ADR-727).
  `BROOD_GC_PARK_EARLY` tunes it. In bedit's typing probe no collection landed inside a key's
  turn any more, and key p99 went from 30 ms to 20 ms.
- `conj` onto a vector is one append: 3.7× on a conj loop. `buffer-type-for` scans file
  patterns only when no type is set.

**Fixed.**
- The face registry survives `editor/face` loading after an image restored it (KI-396).
- The checker bounds an `nth` index by its base: `(let (last (dec n)) (nth xs last))` reads as
  an element.

## v0.53.0 — inferred type guards and reverse arrows, types you can paste, Rust 1.100

**Changed: a type you read is written the way you write one.**
- `reflect/type-signature`, `reflect/expr-type`, hover, `nest doc`, the MCP `lookup` tool, the
  LSP's inlay hints and completion details show `(string &optional int -> (or failure number))`
  and `(int 1 _)`, not `(string, &optional int) -> number | failure` and `int[1..]`, so what you
  read pastes into a `sig` or a typed parameter. A record reads as its name. Checker warnings
  keep their own wording. A type the grammar has no word for (one including a macro or a
  native function) still shows the old way.
- A tool that parsed the old form should read the new one with the reader: it is Brood data.

**Added: the checker reads function types both ways (ADR-725).**
- A predicate you write is an inferred type guard: `(defn small? (x) (and (int? x) (< x 10)))`
  narrows `x` to `int` where it is true, in this module and in any module calling it. A declared
  `(is T)` guard is checked against what the body proves.
- Reverse arrows: a parameter passed to an overloaded function is typed from the overloads
  that can accept it, `(math/rem (negate x) 2)` types `x : int`, and a parameter whose uses
  conflict is reported at the definition.
- More narrowing: a `let`-bound test carries its facts, `(not X)` swaps X's branches, an `if`
  used as a test proves what both paths agree on, a guard on `(get m :k)` narrows a name bound
  from it, a false `(= (count x) n)` drops the length-`n` shapes, and a `match` clause no value
  can reach is reported.
- `nest check` can report findings it could not see before, `--strict` especially. bedit
  needed one fix.

**Changed.**
- **Building Brood needs Rust 1.100** (was 1.97), to use what 1.98-1.100 stabilised:
  `String::from_utf8_lossy_owned` (no copy for valid UTF-8), `str`/`Path::trim_prefix` and
  `strip_circumfix`, `LocalKey::update`, `map_or_default`, `bool::ok_or_else`, `Vec::from_fn`,
  `core::mem::DropGuard`, `fs::set_times` (`file/set-mtime` is one std call, no hand-written
  `utimensat`), and `{integer}::format_into` in the crash handler (no hand-written formatter).
- **Dependencies at their latest**: every crate updated within its version requirement
  (tree-sitter 0.27.2, wgpu 30.0.2, wasm-tools 0.263, rustls-webpki 0.103.17, …). `num-bigint`
  stays 0.4: `num-rational` and `bigdecimal`, the newest of each, still build on it.
- **The sanitizer, Miri and fuzz builds select the system allocator with `--cfg
  brood_system_alloc`**, not the `system-alloc` feature: features only add, so
  `--all-features` built mimalloc and left it unused, and Cargo 1.100's `unused_dependencies`
  lint said so. Native builds cannot lose mimalloc to a feature combination now.

**Fixed.**
- **No warnings on the lean builds**: `--no-default-features` and the wasm targets no longer
  report three helpers only native or JIT code calls as dead.
- **`bound?` answers for a project module the startup image has not materialised yet**, and
  so `reflect/call-if-bound` calls a late-bound hook in an imaged `nest run` or `nest test FILE`
  as it does from source. A module the image does not carry is still not loaded (KI-394).
  It never raises, and does not wait on a module another process is mid-load of.
- **A macro template's `binding` of a root dynamic is pinned to it**: a root macro's
  `(binding (*print-length* 3) …)` used inside a module with its own `m/*print-length*` rebinds
  the root knob, as written, not the caller's variable.
- **`defonce` inside a function run later checks its own module's name**, computed where it is
  expanded; it used to check root, and so re-ran every call.
- **A bare definition head naming an ambiguously imported dynamic is refused** like any other
  imported one, and `binding` of an ambiguous bare name raises the import clash at once.
- **`editor/pane/pane-leaf-paths` of a tree with a hole ends**: a missing child recursed into
  `nil` until the process ran out of memory.
- **`nest check` with contracts armed** reads a contracted function's original body for call-site
  specialisation and the purity walk too, and for a root or `sig!`-forced name (KI-384).
- **A sig deleted from a nested project module** (`web/admin` beside `web`) stops applying after a
  partial image rebuild (KI-391).
- **A live editor's type for a form is derived where the form ran**: an `eval-server` reply
  carries `:type`, so a definition calling an earlier form's function is typed through it,
  not as `(any -> any)`. `reflect/source-signatures` reads its text under the current module,
  so a call to the module's own functions is typed too. A definition of a value, `(def limit
  10)`, is typed by the value it binds; it had no type at all.
- **The LSP's inferred-type hints and "Declare signature" action work in module files**: they
  looked a definition up by `f` while the checker names it `mod/f`, so neither appeared in
  any file with a `defmodule`.

## v0.52.0 — module-scoped dynamic variables, the surface pass, `nest eval` and `nest test --watch`

**Breaking: a module's `defdyn` is the module's own (ADR-722).**
- Inside module `m`, `(defdyn *x* v)` defines `m/*x*`, like any other definition: bare inside
  `m`, `m/*x*` or (after `(:use m)`) bare elsewhere, for a read and for `binding` alike. It used
  to declare a ROOT name, so a downstream module's `(defdyn *indent-width* …)` took over a std
  module's private setting of the same name (KI-383).
- Root dynamic variables come from root code only: the prelude, a file with no `defmodule`, or
  a `/name` head, which every definition now accepts (`(def /*out* port)` sets the root port
  from inside a module).
- A bare definition head that names a root or imported dynamic variable is an error inside a
  module, with the fix in the message: it used to set that variable, and reading it as a new
  `m/*x*` would change the program silently. To migrate, import the variables a module reads
  from another (`(:use theme :only [*red*])`) and write `/*x*` or `other/*x*` where it sets one.

**Added.**
- **`nest eval 'EXPR'`** answers one expression from the shell, in the project
  (`--in MODULE` for a private name, `--test` for a scratch home, `-` for stdin) (ADR-723).
- **`file/lock`, `file/unlock` and `file/locked?`**: a program says it is running by holding an
  OS advisory lock on a file, which the OS drops however the program exits (ADR-721).
- **`dev/gc-stats` reports `:runtime-rehomed`**: how many times a process copied its data out of
  a draining generation.
- **`nest test --watch`** stays up and reruns on every save: the named files, or the test files a
  change reaches. Changed source files are reloaded in place, a changed macro's callers with it,
  so a TDD cycle costs the tests' own time instead of a process start (ADR-724).
- **`editor/pane/pane-layout` takes `{:row-seam 0}`**: panes stacked by a `:row` split share the height with
  no row between them, as a terminal editor lays them out — the upper pane's last row (its mode line)
  is the separator and the divider's `:rect`, so a drag there resizes. Dividers carry `:seam`.

**Fixed.**
- **A process whose data held an aged generation no longer keeps its drain open.** It copies the
  data out at its next collection (a parked one, from the inspector), so the shared code region's
  old generation is freed; bedit's loop had spent 58% of its CPU re-walking its heap while it
  waited (KI-388, ADR-720). The drain probe also counts strings, numbers and ropes of that
  generation, which it used to pass over (KI-389).
- **`nest check` answers the same with contracts armed** (`BROOD_CONTRACTS=1`): it inferred a
  contracted function from its checking shim, which returns `any` (KI-384).
- **A `sig` deleted from a project module stops applying.** The project image's root section
  carried every declared sig, so a partial rebuild brought a deleted one back (KI-391).
- **`file/unlock` releases the lock** even while a child process is mid-spawn (KI-392), and root
  code in a project can `binding` a module's dynamic variable by its short qualifier (KI-393).
- **A one-file `nest test` starts in less than half the time** (hatch: 220 → 100 ms). The project
  image now carries a dependency module the app names by its short name (`(:alias repo)`), which
  it used to drop, so every run loaded that dependency from source again (KI-390); `nest test
  FILE` materialises only the modules the file reaches, as `nest run` does; and the check cache is
  swept of week-old entries once a day instead of on every run.
- **A run no longer pays for modules only its pre-flight check wanted.** A cached check replays
  only the modules the program itself would load (an unbound qualified name, a `:use` or a
  `require`), not what the check loaded for its own inference: once `os/user-name` called
  `seq/find`, every program that read `os/env` replayed `seq`, `map` and `table` on every run,
  about 15M instructions (~4 ms) on nearly every benchmark row.
- **A keyword call compiles like `get`.** `(:k m)` with one argument is the same inline map probe
  `(get m k)` is, falling back to the keyword's own rule (records, sets, nil, its error), so a
  function that reads a field this way is no longer refused by the JIT (~2000 instructions a call).
  `(get nil k)` and `(:k nil)` answer inline too.
- **Calling an `&optional` function takes the fast call paths** when every optional it omits
  defaults to nil (or none is omitted), where it always took the slow frame setup (~1300
  instructions a call). `regex`'s options default to nil for that reason.
- **`nest check --fix-renames` leaves a local alone.** It rewrites only the references the checker
  reported, so a parameter or `let` binder spelled like the renamed name is no longer renamed with
  it. A place it cannot match to one reference, or one under a macro the checker could not
  resolve, is printed as `by hand:` (KI-385).
- **`nest check` reports an unbound name in a branch it judges unreachable** (KI-387), and no
  longer types a function called only by itself from its own self-call (KI-386). Together they
  had hidden every warning in such a branch, a stale renamed call included.
- **The terminal display draws text over what is painted**, as a window does: a `[:text …]` op whose
  face names no background keeps the cell's, so text over a `[:rect …]` (a current-line band, a
  selection bar) no longer punches the default background through it. In bedit -nw the selected
  completion read dark on dark and the bar showed only around it.
- **`nest check` honours a typed parameter when it infers a function's result**, for a private
  helper passed as a value and for a function another module calls. The result was read under
  what the body demanded alone, so `(defn f (w:string) …(count w)…)` typed `w` as any countable
  and widened `f`'s result; hatch's `--strict` check flagged a caller for it.

**Breaking: duplicates and doubled prefixes (ADR-718).**
- `string/length`, `bytes/length`, `text/length` and `table/count` are removed: use
  `count`, which gives the same answer and, on the compiled tiers, inlines to the same
  cached length.
- `decimal/number->` is removed: use `decimal/of`, which now takes a ratio too. On a float,
  the two gave different answers; `decimal/of`'s shortest round-trip form (`0.1` → `0.1M`)
  is the one kept.
- `bytes/concat` → `bytes/append`, and `stream/concat` → `stream/append`.
- 47 settings drop their module prefix, for example `editor/ui/*ui-slow-ms*` →
  `*slow-ms*`, `http/*http-read-timeout-ms*` → `http/*read-timeout-ms*` and
  `test/*test-slow-ms*` → `test/*slow-ms*`. 31 of them, which nothing outside their module
  read, are now private; the editor watchdog defaults are set through the app model's keys.
- Fixed: `eval-server` silenced the test runner's progress output by binding a global the
  runner never read.

**Breaking: `regex` and `fuzzy` take the subject first (ADR-717). Read every call: it does not
raise.**
- `(regex/find s pattern)`, as are `match?`, `matches?`, `find-all`, `replace`, `split` and
  `tokens`.
- `(regex/rope-find r pattern from)` and the other `rope-*` calls.
- `(regex/paint s prefix pattern suffix)`.
- `(fuzzy/match cand query)`, `(fuzzy/filter cands query)`, `(fuzzy/top cands query …)` and
  `(fuzzy/nearest candidates name)`.

Both arguments are strings, so a call left in the old order returns a wrong answer and
raises nothing.

**Breaking: the surface pass (ADR-716).** Names that broke a rule an earlier ADR set are
renamed or removed. Each one is in the rename ledger, so a stale caller's error and `nest check`
name the replacement, and `nest check --fix-renames` applies the renames.
- Renamed:
  - `text/from-string` → `text/string->`
  - `path/to-file-uri` / `from-file-uri` → `path/->file-uri` / `file-uri->`
  - `io/port-fn` → `io/port->fn`
  - `registry/put!`, `put-new!`, `remove!` → `put`, `put-new`, `remove`
  - `repl/start-in!` → `start-in`; `stdimage/retract-registration!` → `retract-registration`
  - `url/parse-url` → `url/parse`
  - `string/triml` / `trimr` → `trim-left` / `trim-right`
  - `gui/texture-free` / `sound-free` → `free-texture` / `free-sound`
  - `debug/dbg-stop`, `dbg-state`, `dbg-events` → `stop-debugger`, `debugger-state`,
    `debugger-events`
  - `table/has?` → `table/contains?`
  - `stream/for-each` → `stream/each`
  - `ansi/colour` → `ansi/color`, and the key `:underline-colour` → `:underline-color`
  - `test/r-*`, `opt?`, `opt-val` → `result-*`, `option?`, `option-value`
  - `reflect/scan-form-start-2` → `scan-form-start-and-previous`
- Removed:
  - `agent/start-link`: use `(agent/start f {:link true})`
  - `editor/buffer-server/delete-buffer`: use `stop-buffer`
  - `io/fn-port`: it was `identity`, so pass the function itself
  - `seq/but-last`: use `(seq/drop-last xs 1)`
- `nest`:
  - `release --output` → `--out`
  - `--jobs` removed: use `--max-parallel` (`-j`)
  - `test --doc FILE` removed: use `nest doctest FILE`
  - The manifest key `:width` → `:format-width`

**Added.**
- **`editor/buffer/replace-program-output`**: program output that replaces what the program wrote
  before (a carriage return rewriting a progress line), in the buffer and every snapshot of its
  undo history, recording nothing. `insert-program-output` is it over an empty range (ADR-712).

## v0.51.0 — warnings with categories, nodes within one minor, Windows and static Linux builds

**Added.**
- **Windows and static Linux builds, and `nest release --target` with no other machine**
  (ADR-714): every release publishes the toolchain and the lean runtime for Linux x86_64 and
  aarch64, Linux x86_64 musl (static, headless), macOS arm64 and x86_64, and Windows x86_64,
  each with a `.sha256`. `nest release --target T` downloads the runtime it lacks from the
  release matching its version, refuses one whose digest differs, and keeps it under
  `runtimes/v<version>/T/`. Windows installs with `irm https://brood.fly.dev/install.ps1 | iex`.
  `system/target` names the triple a runtime was built for.
- **`nest test --doc FILE…`** (and `nest doctest FILE.blsp…`) checks the docstring examples of
  the named source files only, each failure as `FILE:LINE:` at the example's own line, private
  helpers included; inside a project its image is loaded first, so it works downstream
  (`nest test --doc src/pool.blsp`). The engine is `doctest/failures-in-file`.
- **`assert=` says when a list met a vector**: a failure whose two sides hold the same elements,
  one a list and the other a vector (at any depth), adds `note: same elements, but actual is a list
  and expected is a vector` — or the path to the inner one. What passes is unchanged.
- **`editor/buffer/insert-program-output`**: text a program writes into a buffer you also type in (a shell's
  output, an agent's reply), inserted into the text and every undo snapshot at once, recording
  nothing, so undo and redo of your typing step over it (ADR-712).
- **A `nest` flag can be deprecated**: it keeps working, warns naming its replacement, and
  leaves completion (road-to-1.0 §B5). **An error code keeps its `:kind`**, now enforced by a
  frozen ledger test (§B7).
- **`string/scripts` and `string/mixed-script?`** (ADR-710): the Unicode Script of a string's letters, and
  UTS #39's single-script test over it — `p\u{430}ypal` (a Cyrillic `а`) mixes scripts, `日本語のテキスト`
  and `Unicode漢字` do not. What a homoglyph warning, a registry's name check or a mail reader reads.
- **`mcp-server`**: the MCP protocol behind `nest mcp`, as a runtime module any program can serve tools with — a server spec as data (its catalogue, extra methods, deadlines), handlers isolated in their own processes, a stdio transport and a loopback HTTP one with a token (`start-http`). `nest mcp` is one spec over it (ADR-711).
- **`gui/color-scheme`**: the desktop's light or dark preference (`:dark`, `:light`, nil) — GNOME,
  KDE, macOS, Windows — beside `gui/reduce-motion?`, so an app can follow the system theme.
- **`nest check` flags a qualified name into a module that does not exist**: `net/http/post`
  (the module is `http`) is reported as `unbound symbol: net/http/post`, adding that no
  module `net/http` exists, when nothing on the load path, in std or among the dependencies could be required as
  `net/http`. It used to pass, and raise unbound at run time. Quoted data and a module whose
  source the file carries are left alone; one written at run time takes `check-allow :unbound`.
- **`editor/treesit/node-chain`**: the nodes containing an offset, outermost first, from a held tree or
  the text — what a structural question about a place walks (a fold's extent, the string at point).
- **`nest move FROM.blsp TO.blsp NAME…`**: moves definitions between modules (each with its `sig`,
  comments and `check-allow`) and points every reference at the new module, quoted ones included.
- **A caught error as a report** (`crash-report/describe-error`, `redact`, `signature`, `post`): a
  program that catches its errors can send them to a collector as data, redacted, under a
  signature that is the same for the same bug on every machine.
- **Bytes through a child and through sudo:** `os/cmd`'s `:stdin` and `sudo/write` take any iolist,
  so a file in another encoding can be written as root.
- **`revert-buffer` takes text already read** (`contents`, as `buffer-from-file` does), for an
  editor whose file is in another encoding.
- **`file/replace`** (ADR-621) replaces a file whole: a crash or a full disk leaves the old file or
  the new one, its mode, owner, group and any symlink kept. `save-buffer` and `nest`'s codemod use
  it. Atomic on Unix; Windows still writes in place.
- **A failure carries fields** (ADR-617): `(failure/with {:status 404} "not found: " p)`, read
  back with `fields`.
- **`reflect/error-at`** (ADR-618) places a macro's error at a sub-form. A macro's error is
  now placed at the call, not at the enclosing top-level form.
- **Every `fn` head takes `&optional` slots**, a pattern rest and a `:when` guard, and
  `match`'s list patterns take `&optional` too (ADR-619).
- **A `:list-truthiness` lint** (ADR-620): a truthiness test on a value that may be a list or
  another collection. `()` stays `nil`.

**Changed.**
- **Warnings have categories, and the project decides which gate** (ADR-698): each `nest check`
  line ends with its category (`[type-mismatch]`), `project.blsp`'s `:check {:advisory […]
  :gating […] :allow […]}` moves them, and `(defmodule m "…" (:check-allow :category))` silences
  one for a file. Breaking for tools: the structured check maps gain `:category` and `:text`, and
  `reflect/check-file-deps` returns those maps instead of strings.
- **A lock file of a newer format is refused, naming both formats**, instead of being treated
  as absent and overwritten; a file that is not a `(lock …)` form is refused too. An unknown
  `project.blsp` key now warns (it was silently ignored), and the project still loads.
- **Nodes link only within one `major.minor`** (ADR-699): the handshake says the Brood version
  and refuses another minor at both ends, naming both. Breaking: wire v14 does not link with
  v13, and the v10 fallback for runtimes from before mailbox lanes is gone.
- **Removed: `dotimes`, `dolist`, `unless` and `match*`** (ADR-674, "reduce before adding": one
  form iterates for effect). Breaking: a call of one is unbound, and the error (and `nest
  check`'s warning) names the replacement: `(dotimes (i n) …)` → `(doseq (i (range n)) …)`,
  `(dolist (x xs) …)` → `(doseq (x xs) …)`, `(unless t …)` → `(when (not t) …)`, and
  `match*` → `match` (the engine is the internal `%match`). `nest check --fix-renames` rewrites
  `dolist`; the other three change shape and are left to you. They were deprecated earlier in
  this cycle with a `nest format --migrate` rewrite, which went with them.
- **`doseq` collects nothing**: it walks `for`'s bindings as `fold-for` does instead of building
  `for`'s list and discarding it, about 1.5× faster. A bare name as its body
  (`(doseq (x xs) x)`) now draws `nest check`'s "evaluated and discarded" warning, which it is.
- **A `defmemo` store is per process and keeps the caller's own values** (ADR-670): the same big
  argument passed again is a hit by identity, where the `def`'d store held a deep copy that every
  lookup walked and every miss copied (4.6 s a frame for a memo keyed on a large editor buffer).
  Processes no longer share a memo's answers; `memo/entries` reads the caller's store, and the
  `NAME-recent` globals are gone.
- **Breaking:** in a regex, `\n \t \r \f \v` are the control characters and `\xHH`, `\x{H…}`,
  `\uHHHH`, `\u{H…}` name a code point, as in every other engine (ADR-637). They read as the
  letter before, so `[ \t]*` matched the letter `t`. An escaped character in a set can end a range:
  `[\x00-\x7F]`.
- **Breaking:** the `editor/*` toolkit split along its seams (ADR-630). `editor/buffer` is pure:
  its process is `editor/buffer-server`, its disk edge `editor/buffer-file`, spans of data over
  text `editor/span-properties`. A thin client loads `editor/attach`, `editor/serve-protocol` and
  `editor/frontend`; `editor/line-cache` and `editor/grammar-install` left the highlighter and
  `editor/treesit`. Fifteen text commands moved to bedit. Every moved public name is in the rename
  ledger, so `nest check` names its new home and `--fix-renames` applies it.
- **`.brood_crash_dump` is bounded:** at 16 MiB it moves to `.brood_crash_dump.old`, replacing the
  last one, so a program restarting crashing workers cannot fill a disk. The newest 16 to 32 MiB
  of crashes are kept.
- **Breaking:** clauses of a `fn` run in order and the first match wins, arity clauses too
  (ADR-047's most-specific choice is gone). A clause an earlier one shadows is a compile error
  (ADR-619).
- **Breaking:** `http/request`, `fetch`, `post`, `request-on` and `registry-get-json` answer a
  failure, not a `{:status 0 :error …}` map (ADR-617).

**Fixed.**
- **`install.sh` refuses a download nothing checked** (a missing `.sha256` used to install
  anyway) and gives a Linux without glibc the static build; **`nest update-brood`** fetches the
  build it is (it read `uname`, which cannot tell musl and does not exist on Windows); a manual
  `release.yml` run for a tag builds the tag, not main's head.
- **`contains?` on a vector and `map` over a string name themselves**: they reported
  `%map-get: …` and `first: …`, and now say `contains?: expected a map or set` and
  `expected a sequence, got string`, each with a hint. **Hover shows a deprecation and a beta
  mark**, which only completion and `nest doc` showed. The freeze list is restated as ADR-713.
- **A bare type name in a `sig` means its own module's type** (ADR-633). Under contracts, a
  `(sig parse-body (conn -> conn))` over a module's own record `conn` was checked against another
  module's `(deftype conn …)` and rejected the record. A bare name now resolves in the module that
  wrote the `sig` or `deftype` (its own type, then a `(:use …)`d module's, then globally), at
  runtime and in `nest check` alike.
- **`crash-report/redact` catches a secret however its name is spelled,** URL credentials, whole
  `Authorization` and `Cookie` values and a key cut short, and `describe-error` redacts `:context`.
  A report's paths and signature no longer depend on what the checkout is called (KI-377).
- **`nest move` reads scope:** a parameter or pattern named like a moved name stays, `:only`, `:as`
  and a file's own definitions are honoured, and it cannot lose the definition on a failed write
  (KI-378). The language server's references and rename gain the same pattern awareness.
- **`file/replace` refuses a file this user may not write,** and a full disk no longer falls back to
  writing in place (ADR-621's promise).
- **`file/replace` is atomic on Windows** (ADR-671): a flushed temp file put in the file's place by
  `ReplaceFileW`, which keeps its ACL, attributes and creation time (`MoveFileExW` for a new file).
  It was a write in place there, so a crash mid-save could leave the file empty. A file another
  program holds open is waited on for about a second, then refused with that reason, unchanged.
- **Clusters:** one node makes one dial to a peer at a time (KI-379).
- **`vt`:** an ESC inside a CSI opens the next sequence rather than being dropped.
- **`telemetry/reset-metrics` no longer stops attached aggregators:** they go on counting from
  zero, as its docstring said (KI-375).
- **Two browser tabs connecting first to `editor/web`** can no longer lose a tab or share an id
  (KI-374).
- **`nest rename`**: its flags compose (`--refs-only --in-quote` used to apply only the first), and
  it no longer rewrites a nested checkout under the project (a worktree an agent left there).
- **`nest check` sees an unbound name in a function's body or `&optional` default.** Only call
  operands and `def` / `let` / `if` slots were read as values, so `(defn f (&optional (x moved)) …)`
  passed the check and failed the first call that left the argument out.
- A fold over a vector or a range stops on a failed accumulator; steps ran on after it before
  (ADR-315).
- Two nodes of a cluster no longer stay apart after a mesh dial races the program's own dial;
  each end could close the link the other kept. Gossip now waits for a `node/connect` under way
  (KI-372).
- `brood-lsp`'s cross-file references, rename and `:implements` goto see the project's files
  again; they had been answering from open buffers alone (KI-371).
- A single clause's `:when` is a guard at runtime; it ran as body forms before.
- `&optional` defaults in a macro template are no longer renamed as binders, and a default's
  module-private call resolves.

## v0.50.0 — a window you can look at, a seam for the leftover pixels, and quiet chrome

**Added.**
- **A caught error as a report** (`crash-report/describe-error`, `redact`, `signature`, `post`): a
  program that catches its errors can send them to a collector as data, redacted, under a
  signature that is the same for the same bug on every machine.
- **A frame can declare a seam row** (ADR-610). `[:seam row]` (`editor/display/seam`) anchors
  the rows above `row` to the window's top and the rows from it down to its bottom, so the last
  row ends exactly on the bottom inset at every window height; the leftover pixels lie at the
  seam, painted by the row above it. An editor names its bottom mode line and its echo area
  stops floating off the bottom edge as the window resizes. `{:top-band false}` says row 0 is not
  a band, and the top gets the inset the sides have. One row map places every row for both
  painters, the damage strips, the edge bleed and the mouse hit-test; `gui/render-frame` and
  `gui/capture` return `:seam` and `:row-tops`. A frame without the op lays out as before.
- **A frame can be painted into memory by the window's own painter** (ADR-609).
  `gui/render-frame frame spec` paints a frame as a window of a given size, font, inset and
  background would — the same layout rule, edge bleed and glyph rasteriser — with no window
  or display, and returns `{:width :height :rgba :cell :grid :origin :inset}`; `gui/capture`
  is an open window's current frame; `gui/write-png` saves a picture (`:crop`, `:scale`) and
  `gui/pixel` reads one pixel. Under `BROOD_GUI_HEADLESS=paint` headless windows are painted
  offscreen, keep their settings and lay out on the real cell grid, so an app's real loop can
  be captured; `gui/windows` lists the open windows.
- A streaming ANSI decoder (ADR-567): `(ansi/feed (ansi/decoder) chunk)` turns a chunk of
  program output into `[text attr]` segments with the SGR attributes (16 / 256 / true colour,
  bold, italic, underline, …) carried from chunk to chunk, and holds an escape a chunk ends
  inside until the next one finishes it, so a sequence split across two reads never shows as
  `1mERROR`. Every other escape (cursor motion, erase, OSC titles and hyperlinks, DCS, charset
  selection) is consumed. `ansi/segments-text` / `ansi/segments-spans` read the segments;
  `ansi/sgr`, `ansi/params`, `ansi/colour`, `ansi/face` and `ansi/xterm-palette` are the
  attribute model, which `vt` now uses too (`vt/colour`, `vt/face` and `vt/xterm-palette`
  moved to `ansi/`).

**Changed.**
- **GUI text sits by CSS's line box and blends in linear light** (ADR-611). The baseline is
  the half-leading one around the font's OS/2 typo box (hhea when the typo metrics are
  missing), rounded once, so it is the same pixel in every row; DejaVu-style fonts no longer
  sit low, and a geometric mark (`●`, `✓`) centres on the lowercase beside it rather than the
  cell. Text blends in linear light with the encoded lerp's weight on both painters (the GPU
  through the sRGB view), and `gui-text-contrast!`'s γ is the gamma light-on-dark text is
  weighted at; its default is now 1.4 (was 1.0), so light text on a dark ground reads fuller.
- **A GUI window's row 0 starts at its top edge** (ADR-508 addendum). The inset is a margin on
  the left, right and bottom only, and the leftover height goes under the last row. The top
  margin was the inset plus half the leftover, so an editor's header line had a strip of window
  above it, or its text sat low in a taller band when that strip was painted.
- `std/editor/buffer`'s undo history is capped by size (ADR-550): past
  `editor/buffer/*undo-strong-limit*` the oldest undo groups are dropped, whole, until the rest
  fits `*undo-limit*` (Emacs's two limits), so a buffer edited for days no longer keeps every
  text it held. `trim-undo` applies new limits at once; nil turns the cap off.
- `ansi/strip` is the decoder over a whole string, so an OSC title or hyperlink is removed
  whole instead of leaving its text behind; `ansi/render` drops an OSC string through its
  terminator too.
- A GUI window splits the space its rows leave over between the top and bottom margins
  (ADR-508 addendum), instead of putting it all under the last row, where it could leave a
  band up to a row and a half tall under an editor's echo area.
- A GUI background band one row tall on the window's edge row bleeds into the margin there
  too (ADR-508 addendum), so an editor's header line reaches the top of the frame instead of
  leaving a strip of window above it.
- GUI: a block caret given the text under it and its face (`[:cursor … under face]`,
  `editor/display/cursor`'s sixth and seventh arguments) is drawn as Emacs draws its box, the
  cell solid in the caret's colour and the character over it in the background, bold or italic
  as it is (ADR-515), instead of a half-strength wash.
- GUI: a geometric mark (`●` `■` `◆` `▲`, U+25A0–U+25FF and the large circles and squares) is
  centred in its cell at every size and line height (ADR-516), instead of sitting where its
  font puts it on the baseline, which dropped a status dot below the text beside it.
- A process whose job is to keep answering can mark itself `(proc/flag :responsive true)`: an
  `os/cmd` or `run-process` it runs is then reported to it after the wait as
  `[:blocking-call {:native :detail :ms}]`, or refused with `E0048` under `:refuse` (ADR-517).
- `string/display-width` and `string/width->index` step over ASCII a byte at a time instead of
  running the Unicode grapheme segmenter over it, with the same answers (the segmenter still
  decides every cluster that is not plain ASCII, and the ASCII character before one): about
  0.9 ms a megabyte where it was 20, which an editor pays several times a keystroke on a
  minified file's or a log's one long line.

**Fixed.**
- The parallel cold build (`nest run`/`nest test` on a project with no startup image) no
  longer hangs (KI-312). A cycle of modules waiting on each other across the build's
  processes is broken whole instead of one member per 250 ms round, so a long cycle no longer
  livelocks into the 30 s backstop. A failing module ends the build at once instead of
  waiting on loads still in flight, and every process waiting on a module that fails gets
  its error instead of loading it again. bedit's cold build went from hanging to a few
  seconds.
- A command run by `os/cmd` dies with the process waiting on it (ADR-514). A process killed
  while it waits (`exit`, `task/cancel`) kills the command and the processes it started,
  instead of leaving it running to the end with nobody to read its answer.
- A native loop whose callback had compiled natively before it first blocked in `receive`
  stops blocking its worker after that first time: one block now moves every native frame
  under it to the parking path, not only the innermost. (Found chasing KI-313, which this
  turned out not to be.)
- A native loop that blocked its worker in `receive` stays off native code in every process,
  whichever compiled copy of it each one runs (KI-313). The latch that moves it to the parking
  path took one compiled copy off native code; a second copy of the same function, already
  native, blocked the next process's worker again.
- GUI: a background band one row tall at the window's edge bleeds sideways only, so a header
  line on the top row stays centred on its text (ADR-508).

**Added.**
- **A caught error as a report** (`crash-report/describe-error`, `redact`, `signature`, `post`): a
  program that catches its errors can send them to a collector as data, redacted, under a
  signature that is the same for the same bug on every machine.
- `os/primary-get` / `os/primary-set`: the X11 / Wayland PRIMARY selection (what is
  highlighted, pasted by a middle click), beside the clipboard pair, which it leaves alone
  (ADR-553). nil and a no-op off Linux.
- `regex/rope-find` takes `:bound`, a char index no match may end past, with `^` / `$` / `\b`
  still reading the text beyond it — Emacs's `re-search-forward` BOUND, what a search confined
  to a region wants (ADR-554). `%rope-regex-find` takes it as an optional fifth argument.

**Fixed.**
- `regex/rope-find` through the window fallback (a Unicode `\b` before non-ASCII text) no
  longer drops a greedy match's last character at the end of the rope: `\bü+` over `a üüü`
  is `üüü`, as `regex/find` says (ADR-554).

## v0.49.0 — lists for parameters, a linear conj, and no open issues

Every parameter list is a list (ADR-512): ability op specs, `impl` methods and `defbehaviour`
ops take theirs like `defn` does. A `conj` loop onto a vector is linear (ADR-511), a collection
is due on the bytes a process makes (ADR-509), and four scheduler, JIT and macro bugs are fixed.
The editor framework colours a Lisp a line at a time with rainbow brackets, and the GUI bleeds
edge backgrounds, filters LCD text and draws coloured and wavy underlines.

**Changed — breaking.**
- Every parameter list is a list (ADR-512). Ability op specs, `impl` methods and
  `defbehaviour` ops take their parameters as a list, like `defn`, `fn` and `defmethod`:
  `(defability Shape (area (self) :-> float))`, `(impl Shape circle (area (c) …))`. A vector
  there is an error whose hint is the list spelling. A vector stays data: `defmethod`'s
  dispatch tuple `[money money]`, `{:keys [a b]}`, `:sealed` and `:requires` lists.

**Performance.**
- `conj` and `into` onto a vector append in place when they can, so a `conj` loop is linear
  rather than quadratic (ADR-511): 200 000 `conj`s take a fraction of a second, where a copy
  each step moved about 480 GB. Vectors stay flat (O(1) `nth`) and no existing vector ever
  changes.

**Added.**
- **A caught error as a report** (`crash-report/describe-error`, `redact`, `signature`, `post`): a
  program that catches its errors can send them to a collector as data, redacted, under a
  signature that is the same for the same bug on every machine.
- `editor/highlight`: `lisp-line-lexer` colours a Lisp a line at a time from the state the line
  above ended in, so a window starting inside a multi-line docstring no longer colours its code
  as string; `{:rainbow true}` colours brackets by depth (ADR-510).
- GUI: an opaque background at the grid's edge continues across the window margin, and
  subpixel text is filtered with FreeType's LCD weights (ADR-508). A face's `:underline` takes a
  colour or `{:color c :style :wave}`, in the GUI and as the extended underline in a terminal
  (ADR-513).

**Fixed.**
- A `fn` or `let` over a pattern nested 100 000 levels raises "nested deeper than 64" instead
  of overflowing the native stack and aborting (KI-310).
- A process preempted behind another on its worker now wakes an idle worker to take it,
  instead of waiting for that one to finish while idle workers slept (KI-308: 63–115 ms
  stalls in the KI-307 repro).
- A JIT'd function latched off native code because it blocked its worker stays off it
  (KI-309): a background compile finishing after the latch, a re-lowering due in the same
  exit, and a copy adopting the code it had published could each put it back.
- A loop that makes large garbage vectors or strings no longer grows to gigabytes (KI-307,
  ADR-509). The collector counted objects only, and one object can own any number of
  bytes: building a 60 000-element vector by `conj` in a loop reached 12 GB resident in
  three seconds, and slowed every process beside it. A collection is now also due on the
  fresh buffer bytes a process makes.

**Dependencies.**
- wasmtime 50.0.1 and cranelift 0.137.1; wasm-bindgen 0.2.130 (the playground and tab pins,
  which the CLI in CI and hive's image follow). Every direct dependency is on its latest
  release except `num-bigint` (0.4; 0.5 waits on `bigdecimal` and `num-rational`, which
  both still build on 0.4).
- The wasm build no longer carries `getrandom` 0.2/0.3 shims or a `--cfg getrandom_backend`
  flag: nothing depends on those versions any more, and 0.4 takes its browser backend from
  the `wasm_js` feature alone.

## v0.48.0 — the callback is last

One argument-order rule (ADR-507): the subject first, a callback last, and only the callback's
own arguments after it. `merge-with`, `condp`, `transduce`, `iterate-times`, `times`,
`stream/fn->` and the `buffer-edit` family moved to it; a stale call fails loudly or the
checker flags it. Also the fix for v0.45.0's checker hang on a `match` with many clauses.

**Changed — breaking.**
- One argument-order rule (ADR-507): the subject first, a callback last, and only the
  callback's own arguments after it. These moved to it:
  - `(map/merge-with maps f)` — the maps are one collection: `(map/merge-with [a b] +)`.
  - `(condp expr pred t1 r1 …)` — the subject first, as in `case` and `match`.
  - `(seq/transduce coll xform init rf)` — `reduce`'s `(coll init f)` with a transducer.
  - `(seq/iterate-times x n f)` and `(seq/times x n f)`; `(stream/fn-> init f)`.
  - `editor/buffer/buffer-edit`, `buffer-edit-reply` and `buffer-edit-value` take their
    optional `origin` (and `timeout`) before the transform, as extra arities:
    `(buffer-edit bp origin f)`.

  A stale call fails loudly, or the checker flags it (`f:fn`).

**Fixed.**
- `seq/iterate-times` called its step once more than its result shows; it now runs it
  exactly `n` times.
- A typed parameter in a documented multi-clause `defn` (`(defn f "doc" ((x:int) …) …)`) is
  refused, as it already was without the docstring. It used to bind a variable literally
  named `x:int`.
- `nest check` no longer hangs on a `match` with many clauses. Each clause fails to the
  next through a closure, and the checker re-read that closure at every failure point, so the
  cost grew exponentially: a 20-clause match over tagged tuples never finished. Each closure is
  now read once. The bug was introduced in v0.45.0.

## v0.47.0 — the bare namespace is the language

A name is bare only when it is syntax, a function most programs use, a built-in kind's
predicate or coercion, or an operator; 113 others moved to their family's module. Every move is
in the rename ledger, so an `unbound symbol` names its replacement and `nest check
--fix-renames` rewrites a caller. The sibling projects, bedit among them, are migrated. The
narrative is the devlog's 2026-10-28 ADR-506 entry.

**Changed — breaking.**
- The bare namespace is the language (ADR-506): syntax, the functions most programs use, the
  built-in kinds' predicates and coercions, and the operators. 113 names moved to their
  family's module; `nest check --fix-renames` rewrites a caller, and an `unbound symbol`
  names the replacement.
  - `combinator/`: `complement` `constantly` `juxt` `fnil` `memoize` (`identity`, `partial`
    and `comp` stay bare).
  - `list/`: `caar` … `cdddr`.
  - `seq/`: `but-last` `drop-while` `take-while` `mapv` `partition` `repeat` `sort-by`.
  - `map/`: `get-in` `assoc-in` `update-in` `dissoc-in`; `set/disj`.
  - `proc/`: `sleep` `offload`.
  - `reflect/`: `apropos` `arglist` `doc` `doc-search` `macroexpand` `macroexpand-1`
    `gensym` `multi-return-type` `reserved-package-name?`.
  - `debug/`: `spy` `tap` `pr-str-bounded`; `io/read-line`.
  - A library type's predicate is its module's: `queue/queue?`, `pq/pq?`,
    `multimap/multimap?`, `datetime/date?`, `datetime/datetime?`, `datetime/time-of-day?`.
  - 63 subsystem dynamics, the prefix dropped: `*project-root*` is `project/*root*`,
    `*test-wait-ms*` is `test/*wait-ms*`, `*ui-loop*` is `editor/ui/*loop*`, and so on.

## v0.46.0 — sends that wait for their reader, and parks inside a record's methods

A TCP send now waits on its peer, so a producer streams at its reader's pace instead of
holding everything it sent. A `receive` reached through a record's arithmetic, comparison or
sequence methods parks the process instead of blocking its worker. wasmtime moves to 50 and
cranelift to 0.137, which raises the minimum Rust to 1.97. The narrative is the devlog's
2026-10-28 entries.

**Changed — breaking.**
- Brood now needs Rust 1.97 or newer to build: wasmtime 50 and cranelift 0.137 require it.
- `tcp/send` waits on its peer (ADR-504). Once about a megabyte is unwritten it parks until
  the peer has taken most of it, or the connection is gone, so a producer streaming to a slow
  reader runs at the reader's pace and holds a megabyte rather than all it sends; a response
  larger than 16 MiB is no longer cut off for a slow client. A process that sent a large
  payload to a peer not yet reading and went on now waits there: send it from another
  process. `%tcp-send` returns whether to wait for the new `[:tcp-drained sock]` message.

**Added.**
- **A caught error as a report** (`crash-report/describe-error`, `redact`, `signature`, `post`): a
  program that catches its errors can send them to a collector as data, redacted, under a
  signature that is the same for the same bug on every machine.
- `tcp/set-stall-timeout`: how long queued output may make no progress before the
  connection is dropped (60 s by default, 0 disarms), which ends a send waiting on a peer that
  stopped reading.

**Fixed.**
- A `receive` in a record's method parks the process under `+ - * /`, `< <= > >=`, `first`,
  `rest`, `count` and `empty?`, where it blocked its worker: the builtin hands the call back
  to the engine instead of making it from Rust (ADR-505). So does one in a wrapper over
  `proc/interruptible` bound under another name. A `compare-to` that answers no int under
  `<` now raises an `error` naming the operator, where it was a runtime error.

**Dependencies.**
- wasmtime 50 and cranelift 0.137; 25 more crates to their latest compatible versions.
  wasmtime 50 charges fuel for more host allocations, so a wasm guest near its fuel budget
  may run out a little sooner. CI uses cargo-nextest 0.9.150.

## v0.45.0 — C-g, one shape for errors, and macros at every level

A busy program can now be stopped without killing it: C-g interrupts a running update or
view at its next safepoint, long builtins and regex searches poll for it, and the UI loop
puts the user's input ahead of background work. The language design pass began: every error
the language raises is a map and `catch` takes a pattern, hygiene covers every binding site,
and templates nest. Docstring examples are executed everywhere, and markdown blocks run.
Several changes break callers (see **Changed**). The narrative is the devlog's 2026-10-26 to
2026-10-28 entries.

**Changed — breaking.**
- Every error the language raises is a map (ADR-501). `error` raises
  `{:kind :error :message …}`, `assert` `{:kind :assert …}`, and a pattern nothing matched
  `{:kind :match :context :value :patterns …}` where it raised `[:match-error …]`; each has a
  code (`E0090`–`E0092`), position and trace. Code that read a caught `error` as a string, or
  matched the vector, changes; `error-message` reads every shape. `throw` still raises its
  value as it is.
- Template binders are renamed at every binding site (ADR-500): destructuring patterns,
  `match`/`receive` clauses, and the standard binding macros (`when-let`, `if-let`, `for`,
  `doseq`, `with`, `as->`, `catch`, and the params of `defn`, `defmethod`, `impl`). A macro
  that relied on one of these binders being visible to the caller's code must say so with
  `~'name`. A typed binder keeps its annotation, and a renamed parameter reads as written in
  arglists, docs and arity errors.
- Docstring examples: `form ;=> result` is an executed case everywhere, `form ;~> result`
  an illustration that is checked but not run, and an indented `→` is reported as an old
  marker. Examples name functions by their full namespace.
- `supervisor/start-child` and `restart-child` reply a `failure` naming the child and the
  cause, where they replied `[:error "…"]`; `stream/next`'s error arm is a `failure`
  (ADR-310).

**Added.**
- **A caught error as a report** (`crash-report/describe-error`, `redact`, `signature`, `post`): a
  program that catches its errors can send them to a collector as data, redacted, under a
  signature that is the same for the same bug on every machine.
- `catch` takes a pattern with an optional `:when` guard, and a `try` may have several; the
  first that matches runs, and an error none matches is raised again from where it was
  first raised (ADR-501).
- Nested quasiquote (ADR-503): each `` ` `` raises the level and each `~`/`~@` lowers it, so
  `~~x`, `~'~x` and `~@~xs` work and a macro can define a macro with a template. Free names
  resolve to the defining module at every level.
- Interrupts: a process can be interrupted at its next safepoint, opened and caught by
  `proc/interruptible` (a region on the VM's own frame stack), and C-g quits a busy update
  or view in the window, the terminal and served sessions (ADR-491). Long builtins, case
  maps, string searches, compression, hashing and unbounded regex searches poll for it
  (ADR-493); a `receive` inside an interrupt window parks on every engine (ADR-494), and so
  does one in a `map`/`fold`/`reduce` callback (ADR-502).
- The UI loop puts input before background (ADR-490): mailbox lanes, a fold budget and a
  watchdog; a wait cursor while the loop is busy; mailbox lanes and `send-latest` cross a
  node link, and a v11 node still links with a v10 one.
- `editor/treesit`: face tables key on a node's context — `{:kind :parent :field :nth}`
  selectors, the most specific entry winning, validated by `face-table-problems` (ADR-486)
  — and match a node's text and nest their parent (ADR-487); `indent-column`'s spec takes
  `:verbatim` node kinds; injections of another language's document, with `:exclude`
  (ADR-489, ADR-496); a tree handle is owned by its process and never evicted by another's,
  listed by `owned-trees` (ADR-495); grammars declared by path load at first use (ADR-481);
  structural queries over a held tree (ADR-467).
- A native line diff (ADR-468); `diff/map-line` follows a line through a diff and
  `hunk-changes` reads a parsed hunk.
- Fuzzy matching: optimal alignment, paths, orderless operators, a history boost and
  narrowing (ADR-497).
- `nest doctest` runs fenced markdown blocks, each in a process of its own, from the files
  `:doc-paths` names.

**Performance.**
- A contract check costs what changed (ADR-480); an edit re-checks only what it reached
  (ADR-485); a released bundle starts from its own startup image (ADR-484).
- The editor: a lean line-state highlight cache (ADR-471), a rope diff that skips shared
  leaves, a splice log that keeps a run as one entry (ADR-466), GPU quads replayed for an
  unchanged fragment and only changed columns repainted, the caret blinked by the window
  (ADR-469, ADR-470).
- `reflect/eval` of a lone bound symbol is a table read (ADR-465); `(vector a …)` lowers to
  one instruction; a scheduler wake stops reading the clock; `send-latest` and
  `take-priority` stop walking the backlog.

**Fixed.**
- A rebound type predicate reaches native code that inlined it (KI-305).
- An image section that does not decode is refused, never half-provided (KI-127).
- `into` and `merge` no longer leak a record's identity into a plain map.
- A pattern or typed binder in a module's macro template is no longer qualified to the
  module, so it binds; a function broken twice in the debugger parks once, and a DAP session
  removes only its own breakpoints.
- `BROOD_UI_TRACE=1` no longer kills a released app at its first frame; a window's pointer
  motion coalesces again; a multi-colour terminal line paints once.
- Interrupt and lane fixes: a pending hard kill wins over an interrupt at a quantum
  boundary, a superseded latest message is never handed over, a lane survives a locally
  registered name, and a guest link cannot stop a loop with a wire quit key.

## v0.44.0 — WASI by grant, typed parameters, and the runtime's long week

A wasm component can now be a real program: WASI preview 2 by explicit grant (never the
network), its interface exports and resources, and `include-bytes` so a package ships one.
Parameters can carry their types in the arglist. Sorted collections, a process registry and
cluster-wide process groups, `defapp` and `defstatem`, crypto beyond ed25519, UDP, TLS
streams with ALPN, HTTP/1.1 keep-alive and a DAP server join std. The GUI takes the keyboard
the user has and the fonts they installed. Underneath: a parallel cold load, edit-scoped
image rebuilds, and a long run of VM, heap, process and JIT work. Two changes break callers
(see **Changed**). The narrative is the devlog's 2026-10-22 to 2026-10-26 entries.

**Added.**
- **A caught error as a report** (`crash-report/describe-error`, `redact`, `signature`, `post`): a
  program that catches its errors can send them to a collector as data, redacted, under a
  signature that is the same for the same bug on every machine.
- WASI preview 2 by grant (ADR-453): `(%wasm-load src grants)` gives a component the
  directories (`:dirs` `[host guest]`, `[host guest :write]`), environment (`:env`),
  arguments (`:args`) and stdio (`:stdio`) it is granted — clocks and randomness come with
  any grants map, the network never does. Interface exports are called as `iface#fn` (bare
  when unique), guest resources come back as tokens released with `%wasm-release`, and
  enums, variants and records lower as they lift.
- `include-bytes` (ADR-454): a file's bytes spliced in at compile time, so a package ships a
  wasm component and its hash pins it. An include now resolves against the package of the
  file naming it, so development and a release read the same file.
- Typed parameters (ADR-420): `(defn area (w:number h:number -> number) …)` — the arglist
  carries the signature.
- Sorted maps and sorted sets (ADR-430); `seq/iterate`, an unbounded source only
  `seq/transduce` consumes (ADR-431); stateful transducer stages such as `seq/xtake`
  (ADR-421); the `Counted` ability, so `count` and `empty?` ask a collection record its size;
  `next-impl`, the impl one precedence tier down (ADR-432); `caar` to `cdddr` (ADR-447).
- A pattern clause may take `& rest`, so a macro writes one clause per shape (ADR-434).
- `std/settings`: declared settings with a default, type and doc (ADR-428); multi-term fuzzy
  queries (ADR-429).
- A process registry, with `{:via registry :key key}` as a gen address (ADR-445), and
  process groups across a cluster (ADR-446).
- `defapp` and `os/trap` for the runtime's own SIGTERM (ADR-435/436); `defstatem`, a state
  machine over the gen envelopes (ADR-437).
- Tree-sitter tree handles (ADR-443): a whole-document parse kept, reparsed from edits and
  queried by range.
- The GUI keyboard is the user's (ADR-441): OS key repeat, Super, F-keys, layout glyphs, IME,
  focus-in and wheel lines; a held key stops with the hand — in the window, under the kitty
  keyboard protocol, inferred in every other terminal, and across a served thin client.
  Installed fonts by name, fallback by coverage, opt-in ligatures (ADR-442).
- `dev/why-not-native`: why the JIT refused a function, kept with the refused arm.
- Doctest illustrations: `;=>` examples that are read and callee-checked, not run.
- A path prompt's Backspace after a `/` takes the whole component (`lineedit`).
- `path/expand-env` (`$NAME`, `${NAME}`, `$$`), its inverse `path/escape-env`, and
  `path/substitute` / `path/substitute-start` — a typed path read the way Emacs's
  `substitute-in-file-name` reads one: a `//` or `/~/` part-way through starts the path over.
  A caller that can see the disk passes `keep?` to keep a real file named `~name` a file.
- `nest profile FILE`: run a program under the sampling profiler and write folded stacks
  (flamegraph.pl, inferno, speedscope); `dev/profile->folded` for a histogram in hand.
- `nest dap` (ADR-452): a Debug Adapter Protocol server on TCP over `debug`, so VS Code,
  Emacs (dape), Neovim and Zed debug Brood: function and line breakpoints, paused processes as
  threads, their locals, evaluate in a paused scope, continue. `debug/watch-breaks`.
- `tls/connect` (ADR-451): a TLS stream that stays open, with ALPN (`:alpn`, `tls/protocol`);
  `tls/listen` takes the protocols a server speaks. `http/connection` + `http/request-on`:
  HTTP/1.1 on one kept-alive socket per origin (chunked and `Content-Length` framing,
  reconnect when the server closes); `http/read-response` frames a 1.1 response off a socket.
- UDP sockets (ADR-449): `std/net/udp` — `open`, `send`, `recv`, `close`, `local-port`; each
  datagram arrives as `[:udp sock host port data]` on the TCP reactor, flow-controlled.
- `std/tz`: named time zones from the system's zoneinfo (TZif, RFC 8536) and POSIX TZ rules —
  `tz/zone`, `tz/local-zone`, `tz/->local`, `tz/->utc` (a skipped or repeated wall time
  resolved by `:earlier` / `:later`), `tz/->iso` with the offset, `tz/offset`. Pure Brood.
- `std/crypto`: ECDSA P-256/P-384 (`ecdsa-keypair`/`-sign`/`-verify`, JWT ES256/ES384), RSA
  PKCS#1 v1.5 and PSS (`rsa-keypair`/`-sign`/`-verify`, RS*/PS*, a key as its JWK `n`/`e`),
  X25519 (`x25519-keypair`, `x25519-shared`) and Argon2id (`password-hash`,
  `password-verify`) — ADR-448. ECDSA and RSA are native-only.
- The GPU painter draws subpixel (LCD) text, as the CPU painter does: `gui/text-aa`'s `:subpixel`,
  `:bgr`, and `:auto` at a 1× scale — in one pass with dual-source blending, in three (one per
  colour channel) on an adapter without it. Both measured byte-identical to the CPU painter's
  frame (an NVIDIA adapter on Wayland; `BROOD_GUI_NO_DUAL_SOURCE=1` forces the three-pass path).
- `nest check` warns when a module, while it loads, re-binds a global another module already
  defined (`:cross-module-def`) — `(def theme/rows (conj theme/rows row))`, typically from the
  owner's macro. Under the parallel cold load two modules doing it at once lose one write, and
  the startup image does not carry it; `std/registry` is the safe shape. `describe` is the one
  sanctioned writer in std (the runner loads test files one at a time).
- `nest new NAME --from SOURCE [--template T]` scaffolds from a template a PACKAGE declares
  (`:templates` in its manifest: a directory of plain files, with `{{name}}` and `{{package}}`
  filled in), from a path, a git URL or a registry name (ADR-424). Nothing in the package runs.
- `~name` and `~name/…` in `path/absolute` resolve to that user's home, as a shell reads them
  (a `~name` that is no user stays a relative file name), over the new `%user-home` /
  `os/user-home` — the password database (`getpwnam`), so NSS users resolve too. An editor's
  file prompt (bedit's `~/` reading) was the first to want it.
- `std/vcs`: the version control a directory lives in, and what every tool asks of
  it — `vcs/locate` (the nearest checkout's kind and top), `vcs/files`, `vcs/changed`,
  `vcs/base-text` (a file as the VCS compares it, for a change gutter) and `vcs/id`. A backend
  is a row in `std/registry` (`:vcs/backends`), its hooks symbols or functions, so a package
  adds another VCS without an edit here. git is the one std puts; bedit puts mur's. bedit's
  projects, gutter and mode line call it, and so does `nest format --changed`.
- `os/shell-split`: the words a POSIX shell splits a line into, nothing expanded — the
  inverse of `os/shell-quote`, for a command line typed into a prompt and run as an argv.

**Changed.**
- **Breaking:** `gen/start` takes `{:link :name}`; `gen/start-link` and `gen/start-named`
  are gone (ADR-433).
- **Breaking:** `tempo/new`, `tempo/parse`, `tempo/parse-span` and `resolver/resolve` answer a
  failure value, not `[:ok …]` / `[:error …]` (ADR-310's rule; test with `failure?`).
- A project module that a dependency also declares is refused instead of silently shadowed.
- A cold build loads its modules in a pool of processes (ADR-426), the default again
  (`BROOD_LOAD_SEQUENTIAL=1` opts out); an edit reloads the edited modules and their
  dependents while the image keeps the rest (ADR-419).
- `ui-run` skips view and draw when a turn leaves the model unchanged (ADR-444).
- The editor cursor steps by grapheme cluster, never by code point (ADR-422).
- A rethrown user error keeps where it was raised (ADR-427).
- `get`'s default means absent, so a record collection's miss still asks `Lookup` (KI-298).
- Faster throughout: VM calls and inline primitives, heap allocation and the GC, message
  copying and mailbox locking, module and macro resolution, the checker; the JIT keeps more
  code native (a self-tail loop over a list, def'd vectors read inline, a rebind elsewhere no
  longer demoting a native arm — KI-301, KI-303, KI-304).
- **Breaking:** `nest new --template hatch` and `--template web-api` are gone from std. They
  are hatch's now: `nest new shop --from hatch --template app` (or `api`), which depends on
  hatch by registry version instead of needing `../hatch` and `../store-postgres` checked out
  beside the project (ADR-424).
- `nest format --changed` asks `vcs/changed`, so it works in any registered VCS, and in git
  takes the commits not yet upstream as well as the uncommitted edits — diffed from where
  the branch left its upstream, so commits that landed there since are not counted.
- A guest link's node name is now its host's to mint (ADR-425): whatever a guest calls itself,
  the host registers it as `guest~<n>.<incarnation>~<claim>` — what `(node/list)` lists and what
  its pids carry there — and translates its pids at the link, so guest clients need no change.
  `node/peer-grant` adds `:claimed`, the name the guest gave itself. `node/start` refuses a
  name starting `guest~`, and a peer claiming one is refused as a full link.

**Fixed.**
- A require cycle split across processes is broken by one process, not waited out, and a
  module that throws at load under a require chain loads once (KI-290).
- Macro rewrites copy what they duplicate (KI-288); pipeline fusion, guest pids and a require
  waiter's death watch (KI-295–297); three defects from a review of the week's riskiest
  commits (KI-292–294); the prelude image sizes its position table once (KI-302).
- A gen call by kernel name resolves the name before it monitors; regex counted repetition
  keeps one group per paren; `os/trap` builds on macOS; a lifted trap restores the signal's
  prior disposition.
- GUI: subpixel text on every GPU adapter, LCD-filtered once; fallback fonts by cluster; a
  window whose first GPU frame was skipped is shown; a key that types another keystroke ends
  the first with its key-up; a burst of one key in a terminal is presses, not a held key.

**Security.**
- A guest link's standing is the link's, not its node name's (KI-286), and a guest can never
  take a full peer's node name (KI-287).
- A guest could still claim the node name of a full peer that had never linked to its host,
  and receive what that host sent to a pid of the peer (KI-287's last case). A guest is never
  registered under a name it chose now, so this cannot happen (ADR-425).

## v0.43.0 — BLAKE3, workers that cannot be starved, and module loads that park

`hash/blake3` joins the digests, and a wasm component reloaded from the same bytes skips its
compile. A run nested under a builtin no longer holds its worker hostage when it outlasts its
quantum, a process loading a module parks while it waits on a dependency another process is
loading, and the JIT no longer starts a module load in the middle of another. The narrative is
the devlog's 2026-10-21 entries.

**Added.**
- **A caught error as a report** (`crash-report/describe-error`, `redact`, `signature`, `post`): a
  program that catches its errors can send them to a collector as data, redacted, under a
  signature that is the same for the same bug on every machine.
- `hash/blake3` and `(%digest :blake3 bytes)`: BLAKE3 digests beside the existing ones.
- Reloading a wasm component from the same bytes reuses its compiled module instead of
  compiling it again.

**Fixed.**
- As many processes looping inside `reflect/eval-string` (or any Brood run nested under a
  builtin) as there are workers no longer starve every other process. Such a run cannot yield
  its worker, which stayed counted as available, so nothing replaced it: on two cores the
  in-language suite hung for good. A nested run that outlasts its quantum while work waits now
  takes its worker out of the pool until it returns, as a blocked one already did (KI-284).
- A process LOADING a module now parks while it waits for a dependency another process is
  mid-load of. Three native frames sat under that wait, so it blocked an OS worker: the
  journal wrapper every `require-one` load runs in, the native load of the module's source,
  and the VM's lookup when the load was a first use rather than a wait on someone else's.
  40 processes each loading a module whose header `(:use http)` while `http` loaded elsewhere
  blocked 139 workers a run; 0 now. `%with-load-journal` is a Brood `try` around the new
  `%load-journal-open` / `%load-journal-close` natives; a module's header modules load from
  Brood before its source is read; and the VM hands every first-use load to `%lazy-global` /
  `%lazy-call`, not only one another process holds. Loading std from source
  (`BROOD_NO_STDIMAGE`) still waits inside the native compile — 121 blocks become ~70 there.
- A module's load no longer loads other modules depending on when the JIT happened to tier
  something up. Tiering pre-loads what a hot arm names; inside a module load that started an
  unrelated load at an arbitrary point of it — the prelude's `get` tiering up mid-load pulled
  in `string` — so what a module introduced, and the stdlib image's attribution of root
  globals, depended on call counts (KI-285). The pre-load now waits until the load is over.
- A process that finds another mid-load of a module it is about to use now parks at
  `BROOD_TIER=0` too: the tree-walker makes the same hand-off to `%lazy-global` as the VM,
  and a thin wrapper whose inner head is mid-load is not redirected, so its body makes it.
  And the JIT's tier-up no longer waits for such a load: the pre-load that loads what a hot
  arm names declines the tier-up while one of those modules is mid-load in another process,
  and retries later.

## v0.42.2 — TLS trust fixes, and first-use loads that park

Two TLS advisories patched on the path every `https` fetch and `tls/listen` take, and a
process that finds another mid-load of a module it is about to call now parks while it waits
instead of holding an OS thread. The narrative is the devlog's 2026-10-20 entries.

**Security.**
- rustls-webpki 0.103.16 and webpki-roots 1.0.10: RUSTSEC-2026-0382 (certificate verification
  could accept distrusted intermediates) and RUSTSEC-2026-0381 (the bundled roots trusted
  distrusted emSign intermediates) — both on the path every `https` fetch and `tls/listen` take.

**Fixed.**
- A process whose first call into a module finds another process mid-load of it now parks
  while it waits. The wait ran under the VM's native lookup, where a `receive` cannot park,
  so it blocked its OS worker: 200 processes racing one load from the stdlib image blocked
  596-804 times a run. The VM now hands that lookup (or the whole call, for a call head) to
  `%lazy-global` / `%lazy-call` as ordinary frames; 0 now. A qualified macro head loading
  inside the expander still waits synchronously — compile time cannot park.

## v0.42.1 — HTTP that parks, and a tree-walker that can

A function containing a bytes literal compiles to the VM, so `http/request` no longer
blocks an OS thread per request; listeners take bursts the size of the system's backlog. The
regex dialect reads `\D \W \S`; `nest run` arms contracts without exporting them to its
children and names nested modules. At tier 0 the tree-walker now runs on a heap frame stack
(ADR-416), so a tier-0 process parks its `receive` like the VM. The narrative is the devlog's
2026-10-19 and 2026-10-20 entries.

**Changed.**
- At `BROOD_TIER=0` the tree-walker keeps its pending work on a heap frame stack instead of
  the Rust stack (ADR-416 stages 2-5): closure entry and `&optional` defaults, `try` and
  `binding` are frames, process bodies and top-level forms run on it, and a `receive` that
  finds nothing parks the process for any worker to resume. No program starts bytecode at
  tier 0. Runaway recursion stops at a `1 << 19`-frame limit.

**Security.**
- wasmtime 49.0.4 and cranelift 0.136.4: RUSTSEC-2026-0378 (a panic lowering a host-created
  component-model stream into a guest expecting another payload type) and RUSTSEC-2026-0379
  (Cranelift on aarch64 could jump to the wrong target on a large `br_table`).

**Performance.**
- A global read no longer scans the whole dynamic stack: N nested `binding`s cost N per read,
  which made deep recursion through `binding` quadratic at tier 0 (50 000 levels 5.5 s ->
  0.22 s). Tree-walker frames are fixed 1 024-frame segments; peak memory at 400 000 levels
  480 -> 338 MB.

**Added.**
- **A caught error as a report** (`crash-report/describe-error`, `redact`, `signature`, `post`): a
  program that catches its errors can send them to a collector as data, redacted, under a
  signature that is the same for the same bug on every machine.
- The regex dialect reads `\D`, `\W` and `\S` as the negations of `\d`, `\w` and `\s`, standing
  alone and inside a set. They used to be the letters D, W and S (an unknown escape is its
  character), so a pattern written in every other dialect — `brood\s+(\S+)` — matched nothing
  and said nothing. `\D` is the ASCII complement, as `\d` is ASCII.

**Fixed.**
- `nest run --main` names a nested module: with three or more segments the last is the fn
  (`--main bench/harness/main`). It accepted only `module` and `module/fn`, so no module under
  a directory could be an entry point.
- `nest run` and `nest test` arm contracts for their own program without exporting
  `BROOD_CONTRACTS=1` to every process it starts. A benchmark harness under `nest run` measured
  its subjects with contracts on (quick `fib` 37.4 ms against 27.9 ms), and a `nest stdimage`
  child refused to build. An explicit `BROOD_CONTRACTS` is still inherited.
- A function containing a bytes literal (`#b"…"`) compiles to the VM. It ran on the
  tree-walker, where a `receive` cannot park and blocks its OS worker instead: every
  `http/request` dirty-blocked twice, and 500 concurrent `http/fetch`es grew past 64 overflow
  scheduler threads. Now 0 dirty blocks and no warning.
- `tcp/listen` and `tls/listen` ask for the system's maximum accept backlog instead of std's 128.
  A burst past that waited out a one-second SYN retransmit per dropped client: 1 000 concurrent
  GETs against a Brood server took 1 152 ms, and take 151 ms now.

## v0.42.0 — std keeps the mechanisms; a tab boots from an image

Ten modules that only bedit used left std (ADR-417): Org-mode, Magit's transient menus and
section trees, form buffers, the per-format highlighters and the mail parser. A std module is
now a mechanism that something besides one application needs. In a browser tab, a program
loads the std modules it calls from an in-memory image, and the tab's wasm is a third smaller.
The narrative is the devlog's 2026-10-18 and 2026-10-19 entries.

**Added.**
- **A caught error as a report** (`crash-report/describe-error`, `redact`, `signature`, `post`): a
  program that catches its errors can send them to a collector as data, redacted, under a
  signature that is the same for the same bug on every machine.
- `BROOD_TIER0_AUDIT=<file>`: under a tier-0 ceiling, record each distinct call path by which
  bytecode started anyway (ADR-416 stage 1).

**Removed.**
- Ten modules left std for bedit, their only user (ADR-417): `editor/org`, `editor/transient`,
  `editor/section`, `editor/formbuf`, the format highlighters `editor/configs` / `shell` /
  `dotenv` / `dockerfile` / `markdown`, and `mime`. std keeps the mechanisms that something
  besides one application needs (`editor/lexer`, `markdown` the renderer), and an editor's
  features live in the editor.

**Performance.**
- A program in a tab materialises the std modules it calls from an image instead of loading
  their source (`mem:` image paths; `brood-tab`'s `std_image` / `use_std_image` /
  `loaded_modules`): b2d's first frame ~540 → ~250 ms. The tab wasm is 7.4 MB (2.6 MB gzipped),
  was 10.8 MB (3.7 MB).

**Fixed.**
- The tree-walker reports an error raised inside a contracted function's shim at the user's
  call, as the VM does, including on tail calls.
- `nest new`'s hatch and web-api templates named their server module `web/endpoint`, which is
  hatch's own, so a release bundle loaded hatch's instead and failed at boot. It is
  `web/server` now.
- `project_test.blsp` purges its `brood-gate-` and `brood-shadow-` fixtures, which
  `temp_purge_coverage_test` requires.
- Off Unix the lock behind the compare-and-swap file writes was a no-op; it is `File::lock`
  (`LockFileEx` on Windows) now.

**Platforms.**
- Windows: the workspace compiles for it with every target and feature, checked in CI
  (`windows-check`), and a smoke job runs a program there (`windows-smoke`, allowed to fail
  while the port is new). Dist tests run over loopback TCP instead of Unix socket pairs.

**Changed.**
- Four default-on features — `brotli`, `checker`, `image-formats` (JPEG/GIF/WebP/BMP; PNG is
  always in), `toolchain` (the std modules and documents only the toolchain uses). The `brood`
  binary and the playground ask for all four; a build with `--no-default-features` and no
  `crates/cli` (the tab) leaves them out. `dev-tools` implies `toolchain`.
- `stdimage/build-at path modules` writes a stdlib image anywhere, including a `mem:` path;
  `stdimage/build` keeps the cache-directory policy.

## v0.41.0 — mail, and a program in a browser tab at full speed

`std/mime` reads a mail message: its headers decoded, its part tree, its text and its
attachments. A backward search in a rope now costs the distance it walks, not the offset it
starts from. In a browser tab, `json/encode` runs natively and the prelude boots from an
image. The narrative is the devlog's 2026-10-18 entries.

**Added.**
- **A caught error as a report** (`crash-report/describe-error`, `redact`, `signature`, `post`): a
  program that catches its errors can send them to a collector as data, redacted, under a
  signature that is the same for the same bug on every machine.
- `std/mime`: RFC 5322 headers (unfolded, looked up case-insensitively), RFC 2045 parameters
  with RFC 2231 continuations and encoded values, RFC 2047 encoded words, quoted-printable
  and base64 bodies, ISO-8859-1 / -15 and windows-1252 beside UTF-8, multipart trees and
  `message/rfc822` parts. `mime/text-part` picks what a reader sees (text/plain over HTML in
  an alternative); `mime/attachment?`, `mime/filename` and `mime/body-bytes` save the rest.
  Malformed mail reads as written rather than raising.
- `(string/bytes-> b :lossy)` reads invalid UTF-8 as U+FFFD instead of raising.

**Performance.**
- `buffer-search-backward` (`%rope-rfind`) scanned forward from offset 0 and kept the last
  match, so a search from the end of a 45 MB file cost the whole file. It reads slices
  backward from the start point now.
- `json/encode` encodes plain data natively (`%json-encode-plain`) — nil, bools, ints, finite
  floats, strings, keywords and symbols, vectors, lists and maps — and keeps its Brood path
  for the rest (records, `JsonEncode` impls, the refusals), checked value for value against
  it. A 400-op game frame: 14 → 0.3 ms without the JIT, so a b2d game in a browser tab
  runs at its full 60 fps with the thread 7% busy (was 55 fps at 91%).
- A program in a browser tab can boot its prelude from an image (`boot::provide_prelude_image`;
  `brood-tab`'s `prelude_image` / `use_prelude_image`): the runtime's own startup 210 → 30 ms.
- The page decodes a sound off the main thread (`decodeAudioData`), so a large track does not
  stall the frames being drawn.

**Fixed.**
- Writing a startup image no longer panics on wasm (`std::time::Instant` → `web_time`).
- `nest release` refuses a brood the manifest's `:brood` does not admit, and a project
  module named like one Brood ships.

## v0.40.0 — guest links, Org-mode, and what a process costs

A node can now let someone in without handing over its machine cookie: a guest link reaches
only what it was granted and ships no code. Org-mode lands in the editor toolkit, along with
named registries, short transient rows and the grammars a runtime can load and build. A process
says what it costs — CPU time per process, a profiler that samples one pid, the GC's pause
broken down — and costs less: a parked process is 2 763 bytes, and `receive` matches simple
patterns in the kernel. The narrative is the devlog's 2026-10-17 and 2026-10-18 entries.

**Added.**
- **A caught error as a report** (`crash-report/describe-error`, `redact`, `signature`, `post`): a
  program that catches its errors can send them to a collector as data, redacted, under a
  signature that is the same for the same bug on every machine.
- Guest links (ADR-415): `node/grant-guest` accepts peers that authenticate with a SECOND
  cookie as guests. A guest link reaches only the grant's `:names` and the pids this node has
  sent it — a pid on a node is a small integer anyone can guess, so being told one is what
  counts — and drops any message carrying a closure, a native function or a function handle,
  any link, unlink or exit signal, and any mesh gossip. `node/peer-grant` answers who a
  connected peer authenticated as, and `editor/serve` takes an attaching guest's name from it
  rather than from the client. `node/revoke-guest` refuses a cookie to new links. The
  machine cookie no longer has to leave the machine for someone to share a session.
- `std/editor/org`: Org-mode, lexically — `org-spans` colours headings by level, TODO / DONE
  keywords, priorities, tags, `#+KEYWORD:` lines, `#+BEGIN_ … #+END_` blocks, comments, drawers,
  list bullets and checkboxes, links, timestamps and the six emphasis markers, in the
  `highlight-spans` shape and with theme faces resolved per call. The outline is there too:
  `heading-level`, `subtree-end` (what a fold hides) and `cycle-todo` (Org's `C-c C-t`).
- `editor/treesit/languages` (`%tree-sitter-languages`): the languages the runtime can parse
  right now — loaded and built-in grammars — as a sorted vector of keywords. An editor asks
  this before offering to fetch a grammar, instead of parsing something and reading the error.
- `editor/treesit/grammar-install` and `grammar-build` take an optional `subdir`, for a
  repository that holds several grammars (tree-sitter-typescript keeps `typescript/` and
  `tsx/`), and `grammar-fetch` reuses a checkout already at its destination instead of
  failing to clone over it.
- `editor/treesit/indent-column`: a `:dedent` token needs a word boundary after it only when
  it ends in a word character, so a punctuation closer like JSX's `</` matches whatever tag
  name follows it.
- `std/registry`: named registries a program fills as its modules load. `registry/put!`
  replaces by key; read with `entries`, `lookup`, `ranked` (by an entry's `:rank`). Writes are
  atomic across processes, survive an `%isolate` restore, and are carried by the startup image
  (ADR-412).
- `reflect/call-if-bound`: call a function by symbol if it is bound, else answer a fallback —
  the late call a hook kept as a symbol wants.
- `editor/transient` accepts SHORT ROWS for suffixes — `["p" 'cmd "label"]` for a command,
  `["-f" :switch "--force" "label"]`, `["=u" :option "--upstream=" "label"]`,
  `["o" :menu sub-spec "label"]`, each with an optional trailing map of extras — expanded once
  when the menu opens (`suffix-of`, `normalize-spec`). A menu of ten commands is ten lines
  instead of forty.
- `editor/buffer-registry`: `(registry-start {:mirror true})` keeps a text mirror of every
  document, folded from the process's pushes, and respawns a process that dies from it under
  the same key (watchers see the usual removed-then-added pair). Off by default.
- `editor/buffer-client/text-apply-action`: apply a `link-fold` action to a plain string.
- `editor/layers/layer-facet`: the facet value of the highest-precedence layer that defines it,
  stopping there — what `(first (layer-collect ctx facet))` answered, without resolving every
  layer and collecting every value. An editor asks it for a mode's services several times per
  pane per frame.
- `editor/list-motion`: the selection keys every list in an editor answers (C-n / ↓, C-p / ↑,
  M-< / M->) as data (`motion-keys`, `motion-of`), and `motion-index`, which wraps next and
  previous and is safe on an empty list.
- A `[:music snd vol]` frame op: a game's looping track. Where `[:sound …]` is an event,
  `:music` is state: a frame with the same handle keeps the track going (a new volume fades to
  it), another handle switches tracks, and a frame without one fades it out — so a thin client
  or a late joiner hears the music from the next frame it draws.
- Frame effects, drawn by both window painters (ADR-413): 2D lighting (`[:ambient color]`,
  `[:light x y radius color intensity]`, and `[:overlay]` for the unlit layer above it), bloom
  (`[:bloom threshold intensity radius]`), a CRT pass (`[:crt scanlines curvature vignette]`),
  and particles — `[:emitter id x y opts]` keeps a particle system alive in the window, stepped
  by a compute shader on the GPU target, and `[:burst id n]` emits n at once. A frame carries
  one op per light and per emitter; the GPU paints such a frame in about half a millisecond
  at 800×600, and the CPU painter draws the same picture in software.
- `crates/tab` (`brood-tab`): a bundled program kept running in a browser tab (ADR-414). The
  page mounts a release bundle (`bundle::mount_bytes` — a `nest release` over an empty runtime
  is the bundle alone), starts its `:main`, and pumps the cooperative scheduler from its event
  loop: `pump(budget_ms)` fires the receive timeouts due on the wall clock and never holds the
  page longer than the budget. The program posts display events with `%tab-post` and takes
  the page's input through `%tab-subscribe`. b2d's demo plays in a tab with no server at
  ~55 fps. A `release-tab-wasm` profile builds it at `opt-level = 3`.

- A plain `assert`: `(assert expr message-parts…)` returns `expr`'s value, or raises
  `assert failed: <the form>` (with the parts joined after it) when it is falsy — outside the
  test framework too.
- `monitor` takes a remote registered name — `(monitor {:name n :node peer})` — so `gen/call` to a server
  registered by name on another node works; it used to fail at once (ADR-411). By-pid calls
  already worked.

**Changed.**
- `editor/treesit`: what a DEFINITION is for `point-defun-start` / `point-defun-end` is now
  declared per language — `(register-definitions lang {:kinds #{…} :calls #{…}})`, read back
  with `definitions` — instead of one private list of every grammar's node names. A language
  the list had not heard of (Rust) got no definitions, so C-M-a inside an `impl` jumped to the
  edge of the whole `impl`. Ruby and Elixir, the grammars a runtime can be built with, are
  declared by std; a language with no declaration falls back to the top-level form.
- `BROOD_GUI_TRACE=1` traces the GPU painter too (`[gui-paint-gpu]`: expand / upload /
  acquire / submit / present per paint). The default render target in a `--with-gui-gpu`
  build could not be measured at all before.
- `process-info` (`proc/info`) answers `:cpu-us`: the CPU time a process has actually
  consumed. Beside a wall-clock measurement it separates a step that did a lot of work from one
  that WAITED to run — behind other processes, or other programs on the machine. Quanta are
  timed on the worker thread's own CPU clock; a root context reads its thread's clock. Off
  until the first read (two clock reads a quantum is ~0.3 µs, too much to charge every
  program), so a green process counts from then. `BROOD_UI_TRACE=1` prints it for every
  `ui-run` update and view: `update=25.10ms cpu=1.90ms` was starved, not slow.
- `(dev/profile-start hz pid)` samples one process. Every process that runs takes a sample
  per tick, so a busy program's profile was the sum of all of them — an editor's UI loop was
  a few percent of its own profile, under the language servers and workers beside it.
- `BROOD_UI_TRACE=1` lines carry the turn's cost: `update=6.20ms cpu=6.10ms gc=1.54ms/1` —
  the CPU the loop actually used and how much of it was collection.
- `BROOD_GC_TRACE=1`'s minor-collection line says where the pause went: roots (the survivor
  copy), the remembered set, the source-position map (and its size), the install.

**Performance.**
- `encoding/base64-*` encode and decode natively (`%base64-encode` / `%base64-decode`), the
  same output and the same refusals as before: a 500 KB payload 2968 → 1 ms to encode and
  1925 → <1 ms to decode. A game's sound took three seconds to reach a browser tab, and an
  embedded asset two to load.
- `editor/treesit/fontify` resolves each face once per KIND instead of once per span — two
  thirds of a tree-sitter fontify (1.28 → 0.41 ms on a 250-line Elixir window), paid on every
  keystroke in every tree-sitter language.
- `editor/markdown/markdown-spans` measures a line's leading whitespace once and lets a plain
  prose line leave after one native scan: 7.1 → 3.2 ms for a 300-line window, the same spans
  byte for byte over a 6,300-line document.
- A parked process trims (collect + shrink its slabs) only once its heap has grown by half
  again since the last trim, not by any 64 slots. A long-lived process that keeps
  accumulating and parks after every message — an editor's UI loop — crossed a fresh
  64-slot mark every few turns and paid a whole-heap collection at each park plus the slab
  regrowth after it. Small and idle processes trim as before.

- `receive` matches simple patterns (literals, keywords, binders, tuples of them) in the kernel
  instead of calling a matcher closure per message (ADR-409), and a loop whose body begins
  with its `receive` runs in native code, parking and resuming there (ADR-410).
- A parked process costs **2 763 bytes, down from 3 201** (the BEAM's is 2 704): the
  closure-template, const-closure and ability-dispatch caches hold one entry in one entry's
  space; the mailbox's dead-alias set and pending exit reason, the slabs for bigints, decimals,
  ratios, ropes and local natives, and the rarely-written heap fields (GC statistics,
  `proc/flag` settings, the trace context) are allocated by their first use. Spawn + park runs
  ~2-3% fewer instructions; a loop made of bigints or rope inserts ~1% more.

**Fixed.**
- `package/registry-install` — the runtime path an editor installs its plugins through — checks
  the release's signature as the lock path does (ADR-212): the signing key is pinned on first
  use in the install directory (`.signing-pins.blsp`), and the result carries the verdict
  (`:signature` — `:verified`, `:key-changed`, `:bad-signature`, `:signature-dropped` or
  `:unsigned` — and `:warning`). It skipped signatures entirely, so a plugin was checked only
  against a checksum from the same registry response. Still advisory: reported, never refused.
  The verdict itself is `package/signature-verdict`, pure. And a REINSTALL into such a
  directory works: it replaced the old copy with `%rm-rf`, which deletes only inside a `_deps/`.
- `test/purge-stale-temp` removes only leftovers an hour old (`*stale-temp-age-ms*`). /tmp is
  shared by every run on the machine, so a second run of the same test file — another
  checkout, another terminal — deleted the first's live fixtures at load, and the first failed
  on a file it had just written.
- A program drawing on the GPU render target segfaulted on exit — every `nest run --for` on an
  NVIDIA driver: `exit` ran the driver's teardown while the GUI thread was still painting a
  queued frame. The GUI thread now stops touching the GPU before the driver's exit handler
  runs.
- A process spawned by a runtime that was itself started in the background (`cmd &`, `nohup`)
  inherited its ignored SIGINT and SIGQUIT, so it could not be interrupted (KI-278): an editor's
  `C-c C-c` did nothing to a running shell command. Spawned children now get the default
  disposition of both.
- Under armed contracts (every `nest run` and `nest test`), a contracted function that called
  itself in tail position went out through its own contract check on every iteration, instead
  of staying inside its module's boundary (KI-277). `vt/feed` checked the whole terminal once
  per character and ran ~5000× slower, which made a terminal emulator under `nest run` fall
  minutes behind its program.
- Typing a closer next to an existing one (`editor/highlight/closer-redundant?`) and matching a
  closing bracket (`bracket-match`) scan from the top-level form around the cursor, not from the
  start of the text: 562 ms → 10 ms near the end of a 44k-line file.
- `sexp/point-kill-end` (a structural C-k) reads the enclosing list from the window around
  point instead of parsing the whole text: 262 ms → 1 ms on a 44k-line file.
- The tree-sitter parse cache reuses the CLOSEST cached tree of the same language as the base
  for an incremental reparse, and replaces that entry, instead of keeping one tree per
  language. An editor parsing a document both whole (the indenter) and windowed (the view) no
  longer evicts one with the other: a keystroke in a 1,300-line Elixir file went from a full
  reparse to an incremental one (~16 ms → ~2.5 ms for both parses).
- Searching a rope (`%rope-find`, behind `buffer-search-forward` and isearch) runs the
  standard library's substring search over each leaf instead of walking one character at a time
  through a ring buffer: a missed search over a 1.5 MB buffer 9 ms → ~3 ms (exact) and
  10 ms → ~5 ms (case-folded).
- A memoised view fragment nested inside another (`ui-memo`, ADR-336) survives the outer one
  hitting: the harvested table now keeps a fragment's ops as emitted, inner markers included,
  so a replay re-tables them. Before, the first outer hit dropped every inner entry, and a
  whole-pane memo around per-row memos could never pay.
- A release build no longer warns that `Value::raw_tag` is never used: it is compiled only
  where its readers are, the debug-assertion tripwire and the layout test.
- Every boot could stall 20-40 s under concurrent starts: the `nest run` check-verdict cache
  (`~/.cache/brood/run-check/`, 108 000 files on one machine) was swept on every miss. It is
  swept at most hourly, by one process, to 10 000 entries (KI-271).
- A `receive` pattern with a decimal, ratio or bignum literal raised "expected a map" on every
  message (KI-272).
- A crashed process's exit reason lost what it threw: a monitor got the printed string where
  a `catch` binds the map (KI-273).
- A native compute or busy server loop kept running its old body after a redefinition; it now
  picks up the new one within 128 iterations (KI-274).
- The project startup image was not invalidated by an edit to a file read with `include-str`
  (KI-275), and an image written with contracts armed was served to an unarmed run and the
  other way round (KI-276).
- `process-info`'s `:cpu-us`: the read that turns CPU accounting on now times the rest of its
  own quantum, so a process timing its own work across the runtime's first read no longer gets
  0 for it (KI-282).
- A worker waiting in `os/cmd` still counted as free, so a process woken meanwhile could wait
  for the command to finish; with two workers both could be stuck (KI-280).

## v0.39.1 — one bytecode executor

The VM now runs everything as bytecode. Top-level forms and `&optional` defaults used to go
through a second executor that walked the compiled tree; it is gone, so every change to how code
runs is made in one place. The narrative is the devlog's 2026-10-16 evening and night entries.

**Changed.**
- A top-level form compiles to bytecode and runs like any function call. At top level, an
  unbound operator is reported before an unbound argument, with its hint, as the tree-walker
  reports it.
- An `&optional` default runs in its function's own bytecode, left to right, only when its
  argument is missing (an explicit `nil` is an argument).

**Fixed — found while making that change, before it shipped.**
- A function with an `&optional` default ignored the default once the JIT compiled it, so the
  parameter was nil (KI-270). A deopt that re-runs such a function from the top no longer
  evaluates the default a second time.
- A multi-pair `(assoc m k1 v1 k2 v2 …)` evaluated at top level (`reflect/eval-string`, a REPL
  line) could not find `assoc`.

## v0.39.0 — preemption reaches all code, cheaper calls, and a review's twenty fixes

Long-running code no longer holds its worker anywhere, the soft memory limit stops the process
that holds the memory, and calls into and between native code are markedly cheaper. A
whole-project review for duplication fixed the bugs listed below, and the toolchain moved to
the Rust 2024 edition. The narrative is the devlog's 2026-10-14 to 2026-10-16 entries.

**Fixed — a closure copied into another process keeps its compiled code (KI-268).** A
closure passed to `spawn` inside a captured value, or sent in a message, used to run on the
tree-walker in the receiving process, where each `receive` held an OS thread: 200 clients of a
3-connection pool grew ~190 threads and, once the OS refused one more, hung. Such a closure now
runs its shared compiled code and parks. If the OS ever does refuse a scheduler thread, the
runtime now says so instead of stalling silently, and retries.

**Fixed — from a whole-project review for duplication.**
- `unlink` followed by a zero-timeout flush no longer leaves an `[:EXIT]` to arrive later (KI-262).
- `nest format` keeps the blank line below a line that ends in a comment, top level included
  (KI-263).
- `nest` no longer panics on a non-UTF-8 argument (KI-252).
- A pty child is no longer left running when the spawn fails half-way (KI-250).
- A failed image section load restores the current file (KI-251).
- A panic in the timer thread no longer ends every receive timeout (KI-253).
- Completion and the reload watcher no longer loop on symlinked directories (KI-254).
- 52 error messages that named functions that do not exist now name the ones you called
  (KI-255).
- A queued closure's captured data counts toward the memory-pressure choice (KI-256).
- A relative `XDG_CACHE_HOME` no longer splits the caches (KI-257).
- One panic during a coverage run no longer reports every later line uncovered (KI-258).
- An `%isolate` window no longer restores code another process had aged (KI-259).
- The native form scans skip brackets inside a `|…|` symbol (KI-260).
- A deopt reaches the system monitor on every native-call path, not one of four (KI-261).
- `markdown/escape` escapes `"`, so its result is safe inside an attribute.
- A refused audio thread is retried rather than muting the process.
- `stream/socket->` keeps data that reached the socket before the stream took it over; a peer
  that wrote and closed straight away used to leave the stream waiting forever. A socket error
  with no reader waiting is reported to the next read instead of hanging it.

**Faster.** A call from interpreted code into native code is 32% cheaper: an arm that has
settled skips the tier-up. The native → interpreted → native round trip is 23% cheaper, and an
interpreted call 10% cheaper. A native tail call by name now caches its head (KI-264). A stale
leaf derivation is re-validated instead of refusing the inlined body for good (KI-266).

**Changed — building Brood.** The workspace is on the Rust 2024 edition; the MSRV is 1.96, and
dependencies are on their latest releases (cranelift 0.136, wasmtime 49).
`scripts/bench.sh --quick` replaces `quickbench.sh`. Local `make test` fails on a test that
passes only on retry, as CI does.

**Fixed.** `tcp/close` on a socket with unread input no longer resets the connection: the
close shuts the write half after the last queued byte and drains until the peer's EOF (at
most 5 s), so a server that answers before reading the whole request no longer truncates
its response (KI-228); a closed socket's descriptor is now held until then. A listener that
runs out of file descriptors accepts its backlog once descriptors free up, instead of waiting
for a new connection (KI-227). Two runtimes in one process (embedders) no longer share the
module resolver's not-found memo or image kind index (KI-226). A dotted list such as
`(1 . 2)` can be sent to another process, to another node, and stored in a table; it used to
raise "improper list" (KI-240; node wire protocol v10). Under a thread or task limit,
`os/spawn`, `offload` and the first socket raise a catchable error when the OS refuses a
thread, instead of panicking (`os/spawn` used to leave its child running), and a runtime that
can start no scheduler worker exits naming the cause instead of hanging (KI-241). A loop that
allocates a megabyte an iteration is stopped at the soft memory limit instead of running on
to the hard limit's abort (KI-242). A process stopped by the soft limit inside a long native
call no longer keeps the next holder from being stopped (KI-243). Writing to a stdout that
fails (a full disk under `> out.txt`) raises `cannot write to stdout` instead of dropping the
output and exiting 0 (KI-244). A `receive` inside a form evaluated with `reflect/eval` no
longer re-runs the code before it each time it waits (KI-245). Building sets nested in sets
(or maps used as keys inside maps) is linear instead of quadratic in the depth (KI-246).
When the soft memory limit is crossed and the memory is in a table, the `E0043` names the
table; inside a resized container the memory limits follow the new cap within seconds.

**Changed.** With no `BROOD_MEM_LIMIT` set, `brood` and `nest run` inside a memory-capped
container take their memory limits from the cap — the hard limit at three quarters of it — so
a runaway ends with `E0043` naming the process rather than an out-of-memory kill that names
nothing; `BROOD_MEM_LIMIT=0` turns them off (ADR-407). Reaching the hard memory limit prints
the limit and the cause before the abort. Crossing the soft memory limit stops the process holding the
most memory — its heap plus its queued messages — and names it on stderr, instead of raising
in whichever process happened to run next, which was usually a busy bystander (KI-229,
ADR-399). The stopped process exits with the `E0043` error as its reason, so its supervisor
sees why. When the process that crossed the limit is itself the largest, it still gets a
catchable `E0043`.

**Changed — scheduling.** Long-running code no longer holds its worker: a loop inside `try`
or `binding` (every `http/serve` handler runs in a `try`), a `reduce`/`fold`/`map` over a vector
or range, and warm native code called from native code are all preempted at the quantum like
any other code, and a `receive` inside a `try` or `binding` body parks instead of blocking its
worker (KI-230..234, ADR-400..403). The benchmark `latency` row (open-loop requests, some
holding a worker ~500 µs) runs 47% faster with a tighter tail. `spawn` of a closure that
captures locals copies the captured values into the child instead of promoting the closure
into the region all processes share, which removed 100–300 µs stalls under a spawn stream
(KI-236, ADR-405). Calling a closure value from native code — every callback a higher-order
function calls — is ~240 instructions cheaper (ADR-406).

**Fixed — runtime.** A function containing a set literal, a ratio or a decimal no longer runs
on the tree-walker for good (KI-237); a native caller no longer keeps a stale inlined copy of a
redefined function (KI-235); a run-check verdict recorded without the stdlib image no longer
replays its module loads on every later boot (KI-238).

**Added.** The system monitor's `:long-schedule` event names a process whose quantum ran past
a threshold (ADR-404); `make latency-gate` checks the request tail.

**Added.** `eventually` and `await-parked` in the `test` module — waits for a condition no
message announces, in place of a `sleep`. A test that times out now reports what it was
stuck on: the hung worker and the processes it spawned, each as running, waiting with
unmatched messages, or waiting with nothing queued. `make runtime-soak` and a nightly soak
job.

## v0.38.0 — a whole-project cleanup: one engine knob, Brood-only tooling, a silent tcp/close, devirtualization on

A whole-project cleanup: latent bugs fixed, dead switches and duplicated code removed, and
the tooling moved into Brood. Every fix carries a sabotage-verified regression test. The
narrative is the devlog's 2026-10-09 and 2026-10-12 entries.

**Breaking.** `BROOD_TIER=0|1|2` is the only engine knob: `BROOD_VM` and `BROOD_NO_JIT` are
gone, as are eighteen other tuning and bisect flags and `BROOD_MONO` (`brood --debug-flags`
lists what remains). `seq/vector-ref` and `seq/vector-length` are removed in favour of `nth`
and `count` (in the rename ledger, so `nest check --fix-renames` rewrites them).
`project-collect-tests` is `collect-tests`; `package/bump-version` takes `(root level)`;
`lineedit-init` is `(prompt history &optional opts)`. The primitives `%append-two`,
`%random-token`, `%print`, `%coverage-reset`, `%scope-live-pids` and `%mcp-progress` and the
per-process eval deadline are gone. Once `tcp/close` returns, no new message for that socket
reaches any mailbox — no late data and no `[:tcp-closed]`; queued output still flushes, so
send-then-close never truncates. Closing a listener takes effect before `close` returns.

**Faster by construction.** Ability calls on a value whose type the compiler can prove are
devirtualized on every tier above the tree-walker (the opt-in path this replaces disagreed
with the op's own dispatch in five ways, KI-223; the new `%dispatch-proven` re-checks the op
and constructor on every call). `tcp/connect` resolves and dials off the scheduler. A process
exit sweeps only what that process owned.

**Fixes.** An `https://` response could arrive mangled into text (every byte over 0x7F a
U+FFFD): `tls/request` sends the request itself, so the first chunk could land before the
caller's `tcp/set-binary`. `tls/request` takes an optional `binary` argument that sets the
mode before anything is sent, and `http/request` uses it. Two runtimes in one OS process
(an embedder with several interpreters) could read each other's stdlib image file and lose
each other's `defdyn` declarations; both are per runtime now (KI-224). A program whose top
level was killed by an exit signal (a link to a dead pid, a linked crash, `(exit root …)`)
hung instead of exiting; it now exits 1 with "killed by an exit signal: <reason>", and a hard
kill stops a JIT-compiled loop (KI-225). A project's `:format-headers` and its
`:format-plugins`' rules never reached `nest format` (Hatch's `deflive`/`on`/`tick` among
them). `node/monitor` declared a `ref` result while returning the node keyword, so every call
failed its contract under `nest run`/`nest test`. Importing a name that matches a private
prelude definition no longer warns that it shadows it. The checker could fail to
terminate on recursive types, and a bare `(fn)`
argument in a `:pure` function panicked it. `format` followed symlinks into cycles;
`dns/lookup` leaked its socket on every failure; `csv` dropped a final `""` row and bare
`\r` inside fields; `gen/call-timeout` could deliver a second reply; `string/blank?` was
quadratic. `nest publish` shipped `tests/` and the lock file and published after a failed
git commit; `nest ws` always exited 0; `nest run FILE -h` printed nest's usage; `nest test`
and MCP `run-tests` found different tests. A node listening on `:0` advertised port 0.
`%untar-gz` accepted absolute, `..` and link members. A corrupt release bundle ran as plain
`brood`. The LSP dropped checker findings that had no position.

**Tooling.** `nest mcp` is written in Brood, and a raise inside an MCP tool reports its file,
line, column and trace (new primitive `%try-described`). The doc reference derives each
name's category from where it is defined. Python is gone from the repo: the fuzz generators
are Brood. `CLAUDE.md` is a third of its size; `brood --debug-flags` is the flag reference.

## v0.37.0 — a whole-project review: forty-six defects fixed, inbound flow control, and every known issue closed

A whole-project review: every finding reproduced, fixed, and guarded by a sabotage-verified
test (`docs/archive/review-2026-10-08.md`).

**Breaking.** `proc/register` binds nothing for a pid that has already exited (it used to
leave the name bound to the corpse). `proc/system-monitor` of a dead pid raises. The node
handshake is wire v9 (it carries an incarnation): nodes on this release do not link with
older ones. A parse error from `reflect/read-string`/`read-first`/`read-all` names
`<string>` as its file.

**Flow control.** A socket or a child process whose owner falls behind is paused at 1 MiB
of undelivered data and resumed below 256 KiB, so a fast peer or a chatty child throttles
instead of growing the owner's mailbox without bound (ADR-397). No API change. A restarted
peer node reconnects at once instead of being refused until the heartbeat expired, and a
second `node/connect` to a live peer under another spelling reuses its link. `csv/decode` raises on an unterminated quoted
field or text after a closing quote, where it used to swallow or merge input. The HTTP server
refuses `Transfer-Encoding` (501, or 400 beside `Content-Length`) and caps request bodies at
`*http-max-body-bytes*` (8 MiB, 413). Wasm instance handles are opaque tokens, and an instance
closes when the process that loaded it exits. Dependency names must be one plain path
component (no `/`, `\`, leading `.`, `-` or `~`). The decompression prims cap output at
1 GiB (an optional `max-bytes` raises it); `string/expand-tabs` and friends refuse a tab width
past 1024; `crypto/pbkdf2` refuses an iteration count past 2^32−1.

**Security.** A dependency named `..` could make a fetch delete the project. An
unauthenticated peer could exhaust the distribution symbol budget before the handshake checked
it. `registry-install` accepted `file://` sources. Markdown links passed `java\tscript:`;
`sse/frame` let a CR or an event name inject fields. Bytes past `Content-Length` reached the
handler, and a malformed request or a throwing handler dropped the connection without a
response (now 400/431/500). `%git-resolve-ref` resolved tag `v1` to branch `feature/v1`, and
pinned annotated tags to the tag object instead of the commit. `json/decode` of an `"__id__"`
key produced a value that answered `record?`.

**Fixes.** A self-tail loop called through an alias after its name was rebound ran the old
body under the VM and JIT. The linear-map rewrite crashed a loop that reset its accumulator
to `{}`. A function used as a map or set key was lost after a garbage collection. The
tree-walker's `let` let a closure see a later binding of its name. An error inside std code
was reported under the user's file. `` `(1 . ~t) `` built `(1 unquote t)`. `agent/update`
reported `:ok` before applying its function. `nest format` deleted a script's `#!` line, and
`reflect/read-string` silently skipped one. Hashing or printing a range near `i64::MAX` never
finished, and two such ranges differing by one element were `=`. `%rope-rfind` could loop
forever. `%os-cmd :timeout-ms` waited on grandchildren. `url/percent-decode` raised instead of
returning its failure, and `url/parse-url` misread `//host/x`, `/r/https://…` and port `+80`.
`serve-file` served binary files as text. A system-monitor subscription left on a dead pid
silenced crash reporting. Remote monitors and links could deliver `:noconnection` twice, or a
DOWN after `demonitor`. LSP rename accepted names that change meaning (`^foo`); its scopes
mishandled `let`, `letrec` and multi-clause functions; and diagnostics landed on the wrong
line after a lone `\r` or U+2028. A document the reader rejected lost all its diagnostics. The
checker clamped interval arithmetic on overflow, and now warns on a top-level definition of a
reserved name, which always fails at run time. A TLS server dropped response bytes once more
than 64 KiB was pending. A thread with a process context that exited never delivered its
monitors' DOWNs. `http/parse-url` reads `//host/x` as a host. The nightly AddressSanitizer
job had stopped at its first crash since 2026-10-01; it runs clean again.

## v0.36.0 — a type-system and contracts review: a checker that sees callbacks, and contracts that keep tail calls

**Breaking.** `seq/zip-with` is data-first, like every other combinator (ADR-308):
`(zip-with a b f)`. `defrecord` refuses anything after its field list but `:derives [...]` —
`(defrecord pt (x int) (y int))` used to define fields `x` and `int` and drop `(y int)`
silently; typed fields are one list, `(defrecord pt ((x int) (y int)))`.

**Contracts.** A contracted function whose declared result is checked keeps its tail calls:
mutual tail recursion through `(int -> keyword)` shims no longer runs out of frames at a
million levels (KI-216, ADR-396 — identical pending result checks collapse to one).
Contracted non-tail recursion reaches the depth it reaches unarmed (it died near 4k levels at
the native tier). A caught contract error carries `:code "E0080"`, `:file`/`:line`/`:col`
and `:trace` like a built-in error; a `:contract` map a program throws itself still comes
back exactly as thrown. A record name and a sealed ability are matched nominally at run time.

**The checker.** Callbacks are checked by what they are handed — a keyword (`(map ps :x)`
types as the field), a named function (`(map xs inc)` over strings is reported), a
`(comp …)` (and a stage handed what it cannot take), and `(apply f … xs)`. A destructured
`[tag v]` narrows `v` after a test on `tag`, and a `match` over a tagged-tuple union no
longer trips `--strict` on its declared result. `(:use m :only [typo])` names the missing
name. `try` bodies are checked; `brood --check --strict` exists. The lattice and inference
were reviewed end to end (recursive types, unions of records, intervals, `merge`/`seq`/`range`
results, `&optional` domains, lambdas typed under the arrow they are passed to), and the
`nest check` cache now notices an `impl` added in another file. A finding inside a clause
a macro duplicates is reported once.

**Fixes.** v0.35.0's CI red: clippy under rustc 1.98, and two tree-walker failures (a
`receive` pattern scan before the depth refusal, a port race in `sse_test`).
`std/editor/highlight`'s `enclosing-call` is declared `(or nil (tuple string int))`.

## v0.35.0 — a robustness review: twenty-two defects found by adversarial probing, and a language that survives what it is given

**Robustness review, fourth pass** (KI-214, KI-215). `brood-lsp` refuses a JSON-RPC frame past
64 MiB as a protocol error instead of aborting on the allocation. `nest` no longer enters a
symlinked directory under `src/`.

**Robustness review, third pass** (KI-207 … KI-212, ADR-395). A `demonitor` no longer returns while a
`[:down …]` a death has already taken is still on its way (KI-213), so the demonitor-then-flush
idiom is sound. A `case`, `cond`, `match` or
`receive` may now have hundreds of arms (the expansion ceiling is 1024 levels, from 256).
A script may start with `#!/usr/bin/env brood`; a byte-order mark is skipped; a NUL in
source is refused by name; a malformed `\u{…}` says so. `string/repeat` builds fifty
million characters in one pass instead of running out of memory. `file/walk-files` lists a
symlinked directory instead of entering it. `reflect/eval` of a quasiquote inside a module
works. `defability` refuses a malformed or duplicated op, `impl` refuses a method that is
not an op, and
`node/connect` names a non-string argument.

**Robustness review, second pass** (KI-203 … KI-206, ADR-394). A value nested past 256
levels now crosses a `send`, a table and the wire (the message walkers grow their own
stack; the cap is a million-level sanity bound), so a persistent stack built as `[x acc]`
and `seq/frequencies` over deep keys work. The checker no longer panics on a comparison
against `i64::MAX`. `(into {} [[1]])` is an error, not `{1 nil}`; `(sig f 5)` is refused;
`string/format`'s `%d` takes an integer and a width is capped by name; `json/decode`
refuses `1e999`; `math/mod`, `http/request`, `count` and `seq` name themselves in their
errors; a pattern deeper than 64 levels or wider than 80 elements is refused by name.

**Robustness review** (KI-197 … KI-202). A quasiquote chain built at runtime no longer
overflows the native stack; a macro that expands to itself, defined and used in one
evaluated form, is refused after 256 rounds instead of hanging; `math/pow` is binary
exponentiation and refuses a result past 2^27 bits instead of running out of memory;
`repeat` stops at the range realise cap; a pattern deeper than 128 levels is refused before
lowering; `(math/sqrt (math/pow 10 400))` is `1e200`, not `inf`. **`math/floor`, `ceil` and
`round` of a float past 2^63 promote to a bignum** (ADR-393) instead of raising. Four
messages that read `(math/max N …)` after the rename wave read `max` again; `sleep`,
`receive` and the machine-int primitives name themselves in their errors.

**`nest update-brood`** updates the installed `brood`, `nest` and `brood-lsp` to the latest
GitHub release — what `install.sh` installs — checked against the release's SHA-256 and
written into the directory the running `nest` is in. `--check` only reports, `--version TAG`
installs that release, `--dir DIR` installs elsewhere. A `nest` run from a build tree refuses
rather than overwrite `target/`.

## v0.34.0 — a child's exit when it exits, a global that can be removed, and a pasted screenshot

**A child's exit is its own message** (ADR-390). `os/spawn` sends `[:proc-exit handle code]`
the moment the child exits, and `[:proc-closed handle code]` stays the last message, once
both pipes are drained. A shell that left a background job holding its stdout used to go
unheard until the job let go: `sh -c "sleep 4 & echo started; exit 3"` reported `3` at
4 s, and never, for a job that never ends. Everything the child wrote to a pipe before
exiting arrives before `:proc-exit`. `os/close` also stops reading, so a descendant that
escaped the group kill no longer keeps the handle open.

**`reflect/undef` removes a global** (ADR-391). `bound?` is false afterwards, new code
resolves the bare name through imports and root again (a module's `map` gives way to the
prelude's), and code compiled while the name was bound raises instead of calling the old
value: removal invalidates every cache a rebind does. Brood's own names are refused, as
`def` refuses them. For a tool that rolls a module back to an earlier version.

**`os/clipboard-image` and `os/clipboard-set-image`** (ADR-392). The OS clipboard's image
as `{:png bytes :width :height}` (alpha kept, optionally downscaled to a `max-edge`), or
nil; no `wl-paste`, `xclip` or `pngpaste` to shell out to. Tried on GNOME 50 / Wayland
(through XWayland); other platforms are untested, and `docs/archive/clipboard-images.md` says what
was found.

**`sse/connect` takes `{:method :headers :body :ca}` and speaks https.** A streaming POST
to a chat-completions API is one call. A non-2xx answer arrives as
`[:sse-closed {:status :headers :body}]`, so the provider's error can be shown, and every
stream ends with exactly one `[:sse-closed …]` (a refused connection or a TLS rejection
used to end the reader silently). A `\r\n` split across two reads no longer cuts an event
in two, the URL's query is sent, and `with-events` passes `[:sse-open …]` through.
`http/request-head` is public.

**Native regex matching** (ADR-389). `std/regex` keeps Brood's pattern dialect — its parser,
and the forgiving rules for a stray metacharacter — and translates each pattern for
`regex-automata`, which does the matching. `find`, `find-all`, `replace`, `match?`,
`tokens` and `paint` are 7× to 60× faster: a four-pattern `file:line` table over a line
went from ~0.5 ms to ~8 µs. Changed behaviour: `\w`, `\s` and `\b` are Unicode (`\d` stays
ASCII `0-9`); `\b` works inside a `tokens` rule and in `paint`; a stray top-level `)` is a
literal instead of silently ending the pattern.

**Processes.** `os/signal` sends `:int`, `:term`, `:hup`, `:quit` or `:kill` to a child's
whole process group and leaves it registered. `(proc/flag :no-break true)` marks a process
a breakpoint passes through. `editor/evalsession` answers whoever asked, so a second client
no longer waits forever, and `*ui-loop*` is the pid of the `ui-run` loop code runs inside.

**New in std.** `std/jsonrpc`: JSON-RPC 2.0 over Content-Length framing (LSP, DAP, stdio
MCP). `defmemo`: a `defn` with a small cache compared by `=`. `reflect/source-deps` answers
`:effects`, the calls in a form that write files, run programs, send signals or halt. A GUI
`[:mouse …]` event carries the pointer's fractional cell position.

**Breaking.** `os/spawn`'s end is two messages (`:proc-exit`, then `:proc-closed`); code
that took `:proc-closed` as "the child exited" still works, but hears it later than
`:proc-exit`. `get-in`, `assoc-in` and `update-in` step into vectors the way `get` does.
`partition` and `seq/chunk-every` reject a chunk size below 1; `string/->number` refuses
digit separators.

**Fixed.** KI-196: a `def` evaluated through `reflect/eval-string` or `reflect/eval` made its
bare name "known" in every namespace, so a later module's `(map …)` compiled to `b/map`.
KI-186 and KI-187 (checker fingerprints and type names across modules), and a VM review's
eight correctness fixes. `string` no longer loads `regex` into every checked run.

## v0.33.0 — the pieces an editor's git porcelain is built on, and a subprocess that stops when told

**`std/editor/transient` — a menu that builds a value, not a key sequence** (ADR-387). This
is Magit's `transient.el` as plain data. A spec is groups of `:switch`, `:option`,
`:command` and `:menu` suffixes. `transient-press` folds one key into `[state' outcome]`,
and `transient-args` is the argument vector in the spec's own order. An option's prompt is
returned as a `:read` request for the host to perform, so the module carries no display. It
brings `keymap-resolve`: chord resolution without evaluating the binding. `keymap-step` is
now that plus `reflect/eval`.

**`std/editor/section` and `std/diff`** (ADR-388). `section` provides foldable section trees
whose identity survives a re-render. `diff` reads git's unified output by hunk counts.
`hunk-select` cuts a hunk to a run of lines for line-level staging, forward and reverse.

**Editor buffers.** `undo-group` makes several edits one undo step. `replace-region` used it
from the start, so one undo after a fill or a transpose no longer leaves the text deleted.
The buffer owns `:modified`: every edit passes `buffer-record-change`, and undoing back to
the saved text is unmodified again. The buffer registry is keyed by the document's file, so
two `README.md`s in two projects are two documents.

**`os/cmd` takes `{:cwd :env :stdin :timeout-ms}`.** A timeout kills the child's whole
process group, and every pipe drains on its own thread. `os/shell-quote` makes a string one
POSIX shell word, and leaves a plain word bare. **Closing an `os/spawn` child ends
everything it started**: children lead their own process group, and `close` kills the group.

**`http/loopback-only` and `http/require-token`.** Binding 127.0.0.1 keeps other machines
out, but not a web page on the same machine. These refuse a cross-site Origin or a
non-loopback Host, and require a secret. `parse-request` splits `:path` from `:query`.

**Strings.** `string/clip-cells` and `string/pad-right-cells` lay text out by display
column, not character count. `fill` takes a comment prefix.

**Breaking.** `os/cmd`'s positional working directory is gone (use `:cwd`), and
`%os-cmd-stdin` is folded into `%os-cmd`'s options. `buffer-push-undo` is now
`buffer-record-change`. Buffer-registry entries are `{:key :name :proc :meta}`, and their
notifications carry the key.

**Fixed.** KI-183: a dying process's `[:down …]` fired before the monitors it held were
released, so a watcher woken by it could read a stale `:monitored-by`. (v0.32.0's notes
listed KI-183 as fixed; it was only filed then.) The checker also no longer types a global
by the literal the checking process happened to compute. hatch's
`(when (web/audit/dev?) …)` warned "always true" in every dev checkout.

## v0.32.0 — a declaration is enforced at the module boundary, and `nest check` stops re-checking what has not changed

**Runtime contracts are binding-time policy, on by default in dev mode** (ADR-381). Whether
a `(sig …)` is *enforced* is now a property of the **binding**, decided when the binding
comes to exist — a `def`, a `sig` landing on a bound name, a module's bindings arriving from
source or from the stdlib image — not of the form that declared it. So a `sig` may stand on
either side of its definition, a module materialised from the image is contracted like one
loaded from source, and a hot reload re-wraps. A mismatch names the party at fault: `{:kind
:contract :blame :caller|:callee :function :argument :expected :got :message}`. `nest run`
and `nest test` arm it by default; `BROOD_CONTRACTS=0` opts a run out, `=all` also enforces
the prelude's own sixteen declarations, and a released bundle never arms.

**A contract guards the module boundary** (ADR-383). A module's calls to its own contracted
functions are not checked — direct, through a thin wrapper, from a nested `fn` or a named
loop, or with the function passed as a value. The checker already holds those calls to the
declaration statically; the check is owed to callers *outside* the module, which is where
the shim meets them (Racket's `contract-out` shape). `sig!` has no boundary — the module's
own calls to a forced name are checked, which is how a module tests its own contracts.
Measured on `string/format`, whose `char-at` runs per character: armed ×5.9 → ×1.5.
`BROOD_NO_CONTRACT_BOUNDARY=1` charges every call, as before.

**The shim machinery is a module, loaded only when armed** (ADR-385). `std/contract.blsp`
holds the spec parsing, the checks and the templates; the prelude keeps the hook, the
exemption and `sig!`. An unarmed boot no longer localizes, freezes and images 200 lines it
never reaches: an empty file 80.8M → 79.0M instructions.

**`nest check` is incremental for real** (ADR-382). The ADR-119 cache hit only image →
image, so the check after a cold build — and after any edit — re-checked everything. The
project image carries definition sites now, the require graph reads from the module index,
and an unchanged project replays its recorded verdict. On a 1 000 × 3 067-line rig: an
unchanged re-check 154 s → **0.12 s**, listed files 9.3 s with nothing re-checked.

**…and it uses the worker pool on projects that are big rather than numerous** (ADR-386).
The gate counted FILES (2 000), and a project of 1 000 × 3 000 lines read as small. It now
also parallelises on 7 MB of source — the same calibration in the quantity that drives the
cost. On a 302 × 3 067 rig: 55.9 s wall / 66.0 s user → **8.8 s / 98.3 s**.

**The module graph is a per-file cache on disk** (ADR-380). A warm `nest run` re-parsed
every source file whole to find its `defmodule` header, twice. On the 1 000-file rig: warm
run 3.0 → **0.15 s**, RSS 282 → 145 MB, source files opened 2 000 → 0.

**`std/vt` — a virtual terminal as pure data** (ADR-384), so an editor can host a
full-screen program: a declared record, SGR as a table, CSI by name, and mouse reporting as
the program asked for it.

**`humanize/duration`** — an elapsed time as a person reads it (`847ms`, `1.5s`, `2m 05s`),
the sibling of `humanize/byte-size` and for the same reason: bedit's git journal wanted it,
and the alternative was a seventh private copy of one sentence.

**Performance.** A spawn no longer allocates a cold heap per child and the four per-process
maps are small-maps, with a counted per-process memory floor as a ratchet; a `table` read
rebuilds straight from the store and a scalar key compares without a rebuild; `conj`/`into`
on a vector copy once; the image replay registers impls without re-running the arity
diagnostic.

**Fixed.** KI-178 (the JIT's inline `pair?` answered `false` for a range and a seq-view —
wrong on every tiered arm since the lowering was written); KI-179; KI-180/181; KI-182 (an
unarmed run reached the contract policy and tiered `not` at boot, instantiating Cranelift on
every short run); KI-183; KI-184 (an error escaping a contract shim reported the shim's own
line — and, found with it, a module materialised from the image carried positions with no
file, so imaged code reported a line from one file under another file's name); KI-185 (a
module load inside the contract hook tripped the use-after-GC wire).


## v0.31.0 — a run replays its type-check, the JIT stops deopting on shapes it can handle, and the like-for-like score passes Node

**`brood file` replays its pre-flight verdict for an unchanged program** (ADR-371). The
checker's walk scaled with the file and was paid on every run — 34M of `pipeline`'s 217M
instructions, a fifth of the row — and grew with every checker feature. The verdict
(warnings and the modules the walk loaded) is recorded under `~/.cache/brood/run-check/`,
keyed on the text, the binary, the stdlib and the flags that change a walk, and replayed; a
verdict that depended on a load-path module is not recorded, `brood --check` never reads
the cache, and `BROOD_NO_CHECK_CACHE=1` bypasses it. Closes KI-150: `reduce` −21%,
`strings` −17%, `pipeline` −14% on the published column, and a checker change can no
longer move a benchmark row.

**A loop handed to its recompiled body keeps its `receive`s clean** (KI-167). ADR-366's
handoff after a lazy module load ran the rest of the loop nested: every `receive` in it
parked its OS worker dirty (20 000 of 20 000 on a server loop whose first iteration
touched a lazily-loaded module), and a native preempt interpreted up to 256 iterations
per preempt (`collatz` +6.5%, `sort` +5.7%). It is a frame-level tail transition now.

**The JIT keeps three shapes native that it used to deopt out of.** The inline `empty?`
deopted for anything but nil or a pair, so `any?`/`every?` over a vector or string ran on
the VM — `json`'s `needs-escape?` 7 910 times per encode; it falls back to a callback now,
as `first`/`rest` do. A register-carried param profiled `Int` on one activation deopted on
every other, forever (`json/emit`, 4 819 per run; a `SelfCall` arm had no deopt feedback):
sixteen entry-tag deopts re-lower the arm with that slot boxed (ADR-372). And the
profitability gate's float-slot veto, which refused exactly one arm in the benchmark corpus
and protected none, is gone (`mandelbrot` −4.7% cycles; `BROOD_FLOAT_VETO=1` restores it).

**Unary `(- x)` and `(/ x)` lower to the primitive** over the identity — the prelude's
one-argument arms exactly — instead of a call to the variadic wrapper. The call was a GC
safepoint that kept `nqueens`'s `safe?` from reading its list inline: **`nqueens` −29%**,
and the like-for-like benchmark score is 7.55, ahead of Node's 7.62 for the first time.

**An arm whose callee `receive`s is refused the native tier by name** (KI-168,
`hosts-receive`) instead of compiled, parked dirty once and latched; `make tier-audit` is
clean. **`(stdimage/status)`'s `:installed` no longer reports the prelude snapshot's count**
on an opted-out warm boot (KI-169). **A directly loaded module file publishes in one
journalled frame** (KI-170) — scoped to the isolate that loaded it, so a test file's defs
still stay its own, and a staged registry op bumps the code epoch so a second `defmulti`
in one file is visible to its `defmethod`.

**The non-tail-recursion lint reads a docstring'd multi-arity `defn` arm by arm.** The
docstring made the arms read as one single-arity body, so a 2-arity arm delegating to its
own 4-arity arm (`gui/texture`) was flagged for a recursion it does not perform.

**Diagnostics:** `BROOD_DEOPT_TRACE` prints each deopt's site id (`reason#N`);
`%jit-arm-state` gains `:deopts-total`, which counts for a loop arm where `:deopts` never
moves; `BROOD_JIT_BAIL_TRACE` reports `hosts-receive` and `[jit-relower]`.

**`nest check` catches a test that is always true** (ADR-373). Brood's falsy set is exactly `nil` and
`false`, so a condition whose type admits neither is true every time it runs — the branch is
not a branch. The class this exists for is the SENTINEL return: `index-of` answers `-1` for
"not found", `-1` is truthy, and `(when (index-of hay x) …)` reads as "when it is there"
while meaning "always". Five files in `std/` carried a prose comment warning about that one
function, which is what a trap looks like when only documentation guards it; `index-of`'s
own docstring now says it too. Literal tests are left alone (`:else` is how `cond` spells its
default), a `failure` condition is left to the truthy-failure lint that words it better, and
`(check-allow :constant-condition …)` covers a test whose whole point IS the constancy.

**A frame carries more than one text size** (ADR-363). `[:cell-region x y w h px ops]` /
`editor/display`'s `cell-region` paints its ops with the cell metrics of font size `px` inside a
rect given in the parent's cells, positioned in the region's own cell space — scoped and
self-restoring like `scroll-region`, nesting, clipped to its rect. `gui/cell-size` (`%gui-cell-size
id [px]`) measures the cell a size produces, on the GUI thread, so a caller can lay a region
out for the rows and columns that fit. The cluster cache is keyed by px, so two sizes coexist
and a resize keeps its glyphs. This is what a per-buffer zoom needed: the window's font stays
put and one pane gets a px, a pixel at a time.

**A `cursor-zone` works inside a region.** The frame's hot-zones were collected from its
top-level ops only, so a zone inside a `cell-region` or a `scroll-region` was never
hit-tested — the hand cursor over a link disappeared as soon as its pane was zoomed. The
walk now goes into both, resolving each zone to a pixel rect with the metrics of the region
it is painted in (a region's cell is not the window's), and the pointer is tested per pixel
so two zones inside a zoomed region can share one window cell.

## v0.30.1 — a timed-out ranking cleans up after itself; std/fuzzy is strict-clean
**A timed-out sharded ranking leaves nothing in the caller's mailbox.** `fuzzy/top`'s
shards are killed when they miss `*fuzzy-worker-timeout-ms*`, and that was assumed to stop
their replies. It does not — `exit :kill` is not synchronous, so a worker can already be
inside `send` and its reply lands after the gather has stopped looking. At a 1 ms budget
over 8k candidates, seven replies were stranded per ranking, in a caller that is an
editor's loop and lives for a whole session. The timeout path now sweeps what already
arrived (and uses it — that shard did the work), and the next sharded ranking discards
anything that landed later, which is where the remaining race can actually be closed.


**The tagged-result idiom holds through inference**: a union past its four-term cap
merges same-tag shapes first (five `[:error …]` arms no longer hull the `[:ok …]` one),
`[:ok claims]` beside `[:error status why]` stays two shapes across arities (a keyword
tells them apart), and the inference's `let` follows a path alias the way the walk does —
so a function that re-tags a matched result infers each arm's own positions.

**`std/fuzzy.blsp` is strict-clean** (14 → 0): the bounded fold's state starts from
scalars rather than `nil`s, the ranked list is a list of sort keys (the candidate rides in
the key, so the `[key cand]` wrapper and its `second` are gone), and `top` binds a non-nil
`k` once instead of testing `limit` at every use. The `fuzzy-worse?` sig claimed `int` for a
score the checker can only prove `number` (the scorer is a dynamic) and is gone.

**KI-150 mitigated**: the ten codec sigs the sig wave removed (`encoding`'s nine,
`bytes/length`) are back under a `kept for cost` comment — they declare nothing the checker
cannot derive, but `brood file`'s pre-flight check paid ~30 M instructions inferring them on
every run of a program that touches `encoding`. `scripts/redundant-sigs.blsp` honours the
marker, so the next sweep leaves them.


## v0.30.0 — ranking is bounded and sharded, text composites in sRGB space, and the checker derives what bedit had declared

**Ranking a candidate set is bounded by what it shows, and shards across processes**
(ADR-357). `fuzzy/top query cands limit` keeps the best `limit` in a fold that rejects on an
int compare and allocates nothing until a candidate places, and past `*fuzzy-parallel-min*`
it splits the work across `*fuzzy-workers*` processes and merges their partial rankings —
identical results, 1183 → 254 ms over 27k repo-style paths, where the old `filter`-then-take
sorted 26k matches to display twenty. `*fuzzy-scorer*` makes the rules a value you can bind:
a `(query) -> (cand) -> score | nil`, curried because the inner function runs tens of
thousands of times per keystroke, and the sharded path ships the resolved closure since
dynamic bindings do not cross `spawn`. A native kernel would have been 400x and was
rejected — it freezes the scoring rules into the binary, in a language whose editor is meant
to be reprogrammable from inside itself.

**The score charges for distance, and finds the run it was given** (ADR-359). Nothing had
cost anything for the characters skipped between matches, so a query smeared across a path's
segments collected a word-boundary bonus per segment and beat the file it names —
`limits.ex` ranked `…/reports/it3b/submission.ex` above `…/moneyclub/limits.ex`. Scattering
paid. A gap now costs 3 to open and 1 per further char, and because the greedy walk cannot
backtrack (it spends `l`,`i`,`m` inside `lib/moneyclub/` and never reaches the name), one
`index-of` looks for the query as a contiguous run and the better alignment wins. `fb` now
ranks `afb` above `foobar`; the scores in the docstrings moved with the rules.

**Text composites in sRGB space** (ADR-358). The GUI renderer took glyph coverage into
linear light, which is right for a rounded rect's edge or a translucent cursor and wrong for
a glyph: coverage is the fraction of the pixel an outline covers, and every stack text is
tuned against composites it in the encoded space. Blended linearly, white on black at half
coverage landed at 188/255 instead of 128 — every antialiased rim glowed, which reads as
blur. `gui-text-contrast!` had been added to correct that and ran in the direction of the
fault (its 1.4 default took those rims to 205/255, and the setting that looked right was the
clamp's minimum). It is a taste knob now, 1.0 meaning no lift.

**Three checker rules, found by taking bedit's strict findings to zero.** `get-in` with a
literal path reads the declared shape key by key — an absent key at any step answers the
default, a present nil at the last key stays nil — where it read `any` beside a chain of
`get`s that typed. `%map-pairs` walks a `map<K, V>` as its `(tuple K V)` entries, like
`seq`. And the caller-derived parameter pass (ADR-341) walks a `let`-bound lambda's body
under the parameters the walk derives for it (ADR-355), so a helper called from inside one
no longer reads `number` for an `int`. `std/editor`'s `layout` declares that it holds a
pane, and `link-fold` its map.

**Three more derivation gaps closed — the ones bedit had papered over with a `sig` on a
derived function.** The site collector seeds an `&optional` function's parameters from its
declaration by the same rule the walk uses (`seeded_param_types`), so a self-recursive
accumulator called from one derives `int`, not `number`; a `let`-bound lambda's parameters
are derived from its own self-call sites too (a least fixpoint over its body, intervals
widened) and its result is inferred with the self-call contributing ⊥, so a recursive local
helper's callers read `int[4..]` for `(let (f (fn (k) (if (> k 3) k (f (inc k))))) (f 0))`
instead of `any`; and a fold accumulator built from a record literal keeps its fields through
the ascent — `assoc` with literal keys distributes over a union of record shapes, `conj`
reads its elements over every term, two record shapes over one key set merge field-wise
under the ascent's widening, and a callback literal in the collector is walked under the
accumulator the fold promises. `BROOD_DERIVE_DBG=1` traces the derivation's rounds.

**335 redundant `sig`s are gone from std and the prelude** — each one the checker infers verbatim without
it (`scripts/redundant-sigs.blsp` asks per declaration, and its `--remove` removes one at a
time, keeping any the strict gate reads through). What remains declares a fact the inference
does not reach on its own — or, for nine names the curated table also lists, keeps the
declaration ahead of that table for callers in other modules.

**`nest check FILE…` runs the whole-project lints too, and both forms count them** (KI-149).
The unused-private and duplicate-defs lints ran only in the bare `nest check` — CI's
explicit-list invocation never ran them — and their counts were discarded, so a dead private
function had never failed a gate in either form. Both forms now compute the lints over the
whole project, report them for the files asked about, and fail on them.

**A `match` clause on a tagged tuple binds its own arm's positions**: `[:ok got conn]`
beside `[:error code msg]` reads `got` as the `:ok` arm's type, not the union over every
arm — the compiler's `(let (el (%vector-ref m 0)) (if (%eq el :ok) …))` is a guard on a
path alias, and the checker follows it. **A callback over `(range (count xs))` reads
`xs`'s elements**: its parameter is an index of `xs`, and a range carries its bounds'
interval (`(range 5)` is `list<int[0..4]>`).

**`dolist`'s loop variable is an element**, not the collection it walks (`%dolist-loop`
seeds its callback the way `each` does).

**A `deftype` past the lattice's node budget is reported, not silently flattened.** The
budget (`MAX_TY_NODES`) bounded declared shapes too: bedit's `model` record crossed it by
one optional field and every `model`-typed sig in the project quietly read `map`. The
budget is 256 (it was 64; the fixpoints converge by widening, not by it), and a `deftype`
that still exceeds it warns at the declaration.

**A field read guards itself.** `(when (:proc state) (os/close (:proc state)))` — the idiom
for a maybe-field — read `nil | subprocess` under its own guard: a bare access path as a
test now narrows the path by truthiness in both branches, the keyword-call read `(:k m)` is
a path like `(get m :k)`, and a narrowed path is read as the meet of the narrowing and what
the form reads structurally (the else branch of `(if (:n state) …)` is `nil`, not the bare
`false | nil` a scope that did not know the base recorded).

## v0.29.2 — `markdown/->html` is a core module

**The Markdown renderer leaves the doc generator** (ADR-356): `docs/markdown->html` is
`markdown/->html`, in `std/markdown.blsp`, present on every runtime. The hosted registry
renders package READMEs with it at request time, and a shipped app's runtime does not carry
`docs` — the deploys had been working only because the Docker build ships more than its
command claims (workspace feature unification), while `make install`'s embedded runtime is
genuinely lean and could not bundle hive at all. The rename ledger carries the old name.

## v0.29.1 — `nest release` boots an app whose modules spawn at load again

**A refer-all no longer mistakes another process's finishing load for a cycle** (KI-147).
Since v0.28.0 `nest release` refused every hive bundle: the boot check loads every embedded
module in one process while a supervisor a module starts at load pulls modules in from
another — under lazy loading that is ordinary — and `%refer`'s cycle check read the other
process's `*features-loading*` claim as `circular (:use http/util)` on a module with no
`:use` at all. `require-one` had already waited for that load and returned on its `provide`,
a few instructions before the loader clears its marker. The claim is a cycle only when the
process refering holds it. v0.29.0's other contents are unchanged.

Also in this release: the two CI reds behind v0.29.0's tag (an env-mutating test binary that
had grown a second case, and the completion matrix source-booting 96 children under the
tree-walker job) are fixed; neither touched the runtime.

## v0.29.0 — the open issues closed: the JIT keeps `or`/`and` and string `=` native, tables reserve what they touch, the image attributes registrations to their writer

**Every open known issue is closed** (KI-132, KI-136, KI-140, KI-141, KI-142, KI-145,
KI-146); `docs/known-issues.md` reads fixed or retracted on all 142 entries, with KI-88
archived-dormant behind its watchdog.

**The JIT no longer latches the shapes every `or`/`and` expands to** (KI-132, ADR-353). A
join was typed by the first edge to reach it and any disagreeing edge was compiled as a
deopt, so `(or p (and q (= n 2)))` fell off the native tier on every activation and was
latched onto the VM after sixteen; and `=` on anything but an int or an interned immediate
deopted too, so `(= open "(")` did the same. A join is now typed with every predecessor in
hand and a disagreement widens into a spill slot or three tagged words; `=` on any tag pair
calls the runtime's structural equality. The syntax highlighter's helpers stay native (a pass
7.7 → 4.0 ms), `regex` −30%. The fuzz harness that should have caught this was emitting
pre-rename names for three days (KI-145); live again, its first run found `last-index-of`
(KI-146).

**A table reserves the address space its keys touch** (KI-142, ADR-354). The dense region
was one 64 MB reservation per table on its first small-int write; the regex DFA memos are two
tables per compiled pattern, and once every lexer rule went through them `regex_test` alone
reserved 6.4 GB and the suite wrapper aborted under its address-space cap. The region is a
directory of 128 lazily-mapped 512 KB chunks now — `regex_test` reserves 52 MB — and the
JIT's inline table ops read the chunk pointer per op.

**The stdlib image carries each registration with the module whose load made it**
(KI-136). The kernel journals the writer of every registry entry (`%registry-writer`), the
image attributes and prunes by it, and the ADR-280 differential compares each module's own
registrations from source against from the image — the gate that would have caught
`editor/face` materialising twenty-six faces where its source load registers six. A module's
registration onto a foreign registry is a registry op, not a live swap (KI-141), which was
the tree-walker CI red since 2026-09-12.

**The checker:** `(apply f a … coll)` binds the callee's type variable through the spread
(KI-140); a `let`-bound `fn` literal's parameters are derived from its callers, a combinator
handed it reads its result, and a `sig` naming the required positions seeds a `defn` with
undeclared `&optional`s (ADR-355) — bedit's strict findings 58 → 48 with no bedit change.
`nest test FILE…` scopes each named file as the whole-project run does; `nest check`'s audit
reads a bare public name as one the binary ships. `BROOD_JIT_BAIL_TRACE` names a prepass/emit
depth disagreement and prints the Cranelift verifier's error; `(%jit-arm-state f argc)`
answers `:native`/`:queued`/`:bailed`/`:untried` under dev-tools.

## v0.28.0 — lexers scan on the DFA, and the checker learns lengths, properties and recursive types

**Every lexical editor mode is off the regex capture engine** (ADR-352). bedit opened a
173-line `.bashrc` and each keystroke cost 430 ms, because `editor/shell` ran
`regex/find-all` twice per line over the whole file and the Pike VM costs ~40 µs per
character where the bitset `match?` costs 0.19 µs. A lexer never wanted captures — a token's
identity is its table row — so `regex/tokens` scans a `[[pattern tag] …]` table on the
anchored DFA (earliest position, first rule in table order, longest match; a `\b` only at a
rule's edges), `regex/tokenizer` is the pure-data handle a `def` holds, `regex/paint` answers
a line rule's one grouped question (prefix / paint / suffix) as three DFA runs, and
`find`/`find-all` enter the VM only at a start the DFA found. `editor/lexer` (JSON, YAML,
TOML, Makefile, INI, commit messages) and `editor/shell` are one scan per line, and
`editor/highlight/line-restart` is the restart rule a line-oriented mode declares. Same
lines: `shell-spans` over the whole file 303 → 12 ms, a 36-char line 2.0 → 0.11 ms; the
editor's keystroke 430 → 15 ms. One answer corrected: `(regex/find "$" "abc")` is the empty
match at 3, not nil.

**The checker, since 0.27.2:** lengths and indices as intervals on `int` and a length on
every countable (ADR-350), a count relation between parameters derived from the callers,
recursive types `(rec X …)` (ADR-349), positional list shapes `(list T U …)` (ADR-348),
`:pure` and `:total` declared on a `sig` and checked (ADR-351), caller-derived parameter
types for every function a file defines (ADR-341), and the strict gate over `std/` closed.
A definition's inferred signature now prints what the lattice holds — `(string -> (int 0 _))`
where it used to say `int` — so a test that pins the printed type moves with it.

**Also:** `editor/buffer-registry` (ADR-345), `editor/lexer` + `editor/configs` (ADR-346),
tabs on their stops and the scroll blit in the display (ADR-342/343), `BROOD_UI_TRACE=1`,
memoised view fragments (ADR-336), kinetic wheel scrolling, radix literals (ADR-334),
`\b`/`\B` in regex, `humanize/byte-size`, `string/number->`, and a module loads on its first
qualified reference (ADR-335). The full narrative is in `docs/devlog.md`.

## v0.27.2 — macOS builds again

**The macOS binaries are back** (KI-124). `os/spawn-pty`, added on 2026-09-03, called
`libc::ioctl(0, libc::TIOCSCTTY, 0)` to make the pty a child's controlling terminal. libc
types that constant as `c_uint` on Apple and `c_ulong` on Linux while `ioctl` takes `c_ulong`
on both, so the line was a hard compile error on macOS and perfectly fine on Linux. v0.27.1's
release therefore shipped **Linux tarballs only**, and `install.sh` on a Mac — which resolves
the asset for the latest release — had nothing to download.

**Nothing could have caught it before a tag, and now something can.** Every job in CI ran
`ubuntu-latest`; the only thing that ever compiled this tree for macOS was the Release
workflow's build matrix, which runs on a pushed tag. A new `macos-check` job compiles `cli`,
`nest` and `brood-lsp` for `macos-14` with the release feature set, so this class of break
reds an ordinary push. (v0.26.0 and v0.27.0 could not have found it either — both died at the
version gate before reaching a compiler, which is why a week went by.)

## v0.27.1 — the checker's own advice works, and a deep throw is fast again

**`filter` on a type predicate narrows its elements, so the new failure lint stops crying
wolf.** v0.27.0 taught the checker that a `failure` used as a condition is a warning, and told
you to "narrow with the type you want (`int?`, `bytes?`, `string?`)". Narrowing a COLLECTION
that way did not work: `(filter (map parts string/->number) int?)` kept `failure` in its
element type, so code that had narrowed exactly as instructed still warned. Found on bedit,
where it reddened the downstream CI gate on correct code. `filter`'s result is now
`elem ∩ tested_by(pred)` when the predicate is a bare type-predicate symbol — the same bridge
occurrence typing uses for an `if` guard. An inline `(fn (x) …)` is left alone: nothing proves
what it admits.

**The version-drift check now runs before the tag, not after it.** v0.26.0 and v0.27.0 were
both tagged and pushed with `std/system.blsp`'s docstring still showing `0.25.2`, and both
Release runs died nine seconds in on the workflow's tag-matches-the-tree step — two tags with
no binaries behind them. The same comparison is now a test (`manifest_version.rs`), so it
fails on the bump commit.

**A deep `throw` is fast again** (KI-123). The fix that gave JIT'd code a stack trace
(KI-117, v0.27.0) built a trace frame — allocating a copy of the file name — at every native
level an error unwound, then threw away everything past the 32-frame cap. Throwing 50 frames
deep cost 61% more than before that fix; it now costs 19%, and the frames past the cap are not
built at all.

## v0.27.0 — the checker learns a trap, and the library describes itself

**A `failure` used as a condition is now a warning.** A failure value is TRUTHY, so
`(if (string/->number s) …)` takes the then-branch precisely when the parse FAILED. The
checker already caught the consequence once the value flowed somewhere typed; a test whose
only job IS the branch sailed through. Measured across four repos, it found four sites and
two of them were real latent bugs. Positively-known failures only (ADR-310), so an
unannotated parameter does not warn; `check-allow :type-mismatch` covers code that means it.

**Every standard-library module has a docstring.** Fourteen of sixty-five described
themselves in a leading comment, which nothing reads — `nest doc bytes` printed no summary
and the hosted reference showed an empty heading. `docsite/prose` also renders `**bold**`
now, which docstrings across the tree use and which had been reaching the page as its own
asterisks.

**Two rendering fixes with a security edge.** `markdown->html` refused a `javascript:` href
by comparing the URL as written, so `JaVaScRiPt:` passed — and a browser matches a scheme
case-insensitively. `vbscript:` and `data:` were unchecked. Anything rendering third-party
Markdown (a package README, a dependency's guide) was letting its author choose that URL.
Separately, `docsite` now escapes an anchor before it goes into an attribute; that one is
malformed markup rather than script, since a Brood symbol cannot contain a `"`.

**A name a definition macro binds is visible to the module pre-pass** (KI-118). The scan
matched only literal `def` heads, so a name bound by a macro — std's own `defonce`,
`defrecord`, `defmulti` included — was unbound when referenced from above its definition, at
runtime, past a clean check and a green suite.

**Performance.** `(into [] coll)` no longer builds an intermediate list through `append`:
ten thousand items, 1190us to 210us. An idle scheduler worker stops waking a hundred times a
second to find nothing.

**JIT and runtime fixes.** An error raised inside JIT'd code carries a `:trace` again
(KI-117); a float-profiled arm applied to ints answered a float (KI-114); the image reader
reads the section from the file it indexed (KI-119).

## v0.26.0 — the toolchain is Brood, and three spellings change

**`nest` is written in Brood.** ADR-322 moved the CLI out of Rust a subcommand at a
time — `run`, `test`, `check`, `new`/`update-tooling`/`rename`, `repl`, `observe`/`attach`,
the doc and grammar commands, and finally the twenty-subcommand package manager. `main.rs`
is 1,233 lines of dispatch; the behaviour lives in `std/tool/`. `stdimage` stays Rust
(KI-112). The practical effect is that the tool you extend and the language you extend it
in are the same one.

**Three breaking changes.** `->>` is deleted from the keyword set — it was a second spelling
of a thing `->` already did. `sort`'s comparator argument moves LAST (ADR-308), so
`(sort coll less?)`; the old `(sort less? coll)` now type-errors deep inside `%merge-sort`,
naming neither `sort` nor the caller, so audit call sites rather than waiting for a
red test. Image side facts travel by journal (ADR-320).

**`std/net/dns`** resolves a name to its A/AAAA records over TCP, in Brood, with no new
Rust — DNS over TCP is a required transport (RFC 7766), not a fallback. It exists so a
cluster can enumerate its own members: on Fly `<app>.internal` carries one AAAA per
machine, on Kubernetes a headless service one A per pod. Erlang has `:inet_res` for this
and libcluster's DNSPoll builds on it; without an equivalent a Brood node can dial a peer
it was told about but cannot discover one.

**The regex engine grew what the roadmap was waiting on**: character ranges, `{m,n}`,
lazy quantifiers and capture groups.

**Two performance defaults flipped on**, each gated by the project's own checks: the
tree-walker→VM router (ADR-318) and the prelude image (ADR-314, third attempt).

**`io/read-line` parks the process rather than the worker** (ADR-059 Phase 2), closing
KI-97 — a blocking read no longer costs a scheduler thread.

Also: `os/spawn-pty` runs a child in a terminal instead of on a pipe, and `os/cmd` takes a
working directory. `nest check --fix-sigs` applies signature declarations in bulk. The
LSP tags deprecations. `BROOD_CONTRACTS=1` can load every std module from source again
(KI-113) — eleven could not.

**The assistant documentation is now checked against the language.** `docs/brood-for-claude.md`
and the `writing-brood` skill are baked into the binary and copied into every project, and
nothing verified them: both taught `print`, `rand-int`, `string->list` and `private?`, none
of which has ever been bound at any pin. Corrected, and `tests/skill_doc_test.blsp` now
holds each document to the live image in both directions — names it calls available must
resolve, names it calls retired must not.

## v0.25.2 — declarations that said nothing, and the guard idiom that forced them

**33 standard-library signatures stop saying `any`.** A hover reporting `(string -> any)`
for a plainly-`bool` body turned out not to be imprecision: `std/regex.blsp` *declared*
`(sig match? (any string -> any))`, and a declared sig is authoritative — the library was
telling the checker to forget what it knew. Measured by stripping each file's declarations
and asking inference what it would have said: of 119 declared `-> any` returns, inference
proves something narrower for 31. Adopted 28 (an inferred return is an upper bound on what
the body yields, so declaring it cannot lie), skipped three whose inferred type is an
artifact rather than a contract. Five `?`-predicates were fixed by reading their bodies:
four are `bool`, and one is `(or nil bool)` because `(and lead …)` yields `lead` when falsy.

**A guard that diverges now narrows the rest of the body.** Brood has no early return, so
"refuse and stop" is spelled `(when bad (error …))` — and the checker did not know that
reaching the next form proves the guard false. Narrowing `project/find-root` to its honest
`(or nil string)` exposed this immediately: sixteen correct call sites that guard exactly
that way were reported. So the wide `-> any` was never laziness; it was the only way to
silence a rule the checker was missing.

A body form of the shape `(if COND THEN [ELSE])` where one arm is `never` now narrows every
form after it to that arm's complement — `when` and `unless` both. It applies in the walk
*and* in inference: inference types a body as its last form and never looked at what came
before, so with only the walk a guarded function checked clean while its inferred RETURN
still carried the `nil`, reporting its callers instead of it.

The strict gate over `std/` went 17 → 0 with the rule in place; plain 0; seven downstream
repos 0.

**Also gated: the narrow-through allow-list.** `DETERMINISTIC_UNARY` (v0.25.1) is hard-coded
and its drift is silent — a parser missing from it re-creates the false positive that
release fixed. Two mechanical checks now read the source of truth rather than a copy.

## v0.25.1 — a guard narrows through a parser

**Fixes a false positive in v0.25.0's new failure lint** (ADR-316), which is the one class
this checker is not allowed to have.

    (defn calc (expr) (if (failure? (string/->number expr)) 0 (string/->number expr)))

inferred `(string -> (or failure number))`, so every numeric use of `calc` was reported —
on a function that provably cannot return a failure. The guard was there; the value simply
was not *bound*, so nothing carried the narrowing to the second occurrence. The `let`-bound
spelling was always correct.

A guard now narrows **through** a deterministic unary parser. This needed no new soundness
argument: the checker already narrows a re-evaluated access expression (`(get r :age)` is a
call to `get`), because Brood data is immutable so the base cannot change between two
evaluations, and a parser of an immutable argument is the same case. The twelve
`T | failure` producers are an allow-list, deliberately — the other polarity would silently
admit `os/env`, `now` and `random`.

Zero warnings moved across `std/`, `tests/`, `examples/` and seven downstream repos: it
removes false positives and creates none.

## v0.25.0 — a failure nothing guards, and grammars the kernel was never built with

**The checker reports a failure nothing guards** (ADR-316) — the converse of v0.24.0's
impossible-`failure?` lint. That one names a guard that cannot fire; this one names a value
that can fail where nothing checks it. `docs/deferred.md` had it blocked behind an inferred
"can fail" bit in D's `nothrow` shape, and measuring first showed the premise was false:
`failure` is a **tag** (ADR-310), so it rides the ordinary union — the producers declare it,
and an unannotated wrapper *infers* it (`nest check --suggest-sigs` writes
`(string -> (or failure number))` for `(defn parse (s) (string/->number s))`). The checker
always knew which functions can fail. What was missing was a reporting rule: `number |
failure` handed to a `number` parameter is *consistent* under the gradual overlap reading,
so it passed in silence.

A failure is now never a valid materialisation of a domain that excludes one — read by
inclusion in **both** modes, where every other arm of a union keeps the overlap reading.
`nil` deliberately keeps it: the two are different channels by construction, `nil` means
"nothing" and is a legitimate answer everywhere, while a failure is not an answer at all and
one reaching a primitive raises. Two conditions keep it from being a strictness change in
disguise: the failure arm must be POSITIVELY known (an `any` bound admits a failure the way
it admits everything), and a position that accepts one — `failure?`, `error-message`, `=`,
`keep` — is silent.

Measured before shipping: it fires on the failure sites and nothing else. **0** across
`std/`, **6** across `tests/`+`examples/` (written-out literals that cannot fail, whose
type still carries the arm), and **8** in bedit — every one a guard written before ADR-310
made a failure **truthy**, which one walks straight through into arithmetic that raises.

**A gate that could not have failed.** The incremental check-result cache (ADR-119) was
keyed on mtime + dependency fingerprint + require-closure, none of which move when
`--strict` is added — so a plain `nest check` cached its verdicts and the following
`nest check --strict` over the same files *reused* them. CI runs the two gates back to back
over `std/**`: the strict gate would have reported the plain gate's findings and exited 0,
and nobody would have seen anything but green. The manifest name now carries the mode, so
each keeps its own warm cache; `reflect/strict-checking?` is how Brood asks.

**Better types, two more places.** The decidable half of `(/ int int)` is decided rather
than widened to `int | ratio`: a literal ±1 divisor keeps the numerator's kind, known
literal sets fold exactly (`(/ 6 3)` is `int`, `(/ 5 2)` is `ratio`, and unary `/` — the
reciprocal — makes `(/ 2)` a `ratio`), and a zero divisor declines, because `(/ 6 0)` raises
and typing it would state the arithmetic rather than the language. That pays in both
directions: two correct programs stop carrying an unprovable union, and `int` declared over
`(/ 5 2)` is now a named finding — Brood's `/` is exact, which is the mistake a newcomer
brings from a language where int division truncates.

And the two `seqable` members that carried no element type now have one, decided by the kind
rather than a refinement: `bytes` is a sequence of octets, and a map walks as its
`[key value]` entries. Derived at the one choke point every consumer goes through, so
`first`/`nth`/`map`/`filter`/`fold` picked them up together. A nominal record declines — it
is modelled open, and one may implement Seqable, in which case it walks as whatever that
impl yields. The "has a first element" length fact also reaches a tuple and a closed record,
so `(first [1 2])` is `1`.

**Tree-sitter grammars load at runtime** — ADR-093's named end state. `tree-sitter-load-grammar`
takes a shared library and registers its grammar under a language keyword, so a language the
runtime was never built with parses like a built-in one with no rebuild. `.so` rather than
`.wasm` on two measurements: tree-sitter 0.27's `wasm` feature wants a second copy of an
enormous dependency at a different version, and dlopen's failure modes are all ordinary
errors (a grammar from another ABI era is a message, not a crash). Load is 78 µs and parsing
runs at full native speed. The kernel takes a PATH, not a search convention — where an
application keeps its grammars is the application's business.

**BREAKING: `%tree-sitter-reparse` and `%tree-sitter-forget` are deleted.** ADR-093 shipped
the eager whole-slice projection and made incremental reparse conditional on a large-file
profile ever demanding it. The profile has now been run, in bedit, on 1k/10k/50k-line files,
and the margin is not close: a keystroke's whole fontify is 3.5 ms, the parse inside it
0.8 ms, an incremental reparse of the same window 0.3 ms at best — 0.5 ms of 3.5 ms as an
upper bound. An editor fontifies a WINDOW, and incrementality pays for re-parsing a whole
file; there is no whole file here. The costs that did matter were the projection walk
(`mapcat` at every level of a recursive tree walk — O(nodes × depth) allocation for O(nodes)
of work) and the window size, both fixed. Neither builtin ever had a caller.

**CI gates that had stopped being able to fail.** `make asan` could not pass at all, and
fixing it turned up two real defects; three stress gates were dead from earlier rename
waves — the fuzzer had predicted its own. A nightly now repeats the suite with the GC
tripwires armed.

## v0.24.0 — stopping on a failure, and the checker learning to say what it found

**BREAKING: `some->` is deleted, and `with` has a different shape** (ADR-315). `some->`
stopped on `nil`, which since ADR-310 means only "the lookup found nothing" and is an
ordinary value everywhere else in the language — a pipe for a channel that is not one, with
`get-in` covering the nil-chaining it existed for. It is in the ADR-304 rename ledger, so a
stale caller is pointed at `->` rather than left with a bare unbound symbol.

`with` was Elixir's — flat `pattern expr` pairs with an `:else` section. It is now the
**failure `let`**: bindings read exactly like `let`'s, and the first value that is a failure
short-circuits the whole form. Elixir needs `{:ok, a} <- expr` because it has no failure
kind; Brood has one, so the pattern is redundant and so is `:else`. Bindings are ONE flat
list — `(with (a e1) (b e2) body)` binds only `a`, and `(b e2)` becomes a body form that
calls `b`.

**Stopping on a failure is a mechanism you reach for, not something primitives do**
(ADR-315). An absorbing failure was built end to end and rejected: it stops at the primitive
boundary, so a `defn` handed a failure runs its body and answers with its own, losing the
cause — and refusing a failure as a collection element silently changed `[:error f]`'s
shape, so a `receive` clause stopped matching. Three mechanisms instead, and no primitive
changed: **`ok->`** (the failure pipe), **`with`** (the failure `let` — the one that reaches
a chain of your own functions, because it binds rather than threads), and a **fold that
stops once its accumulator is a failure** (the case neither of the others can reach, since
the accumulator is threaded by the combinator). `examples/rpn.blsp` is the worked example.

**BREAKING: a `:max-mailbox` bound is one-shot per arming** (KI-103). A process that caught
E0046 and did what the error's hint told it to — `(proc/flag :max-mailbox n)` — was killed
*inside that call*, because every further send over the bound re-armed the sticky flag and
the handler's next safepoint is in `proc/flag`. Taking the flag now latches it until the
bound is set again. A process that catches and then ignores is no longer re-killed for the
same flood.

**The checker says what it found.** Five diagnostics that were silent:

- A **type predicate that can never be true** — `(failure? n)` on something with no way to
  be one. Widening it from `failure?` to every predicate found three live defects in `std/`:
  `reflect/current-ns` declared `symbol` while its own docstring said "or nil at the root
  namespace", a `nil?` guarded a function documented to answer `-1`, and a `nil?` sat behind
  a `pair?` that had already excluded nil.
- A **special form's name in an argument slot**. `(reduce xs '() fn (acc token) acc)` — a
  `fn` that lost its parentheses — reported `unbound symbol: acc`, twice, a symptom two
  levels down.
- **`:when` written inside the head list**, which silently becomes two more parameters, so
  the clause stops matching and every call fails with a match error.
- A **bare symbol evaluated for effect**, which is also how `f(x)` call syntax reads to a
  Lisp reader — `string?(num)` is the symbol `string?` followed by the list `(num)`. A
  QUALIFIED name is exempt: `mod/name` auto-loads its module (ADR-227), so reading one is
  not effect-free.
- **A branchless `(if test)` types as `nil`** instead of falling through to unknown. Unknown
  is contagious: a paren slip that dropped both branches read as `(string -> any)` and
  silenced every check needing a pinned body type — including the declared-return check that
  would have named the missing branches.

**Better types.** A callback's parameters are now seeded from what the combinator hands
over, for every element-consuming combinator and for clause-form literals, so
`(map ["s"] (fn (p) (+ p 1)))` is reported instead of silently typed `any`. A known string
parses at check time — `(string/->number "1")` is `1`, not `number | failure` — decided by
the same function the runtime calls, so the type cannot contradict the value. And `=` now
refines a **string** literal as it already did ints and keywords.

**Gates that were not gating.** `make test-both` ran its two halves as separate recipe
lines, so make aborted after the VM half and the tree-walker half never ran on any machine
where the VM half fails — here, every capped run. Fixing it surfaced KI-103 immediately, and
root-caused KI-98 (recorded a fortnight earlier as not reproducible) as the same defect.
`examples/` joins the zero-warning checker gate, and a new gate pins the checker's two entry
points — `nest check` and the editor's `check-string-structured` — against each other on the
shapes where they have twice diverged.


**Faster startup — the prelude image (ADR-314), now OPT-IN (`BROOD_PRELUDE_IMAGE=1`).**
Shipped default-on and reverted to opt-in the same day: an imaged boot restored a stale
stdlib-image section directory (fixed) and does not carry the module-level names the
prelude's own evaluation binds, so `file/list-files` came back unbound (not fixed). The
default path is unchanged from v0.23.1. Original description follows.

**Faster startup — the prelude is materialised, not re-evaluated (ADR-314).** Every
`brood`, `nest` and `brood-lsp` invocation rebuilt the prelude by reading and evaluating 544
cached forms. The cold boot now writes the prelude's *bindings* as well, and a warm boot
restores them structurally: boot **9.36 → 5.40 ms**, whole empty run **13.5 → 8.3 ms
(−39%)**. Only the warm path changes — the first boot after a rebuild still does the full
source boot and simply writes one more artifact. `BROOD_NO_PRELUDE_IMAGE=1` falls back to
the text cache, which falls back to the source boot, so a bad or absent artifact costs a
slower boot and never a wrong one. The image stands aside under `BROOD_COVERAGE`.

Together with the lazy crash reporter below, a `brood file` run's fixed cost is down from
~24 ms to ~8 ms.

**Faster startup — the default crash reporter now arms lazily (ADR-313).** Every
`brood file`, `nest run`, bundle and REPL run materialised ten stdlib modules before the
program began, because the arm lived inside `std/proc/crash-report.blsp` and reaching it
loaded the module. That cost **9.0 ms of a ~24 ms run**, crash or no crash. The kernel
subscription — the part that genuinely cannot wait — now happens in the prelude, and the
reporter loads on the first crash. Reports, dedup, the registered name and
`BROOD_NO_CRASH_REPORT=1` behave exactly as before.

Measured against `5669890d` with `ab-bench --floor --all`: `startup` −11.8%, `spawn`
−11.8%, `bintree` −11.3%, `primes` −8.4%, `nqueens` −7.4%, `matmul` −5.8%, `fib` −5.7%,
every other row inside its noise floor and nothing regressed. Compute rows improve because
nine fewer modules is ~13% fewer JIT-lowered arms — a partial fix for KI-100.

**Fixed — `BROOD_NO_CRASH_REPORT=1` now actually avoids the cost it exists to avoid.** It
previously suppressed the reporter's `spawn` but not the module load, because the env check
sat inside the function the qualified call had already loaded the module to reach.

**Removed — `crash-report/arm-default`.** Entry points call the prelude's
`%crash-report-arm-default` instead; `crash-report/start`, `stop` and `running?` are
unchanged. `crash-report/take-over` is new, and is the lazy handoff's entry point.

## v0.23.1 — 2026-09-01

An audit release: v0.23.0 flipped `failure` to truthy, and this is the sweep that proves
every function and every caller actually agrees. Three real defects, all found by the
sweep rather than by a test.

**Fixed — `std/net/sse`'s HTTP status could be a failure.** `(or n 0)` over a parsed
status line. Written the day before, when a failure was falsy and `or` did default; the
truthy flip broke it and no test noticed, because nothing feeds `sse` a malformed status
line. A malformed one would have put `#failure{…}` in the status field.

**Fixed — `url/query-decode` declared no signature**, so it inferred `any` while the
other eleven reported `… | failure`. Now `(string -> (or map failure))`; all twelve
report their failure arm.

**Fixed — six vacuous assertions in `datetime_test`.** `(refute (nil? (parse-date …)))`
proved a parse *succeeded* only while a miss was `nil`. A failure is not nil either, so
those assertions had quietly become tautologies that pass on a failure. They now use
`failure?`; sabotage-verified — the old form answers `true` on a failure, the new one
`false`.

**Added — a conformance test for the whole surface.** `tests/try_catch_test.blsp` asserts,
for each of the twelve functions that return a failure, that bad input yields a failure
(never nil, never a raise), that the failure is truthy so `(or … d)` cannot swallow it,
that it carries a non-empty message, that the happy path is untouched, and that a failure
survives a process boundary. Sabotage-verified: regressing one function to `nil` fails it
in two places. A thirteenth function cannot now be added with a different shape unnoticed.

## v0.23.0 — 2026-09-01

**Changed (breaking) — a `failure` is truthy.** It was falsy in v0.22.0, so that
`(or (string/->number s) 0)` would keep working and adopting the kind would cost almost
no edits. That was the wrong reading of the evidence: the call sites needing no edit were
the ones **silently swallowing** the failure. `version/core` read `"1.x"` as `(1 0)`, and
a test asserted it — its name was the confession, *"a non-numeric segment reads as 0
rather than raising"*. ADR-310's own rule is that an "unable" is never quietly defaulted,
and falsiness broke that rule by default.

Flipping to truthy was measured before it was chosen. It broke **seven files, every one
loudly** — a type error naming the failure and its cause, e.g.
`<: expected number, got failure(… not a number: "rc")`. Not one was a silent wrong
branch. Falsiness also could not separate *"it failed"* from *"there is nothing here"*:
both were falsy, so `(or (seq/find xs failure?) (first xs))` silently skipped the very
failure it had just found — the collapse ADR-310 exists to undo.

**Migrating.** The break is loud wherever the failing path has coverage, and silent
where it does not — so the sweep matters more than the suite. Nine sites in this repo
relied on falsiness for defaulting and the suite passed on all of them, because nothing
exercised a bad parse: `std/net/http`'s response status, `nest`'s check-cache knob, the
two `nest new` scaffold templates, and four test env knobs. Each becomes explicit:

    (or (string/->number s) 0)                        ; was: silent default
    (let (n (string/->number s)) (if (failure? n) 0 n))  ; now: says what it means

Grep for `(or (<parser> …) default)`, `(and (<parser> …) …)` and `(if (<parser> …) …)`
over the twelve ADR-310 functions; a `nil?` guard on one of them is still wrong for the
original reason and now wrong for a second.

**Also fixed.** `seq/keep` drops **only `nil`** again. It briefly dropped failures too,
which is dropping something the caller never asked to drop — a failure now stays in the
result, and to discard one you say so by returning `nil` for it in the callback.

**Downstream.** bedit, hatch, hive, hatch-demo, brood-terminal each had one or more
falsiness-dependent defaults, all fixed and green (1379 / 969 / 107 / 102 / 51 tests).
hive's was live: a malformed port in a `DATABASE_URL` would have put a failure map in
the connection config.

## v0.22.2 — 2026-09-01

**Fixed — the playground wasm is size-optimized again: 8.69 MB → 7.13 MB (−17.9%).**

v0.22.1 removed an `opt-level = "s"` + `lto = true` from `crates/playground/Cargo.toml`
after finding cargo had been ignoring it (a workspace *member's* profiles do not apply),
which silenced the warning but left the intent unimplemented — the wasm every playground
visitor downloads had been built with the default `release` profile for as long as that
setting claimed otherwise. This release implements it.

The settings now live at the workspace root as **`[profile.release-wasm]`**. They cannot
go in a root `[profile.release]`: `release-lean` and `release-fast` — what `make install`
and `make ab` build — inherit from it and would silently take `opt-level = "s"` with
them, moving the benchmark baseline. So it is its own profile, and every site that builds
the wasm passes `--profile release-wasm` and reads from
`target/wasm32-unknown-unknown/release-wasm/`: CI's wasm job, hive's Dockerfile (which
builds what the site serves), and `scripts/wasm-receive-timeout-repro.sh` — the last one
mattering because a repro built at a different optimization level is not reproducing the
shipped binary.

## v0.22.1 — 2026-09-01

A tag-hygiene release: v0.22.0's contents are unchanged, but its tag sat on a commit
whose `downstream-bedit` CI job could not pass (it still pinned the pre-ADR-310 bedit).
This tag is cut on a commit where every gate is green, and picks up two build warnings.

**Fixed — `make install` built with two warnings, neither visible to `make green`.**

`MAX_VALUE_DISCRIMINANT` read as dead code in a plain `--release` build. Its only
non-test consumer is `dbg_check_args`, which is `#[cfg(debug_assertions)]`, so an
install build has no user for it. `cargo clippy --all-targets --all-features` cannot
see this — the test target keeps the constant live — which is why it only ever showed
up in a real install. Now gated `#[cfg(any(debug_assertions, test))]`, matching its
consumers.

`crates/playground/Cargo.toml` carried a `[profile.release]`, and cargo ignores a
workspace *member*'s profiles — it says so on every build of the workspace. The
`opt-level = "s"` + `lto = true` there were meant to shrink the playground wasm and
**never applied**: it is built from the workspace root (hive's Dockerfile and
`scripts/wasm-receive-timeout-repro.sh` both do `cargo build --release -p
brood-playground --target wasm32-unknown-unknown`), so it got the default release
profile. The section is removed and replaced by a comment recording why it cannot
simply move to a root `[profile.release]`: `release-lean` and `release-fast` — what
`make install` and `make ab` build — inherit from it and would silently pick up
`opt-level = "s"`. Sizing the wasm properly needs its own root profile plus a
`--profile` flag at the two build sites; the shipped wasm is unchanged by this release.

## v0.22.0 — 2026-08-31

**Changed (breaking) — a known failure is a returned value, not `nil` (ADR-310).** A
function that cannot interpret its input now returns a **`failure`**: its own `Value`
kind, carrying a message that names the input. `nil` goes back to meaning *absence* —
a lookup that found nothing — which is what accessors (`get`, `nth`, `os/env`, `first`
of an empty list) keep. The two were sharing a spelling, so "no value" and "could not
produce one" were indistinguishable, and neither carried why: a nil riding into someone
else's arithmetic surfaced as `expected number, got nil`, naming neither the input nor
the parse.

Brood now has **two channels that cannot be confused, because they do not travel the
same way**. A bug or the unexpected *raises* — wrong type, wrong arity, unbound symbol,
a broken invariant — and unwinds to a `try` or the supervisor. A known failure is
*handed back*. No error-kind tagging and no channel scoping are needed to tell them
apart, and a `try` catches only what a `try` should.

Converted: `string/->number` (both paths), `encoding/hex-decode`,
`hex-decode-bytes`, `base64-decode`, `base64-decode-bytes`, `base64-url-decode`,
`base64-url-decode-bytes`, `datetime/parse-date`, `parse-time`, `parse-iso8601`, and
`url/percent-decode` — which had been passing an invalid `%XX` **through**, returning
text that looks decoded, the one outcome worse than either failing or raising.
`url/query-decode` propagates a component's failure rather than `assoc`ing it into the
map. `seq/keep` drops failures as well as nils — both mean "nothing was produced" — so
`(seq/keep lines string/->number)` is "parse every line, keep the numbers".

**Migrating is usually nothing.** A failure is **falsy**, so `(or (string/->number s) 0)`
defaults, `(if n …)` branches and `(and …)` short-circuits exactly as they did when
these answered `nil`. Eleven of the thirteen call sites in this repo needed **no edit**,
and bedit's 1379 tests pass with one line changed. What breaks is an explicit
`(nil? x)` test on one of these results: write `(failure? x)`. What was already broken
and now isn't: a `(nil? …)` guard that silently read a bad parse as valid — bedit's
file-extension check and `std/net/sse`'s HTTP status were both one.

**Added.** `failure` builds one, `failure?` tests one, and `error-message` reads either
a failure or a caught error. Deliberately *not* added: `attempt`, `result`, `ok->`, a
per-type predicate, or an error-kind split — each compensates for failure being a
control transfer rather than a value, and there is nothing for them to do here.

**Types.** `failure` is a tag, so `(or number failure)` is a plain union and hovers read
`(string -> (or number failure))` with no parametric machinery. `Ty::truthy()` is now
the single definition of falsiness in the checker, so `or`/`and`/guard narrowing agrees
with the evaluator by construction — `guards.rs` had been carrying a second, divergent
copy.

**Fixed — inline pattern-clause callbacks no longer infer `any`.** The same clauses
under a named `defn` typed precisely while an inline `fn` literal read `any`, because
the expander lowers a clause literal to one variadic `match*` lambda before call sites
are typed, and `lambda_ret` bound the `&` marker as a parameter. Surface-clause recovery
through the lowered lambda fixes both.

## v0.21.0 — 2026-08-31

**Added — `nest check` catches an un-migrated call.** bedit's seven 0.20-migration failures
shared one shape — a callback or a count sitting in a seq combinator's *collection* slot —
and the checker was silent on every one. `take`, `drop`, `mapcat`, `each`, `take-while`,
`drop-while`, `seq/keep` and `seq/remove` gain curated data-first domains, so `(take 5 xs)`
no longer types clean; results stay `any` and `infer.rs` keeps the precise ones. The second
gap was subtler: a `fn` **literal** whose result cannot be inferred has no arrow type by
design, so it read as `dynamic` and passed every slot. A new call-site rule warns when a
literal lambda meets a parameter disjoint from `fn`/`native` — `(map (fn (x) x) xs)` now
warns whatever the lambda returns. The *count* slot stays `number` rather than `int`
deliberately: a provably-int value the checker can only type `number` — the observer's
window `start`, `string.blsp`'s `(inc lim)` — is the merely-wider residue ADR-011 defers,
and `int` there flagged exactly those legitimate sites, while the wrong-*order* class the
signature exists for is caught by the seqable slot either way. Both zero-warning gates
over `std/` + `tests/` stay at zero, and bedit checks clean.

**Fixed — a bare `(fn)` panicked the recursion analyzer.** `items[2..]` on a length-1
list: `(fn)` has neither params nor body, and the advisory checker reads mid-edit source
constantly. The letrec path runs on an unguarded worker thread, so this was three hard
panics at bedit startup rather than the caught "checker internal error" the `def` path
degrades to. The malformed-forms panic test gains the five `fn` shapes.

## v0.20.0 — 2026-08-31

One argument convention, one pipe, and `!` with one meaning. **This release breaks every
call to a collection function in existing Brood code**, deliberately: pre-1.0, a coherent
surface beats a compatible one.

**Changed (BREAKING) — the collection comes first (ADR-308).** `(map coll f)`,
`(filter coll pred)`, `(fold coll acc f)`, `(reduce coll f)` / `(reduce coll acc f)`,
`(take coll n)`, `(sort-by coll key-fn)`, `(string/join coll sep)` — ~1780 call sites over
30 functions, matching `Enum.map(enum, fun)`. **`->>`, `some->>` and `cond->>` are deleted**:
one convention needs one pipe.

Brood inherited Clojure's *two* conventions without inheriting Clojure's reason for them.
Clojure is cornered by variadicity pointing opposite ways — `(map f c1 c2)` is variadic in
*collections* so they must come last, while `(conj coll x y z)` is variadic in *items* so the
collection must come first. Brood has only the second: its `map` is strictly `(f coll)` and
`(map + [1 2] [10 20])` is an arity error. The ML defence does not apply either — data-last
pays off under currying, and currying is incompatible with `& rest`, which the stdlib is
built on.

*Deliberately unchanged:* a reducer's own parameters stay `(fn (acc x))` (Clojure, Haskell
`foldl`, OCaml `fold_left`, F# and Rust all agree; Elixir is the outlier). The asymmetry is
the failure mode — the outer swap fails **loudly**, a callback-parameter swap fails
**silently**. `into` stays `(to from)`; `$` covers it in a pipeline.

**Added — `$`, a placeholder for the threaded value (ADR-303).** A step naming `$` — at any
depth, inside vector and map literals — receives the value there instead of first:
`(-> 1 (- 10 $))` is 9. Bound once to a gensym, so `(-> (expensive) (+ $ $))` evaluates
once; a quoted `'$` stays a symbol. It survives the move to one convention, because the
subject genuinely is not first in `(- 100 $)` or `(cons $ xs)`.

**Changed (BREAKING) — `!` means a function RAISES (ADR-302).** It was spending the sigil on
two meanings at once: four raising bangs against 37 effectful ones. The Scheme reading was
already vacuous — it marks *mutation*, which Brood has none of. 38 renames; **`run!` is now
`each`**, since six modules define their own `run`. A `!` in `std/` is now a promise: std
does not call one internally on a path a caller might want to recover from.

**Added — the surface audit (`std/tool/audit.blsp`).** `(audit/report)` asks four mechanical
questions of every public callable: a docstring, a `form → result` example, data-first
argument order, and a signature whose parameter count matches the function. Three are at
zero and gated by `tests/audit_test.blsp`. **Docstrings are at 100%** (0 of 1593), reached by
fixing three generators rather than one function at a time — `defability` now passes the
ability's doc to each op, `defmulti` gained a docstring slot it never had, and `defrecord`
documents its constructor and accessors.

**Fixed — the checker had gone stale against the new order.** `infer.rs` read the collection
from argument two for `map`/`keep`/`filter`/`interpose`/`reduce`/`fold` and the whole
`take`/`drop`/`take-while`/`drop-while`/`take-last`/`drop-last`/`remove` family, so the
element type was silently lost — no warning where one was due. Positions now live in ONE
place (`sigs::combinator_args`), read by `infer.rs`, `walk.rs` and `specialize_call`, with a
test asserting every curated signature puts its callback last.

**Fixed — a stale record id could devirtualize to the wrong impl (KI-90).**
`mono_devirtualize` proved a constructor call's identity by keywording the resolved global's
name and looking it up in `*record-ids*`. The registry is keyed by name and a registration
can outlive the module that made it, so a later non-record function of the same name was
devirtualized as if it were still the constructor — a silently wrong impl, not a slow path.
The constructor must now still be bound, and the registry must still name it. Guarded by a
differential against the dynamic path.

**Fixed — two kernel signatures were undeclarable.** `string/grapheme-at` and
`string/substring-graphemes` declare `Arity::range(2, 3)` but listed only two fixed `Sig`
params and no optional, so the checker could not type their third argument at all. Found by
the new audit.

The three entries below landed between the `release: v0.20.0` commit and the tag,
which was cut at `57070f72` — the first commit whose gates were green — so they ship
in the v0.20.0 artifacts.

**Added — `spawn-monitor`, the atomic monitor (ADR-309).** `(spawn-monitor expr)` returns
`[pid ref]` with the monitor registered before the child can run, so `[:down ref pid
reason]` always carries the child's real exit reason. The monitor-side twin of
`spawn-link`, and it closes the same gap: `(let (p (spawn expr) r (monitor p)) …)` holds
only while the spawner never yields between the two bindings, and otherwise the DOWN
reports `:noproc` **in place of** the reason. Measured — adjacent, 0 of 300 runs lost it;
with one 5 ms yield between them, 40 of 40 did. Nothing raises, which is what makes it
expensive: a supervisor reading `:noproc` where `:normal` belonged restarts a `:transient`
child that exited cleanly.

Found by bedit's own tutorial: lesson 32 *"When a process dies"* teaches this pattern, and
under `taskset -c 0,1` its shipped answer failed its own exercise with `first: expected
list, …, got keyword (:noproc)`.

**Fixed — the wasm32 target had not built since the 0.20.0 wave.** `%gui-compiled?` shipped
without a `terminal_wasm.rs` shim while its registration stayed un-cfg'd, so the playground
build died with `E0425: cannot find value gui_compiled_p`. `cargo build`, `cargo clippy
--all-features` and the whole suite were green throughout — none of them names that target —
and it surfaced as a failed Fly deploy. CI now builds wasm32.

**Fixed — `nest publish` packed the working directory, not the source.** It ran `tar .`
behind a fixed exclude list, so git-ignored build output shipped to the registry; bedit hit
the 12 MB cap with a 41 MB ignored binary in its root. The file list now comes from
`git ls-files --cached --exclude-standard`, with the whole-directory walk kept as the
fallback outside a git work tree.

**Known issues.** [KI-89](docs/known-issues.md) — a test file's ability impls can leak into
`std/`'s checker view in a scoped run (pre-existing, reproduced identically at the previous
release's HEAD; five mechanisms ruled out). 1130 of 1593 public
callables still carry no example; `(audit/report)` tracks the number.

## v0.19.1 — 2026-08-30

Type-guard signatures, the first real deprecation, and 218 signatures moved to where
contracts mode can load them.

**Added — type-guard signatures (ADR-301).** `(sig datetime? (any -> (is datetime)))`
declares what a truthy result proves: `(if (datetime? x) …)` narrows `x` to `datetime` in
the then-branch and to `(not datetime)` in the else, exactly as the built-in `int?`/
`string?` guards do — through a bare local or an access path, and across modules. The
prelude's record predicates (`queue?`, `pq?`, `multimap?`, `datetime?`, `date?`,
`time-of-day?`) are declared. A runtime contract reads `(is T)` as "a bool".

**Changed — `not=` is deprecated (ADR-300).** It buys a spelling, not a capability: its body
*is* `(not (= a b))`, the written-out form is the faster one (its nested call defeats both
the elision and the leaf inliner — 218 vs 132 ms native on a 5M loop), and `(not= 1 2 1)`
is `true`, not "pairwise different". Marked `(meta not= :deprecated "0.19.1" :use 'not)`;
`nest check` warns; all in-tree uses rewritten, including the divide-by-zero hint strings.

**Fixed — `(meta …)` never reached a prelude name (ADR-283).** `RuntimeCode::seeded`
started the meta map empty and the prelude is inserted, not re-evaluated, so
`(%meta-of 'not=)` was nil everywhere. Now carried over the same seam privacy uses
(`name_meta_snapshot` → `SharedBundle::meta`). `nest doc` strikes a deprecated heading
through as well as annotating it.

**Fixed — 218 `sig`s sat above their definitions, and contracts mode could not load them.**
A `sig` is a declaration by default and an *action* under `BROOD_CONTRACTS=1`, so a forward
one took the whole module down (KI-81's shape, 211 times across `std/`). All moved below
their `defn`; `crates/lisp/tests/sig_placement.rs` now asserts the rule textually over every
`.blsp`. Fallout fixed on the way: `sig!` read `&optional` as a fixed parameter and armed a
4-arity shim over a 2-3-arity function — the shim is variadic now and keeps the callee's own
defaults.

**Changed — `index-of` is filed as a collection op.** Moved from the string prelude file to
the sequence one beside `includes?`, catalogue category `:collections`; the name stays bare
(ADR-230: its subject is any collection). No behaviour change.

**Fixed — a quasiquote inside a vector literal deferred the whole arm to the tree-walker.**
`expand_static_quasiquotes` treated a vector as an atom, so `%receive-split`'s shape (every
`receive`/`match` expansion) tree-walked transitively. The rewrite now descends vector
literals; `BROOD_DEFER_DBG=1` names each deserting closure.

## v0.19.0 — 2026-08-30

The strict release: `nest check --strict` is at zero over the standard library and is a CI
gate; fourteen checker gaps closed on the way; the checker no longer diverges.

**Fixed — the checker could run without bound (KI-87).** The inference cycle guard's
refusal path built-and-dropped a guard, un-marking the in-flight symbol — so a mutually
recursive pair re-inferred each other forever, one stack segment per level. `nest run` on a
downstream project reached 54 GB. Sabotage-verified guards; `docs/known-issues.md` KI-87.

**Changed — strict mode holds over `std/`.** ~350 signatures declared (written by reading
the bodies), every nil source made honest, one real bug (`package/registry-install` handed
a keyword to `path/join`). `tests/` is deliberately not strict.

**Changed — what the checker now understands** (each general, each sound): an extremum
(`math/max`/`min`) returns one of its operands; `(get m k default)` and `(nth xs i
default)` read the default as the absence case; `(or x default)` is short-circuit exact;
an inferred return sees its branches narrowed (`(or (string/->number s) -1)` is `number`);
a record NAME in a `sig` carries its declared field types (open, ADR-264); a defaulted
`&optional (n 1)` is `T ∪ typeof(default)`; a destructuring `let` types its binders;
`(= a b)` is a guard; a branch whose test contradicts what is known of a local is dead and
neither checked nor typed; `any ∖ {lit}` and `any ∖ vector` are known only by exclusion;
`filter` returns a list; a `fold`/`reduce` accumulator is seeded from `init` to a fixpoint
and a callback literal is walked with the same seed; the prelude's own `sig`s survive the
freeze; a `sig` inside a `check-allow` block is registered; `file/ls` returns
`(list string)`; `%utf8-bytes->string` accepts the vector/list/nil it always did.

**Changed — a non-empty list stays non-empty through the combinators that preserve length.**
`list<T>` is the non-empty list (the empty list is `nil`), and that fact now carries:
`(append '(1 2) '(3))`, `(map inc '(1 2))`, `sort`, `reverse`, `distinct`, `into` a list,
and a literal `(range 5)` are `list<…>` with no `nil |`; `first`/`last` of a `list<T>` are
`T`. Everything that can empty a sequence (`filter`, `rest`, `nth`, a vector input) keeps
its `nil`.

**Changed — a module's own inferred signatures feed its demand inference.** A parameter
handed to a same-file function takes that function's inferred parameter type (the
fixed-point pass already computes it); most calls in a module are to its own functions, so
this is where most `any` parameters came from.

## v0.18.1 — 2026-08-29

Inferred signatures see through `& rest`, `fold`/`reduce`, and their own demands.


**Changed — inferred signatures see through `& rest`, `fold`/`reduce`, and their own
demands.** A `& rest` function's fixed parameters keep their positional demands and the
rest binder's demand becomes a per-argument one (`(defn foo (x y & more) (+ (fold + x more)
y))` is `(number number & number -> number)`, not `(any any & any -> number)`); a known
callback hands its demands to `fold`/`reduce`'s init and collection; and the return type is
inferred with each parameter bound to its demand rather than `any`, so `(fold + x xs)` is
numeric, not `any`.

## v0.18.0 — 2026-08-29

The type-system precision release: every warning positioned at the form it came from,
`nest check --strict`, operator domains derived from the multimethod registry under the
names `numeric`/`ordered`, `countable`, records spelled by name, set element types — and
`(< x)` no longer answers `true` for a list.


**Changed — an operator's domain is what its multimethod covers (ADR-299).** `+ - * /` and
`< <= > >=` used to declare `number | map` — a record with a `num/add`/`compare-to` method is
a map — so every inferred signature over arithmetic read `((or map number) -> (or map
number))`. The domain is now derived from the registry: `number` plus exactly the records
with methods, by name (`number | t/usd`), and plain `number` when none is loaded.

**Added — named types `countable`, `numeric`, `ordered`.** `countable` is what `count`/`get`
accept (`seqable` plus `string`, `rope`, `table`); `numeric` and `ordered` are the domains of
`+` and `<` — `number` plus the records with `num/*` / `compare-to` methods — under names a
`sig` can write and a suggestion can print without going stale. A suggested signature spells
a record by its name (`datetime/datetime`, never `(record :__id__ …)`), and `math/max`/`min`
take and return the ordered domain.

**Changed — strict mode reads a bound by inclusion only when it is positively known.** The
`(not nil)` a `when` guard leaves on an untyped parameter, or the truthy half of `(or x
default)`, says nothing about what the value is and keeps the overlap reading; that truthy
half now renders as `(not (nil | false))` instead of a 21-tag list.

**Fixed — `(< x)` checked nothing.** A one-argument comparison is vacuously true, and it
answered `true` for a list, a string, `nil`. The lone argument is now compared with itself
first, so a value that cannot be ordered raises exactly as it would beside a second one.

**Added — `nest check --strict` (ADR-298).** A dynamic value with a precise type is checked
by inclusion, so a `number` call result handed to an `int` parameter warns. Off by default
(the overlap reading is what keeps a check quiet across a hot reload); `BROOD_CHECK_STRICT=1`
also turns it on.

**Added — sets carry an element type.** `#{1 2}` is `set<1 | 2>`, `#{}` is `set<never>`,
`conj`/`into` onto a set keep it, and `(set T)` is accepted in a `sig` (type variables
included).

**Changed — the checker is more precise where it was provably right to be.** `list<A> ∩
list<B>` is empty for disjoint `A`/`B` (a non-empty list has a first element), so a list
that can never hold strings is flagged where `(list string)` is wanted; `(merge {:a 1} {:b
2})` is `{a: 1, b: 2}`; a type variable may sit inside `(or …)`/`(and …)` in a signature —
`(or ?A nil)` binds `?A` to the argument with `nil` carved off.

**Fixed — a warning inside a `match` clause pointed at the `match`, not the clause.** The
macro's fail-continuation splice rebuilt every clause body with `cons`, discarding the
reader's positions; it now rebuilds only the spine it changes (ADR-297's promise, kept).

**Fixed — the runtime-collector tests no longer arm the collector for every heap in the
process (KI-86).** The GC floor is a per-heap override (`Heap::set_rt_gc_floor`) instead of
a leaked environment variable read once into a process-wide `OnceLock`.

## v0.17.0 — 2026-08-29

**Fixed — the hosted playground could not run its own front-page example (KI-82).** The
pipeline snippet on `brood.fly.dev` returned `recursion too deep: used 14021552 bytes of
stack, over the 12582912-byte budget` on a program three frames deep. `WORKER_STACK_BYTES`
was a hard-coded 16 MiB — a *native worker's* stack — while wasm runs on a ~1 MiB shadow
stack, so a stale-base reading of 13.4 MiB landed exactly in the gap: over the budget, so it
raised, and under the "implausibly large ⇒ rebase" backstop, so it was never recognised as
bogus. Both the constant and the budget margin are now target-aware, and a test pins
`0 < stack_budget() < WORKER_STACK_BYTES` with a `const` assertion for the margin — that half
fails the build on wasm32, which a host test can never reach.

**Fixed — an imaged start of a project lost every buffer type's layers (KI-84).** A
downstream project (bedit) passed its suite on the run that *wrote* `.brood/image.bin` and
failed 99 tests on every run that *read* it. Two images, and the older one won: the project
image restored `editor/layers/*type-layers*` with everything the app had registered, and the
first reference to `editor/layers` then materialised that module from the **stdlib** image —
which carries the module's registries as their pristine seeds (`{}`) — over the top of it. A
source load runs `defonce` there and keeps the binding; materialising was a raw define. Now,
when an embedded module materialises from the pristine image, a global that is already bound
to **data** keeps its binding (an autoload stub, being a function, is still replaced — KI-72 —
and a project image, describing a later state, still overwrites). Sabotage-verified guard in
`tests/startup_image_test.blsp`.

**Added — `reflect/expr-type`, `:trace :all`, `system/build-time`, `keymap-commands`,
`narrow-to`.** `(reflect/expr-type src)` is the checker's inferred type for an anonymous
expression (`type-signature` needed a global to ask about). The eval server's `:trace :all`
boundary-traces every global the *session* defined, resolved in its own image — a client
walking its source for call heads structurally cannot see a helper the source never names.
`(system/build-time)` is the runtime's own build instant, and `project/build-info` now dates a
from-source run by the newer of HEAD's commit and the tree's last edit, marking it `+ edits`;
`nest release` stamps `:built-at`/`:built-with` into the bundle manifest.
`editor/keymap/keymap-commands` enumerates every command a keymap binds, so an app can offer
a deferred module's commands by name without loading it. And `editor/buffer` replaces
protected *spans* with **narrowing** — `narrow-to` / `widen` / `editable-regions` store what
is *editable*; read-only is narrowed-to-nothing — because a complement cannot say where an
insert between two characters is allowed, and an emptied region had no spelling at all.

**`count` and `empty?` accept a rope and a table** (ADR-295). A rope counts in CHARACTERS, so
it agrees with `string/length` for the text it stands for; a table counts its entries. Sized
directly rather than through `Seqable`, whose `->seq` is a list view a rope would have to
materialise. `(seq rope)` is deliberately unchanged — a string returns itself from `seq` and
raises on `first` too, so a rope doing the same is consistent with what it models.

**A map read is a primitive** — `PrimOp::MapGet`, opt-in (ADR-296). Vectors and the mutable
table already had one; maps did not, so while every map read compiled to a *call*, no body
that read a field could be leaf-inlined — not a `defrecord` accessor, not an ability impl,
not the map-shaped helpers that are most of Brood.

**JIT.** The call result stops returning through memory (bintree −7.5%, collatz −5.8%); call
arguments are staged in place (bintree −15% warm); `MakeVector(2)` builds in place;
`brood_rt_fast_frame` takes four arguments rather than ten. Dispatch identity has one
definition shared by the kernel and the language (ADR-294 and its addendum).

**Added.** `(%tree-walker?)` reports the engine from `tier_ceiling()` rather than from an
environment variable — two spellings select tier 0 (`BROOD_TIER=0` and its `BROOD_VM=0`
alias) and a guard that reads one of them silently stops guarding under the other, which is
how `observability_test` came to assert the sampling profiler had collected frames the
tree-walker never produces. `editor/keymap-commands` lists every command a keymap binds.

**Two tests that had stopped testing.** `an_imaged_start_keeps_what_loading_registered`
asserted `provenance: 1` against `*method-from*`, a GLOBAL registry that counts the prelude's
methods too and now reads 4 — it asserts cold == warm now, which is the property it exists to
check and which stdlib growth cannot rot.

## v0.16.0 — 2026-08-29

**BREAKING — the kernel's own bare names, audited for the first time.** Every earlier pass of
the stdlib surface audit read `std/`; nobody had read the *primitive kernel*. Of 391 registered
primitives, 285 are `%`-hidden and 63 were already namespaced, leaving **43 bare** against
which no criterion had ever been applied — two of them `eval` and `load`, as generic as any
word in the language and unavailable to a user's own top-level `def` only because the kernel
got there first. Twelve moved (ADR-290), registered under the qualified name in Rust exactly
as `bit/and` and `proc/register` are:

- `eval` → **`reflect/eval`**, `eval-string` → **`reflect/eval-string`**, `load` →
  **`reflect/load`**
- `global-names` → **`reflect/global-names`**, `special-forms` → **`reflect/special-forms`**,
  `doc-forms` → **`reflect/doc-forms`**, `builtin-modules` → **`reflect/builtin-modules`**,
  `current-ns` → **`reflect/current-ns`**, `dynamic?` → **`reflect/dynamic?`**, `private?` →
  **`reflect/private?`**
- `trap-exit` → **`proc/trap-exit`**, `system-monitor` → **`proc/system-monitor`**

Six prelude names followed (ADR-291): `set-load-path!`/`add-load-path!` → **`reflect/…`**, and
the lazy seq-view combinators `lmap`/`lfilter`/`lkeep`/`lremove` → **`seq/…`** (an `l` prefix
is a namespace spelled by hand). Bare kernel primitives **43 → 31**. `(:use reflect)` or
`(:use seq)` brings a whole surface back bare inside one module.

**What did not move is the more useful half.** The REPL-typed introspection set — `doc`,
`arglist`, `bound?`, `apropos`, `doc-search`, `macroexpand`/`macroexpand-1` — stays bare,
because you type it at a REPL. So does the mainstream actor model: `spawn`, `send`, `receive`,
`self`, `link`, `unlink`, `monitor`, `demonitor`, `exit`. ADR-291 records five rules for what
must stay bare, each derived from a candidate that looked obvious and was not — a module
header that already reserves the name; half of an inverse pair; an earmuffed global (whose
recognition is a *spelling* rule, so qualifying one silently disables its own typing); a name
a test depends on being bare; and anything in `(special-forms)`, since a qualified name that
renders as a control keyword is a contradiction.

**Fixed — two lists that had quietly stopped naming anything.** The checker's effectful-guard
list still held `println`, `print`, `os-cmd`, `run-process`, `halt` and a `kill` that never
existed, so it had gone silent on guards calling `io/puts`, `os/cmd` and `system/halt`; it now
names what those modules export. And the KI-72 image-race regression test passed
`(os/exe-path)` as its runner — under the canonical gate that is the *libtest binary*, which
reads a positional argument as a test-name filter, so it printed `running 0 tests`, exited 0
and asserted green **without the race ever running**. Both are the same species: a stale name
list fails silently, in the direction of doing less.

**Types.** An intersection of arrows can satisfy a required arrow that no single conjunct does,
since an arrow's domain is contravariant (ADR-292). An ability op's declared return is enforced
under `BROOD_CONTRACTS` (ADR-293). `BROOD_MONO` devirtualizes on the proven *identity* rather
than the impl, so a re-registered impl cannot go stale (ADR-294). An arrow parameter's arity is
exact (ADR-284); a record name is a type and prints as its name; integer division types as
`int | ratio`; structural complements are exact.

**Added.** Stability metadata — `:since`, `:deprecated`, `:beta` (ADR-283). **Doctests**: a
project's documented examples run under `nest test`. `./configure --without-stdimage`. A binary
older than its own `std/` now says so (ADR-287).

**Performance.** A two-argument arm for `math/max`/`math/min` (collatz −38.2%); the JIT's fast
link outlines its cold outcomes (bintree −4.0%).

**CI.** KI-78 — CI now builds the stdlib image, so the suite exercises the load path users
actually get rather than only the source path.

**Fixed — `sort` was a silent no-op over maps and sets.** Both fell through to the cross-kind
tag compare, where two maps rank identically, so `(compare {:a 1} {:a 2})` returned `0` and
`(sort maps)` returned its input in input order with no error. They now order by content —
size first, then entries in key order (the entries are sorted before comparison, so the
result cannot depend on insertion history). Same failure shape as the NaN sort fixed in
v0.15.0, on a different type (ADR-285).

**A temporal value orders with the language's operators.** `std/datetime` and `std/tempo`
register `compare-to`, so `<`, `<=`, `>`, `>=`, `sort`, `compare` and `math/min`/`math/max`
work on a datetime, date, time-of-day or tempo value. Previously `(sort dates)` raised
`%no-method` (ADR-286).

**Removed** (greenfield, no aliases): `datetime/before?`, `datetime/after?`,
`datetime/not-before?`, `datetime/not-after?` and `datetime/same?` — they were `<`, `>`, `>=`,
`<=` and `=` over `->epoch-ms`, spelled a second way and invisible to every operator. Use the
operators. `tempo/compare-to` is likewise gone as a *function*: it is a method on the
`compare-to` multimethod now, so call it bare.

Ordering is **same-type only**. A `date` and a `datetime` do not compare — that would have to
invent a time of day — and a mixed pair raises, naming the methods that do exist.

**`parse-iso8601` reads a numeric UTC offset.** `+02:00`, `-05:30`, `+0200` and `+02` are
applied, yielding the UTC instant; the module remains UTC-only and `->iso` still emits `Z`. A
valid offset previously returned **nil**, indistinguishable from malformed input. A malformed
offset is still nil.

**Fixed — three documentation claims that were false, not stale.** The `defrecord` docstring's
only `:derives` example named an ability that does not exist (`Ord`), so it was an expansion
error; the `defability` docstring illustrated provided ops with the same fictional ability and
an op name that is a live multimethod; and the `%ord-compare` comment claimed a structural
default three lines above the sentence saying there is none (the code is strict). The
`:derives` error also now distinguishes "no such ability is loaded" from "this ability
declares no recipe".

## v0.15.0 — 2026-08-28

**BREAKING — the bare core gives back four ordinary English words, and one primitive becomes
an ability op.** `name` was a Rust builtin holding a plain noun at root, so `(defn name …)`
raised at root and, inside a module, was *captured by `defmodule`'s own expansion* — a file
could not name a function `name` without failing its own `nest check`. It is now the `Display`
op **`->string`**: one spelling, defined in Brood, and `(->string :foo)` is `"foo"` where
`(str :foo)` stays `":foo"`. `str` and `pr-str` are unchanged (ADR-258).

The visible consequence beyond the rename: a keyword rendered through `->string` loses its
colon, so `csv/encode` writes `b` where it wrote `:b`. Symbols are unaffected.

**Renamed** (greenfield, no aliases):

- `gen/defprocess` → **`gen/defserver`** — it never defined a *process* (`spawn`/`send`/
  `receive` are core and need no import); it defines a gen server, whose clauses are
  `cast`/`call`/`query`/`info`. The old name promised the core thing and delivered the
  framework one.
- `json/parse` → **`json/decode`**, pairing with `json/encode`. `csv/parse`/`parse-maps`/
  `emit`/`emit-maps` → **`csv/decode`/`decode-maps`/`encode`/`encode-maps`**, so both codec
  modules use one convention.
- `uuid/nil-uuid` → **`uuid/zero`** — it returns the zero-UUID *string*, so `nil` would have
  been wrong, and the `-uuid` suffix was the redundant module-name prefix ADR-236 dropped
  everywhere else.
- `num-add`/`num-sub`/`num-mul`/`num-div` → **`num/add`/`num/sub`/`num/mul`/`num/div`**, with
  `std/num.blsp` declaring the namespace. A four-name hyphen prefix is "a namespace spelled by
  hand" (ADR-251).
- `last-index-of` → **`string/last-index-of`**. It is string-only, so ADR-230's boundary rule
  puts it in the module; `index-of` stays bare because it really is polymorphic over strings,
  lists and vectors. The pair looked symmetric and was not.

**Moved to the bare core**, where their siblings already were:

- **`third`** — `first` is a kernel builtin and `second` is in the prelude; `third` was in
  `seq`. One trio, three homes.
- **`datetime?`, `date?`, `time-of-day?`** — type predicates belong beside `queue?`/`pq?`/
  `multimap?` (ADR-236 carve-out 2). They are pure record-id checks and need no module loaded.
- **`seq/iterate-times`** is public. It was private, dead in `std/`, yet exercised by a test
  and cited in `docs/deferred.md` as the supported workaround — private, tested and documented
  is a contradiction.

**Added**

- **A multimethod can declare its return type** — `(defmulti compare-to :antisymmetric :-> int)`
  (ADR-278). A `defmulti`'s body is the dispatch machinery, so its inferred type was opaque and
  a call site could not be typed at all. Both halves ship together: call sites are typed, *and*
  every method body is checked against the declaration — without the second, `:-> int` would be
  an assertion the checker believed while a method returned a string. `multi-return-type` reads
  it back. `compare-to` adopts it, making a contract that was stated twice in prose (the `Ord`
  ability and the multimethod's own comment) machine-checked for the first time.
- **`tests/prelude_capture_test.blsp`** — a gate asserting no prelude macro template emits a
  bare capturable name, plus behavioural probes. See KI-73.
- **A declared MSRV** (`rust-version` in `[workspace.package]`, inherited by all five crates).
  CI deliberately tracks `stable`, so this declares rather than pins — but it is the difference
  between cargo naming the version it needs and a bare `error[E0658]: use of unstable library
  feature`, which reads as broken code rather than an old toolchain.

**The three ungated classes, closed.** Each was a place where a rename could land and no gate
would notice.

**Added**

- **`make check-corpora`** — a STATIC pass over `examples/`, `stress/`,
  `scripts/fuzz/stress/` and `breakage/`. Their existing gates all work by *running* the
  programs, so they only ever catch a dead name on an executed path. With all three green,
  this found **74** unresolvable names on branches nothing had run: 31 `rem`, 11 `quot`,
  `min`/`max`/`floor`/`->fixed`, `whereis`, `read-string`, and the whole `table-*` family in
  `stress/check_corpus/`. Wired into CI ahead of the run-based gates. Genuinely dynamic
  globals (created by `eval` / `system/reload-defs`) now say so with `(check-allow :unbound …)`.
- **`tests/doc_snippets_test.blsp`** — the code blocks of `docs/language.md` and
  `docs/brood-for-claude.md` were evaluated by nothing, which is how both came to teach
  `println`/`print`/`spawn-server`. Blocks are recovered by *reading* them as data, and two
  decidable things are checked: every qualified call head resolves (after loading its module —
  `bound?` alone reports nine false misses), and no retired name appears. It found
  `table-put`/`table-get`/`(table)` still in the reference.
- **`sig`s for the index/collection functions** in `std/seq.blsp` — `remove-nth`, `take-last`,
  `drop-last`, `chunk-every`, `split-at`, `sample`, `shuffle`, `vector-ref`. KI-71's class (a
  reversed-args rename: arity unchanged, nothing unbound) was undetectable **only because
  these had no declared signature** — the checker catches the reversal precisely, per
  argument, once one exists. Argument types precise, return `any`: the reversal is an argument
  mistake, and a narrow return would false-positive at every call site. Zero new warnings
  across `std/` + `tests/`.

**Changed**

- **The test suite runs ~14x faster with MORE coverage.** `cargo test` built `opt-level = 0`,
  and this suite is an interpreter exercising itself — the workload an unoptimized build
  punishes most. Measured on one commit: **933 s** for the in-language suite in CI against
  **58 s** for the identical cases on the release binary. `[profile.test]` and `[profile.dev]`
  are now `opt-level = 2` with `debug-assertions = true`, so tests run at roughly release
  speed with the GC tripwire and heap verifier still armed.
- **Three sampling knobs are gone, restoring coverage** — `BROOD_UCD_PART1_OF=16`,
  `BROOD_GABRIEL_NBOYER_MAX_N=1`, `BROOD_JDR_OF=4`. Each cut real cases out of the CI wrapper
  (a 1-in-16 slice of the UCD normalisation sweep, the smaller nboyer size, a quarter of the
  deep-recursion repetitions) and each was justified solely by the debug penalty. The full,
  unsampled suite now measures **66 s** against **933 s** for the sampled one before, so
  `make test` and `nest test` no longer cover different things.
- `.config/nextest.toml`'s suite budget: **2700 s → 300 s**, the first time that number has
  moved down. Its history (300 → 600 → 1200 → 2700) is a record of the profile tax being paid
  rather than fixed.

**Fixed**

- `docs/language.md` still documented the `table-*` family under its pre-namespacing names.
- **A prelude macro template could be captured by a user module defining the same name**
  (KI-73). `(defmodule m) (defn get (b k) :CAPTURED) (defrecord pt (x y))` made every accessor
  return `:CAPTURED` — right arity, nothing unbound, `nest check` silent. Fixed for every
  prelude macro, which meant finishing the `/name` root escape so it resolves in a module, at
  root, and at runtime macro expansion.
- **`compare` reported unequal values as equal, two ways** (KI-75). A single `NaN` turned
  `sort` into a no-op — `(sort [3.0 nan 1.0 2.0])` returned its input unsorted, no error —
  because `compare` treated `NaN` as equal to everything; it now sorts last, as Rust's
  `total_cmp` and Java's `Double.compare` do. And the `Int`-vs-`Float` arm used a lossy cast
  while every other cross-type arm was exact, so past 2^53 two different integers compared
  equal. `<`/`<=`/`>` stay IEEE deliberately — a sort key and an arithmetic predicate answer
  different questions.
- **`sort` loaded the whole `seq` module to reach a helper three lines above it** — it went
  through `seq/split-at`, firing the `%autoload` stub, to call back into the prelude.
- **`std/seq.blsp`'s header and published docstring said `distinct` and `zip` were bare.**
  They are `seq/distinct` and `seq/zip`; a reader following the docs got an unbound symbol.
- ADR-236 stated the empty constructor was `queue/new`; it shipped as `queue/empty`, and `pq`
  and `multimap` followed. The code was right.

## v0.14.1 — 2026-08-27

**BREAKING (tooling surface) — the checker looks inside a literal, and finds a fifth dead
call site.**

- **KI-70: `nest check` never walked a vector or map literal.** `check_into_inner` returned
  for any form that was not a `Pair`, so every expression nested inside `[…]` or `{…}` was
  invisible to every lint — which is the whole Hiccup style (`std/editor/*`, and every web
  layer written in Brood). hive's `/docs` renderer carried `(str (max 2 …))` for weeks after
  `max` moved to `math`, with `nest check`, `nest test` and the boot check all green; only
  rendering the page raised it. Vectors and maps now descend (map **keys** too). No false
  positives — the checker sees macroexpanded forms, so pattern vectors are already lowered,
  and `quote`/`quasiquote` stop the walk before their data is reached.
- **`project/all-files` is public, and `project-all-files` is gone.** The first run of the
  fixed checker found the fifth dead `project-*` call in `std/tool/mcp.blsp` — the `callers`
  MCP tool called a `defn-` from another module, inside a map literal, so it raised on every
  invocation. Promoted and de-stuttered beside `project/source-files`, as KI-67 did for its
  four.
- **The v0.14.0 tree failed `nest format --check`** on three `.blsp` files. Formatted.

**Docs**

- `docs/known-issues.md` gained a **filing process** in place of a header of 2026-07 trivia:
  how to take a number without colliding, the five questions an entry answers, the
  requirement to sabotage-verify a guard and record its red output, what each status means,
  and how to tell the tree is green (a *cancelled* CI run is not evidence — that is what hid
  KI-68/KI-69 for two days).
- `doc_refs::no_two_entries_claim_the_same_number` — two sessions numbered different issues
  KI-70 minutes apart and nothing caught it, because `defined()` collected headings into a
  set. The `seq/remove-nth` note is now **KI-71**.
- `docs/handoff.md` replaced; it had claimed `main` was green on all five CI jobs since
  2026-08-19.

## v0.14.0 — 2026-08-27

**The gates that had stopped gating.** No language change — this release is the CI tree
going green again, and three separate harnesses that were passing without testing anything.

**Fixed**

- **The fuzz-differential gate was hollow (KI-68).** `stress/fuzz_programs.py` writes Brood
  source from Python, and the namespacing waves retired every name it emitted — `(table)`,
  `rem`, `quot`, `min`/`max`, `bit-and`/`bit-or`/`bit-xor`, the `table-*` family, `println`,
  and the linear-map whitelist. Every generated program died on line 1 **identically in all
  four configs**, so the differential reported agreement and every seed printed `ok`. Names
  updated, and **liveness is now asserted**: an `unbound symbol` from a generated program is
  a hard failure naming the dead names, and a run where not one seed exits cleanly fails as
  "the corpus is dead, not the engines agreeing". Sabotage-verified in the original shape.
- **The `differential (tree-walker)` CI job had been red since KI-64's fix (KI-69).** The two
  new `jit_plan` guards assert on VM-compiled arms and the job runs `BROOD_VM=0`; both now
  pin `set_forced_ceiling(Some(Tier::Native))`, as `compile/tests.rs` has since ADR-222.
- **`examples/` and the stress corpus were 22 harnesses deep in rename rot.** `examples/life`
  called `map-pairs` and `examples/node_server` called a bare `register`; `stress/` and
  `scripts/fuzz/stress/` between them named `os/getenv`, `rem`, `quot`, `mod`, `min`, `max`,
  `string-length`, `read-all`, `read-string` and `gen/spawn-server`. `make check-examples`
  and `make check-stress` are both clean again.
- **`docs/language.md` and `docs/brood-for-claude.md` taught retired names.** The whole
  `print`/`println`/`eprint`/`eprintln` family (gone since the `io/` trio landed in 0.13.0),
  `spawn-server` (now `gen/start`), and an arithmetic reference still claiming
  `quot`/`mod`/`rem`/`floor`/`min`/`max` are bare when they live in `math`. This matters
  twice over: `brood-for-claude.md` is baked into the binary and dropped into every project
  `nest new` scaffolds, so a wrong name there propagates to every assistant reading it.

**Known**

- `eval_forward_ref.blsp` opts out of the unbound lint with `(check-allow :unbound …)`: its
  two names are defined by `eval`, and that invisibility is the thing the harness exists to
  exercise (KI-24).

## v0.13.0 — 2026-08-26

**BREAKING — the output trio settles, and the two string builders stop sharing a name.**

- **`io/write` / `io/puts` / `io/inspect`.** `io/print` (which existed only in 0.12.0)
  is `io/write`; `io/inspect` is new and writes the RE-READABLE form, so
  `(io/puts "a\nb")` prints two lines where `(io/inspect "a\nb")` prints `"a\nb"`.
  The `Port` ability's op moved off `write` to **`emit`** to free the name: a caller
  reaches for `io/write` constantly, an implementor writes `(emit [p s] …)` once.
- **`string/interp` and `string/format`.** `fmt` was an abbreviation of "format"
  attached to the thing that is *not* format. They are one namespace apart now and
  share no root: `(string/interp "x={x}")` is the macro that reads values from scope,
  `(string/format "%.2f" x)` is the function whose template can be a runtime value.
  Neither subsumes the other.
- **De-stuttered:** `ansi/strip-ansi` → `ansi/strip`, `docs/generate-docs` →
  `docs/generate`, `project/check-project` → `project/check`, `project/run-project` →
  `project/run`, `task/cancel-task` → `task/cancel`, `telemetry/start-telemetry` →
  `telemetry/start`, `telemetry/stop-telemetry` → `telemetry/stop`, `url/build-url` →
  `url/build`, `test/run-test` → `test/run`.

**Added**

- `tests/doc_examples_test.blsp` — every indented `form → result` line in every public
  docstring is now EXECUTED and compared. Of the first 27 examples written against it,
  seven were wrong (map results in insertion order; `(reverse "abc")` raises).
- `scripts/stdlib-audit.blsp` — the standing surface report: stutters, docstrings,
  examples, and which names are bare.

**Fixed**

- `io/port?` was false for the default `*out*`/`*err*` (they are `:native`, and `Port`
  had only a `:fn` impl), so `:to *err*` leaked `#<native %write-err>` into its own
  message. Every test passed because `with-err-str` rebinds `*err*` to a closure.
- A registry write silently re-published a private global: `%registry-update!` reused
  `env_define`, which clears the private mark, and nothing re-marked it.
- The formatter split a keyword argument from its value (`:to` alone on a line) —
  134 files, a net 377 fewer lines once rejoined.
- Three concurrency tests that timed their races instead of observing them.
- **`docsite/render-js`** — a `:wrap? false` render hands page chrome to the host, but only
  half that hand-off existed: `render-css` was public and the filter script was private, so
  an embedding host could recover the stylesheet and had no way to recover the JS. The
  fragment carries the `Filter…` input, so every embedder shipped a search box that focuses,
  accepts typing and does nothing — correct HTML, 200 OK, no server-side symptom. Both of
  brood.fly.dev's embedders (the language reference and every package's docs page) had it.
- `nest new`'s `.gitignore` never ignored `.brood/`, the startup-image cache, so every
  scaffolded project committed a build artifact and re-committed it on each `nest check`.
  Eight ecosystem repos were carrying the churning binary.
- This repo's own `project.blsp` said `:version "0.1.0"` at Cargo's `0.13.0` — it had not
  moved since the first release. A test now asserts the two agree.
- **Every ecosystem package declared a `:brood` floor of `>= 0.5.0`**, which stopped being
  true at 0.10.0: four consecutive releases renamed the stdlib out from under them, so a
  user on 0.5.0 would resolve a package, install it, and hit unbound symbols. Since a
  published release's metadata is immutable, correcting this meant new releases —
  `store`/`s3`/`store-postgres` 0.3.0, `hatch` 0.5.0, `bedit` 0.3.0, the four themes 0.2.0,
  each now naming the version CI actually proves.

## v0.12.0 — 2026-08-25

**BREAKING — output moves to `io/`, and the bare core drops from 317 to ~280.**

- **`io/print` / `io/puts`** replace `print`/`println`/`eprint`/`eprintln`, beside the
  `Port` ability they write through. `io/write` was already taken by the right thing —
  `Port`'s one-string seam, `(io/write port s)` — so these are the convenience layer over
  it. The destination is a trailing **`:to <port>`**, which keeps printing variadic; a
  leading port would make `(io/puts p)` ambiguous (write it, or target it?). It must be
  both `:to` and something `port?` accepts, so `(io/puts :to 3)` prints `:to 3`.
  Stderr is `:to *err*` — the dynamic var, not `(io/stderr-port)`, so `with-err-str`
  still captures. `inspectln` is deleted (no callers); bare `inspect` stays, since it is
  the `Inspect` ability op and returns a string.
- **`timer/`** — `timer/send-after`, `timer/send-interval`, `timer/cancel`, one family in
  one namespace instead of split across the prelude and `proc/`. **`sleep` stays bare**:
  it parks the current process (a peer of `receive`), and the module loader itself sleeps
  between polls, so rooting it in a module would have the loader require one mid-require.
- **`string/->number` / `string/->symbol`** — the scalar bridges apply the module-rooted
  rule the reference already documents (`string/->bytes`). Both moved together.
- **`span-runs` → `%span-runs`** — one caller (the editor highlighter), so it is
  mechanism, not vocabulary. The Rust `print`/`eprint` become `%print`/`%eprint`.
- **The registries are private.** `*impls*`, `*record-ids*`, `*methods*`, `*abilities*`
  and ~20 more were published API under an "Other" heading; they are `def-` now and the
  heading is gone. This needed a kernel fix: `%registry-update!` reused `env_define`,
  which clears the private mark on every global definition — right for a real `def`,
  wrong for an in-place registry write, so privacy silently undid itself on first use.
- **`disj` is NOT moved.** It looked orphaned in a "Sets" group of one, but its pair is
  `conj` and both are deliberately core and polymorphic. The orphan was a categorisation
  bug, now fixed.

**Fixed**

- The formatter split a keyword argument from its value (`:to` on its own line). A
  keyword and the form after it are one unit now — 134 files, a net 377 fewer lines.
- The playground reported `version()` as `0.1.0`, the wasm shim's own crate version,
  rather than the Brood it runs.
- Reference docs named functions the renames had moved, including two runtime error
  messages (`proc/flag` reported "process-flag: unknown flag").
- Two concurrency tests timed their races instead of observing them, and went red on a
  loaded CI box for no defect.

## v0.11.0 — 2026-08-24

**BREAKING — the bare core drops from 337 to 291.** Subsystems keep moving out of the
core namespace into modules, so the names left bare are the ones a basic algorithm
actually reaches for:

- **`path/`** — `path/join`, `path/dirname`, `path/basename`, `path/absolute`,
  `path/temp`. The prelude's `path-*` set was a second path library beside
  `std/path.blsp` with subtly different contracts (`path/join` is variadic and resets on
  an absolute segment; `path/basename` strips a trailing slash). One boot helper,
  `%path-join`, remains because the module loader needs a path before modules load.
- **`bytes/`** — 13 names, de-stuttered: `bytes/at`, `bytes/length`, `bytes/slice`,
  `bytes/concat`, `bytes/int`, `bytes/uint`, `bytes/int->`, …
- **`seq/`** — 20 names: `transduce`, `filterv`, `mapv`, `find`, `distinct`, `flatten`,
  `split-at`, `sample`, `shuffle`, `remove`, `keep`, `subvec`, `vector-ref`, … Nine had to
  stay (`but-last`, `mapcat`, `mapv`, `partition`, `take-while`, `zip`, …) because a
  prelude MACRO calls them at expansion time, which happens during boot.
- **`os/`** / **`gui/`** — `os/clipboard-get`, `os/clipboard-set!`, `gui/image-thumb`.
- **`map/reduce-kv`**. `hash-map` and `zipmap` stay core: the quasiquote lowering emits
  `hash-map` for `{…}` literals inside templates, and a prelude helper calls `zipmap`.

**Duplicates retired.** `string->utf8-bytes`/`utf8-bytes->string` were the same conversion
as `string/->bytes`/`string/bytes->`; the module pair is now the only spelling.

**`%defseq`** — the definer behind `map`/`filter`/`mapcat`/`remove`/`keep` — is no longer
published: it is prelude scaffolding with no user call sites.

Untouched by design: I/O (`println` and friends), predicates, and the reflection
leftovers, pending a decision on whether a script or REPL can refer a module's names bare.

## v0.10.0 — 2026-08-24

**BREAKING — the core reference went from 613 names to 337 (ADR-242).** Two thirds of that
was noise or misplacement, not deletion:

- **191 private helpers were being published.** The core reference page reads the live
  image, and a prelude `defn-` still binds a root global — so the match compiler's 40
  `match-*` functions, the `receive-*`/`spy-*`/`defmodule-*` helpers and the `x`/`l`
  transducers all appeared as core API. They never were.
- **`dev/`** — runtime diagnostics: `dev/mem-bytes`, `dev/gc-collect`, `dev/gc-stats`,
  `dev/vm-stats`, `dev/sched-stats`, `dev/profile-start`, `dev/bench`, … (20 names)
- **`reflect/`** — source tooling: `reflect/check-file`, `reflect/parse-source`,
  `reflect/scan-tokens`, `reflect/source-location`, `reflect/type-signature`, … (18 names)
- **`%`-prefixed** — the ability/multimethod registry the `defability`/`impl`/`defmulti`
  expansions emit (`register-impl`, `impl-for`, `identity-of`, …; 26 names)

Interactive introspection stays bare on purpose — `doc`, `arglist`, `bound?`, `apropos`,
`doc-search`, `macroexpand`, `special-forms` are what you type at a REPL. So does
`check-allow`, a source pragma, and `system-monitor`, which arms the production event
stream `telemetry/watch-runtime` re-emits.

**The reference has no "Other" section any more.** Uncatalogued names fell into a junk
drawer 41 entries deep that was hiding real vocabulary: `stop`, `cast`, `call`,
`spawn-server` and `defprocess` (uncategorised only because `gen` became core) and the
`tap`/`then` pipeline helpers. Every public core name now has a category, enforced by a
test.

**Fixed:** `remote-spawn`, `remote-spawn-sync` and `bench` were still registered as
highlighter keywords after moving to `node/`/`dev/`, so editors highlighted three unbound
names as core syntax.

## v0.9.0 — 2026-08-24

**BREAKING — the bare core is smaller: five subsystems moved into namespaces.** Each is a
Brood module over a `%`-prefixed primitive, so the language core stays close to what a
basic algorithm actually reaches for and stops colliding with your own names:

- `os/` — `getenv`, `hostname`, `run-process`, `exe-path`, `canonicalize`,
  `stdin-tty?`, `stdout-tty?`, `now`, `now-ns`
- `table/` — `new` (was the bare `table` constructor), `get`, `put`, `delete`, `has?`,
  `count`, `drop`, `incr`, `snapshot`
- `proc/` — `info`/`flag` (were `process-info`/`process-flag`), `list`, `mailbox-size`,
  `hibernate`, `cancel-timer`, and the OS-subprocess API `spawn`/`send`/`close`/`set-binary`
- `audio/beep`, `rand/token`

`table?` stays a bare predicate, `send-after`/`send-interval` stay bare (only the timer
*cancel* moved), and `offload` stays bare — it is core dirty-native concurrency, used
during `nest fetch` before any module loads.

**BREAKING — `supervisor/stop` is gone; use `stop`.** A supervisor is an ordinary server
process and answers the same `[:$stop]` message the core `stop` sends, so the wrapper was
a verbatim duplicate whose only effect was to shadow `stop` for `(:use supervisor)`.
`(stop sup)` tears it down exactly as before, children first. If a module of yours defines
its own `stop`, reach the core one as `/stop`.

**Library names and core names (ADR-241).** A library export may shadow a core name only
when the module is meant to be used *qualified*. `wasm/call`, `version/compare`,
`log/error` and `package/update` keep their names on that basis; duplicates were deleted
and bare-use modules renamed.

**Fixed: `nest run` was broken for every invocation** with `unbound symbol: getenv` — the
pre-run check is built as a Brood snippet inside a Rust string, which no checker reads.
Ten sibling sites were repaired with it, plus 13 stress scripts under `scripts/fuzz/`.
`scripts/stale-names.sh` now finds this class after a rename.

**`supervisor/stop` is gone — use `stop`.** A supervisor is an ordinary server process and
answers the same `[:$stop]` message the core `stop` sends, so the wrapper was a verbatim
duplicate whose only effect was to shadow `stop` for anyone writing `(:use supervisor)`.
`(stop sup)` tears it down exactly as before, children first. If a module of yours defines
its own `stop`, reach the core one as `/stop`.

**Library names and core names (ADR-241).** A library export may shadow a core name only
when the module is meant to be used *qualified*. `wasm/call`, `version/compare`,
`log/error` and `package/update` keep their names on that basis; duplicates were deleted
and bare-use modules renamed.


**`nest rename` is context-aware.** It now parses each file into its lossless CST and
rewrites only *symbol tokens*, so a docstring or `;` comment mentioning the name, and
symbols inside `(quote …)` / `'…` data, are left byte-for-byte alone — a text-level rename
corrupts all three (it rewrote comment prose like "the offload pool" and clobbered the very
`defn` head it should have left alone). New flags:

- `--refs-only` — rename callers, leave the `defn`/`def` head alone
- `--defs-only` — rename only the definition head
- `--in-quote` — also rewrite symbols inside quoted data (off by default: a quoted symbol
  is inert data, e.g. a name in a registry table)
- `--text` — the old context-blind whole-token replace, for a rename that must touch prose

Verified lossless by round-tripping every in-repo `.blsp` file (320) through a no-op rename
and requiring byte-identical output. `codemod/cst-rename` / `codemod/cst-rename-text` are
the in-language entry points.

**Fixed: `(temp-path …)` raised `unbound: rand/token`** unless the caller had required the
`rand` module. It is prelude code, so it now uses the `%random-token` primitive directly.
Found by a new build-time lint that rejects any prelude reference to a module wrapper that
is not loaded at boot.

**Internal (ADR-240): a primitive's name has one definition site.** The `PRIMITIVE_DOCS`
array is merged into the `def()` registrations (name, arity, signature, arg list and
docstring in one expression), and a primitive named in more than one Rust file now flows
from a single `kw::` constant. Renaming a primitive is a one-line edit the compiler then
enforces at every site, instead of a string-literal hunt whose misses surface as runtime
`unbound` errors.

## v0.8.0 — 2026-08-21

**Module-name stutter and abbreviations removed from public APIs.** A qualified call
should read `csv/parse`, not `csv/csv-parse` — the module name already namespaces it.
Every public function that repeated its module name (or abbreviated it) was de-stuttered:

- `csv/csv-parse` → `csv/parse` (+ `emit`, `parse-maps`, `emit-maps`)
- `diff/diff-lines` → `diff/lines` (+ `patch`, `summary`, `unified`, `seq`)
- `http/http-*` → `http/read-request`, `http/listen`, `http/request`, `http/post`; the
  GET convenience is `http/fetch` (a public `get` would shadow core `get` in `:use`rs)
- `debug/debug-*` → `debug/attach`, `debug/report`, `debug/watch`, `debug/repl-session`
- `coverage/coverage-*` → `coverage/report`, `coverage/results`, `coverage/begin!`, …
- `eval-server/eval-server-*` → `eval-server/answer`, `eval-server/run`; `repl/repl-run` → `repl/run`
- `supervisor/start-supervisor` / `stop-supervisor` → `supervisor/start` / `supervisor/stop`
- `complete/complete-*` → `complete/modules`, `complete/tags`, … (`complete/for-kind`,
  `complete/print-candidates` where a bare `for`/`print` would clash)
- `project/project-*` (public) → `project/find-root`, `project/setup`, `project/parse-deps`,
  … (`project/apply-config`, since a public `apply` would shadow core `apply` in `:use`rs)

**`datetime` loses the `dt` abbreviation.** Accessors and operations are spelled out:
`datetime/year`, `datetime/month`, `datetime/add`, `datetime/diff`, `datetime/format`,
the conversions `datetime/->epoch-ms` / `datetime/epoch-ms->` / `datetime/->date` /
`datetime/->time`, and the comparisons as word predicates —
`datetime/before?`, `datetime/after?`, `datetime/same?`, `datetime/not-after?`,
`datetime/not-before?` (bare `<`/`=` would shadow the core operators inside the module).

Private, module-internal helpers keep their prefix (it is internal namespacing, not
public stutter). `nest rename` (the identifier-aware codemod) drove the propagation across
the ecosystem.

**Behaviour contracts are core.** `std/protocol.blsp` moved into the prelude, so
`defbehaviour`, `register-protocol`, `ops`, and the `*protocols*` registry are bare and
always available — no `require`, no `(:use protocol)`. (The type checker already read
`*protocols*` bare, so this only aligns the runtime with it.)

**Two more name fixes.** `crypto/secure=?` → `crypto/constant-time-equal?` (the `=?`
glyph read oddly; the new name states the actual security property). And the gen cast
`!` was an operator glyph that looked like raw send but actually wraps a cast envelope —
it became `cast` (raw asynchronous send is the kernel's bare `send`).

**The gen_server actor framework is core.** `gen` moved into the prelude (like
`protocol`), so `spawn-server`, `call`, `cast`, `call-timeout`, `stop`, `code-change`,
`spawn-server-link`, `spawn-server-named`, and the `defprocess` macro are **bare** — no
`require`, no `gen/` prefix. It is a peer of `spawn`/`send`/`receive`, not a library. The
old prelude-freeze concern (its `receive`/`match` expansion stranding lambdas) does not
apply: the prelude only *defines* `defprocess`, never expands it. `call`/`cast`/`stop`
join the core-reserved process verbs.

**Transcendental math moved into the `math/` namespace.** `sin`, `cos`, `tan`, `asin`,
`acos`, `atan`, `atan2`, `exp`, `ln`, `log2`, `log10` are no longer bare — they're
`math/sin`, `math/acos`, … The bare language core keeps only fundamental arithmetic
(`+ - * / < = >`, `inc`, `dec`, `min`, `max`, `mod`, `rem`, `quot`, `floor`, bitwise).
Mechanism/policy split as usual: the raw f64 kernels are now `%`-prefixed primitives
(`%sin`, `%ln`, …) and the `math` module wraps them, so they document under `math` in
the reference rather than cluttering the core.

**Subsystem primitives moved out of the bare core into namespaces.** The same
mechanism/policy split (raw primitive → `%`-prefixed, a Brood module wraps it) was applied
to five subsystems, so the language core keeps only fundamental operations:
- **terminal** → `term/*` (`term/enter`, `term/poll`, `term/draw`, …)
- **windows** → `gui/*` (`gui/open`, `gui/draw`, `gui/title!`, …)
- **rope text-engine** → `text/*` (`text/insert`, `text/slice`, `text/line`, `text/from-string`, …)
- **PRNG** → `rand/*` (`rand/int`, `rand/float`, `rand/rng`, `rand/seed`); the `%rand-*`
  mechanism stays internal because the sequence ops `sample`/`shuffle` build on it
- **sockets** → `tcp/*` and `tls/*` (`tcp/connect`, `tcp/send`, `tls/request`, …)

Bitwise (`bit-and`/`bit-or`/…) stays bare — it is a fundamental integer operation, not a
subsystem.

**Distribution moved into a `node/` module.** `connect`, `disconnect`, `nodes`,
`node-start`, `node-cookie`, `monitor-node`, `remote-spawn`, … were bare core primitives —
they are now `node/connect`, `node/disconnect`, `node/list`, `node/start`, `node/cookie`,
`node/monitor`, `node/spawn`, `node/spawn-sync`, `node/name`, `node/also-listen`,
`node/serve-spawns`. The raw kernel primitives are `%`-prefixed (`%nodes`, `%disconnect`,
`%node-name`, …) and `std/node.blsp` wraps them. Freeing bare `connect` means a `(:use tcp)`
no longer needs to exclude it — only the kernel `send` remains genuinely core (so a socket
send is `tcp/send`, qualified). The core `send`/`spawn`/`receive`/`monitor`/`link`/`self`
process primitives stay bare.

## v0.7.0 — 2026-08-21

**Standard-library consistency pass.** A full review of the prelude and standard
library settled three naming inconsistencies and closed the public-API
documentation gap.

**One empty-collection constructor: `empty`.** The eager collections now agree with
`stream` — `pq/empty`, `queue/empty`, and `multimap/empty` replace the old `new`
(they were always nullary "make the empty X" builders, so the name now matches both
the `empty?` predicate and their own docstrings). `stream/empty` is unchanged.

**Conversion/word names unabbreviated.** `crypto/encrypt-str` / `crypto/decrypt-str`
become `crypto/encrypt-string` / `crypto/decrypt-string` (the string-oriented twins of
the `bytes` `crypto/encrypt` / `crypto/decrypt`), and the bootstrap path helper
`parent-dir` becomes `parent-directory`.

**Public surface is now fully documented; internals are private.** Every public
function in `std/` carries a docstring (previously ~64 did not — the `sexp` command
layer, the `format` CST API, the `project`/`test`/`debug` tooling, and more). The 53
functions that were only ever implementation helpers of `format`, the test runner,
`project`, `workspace`, `resolver`, `stats`, and `scaffold` are now `defn-` (private),
so they no longer leak into each module's API. A reader-based audit confirms zero
undocumented public functions remain across the standard library.

## v0.6.0 — 2026-08-20

**One conversion-naming convention: the arrow `->` (ADR-239).** Every conversion is
now spelled with the Scheme arrow. The polymorphic ability ops are `->string`
(`Display`), `->seq` (`Seqable`), `->iso` (`Temporal`), `->json` (`JsonEncode`);
module conversions are `string/->bytes` / `string/bytes->`, `string/->list` /
`string/list->`, `stream/->vector`, `pq/->list`, `queue/->list`, and friends; the
number formatter is `->fixed`. The redundant `number->string` (it was `str`) and
`symbol->string` are removed; `string->symbol` stays.

**Kernel primitives stay flat (dash) names.** A `/` in a name is *module-member*
syntax throughout the module system — `(:use mod)` refers a module's names by prefix,
the project loader `require`s a module per image section, and the image is sectioned by
splitting names on `/`. A kernel primitive is a flat global, not a member of a module,
so a `/`-named primitive whose prefix is not a real module (`map/get`, `vector/ref`,
`table/put`) breaks all three. `string/length` is fine only because `string` **is** a
module. So `map-*`, `vector-*`, and `table-*` keep their dash names; slash primitive
names are reserved for a real module-backed namespace. A guard test now enforces this
so a future violation fails at CI, not at deploy.

This is a **breaking** release for code using the removed/renamed conversion names —
`nest check` flags every one. A `blsp-rename` codemod (`scripts/ecosystem/`) applies the
rename with proper identifier boundaries.

## v0.3.11 — 2026-08-13

**`:seed` on `tcp-read-until`** — bytes the caller already holds, treated as if they had just
arrived as the first chunk. A protocol reading frame after frame off one stream ends each read
holding the surplus that arrived past the frame it wanted, so the next read starts with bytes
in hand — and those may contain the delimiter, or its first half. Without `:seed` a caller must
either rescan them itself (re-implementing the loop these combinators exist to replace) or lose
a delimiter straddling the boundary between what it holds and what arrives next. The seed is
fed through the same step an arriving chunk takes, so that boundary is handled by exactly the
arithmetic that handles every other one; a seed already containing a whole frame returns without
touching the socket. It counts toward `:max-bytes`. From hatch again: its HTTP worker re-enters
the head read with the leftover of a pipelined request, which is precisely this case, and it was
the last thing keeping that read on a hand-rolled loop.

## v0.3.10 — 2026-08-13

**Namespaces: more than one module per file (ADR-223).** A file is now a sequence of
regions, each opened by a `defmodule`, so a small helper module no longer needs its own
file. A co-located secondary module is reachable by name via `require`, including from a
nameless project or a bare `brood run` of a single file.

**Co-located tests (ADR-225).** `describe`/`test` forms can live beside the code they
cover; they are discovered by form and stripped when the project ships, so a library
carries its tests in-tree without carrying them to its consumers.

**Execution is a tier ladder, not a choice of engine (ADR-222/ADR-224).** Evaluation
climbs tiers up to a configurable ceiling rather than picking one engine, `enum Engine`
and a `JitBackend` contract replace the ad-hoc seams, and a compiled match arm is reached
through a process-local handle instead of being re-resolved. Plus two `fold` wins —
folding a vector in a native counted loop, and testing vector first in the dispatch —
worth −19% and −4.6% CPU respectively on the spawn-live benchmark.

**`:deadline-ms` on the framed reads.** `tcp-read-until` / `tcp-read-n` take a third,
optional bound: a **total** wall-clock budget for the frame, resolved once at the call and
never reset, joining the idle `:timeout-ms` and the size cap `:max-bytes`. It closes the
gap the other two leave open — a peer drip-feeding one byte per (idle − 1)ms re-arms the
idle timeout forever, and `:max-bytes` bounds only the size that drip reaches, never the
time, so a worker can be held for `max-bytes × idle`. Reported by
[hatch](https://github.com/broodlang/hatch), whose HTTP head reader had hand-rolled
exactly this defense in all four of its read loops and so could not adopt the combinators
without it. The per-chunk wait becomes `(min idle remaining)`; an expired deadline returns
the existing `[:timeout acc]`, since "did not arrive in time" is one 408 either way. Off
by default, like the other two.

**Packaging.** `:kind` classifies a package as an app or a library; `installed-enhancers`
discovers `:enhances` packages at runtime, with a runtime install API behind it; a package
may no longer be named after a standard-library module; and the lock file sorts
deterministically instead of churning.

Fixes worth calling out:

- **`defdyn` marks survive an imaged start** (image format v5). An imaged start restored a
  `defdyn` global's value but skipped the module load that ran the `defdyn`, so the
  dynamic-var mark was missing and `binding` on it raised *"not a dynamic variable"*. The
  dynamic-var names are now recorded in the image and re-marked on open. Surfaced by the
  hatch suite (which images `*bml-source*`) going red on *repeat* imaged runs — a cold pass,
  then 38 failures — which is a failure mode CI starting from a clean checkout never sees.
  MAGIC bumped v4 → v5 so a v5 reader rejects a v4 image rather than misreading its footer.
- **No SIGABRT on a broken pipe** in `nest check` / `brood` output (`… | head` no longer
  aborts).
- **Forward-ref names are scanned from the first `defmodule`**, not the whole file — the
  region model's companion fix.
- **A docsite code example indented in a docstring renders as a `<pre>`**, not a run-on
  paragraph.
- Editor: **partial read-only spans** (ADR-219), with a namespace-aware `defonce` and the
  imaged-registry fix underneath it.

Also: `reduce-while`, the early-terminating fold, joins the prelude.

## v0.3.9 — 2026-08-08

New compression capabilities, both surfaced by [hatch](https://github.com/broodlang/hatch)
adopting brood's compression for HTTP responses:

- **An optional compression level for the zlib encoders.** `zlib/gzip` / `zlib/compress` /
  `zlib/zip` (and the `%gzip` / `%zlib-compress` / `%deflate` prims) now take a level `0..=9`
  (0 = store, 9 = best; default 6, unchanged). Reach for 9 when a compressed form is written
  once and served many times (a precompressed static asset); the default suits per-request
  work. An out-of-range level is a clean error, not a silent clamp; decoders are unchanged.
- **Brotli compression (`Content-Encoding: br`).** A fourth format beside gzip/zlib/deflate:
  `zlib/brotli` / `zlib/unbrotli` (the `%brotli` / `%unbrotli` prims, over the pure-Rust
  `brotli` crate). The encoder takes an optional quality `0..=11` (default 5 — a balanced point
  for per-request work; a static asset built once passes 11). Brotli beats gzip on text and is
  the coding a modern browser prefers.

Three gaps found by reviewing hatch, the Brood web framework, against 0.3.8 — each a feature
that had not yet met its first real consumer:

- **A `table` global no longer locks a project out of the startup image.**
  `%image-write` refused any value with no portable form, and a table handle is
  per-runtime, so one `(def *cache* (table))` forfeited the ADR-218 image for the
  *whole* project — which then reloaded from source on every start. Since `table`
  is the language's only sanctioned mutable structure (ADR-026/107), the blessed
  way to hold shared state was also the way to lose imaged startup. A table is now
  imaged **by value** (its snapshot) and rebuilt as a fresh table on restore, so
  load-time contents survive. Confined to a top-level binding, as `Value::Macro`
  already is; two globals aliasing one table raise, naming both. Image format
  bumped to **v4** (a v3 reader would bind the global to the snapshot map).
- **`tcp-read-until` / `tcp-read-n` take limits**, so a hardened server can use
  them: `:timeout-ms` (an **idle** wait, reset per chunk) and `:max-bytes` (a cap
  on the frame), both off by default. New tagged returns `[:timeout acc]` /
  `[:too-large acc]` join `[:closed acc]`, so a caller can distinguish 408 from 413
  from "peer hung up". `tcp-read-n` checks the cap against the *declared* length
  before reading, so an absurd `Content-Length` is refused rather than buffered.
  Without these the combinators could not replace a server's own read loop —
  hatch declined to adopt them for exactly that reason.
- **`nest format` only formats what the project owns.** It walked every `.blsp`
  under the root minus an ignore list, which reached `_deps/<pkg>/**` — a fetched
  dependency's source, which the author cannot edit and `nest fetch` regenerates.
  It now walks a **whitelist**: `:source-paths` + `:test-paths` + a new
  **`:format-paths`** manifest key, plus the root's own top-level `.blsp`. A tree
  of authored-but-not-built Brood must now be declared (this repo lists `std`,
  `examples`, `scripts`, `stress`, `breakage`).

## v0.3.8 — 2026-08-07

Review fixes for the doc/wasm batch:

- **wasm `receive` timeouts no longer busy-spin.** `(after ms …)` woke the process but the
  gate re-checked the *real* clock (almost no time passed) and re-parked, so the pump spun at
  100% CPU for the whole real delay — freezing the browser tab. A `cfg(wasm32)` **logical
  clock** (`timer::sched_now`) now advances to the fired deadline, so the receive resolves at
  once (a 1 s timeout returns immediately). Native uses the real clock, unchanged.
- **`markdown->html` no longer runs away on an unmatched `[`** (`index-of` returns -1, not
  nil — the missing guard recursed on the same text and stack-overflowed). An unclosed ```
  fence at end-of-input is now emitted rather than dropped, and a guide link's URL is
  attribute-escaped with `javascript:` neutralised.
- **`nest doc` (Markdown) uses namespace attribution** (`project-file-feature`), like `nest
  docs`, instead of a `global-names` load-delta — which mis-credited a module already bound
  (transitively loaded, or materialised from an ADR-218 startup image).

## v0.3.7 — 2026-08-07

- **`nest doctest`** — a new subcommand that evaluates every `expr ;=> result` example in
  the project's docstrings and checks it still holds, so a documented example can't silently
  drift from the code. Prints a line per example and exits non-zero on any mismatch (CI-
  ready). Scoped to the project's own globals; `;=>` never appears in a builtin/prelude
  docstring, so nothing else is picked up.
- **Guides in `nest docs`.** A `guides/*.md` file becomes a narrative page in the generated
  site, alongside the API reference (in the sidebar and rendered from a small Markdown subset
  — ATX headings, fenced code, `- ` lists, paragraphs, inline `code`/links). The
  guide-vs-reference split ExDoc has, from plain Markdown files, no manifest wiring.

## v0.3.6 — 2026-08-07

- **`receive` timeouts run under WebAssembly.** `(receive … (after ms expr))` used the OS
  timer thread, which wasm has none of. The cooperative pump now fires the earliest pending
  deadline when nothing else is runnable (logical time — real delays aren't honoured, which
  is fine for a playground); messages still win over a timeout, since the pump drains the run
  queues first. Behind `cfg(target_arch = "wasm32")`; the native timer thread is unchanged.
- **`doc-catalog` recategorisation.** Reflection predicates (`bound?`, `dynamic?`, `private?`,
  `satisfies?`) → *Modules and reflection*; the ETS-style shared store (`table-*`) →
  *Processes and concurrency* (it's a concurrency primitive, not an immutable map);
  record/protocol multimethod seams (`num-add`, `ord-compare`, `to-str`, `to-seq`, `-conj`,
  …) → *Modules and reflection*; tty tests (`stdin-tty?`, `stdout-tty?`) → *System*.

## v0.3.5 — 2026-08-07

- **Green processes run under WebAssembly.** `spawn`/`send`/`receive` used to trap in the
  browser (the scheduler starts a pool of OS threads, which wasm can't). On `wasm32` there
  are now no worker threads: the run queue is driven cooperatively on the single thread by a
  `pump_until_quiescent` sweep, and the top-level program runs as a green process whose
  result is rendered across the process-heap boundary (`run_program_repr`) so the playground
  can show it. Everything is behind `cfg(target_arch = "wasm32")`, so the native scheduler is
  byte-for-byte unchanged. (`now_nanos` moves to `web_time::Instant` — plain
  `std::time::Instant::now()` panics on wasm.) The in-browser playground and the runnable doc
  examples can now run concurrency snippets.

## v0.3.4 — 2026-08-07

- **`doc-catalog`** — a new CORE module mapping every public builtin/prelude function to a
  functional category (Math, Strings, Filesystem, Processes, …) plus the category order and
  titles. `nest docs --all` now emits the reference **grouped by category** instead of one
  flat list, and a shipped app (hive's `/reference`) requires the same module — so the CLI
  and hosted language reference are categorised identically from one source.

## v0.3.3 — 2026-08-07

- **`nest docs`** — a new subcommand that generates a browsable HTML documentation
  site from a project's docstrings (`doc/index.html` + `doc/model.json`); `nest docs
  --all` documents the whole builtin + prelude reference (the language reference).
- **`docsite`** — a new CORE module: a pure `model -> HTML` renderer (sidebar,
  per-module sections, signatures/types/docstrings, a client-side filter) shared by
  `nest docs` and any app that hosts docs (the styles are scoped under `.docsite` so a
  `:wrap? false` fragment embeds in a host page; the host dictates light/dark, only the
  standalone page follows the OS).
- Per-module attribution in the doc model is by namespace (via `project-file-feature`,
  accounting for ADR-070 project-name rooting), not a load-order-sensitive
  `global-names` delta.

## v0.3.0 — 2026-08-06

A maintenance release: test-runner robustness and tooling, no language or
runtime behaviour changes since 0.2.0.

- **`nest update-tooling`** — a new subcommand that re-drops the AI-assistant
  files `nest new` scaffolds (the `docs/brood-for-claude.md` reference and the
  `writing-brood` skill) from the current binary, so they don't drift as the
  language evolves. Guarded against a nil project root, and works from a
  subdirectory.
- **KI-29** — a killed test binary no longer orphans its `brood` children; the
  test harness reaps the child OS-processes it spawns.
- **KI-30** — seven temp-dir prefixes that were never purged (leaking ~168 MB of
  `/tmp` per full suite run) are now cleaned up.
- **Privacy/LSP** — review follow-ups on the ADR-146 step-2 def-site privacy
  migration; `nest doc` no longer leaks private definitions.
- Docs currency pass and perf-measurement work (both `spawn-live` "next levers"
  measured and declined — the arms already reach native code).

## v0.2.0 — 2026-08-05

- **Def-site privacy migration (ADR-146 step 2)** — `defn-`/`def-` for private
  definitions; the older `--` naming convention was removed.
- **Runtime work (ADR-213/214/215)** — shared compiled code across a runtime's
  processes and related scheduler/message-path improvements.

## v0.1.0 — 2026-08-02

- First tagged release of the Brood toolchain: the language core (immutable
  Lisp, macros, pattern matching, modules, CHAMP maps), the green-process
  runtime with distribution, the closure-compiling VM + tier-1 JIT, the
  set-theoretic advisory type checker, the self-hosted REPL, `nest` project
  tooling, and the `brood-lsp` language server.
