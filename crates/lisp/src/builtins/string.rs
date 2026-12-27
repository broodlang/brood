//! The string primitives: the pieces of the string library that genuinely need Rust —
//! Unicode case folding, normalization, grapheme and codepoint access, UTF-8 encoding,
//! substring/index scans at native speed, and `str`/`pr-str`. Everything else
//! (split/join/replace/trim/pad/…) is Brood over these in `std/string.blsp`.

use crate::core::heap::Heap;
use crate::core::value::{self, EnvId, Value};
use crate::error::{LispError, LispResult};
use crate::eval::InterruptPoll;

use super::args::{arg, expect_int, expect_string, expect_string_ref};
use super::realize_seqview;
use crate::core::value::StrId;
use crate::syntax::printer;

use super::numeric::num_to_f64;
use super::sequences::realize_seqviews;

/// Every primitive this file contributes: name, arity, signature, arglist, docstring.
pub(super) fn register(primitives: &mut super::Primitives) {
    use super::signature_types::*;
    use crate::core::value::{Arity, Tag};
    use crate::types::{Sig, Ty};
    primitives.def(
        "string/substring",
        Arity::range(2, 3),
        Sig::with_rest(vec![string, int], int, string),
        &["s", "start", "end"],
        "The characters of s in the range [start, end), char-indexed. end is optional and defaults to (count s), so (string/substring s start) is \"from start to the end\".\n\n    (string/substring \"Hi there\" 0 2)   ;=> \"Hi\"",
        substring);
    primitives.def(
        "string/span",
        Arity::exact(3),
        Sig::new(vec![string, int, string], int),
        &["s", "start", "chars"],
        "The char index just past the maximal run of chars (a set, given as a string) starting at char `start` in s — `start` itself if the char there isn't in the set. The forward char-class scan a tokenizer skips a whitespace/digit run with; O(run) native. See also string/span-until.\n\n    (string/span \"  abc\" 0 \" \")   ;=> 2\n    (string/span \"abc\" 0 \" \")   ;=> 0",
        string_span);
    primitives.def(
        "string/span-until",
        Arity::exact(3),
        Sig::new(vec![string, int, string], int),
        &["s", "start", "chars"],
        "The char index of the first char of s in the set `chars` (a string) at or after char `start`, or (count s) if none — the maximal run of chars NOT in the set. For scanning up to a delimiter (comment-to-newline, atom-to-delimiter). The complement of string/span.\n\n    (string/span-until \"abc def\" 0 \" \")   ;=> 3\n    (string/span-until \"abc\" 0 \" \")   ;=> 3",
        string_span_until);
    // Linear substring search — like `substring`/`lower`, it genuinely needs Rust:
    // Brood has no O(1) char access (char indexing into UTF-8 is O(index)), so a
    // pure-Brood scan re-skips and is unavoidably O(n²) — which made `doc-search`'s
    // whole-namespace scan tens of seconds. `index-of` / `includes?`
    // (std/prelude.blsp) ride on this; it's the search counterpart of
    // the `substring` slice primitive.
    primitives.def(
        "%str-index-of",
        // Optional 3rd arg: the char index to start at, so `index-of`'s `from` can search
        // a suffix WITHOUT allocating one (see the fn's comment).
        Arity::range(2, 3),
        Sig::new(vec![string, string, int], index_or_nil()),
        &[],
        "",
        str_index_of,
    );
    // Reverse search: one forward pass with an advancing cursor. Calling `index-of` per
    // match re-derives a char offset each time, making a reverse search quadratic. Editor
    // hot path.
    primitives.def(
        "%str-last-index-of",
        Arity::range(2, 3),
        Sig::new(vec![string, string, int], index_or_nil()),
        &[],
        "",
        str_last_index_of,
    );
    // Splitting genuinely needs Rust for the same reason as the search above: a
    // pure-Brood split re-`substring`s the tail each step, and char-indexed substring
    // is O(index), so the whole split is O(n²) — a 174 KB `git ls-files` output took
    // ~840 ms in the editor's project-file scan. Rust's `str::split` is one O(n) pass.
    primitives.def(
        "string/split",
        Arity::range(1, 2),
        // the pieces are strings; there is always at least one, but of `""` split at `""`
        // (the checker's rule for this call reads the separator)
        Sig::with_optional(
            vec![string],
            vec![string],
            Ty::list_of(string).union(Ty::of(Tag::Nil)),
        ),
        &["s", "&optional", "sep"],
        "Split s into a list of substrings on each occurrence of sep, in one O(n) pass. sep defaults to a single space, so (string/split \"1 1 +\") is the word split. An empty separator splits s into its individual characters.\n\n    (string/split \"a,b\" \",\")   ;=> (\"a\" \"b\")",
        string_split);
    // Codepoint access needs Rust for the same reason as split/search: char
    // indexing into UTF-8 is O(index), and the pure-Brood construction
    // (`map string/char->int` over `string->list`) pays a 1-char string + a closure
    // call per char. One O(n) pass to the vector the text parsers index.
    primitives.def(
        "string/->codepoints",
        Arity::exact(1),
        Sig::new(vec![string], Ty::vector_of(int)),
        &["s"],
        "The characters of s as a vector of integer Unicode codepoints, in one O(n) pass — the random-access form text parsers index with nth and compare as ints. The inverse is (%codepoints->string codes), i.e. string/codepoints->.\n\n    (string/->codepoints \"Hi there\")   ;=> [72 105 32 116 104 101 114 101]",
        string_to_codepoints);
    // The inverse, so a text parser need not rebuild its result with
    // `(apply str (map int->char cs))` — a closure and a one-character string per code
    // point, then an N-way variadic concat. Mechanism, not policy:
    // encoding a code point sequence as UTF-8 is not a rule Brood can express cheaply.
    primitives.def(
        "%codepoints->string",
        Arity::exact(1),
        Sig::new(vec![seqable], string),
        &["codes"],
        "A string from a vector, list or bytes of integer Unicode codepoints — the inverse of string/->codepoints, in one O(n) pass. Errors on a non-int or a value that is not a Unicode scalar.",
        codepoints_to_string);
    // Grapheme clusters + normalisation: UAX #29 / UAX #15 table lookups, not rules
    // Brood can express. The cluster is the unit a human calls "a character", so it
    // is what editor cursor motion steps by; normalisation is what makes text that
    // reads the same compare the same under Brood's byte-structural `=`.
    primitives.def(
        "string/->graphemes",
        Arity::exact(1),
        Sig::new(vec![string], Ty::vector_of(string)),
        &["s"],
        "The extended grapheme clusters of s as a vector of strings — the unit a human means by \"character\". \"é\" spelled e + U+0301 is two codepoints but one grapheme; a flag emoji is four codepoints and one grapheme. Step a cursor by this, not by codepoint (which splits clusters and corrupts text). The sibling of string/->codepoints; (apply str (string/->graphemes s)) is s.\n\n    (string/->graphemes \"Hi there\")   ;=> [\"H\" \"i\" \" \" \"t\" \"h\" \"e\" \"r\" \"e\"]",
        string_to_graphemes);
    // Line-break opportunities: UAX #14's classes and pair rules, a table lookup like the
    // two above — where a wrapper may end a line. A space-only wrapper cuts CJK text, which
    // has no spaces, at the pane edge mid-word, and can break before a closing bracket.
    primitives.def(
        "string/break-opportunities",
        Arity::exact(1),
        Sig::new(vec![string], Ty::vector_of(int)),
        &["s"],
        "The character indices at which a line of s may break, ascending, by Unicode's line-breaking algorithm (UAX #14): a line may end just before each index. After a space or a hyphen; between two CJK ideographs or kana; never before closing punctuation (`)` `」` `。` `,`) or after opening punctuation (`(` `「`); after a `/` but not before one. A line terminator's break is mandatory and is in the list too: index i is one when s[i-1] is a newline. The end of the text is not listed. A wrapper fits as much of a line as the width allows and ends it at the last index that fits.\n\n    (string/break-opportunities \"ab cd\")   ;=> [3]\n    (string/break-opportunities \"日本語\")   ;=> [1 2]\n    (string/break-opportunities \"a (b)\")   ;=> [2]",
        string_break_opportunities);
    primitives.def(
        "string/scripts",
        Arity::exact(1),
        Sig::new(vec![string], Ty::vector_of(kw)),
        &["s"],
        "The writing systems the characters of s are in, by the Unicode Script property — each a keyword (`:latin`, `:cyrillic`, `:greek`, `:han`, `:hiragana`, `:old-italic`), in the order each first appears, none twice. Characters every script shares (digits, punctuation, spaces: Common) and combining marks that take their base's script (Inherited) are left out, so a plain ASCII word is `[:latin]` and `\"42\"` is `[]`. What a mixed-script check (a Cyrillic `а` inside a Latin word, a homoglyph) reads: see string/mixed-script?. (ADR-710)\n\n    (string/scripts \"paypal\")   ;=> [:latin]\n    (string/scripts \"p\\u{430}ypal\")   ;=> [:latin :cyrillic]\n    (string/scripts \"v1.2\")   ;=> [:latin]",
        string_scripts);
    // The indexed grapheme accessors (ADR-159). `string->graphemes` alone made the
    // *documented-correct* cursor step — read the cluster at an index — cost a vector
    // of every cluster in the string, per keystroke. These walk to the index instead.
    primitives.def(
        "string/grapheme-count",
        Arity::exact(1),
        Sig::new(vec![string], int),
        &["s"],
        "How many extended grapheme clusters s has — the length a human means, and the exclusive upper bound for grapheme-at. One O(n) pass, no allocation.\n\n    (string/grapheme-count \"Hi there\")   ;=> 8",
        grapheme_count);
    primitives.def(
        "string/next-grapheme",
        Arity::exact(2),
        Sig::new(vec![string, int], int),
        &["s", "i"],
        "The character index one user-perceived character after character index i in s — the next grapheme-cluster boundary, clamped to the ends. A cursor steps by this, never by 1: `e` + a combining accent is one character of two code points (ADR-422).\n\n    (string/next-grapheme \"ab\" 0)   ;=> 1",
        string_next_grapheme);
    primitives.def(
        "string/prev-grapheme",
        Arity::exact(2),
        Sig::new(vec![string, int], int),
        &["s", "i"],
        "The character index one user-perceived character before character index i in s — the previous grapheme-cluster boundary, clamped to the ends (ADR-422).\n\n    (string/prev-grapheme \"ab\" 2)   ;=> 1",
        string_prev_grapheme);
    primitives.def(
        "string/grapheme-at",
        Arity::range(2, 3),
        // `default` is the OPTIONAL third argument the arity allows — declared here so
        // the checker can type it. `Sig::new` left it undeclarable (audit/sig-arity).
        Sig::with_optional(vec![string, int], vec![any], any),
        &["s", "i", "default"],
        "The i-th grapheme cluster of s as a string, or default (else nil) when i is out of range. The grapheme-indexed char-at: walks to i instead of materialising every cluster, so a cursor step is not O(line length).\n\n    (string/grapheme-at \"héllo\" 1)   ;=> \"é\"",
        grapheme_at);
    primitives.def(
        "string/substring-graphemes",
        Arity::range(2, 3),
        // `end` is the OPTIONAL third argument the arity allows (audit/sig-arity).
        Sig::with_optional(vec![string, int], vec![int], string),
        &["s", "start", "end"],
        "The half-open grapheme-cluster range [start, end) of s (end optional = to the end), clamped to the ends. The grapheme-indexed substring — plain substring is codepoint-indexed and can slice a cluster in half.\n\n    (string/substring-graphemes \"héllo\" 1 3)   ;=> \"él\"\n    (string/substring-graphemes \"héllo\" 3)   ;=> \"lo\"",
        substring_graphemes);
    primitives.def(
        "string/normalize",
        Arity::exact(2),
        Sig::new(vec![string, kw], string),
        &["s", "form"],
        "s in Unicode normalization form, one of :nfc :nfd :nfkc :nfkd. Brood's = is byte-structural, so text that reads identically ('é' as U+00E9 vs U+0065 U+0301) compares unequal until normalized. Canonical (:nfc/:nfd) preserves meaning; compatibility (:nfkc/:nfkd) also folds presentation ('ﬁ' -> 'fi', '²' -> '2') — right for search and identifier matching, wrong for round-tripping text.\n\n    (count (string/normalize \"é\" :nfd))   ;=> 2\n    (string/normalize \"ﬁ\" :nfkc)   ;=> \"fi\"",
        string_normalize);
    // The minimal-splice diff of two strings — one O(n) byte pass, char-indexed
    // result. Needs Rust like the search/split above (no O(1) char access), and it
    // is per-keystroke hot: every process-hosted editor buffer diffs old->new text
    // at the loop tail (std/editor/buffer-client `text-splice` rides on this).
    primitives.def(
        "%str-splice-diff",
        Arity::exact(2),
        Sig::new(vec![string, string], vec_ty),
        &[],
        "",
        str_splice_diff,
    );
    // Case folding (Unicode tables) and parse-or-nil genuinely need Rust; the rest
    // of the string library (split/join/replace/index-of/trim/…) is Brood over
    // these + `substring`/`%str-index-of`/`str` (std/prelude.blsp).
    primitives.def(
        "string/upper",
        Arity::exact(1),
        Sig::new(vec![string], string),
        &["s"],
        "s upper-cased (Unicode-aware).\n\n    (string/upper \"Hi there\")   ;=> \"HI THERE\"",
        upper,
    );
    primitives.def(
        "string/lower",
        Arity::exact(1),
        Sig::new(vec![string], string),
        &["s"],
        "s lower-cased (Unicode-aware).\n\n    (string/lower \"Hi there\")   ;=> \"hi there\"",
        lower,
    );
    // Codepoint ↔ char and byte-level UTF-8 access — the primitives encoding
    // modules need that can't be written in Brood over `substring` alone.
    primitives.def(
        "string/char->int",
        Arity::exact(1),
        Sig::new(vec![string], int),
        &["s"],
        "Unicode codepoint of the first character of string s (identical to the byte value for ASCII).\n\n    (string/char->int \"A\")   ;=> 65",
        char_to_int);
    primitives.def(
        "string/int->char",
        Arity::exact(1),
        Sig::new(vec![int], string),
        &["n"],
        "A 1-char string for Unicode codepoint n. Errors on an invalid codepoint.\n\n    (string/int->char 955)   ;=> \"λ\"",
        int_to_char,
    );
    primitives.def(
        "%string->utf8-bytes",
        Arity::exact(1),
        Sig::new(vec![string], bytes_ty),
        &["s"],
        "The UTF-8 encoding of s as a bytes value.",
        string_to_utf8_bytes,
    );
    primitives.def(
        "%utf8-bytes->string",
        Arity::range(1, 2),
        // What `collect_bytes` accepts: bytes, a vector or list of ints, or nil (empty).
        Sig::with_rest(
            vec![bytes_ty.union(Ty::of(Tag::Vector)).union(Ty::LIST)],
            any,
            string,
        ),
        &["bytes", "lossy"],
        "Decode UTF-8 bytes (a bytes value, vector, or list of ints 0–255) into a string. Errors on invalid UTF-8 — unless `lossy` is truthy, when each invalid sequence becomes U+FFFD, the replacement character (text from the wire: mail, a legacy file, a subprocess).",
        utf8_bytes_to_string);
    // `->fixed` renders a number with a fixed count of decimals — the one
    // float→text op `str`/`pr-str` can't express (they print shortest round-trip
    // form, i.e. full f64 precision). `round-to` (a *number*) is Brood over floor.
    primitives.def(
        "%->fixed",
        Arity::exact(2),
        Sig::new(vec![num, int], string),
        &["x", "n"],
        "Render number x as a string with exactly n digits after the decimal point (rounded). n must be >= 0.",
        to_fixed);
    // value <-> text and I/O
    primitives.def(
        "str",
        Arity::any(),
        Sig::variadic(any, string),
        &["&", "xs"],
        "Concatenate the display forms of the arguments into one string. nil is written out, as nil: to leave an absent value out, say (or x \"\").\n\n    (str \"a\" 1 :b)     ;=> \"a1:b\"\n    (str \"a\" nil)      ;=> \"anil\"",
        str_concat,
    );
    primitives.def(
        "%string-join",
        Arity::exact(2),
        Sig::new(vec![string, seq], string),
        &[],
        "",
        string_join,
    );
    primitives.def(
        "pr-str",
        Arity::exact(1),
        Sig::new(vec![any], string),
        &["x"],
        "The readable (re-readable) text form of x — quoted and escaped, so it reads back. Unlike str, which renders for display: (str \"hi\") is 2 chars, (pr-str \"hi\") is 4.\n\n    (count (pr-str \"hi\"))   ;=> 4",
        pr_str,
    );
    // symbols
    //
    // There is deliberately no `name` primitive here. The symbol/keyword → spelling
    // operation is `->string` (std/prelude/core.blsp, taken over by `defability
    // Display`): one name in the language, and a Brood one, since the sigil rule is
    // policy rather than mechanism. `name` had been a bare Rust builtin holding an
    // ordinary English noun at root; it is now a word a user's program may take.
    primitives.def(
        "symbol",
        Arity::exact(1),
        Sig::new(vec![string.union(sym).union(kw)], sym),
        &["x"],
        "Coerce a string, symbol, or keyword to the matching symbol (interning if needed).\n\n    (symbol \"ab\")   ;=> ab",
        to_symbol,
    );
    primitives.def(
        "keyword",
        Arity::exact(1),
        Sig::new(vec![string.union(sym).union(kw)], kw),
        &["x"],
        "Coerce a string, symbol, or keyword to the matching keyword (interning if needed).\n\n    (keyword \"ab\")   ;=> :ab",
        to_keyword,
    );
}

/// A string argument to a **char-indexed** builtin: its bytes, its cached char count, and
/// whether a char index is also a byte offset. All three come from one slot resolution
/// because every one of these builtins needs all three, and the text is **borrowed** —
/// an owned copy of the haystack per call is what made incremental search quadratic once
/// already (`expect_string` still does that at ~113 other sites).
struct StrArg<'h> {
    id: StrId,
    s: &'h str,
    chars: usize,
    ascii: bool,
}

impl StrArg<'_> {
    /// Byte offset of char `ci`, clamped to the end. Arithmetic when a char index *is* a
    /// byte offset; otherwise through the slot's sparse char→byte index (ADR-213), which
    /// is a lookup plus a bounded walk rather than a walk from the start.
    #[inline]
    fn char_to_byte(&self, heap: &Heap, ci: usize) -> usize {
        if self.ascii {
            ci.min(self.s.len())
        } else {
            heap.str_char_to_byte(self.id, ci)
        }
    }

    /// The return direction: a byte-level `find`/`match_indices` result as the char index
    /// the language speaks. `b` must be a char boundary.
    #[inline]
    fn byte_to_char(&self, heap: &Heap, b: usize) -> usize {
        if self.ascii {
            b
        } else {
            heap.str_byte_to_char(self.id, b)
        }
    }
}

/// Require a string, as the [`StrArg`] the char-indexed builtins work through.
#[inline]
fn expect_str_arg<'h>(heap: &'h Heap, who: &str, v: Value) -> Result<StrArg<'h>, LispError> {
    match v {
        Value::Str(id) => {
            let (chars, ascii) = heap.str_metrics(id);
            Ok(StrArg {
                id,
                s: heap.string(id),
                chars,
                ascii,
            })
        }
        other => Err(LispError::wrong_type(heap, who, "string", other)),
    }
}

// ---------- value <-> text and I/O ----------

pub(super) fn str_concat(args: &[Value], env: EnvId, heap: &mut Heap) -> LispResult {
    // Borrowed unless a seq-view needed realising; every display form is written into
    // the one buffer, which the heap then takes over without copying it.
    let args = realize_seqviews(heap, env, args)?;
    let mut s = String::new();
    for &a in args.iter() {
        printer::display_into(&mut s, heap, a);
    }
    Ok(heap.alloc_string_owned(s))
}

/// `(%string-join sep coll)` — the native fast path behind `join` for a string
/// separator. Walks `coll` once, appending each element's display form (the same
/// `str`/`join` use) with `sep` between adjacent elements into one pre-sized
/// buffer — no intermediate cons list and no `reverse` pass, which is what the
/// all-Brood `join` paid (≈2N cons cells built then reversed). `coll` is realised
/// via `seq_items` (list / vector / range; empty → `""`). Semantics match the
/// prelude `join`: display form per element, separator only between adjacent
/// elements, so a single-element collection has no trailing separator.
pub(super) fn string_join(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let sep: &str = match arg(args, 0) {
        // A string displays as its raw text, so the separator is read in place.
        Value::Str(id) => heap.string(id),
        v => return Err(LispError::wrong_type(heap, "string/join", "string", v)),
    };
    // Streaming fast path for a lazy int range (`(string/join (range n) ",")`): format
    // each integer straight into the buffer in one pass — no intermediate Vec of
    // `Value`s, no per-element string allocation. The range stays immutable; this
    // only changes how its joined string is *constructed*.
    if let Value::Range(id) = arg(args, 1) {
        use std::fmt::Write;
        let (lo, hi, step) = heap.range_parts(id);
        let mut s = String::new();
        let mut first = true;
        let mut i = lo;
        let mut poll = InterruptPoll::new();
        while if step > 0 { i < hi } else { i > hi } {
            poll.tick()?;
            if !first {
                s.push_str(sep);
            }
            first = false;
            let _ = write!(s, "{i}");
            i = match i.checked_add(step) {
                Some(v) => v,
                None => break,
            };
        }
        return Ok(heap.alloc_string_owned(s));
    }
    // Named `string/join`, the function the caller wrote: this primitive is its body.
    let items = heap
        .seq_items(arg(args, 1))
        .map_err(|e| crate::eval::named_by("string/join", e))?;
    // Rough pre-size (separators + a small per-element allowance) to avoid most
    // re-grows without a second display pass just to compute the exact length.
    let mut s = String::with_capacity(sep.len() * items.len().saturating_sub(1) + items.len() * 8);
    let mut poll = InterruptPoll::new();
    for (i, &item) in items.iter().enumerate() {
        poll.tick()?;
        if i > 0 {
            s.push_str(sep);
        }
        printer::display_into(&mut s, heap, item);
    }
    Ok(heap.alloc_string_owned(s))
}

pub(super) fn pr_str(args: &[Value], env: EnvId, heap: &mut Heap) -> LispResult {
    let v = match arg(args, 0) {
        sv @ Value::SeqView(_) => realize_seqview(heap, env, sv)?,
        other => other,
    };
    let s = printer::print(heap, v);
    Ok(heap.alloc_string_owned(s))
}

/// `(symbol x)` — the symbol whose spelling is `x`. Accepts a string (intern as
/// a fresh-or-existing symbol), a symbol (identity), or a keyword (same spelling,
/// retagged as a symbol). The lenient inverse of `->string`; pairs with `keyword`.
pub(super) fn to_symbol(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let v = arg(args, 0);
    match v {
        Value::Sym(_) => Ok(v),
        Value::Keyword(s) => Ok(Value::symbol(s)),
        Value::Str(id) => {
            let name = heap.string(id).to_string();
            Ok(Value::symbol(value::intern(&name)))
        }
        _ => Err(LispError::wrong_type(
            heap,
            "symbol",
            "string, symbol, or keyword",
            v,
        )),
    }
}

/// `(keyword x)` — the keyword whose spelling is `x`. Accepts a string (intern),
/// a keyword (identity), or a symbol (same spelling, retagged as a keyword).
/// Mirrors `symbol`; the two share an interner so a keyword and a symbol with the
/// same spelling carry equal `Symbol` ids (the tag is the only distinction).
pub(super) fn to_keyword(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let v = arg(args, 0);
    match v {
        Value::Keyword(_) => Ok(v),
        Value::Sym(s) => Ok(Value::keyword(s)),
        Value::Str(id) => {
            let name = heap.string(id).to_string();
            Ok(Value::keyword(value::intern(&name)))
        }
        _ => Err(LispError::wrong_type(
            heap,
            "keyword",
            "string, symbol, or keyword",
            v,
        )),
    }
}

/// `(string/substring s start [end])` — the characters of `s` in `[start, end)`,
/// char-indexed (consistent with `count`). `end` defaults to the
/// string's length, so `(string/substring s start)` is "from `start` to the end".
/// Errors if out of range.

pub(super) fn substring(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    // The hot one: `char-at`, `starts-with?` and `ends-with?` are all Brood over this, so
    // its per-call cost is the floor for most string code. It must stay O(result): a
    // borrowed string, the cached char count, and a direct byte slice — never a copy, a
    // `chars().count()` or a `chars().skip()` walk, each O(whole string).
    let string_value = arg(args, 0);
    let start = expect_int(heap, "string/substring", arg(args, 1))?;
    let (substring, substring_chars): (String, usize) = {
        let shared_heap: &Heap = heap;
        let string = expect_str_arg(shared_heap, "string/substring", string_value)?;
        let length = string.chars as i64;
        let end = match args.get(2) {
            Some(_) => expect_int(shared_heap, "string/substring", arg(args, 2))?,
            None => length,
        };
        if start < 0 || end < start || end > length {
            return Err(LispError::runtime(format!(
                "string/substring: range [{start}, {end}) out of bounds for length {length}"
            ))
            .with_code(crate::error::error_codes::INDEX_OUT_OF_RANGE));
        }
        let start_byte = string.char_to_byte(shared_heap, start as usize);
        let end_byte = string.char_to_byte(shared_heap, end as usize);
        (
            string.s[start_byte..end_byte].to_string(),
            (end - start) as usize,
        )
    };
    // The slice was cut by char range, so its count is known: hand the buffer over and
    // skip the recount `alloc_string` would do (and its second copy).
    Ok(heap.alloc_string_counted(substring, substring_chars))
}

/// Shared body of `string-span` / `string-span-until`: from char `start`, count the
/// maximal run of chars whose membership in the set `chars` equals `in_set`, and
/// return the char index just past it. Char-indexed, like `substring`/`char-at`. The
/// forward char-class scan a tokenizer runs its inner loops on (skip a whitespace /
/// digit / delimiter run) — O(run) native instead of O(run) interpreted recursion.
pub(super) fn string_span_impl(
    args: &[Value],
    heap: &mut Heap,
    who: &str,
    in_set: bool,
) -> LispResult {
    // A tokenizer calls this once per token over one document, so an O(whole document)
    // step here is O(tokens x document) overall. It had three: the owned `expect_string`
    // copy, `chars().count()` for the length, and `chars().skip(start)`. Borrow, read the
    // cached count, and start from a byte offset the slot converts in O(1) (ASCII) or a
    // one-stride walk (multi-byte).
    let v = arg(args, 0);
    let start = expect_int(heap, who, arg(args, 1))?;
    let h: &Heap = heap;
    let a = expect_str_arg(h, who, v)?;
    let set = expect_string_ref(h, who, arg(args, 2))?;
    let len = a.chars as i64;
    if start < 0 || start > len {
        return Err(LispError::runtime(format!(
            "{}: start {} out of bounds for length {}",
            who, start, len
        ))
        .with_code(crate::error::error_codes::INDEX_OUT_OF_RANGE));
    }
    let byte_start = a.char_to_byte(h, start as usize);
    let mut idx = start as usize;
    for c in a.s[byte_start..].chars() {
        if set.contains(c) == in_set {
            idx += 1;
        } else {
            break;
        }
    }
    Ok(Value::int(idx as i64))
}

/// `(string/span s start chars)` — the char index just past the maximal run of chars
/// drawn from the set `chars`, beginning at `start` (so `start` itself when the char
/// there isn't in the set). For skipping a run *of* a class — whitespace, digits.
pub(super) fn string_span(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    string_span_impl(args, heap, "string/span", true)
}

/// `(string/span-until s start chars)` — the char index of the first char in the set
/// `chars` at or after `start` (or the length if none): the maximal run of chars
/// *not* in the set. For scanning up to a delimiter — comment-to-newline,
/// atom-to-delimiter, string-body-to-quote.
pub(super) fn string_span_until(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    string_span_impl(args, heap, "string/span-until", false)
}

/// Lexical category of an atom token (a maximal run of non-delimiter chars), matching
/// `std/editor/highlight`'s `hl--atom-face` shape: a `:`-prefixed or `nil`/`true`/`false`
/// constant is a `keyword`; one that parses as an int/float (like `string/->number`) is a
/// `number`; anything else is a plain `symbol`. The head-position special-form vs call
/// distinction is left to the consumer (it needs the surrounding `(`).

/// Scan a `|…|` bar body from `from` (just past the opening `|`) to just past the
/// closing `|` — honouring `\|`/`\\` escapes — or to `n` if unterminated. Shared by
/// the two `scan-tokens` bar arms (symbol and keyword).
pub(super) fn scan_bar(chars: &[char], n: usize, from: usize) -> usize {
    let mut j = from;
    while j < n {
        match chars[j] {
            '\\' => j += 2,
            '|' => {
                j += 1;
                break;
            }
            _ => j += 1,
        }
    }
    j.min(n)
}

/// Bytes of haystack searched between interrupt polls (ADR-491).
const SEARCH_WINDOW: usize = 16 * 1024;

/// The smallest char boundary of `s` at or after `at` (clamped to its length).
fn boundary_up(s: &str, at: usize) -> usize {
    let mut at = at.min(s.len());
    while !s.is_char_boundary(at) {
        at += 1;
    }
    at
}

/// The largest char boundary of `s` at or before `at`.
fn boundary_down(s: &str, at: usize) -> usize {
    let mut at = at.min(s.len());
    while !s.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// `hay.find(needle)`, a window at a time with an interrupt poll between (ADR-491). A window
/// takes every match STARTING in its first `SEARCH_WINDOW` bytes, so it reaches a needle's
/// length past that, and the next window starts where those starts end.
fn find_polled(hay: &str, needle: &str) -> Result<Option<usize>, LispError> {
    let mut poll = InterruptPoll::new();
    let mut from = 0;
    loop {
        let starts_end = boundary_up(hay, from + SEARCH_WINDOW);
        let window_end = boundary_up(hay, starts_end + needle.len());
        if let Some(at) = hay[from..window_end].find(needle) {
            return Ok(Some(from + at));
        }
        if starts_end >= hay.len() {
            return Ok(None);
        }
        poll.advance(SEARCH_WINDOW as u32)?;
        from = starts_end;
    }
}

/// `hay.rfind(needle)`, a window at a time from the end, polling between (ADR-491) — the
/// mirror of [`find_polled`]: a window takes the matches starting in its last
/// `SEARCH_WINDOW` bytes, every later start having been searched already.
fn rfind_polled(hay: &str, needle: &str) -> Result<Option<usize>, LispError> {
    let mut poll = InterruptPoll::new();
    let mut starts_end = hay.len();
    loop {
        let from = boundary_down(hay, starts_end.saturating_sub(SEARCH_WINDOW));
        let window_end = boundary_up(hay, starts_end + needle.len());
        if let Some(at) = hay[from..window_end].rfind(needle) {
            return Ok(Some(from + at));
        }
        if from == 0 {
            return Ok(None);
        }
        poll.advance(SEARCH_WINDOW as u32)?;
        starts_end = from;
    }
}

/// What a search answers: an index, or nil when there is none.
pub(super) fn index_or_nil() -> crate::types::Ty {
    use crate::types::{Range, Ty};
    Ty::int_in(Range::at_least(0)).union(Ty::of(crate::core::value::Tag::Nil))
}

/// `(%str-index-of s needle)` — the 0-based **char** index of the first
/// occurrence of `needle` in `s`, or nil if absent. Linear: Rust's byte-level
/// `str::find`, then a one-pass byte→char-index conversion of the prefix. The
/// empty needle matches at 0 (matching `index-of`'s contract). The search
/// primitive the Brood `index-of`/`includes?` ride on; see the

pub(super) fn str_index_of(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    // Borrowed, not owned: `expect_string` would copy the whole haystack per call, which
    // is the difference between a linear incremental search and a quadratic one.
    let h: &Heap = heap;
    let a = expect_str_arg(h, "%str-index-of", arg(args, 0))?;
    let needle = expect_string_ref(h, "%str-index-of", arg(args, 1))?;
    // Optional 3rd arg: the CHAR index to start searching at. It exists so `index-of`'s
    // `from` does not have to build `(string/substring coll from n)` first — that copy is what
    // made "incremental search" over one string quadratic, the same trap the comment
    // above `string-split`'s registration describes for splitting. Searching a suffix
    // must not allocate one.
    let start = match args.get(2) {
        None | Some(Value::Nil) => 0usize,
        Some(&v) => match v {
            Value::Int(n) => n.max(0) as usize,
            other => return Err(LispError::wrong_type(heap, "%str-index-of", "int", other)),
        },
    };
    // Char index → byte offset and back, both through the slot: O(1) for a pure-ASCII
    // string (where the two numbers are equal) and an indexed lookup plus a bounded walk
    // otherwise. That is what makes an incremental search over one string linear rather
    // than O(position) per call **in both encoding regimes** — a char-count cache alone
    // could only do it for ASCII, because its mechanism is the ASCII test itself.
    //
    // A start past the end converts to the end, so an out-of-range start simply finds
    // nothing.
    let byte_start = if start == 0 {
        0
    } else {
        a.char_to_byte(h, start)
    };
    Ok(match find_polled(&a.s[byte_start..], needle)? {
        Some(rel) => Value::int(a.byte_to_char(h, byte_start + rel) as i64),
        None => Value::Nil,
    })
}

/// `(%str-last-index-of s needle before)` — the char index of the **last** occurrence of
/// `needle` in `s` starting strictly before char index `before`, or nil.
///
/// Genuinely needs Rust, for the same reason as `string-split` and the `from` offset above:
/// walking forward with `(index-of s needle i)` per match re-derives a char offset every
/// time, making a reverse search O(matches x length). This is one forward pass with an
/// advancing cursor.
///
/// It is on an editor hot path in both directions: `buffer.blsp`'s reverse search runs over
/// whole buffer text, and `lineedit.blsp` finds the current line's start (`last-index-of
/// text "\n" p`) on every keystroke.
pub(super) fn str_last_index_of(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    // Borrowed, not owned — see `%str-index-of`.
    let h: &Heap = heap;
    let a = expect_str_arg(h, "%str-last-index-of", arg(args, 0))?;
    let needle = expect_string_ref(h, "%str-last-index-of", arg(args, 1))?;
    // Cached char count, O(1).
    let char_len = a.chars;
    let before = match args.get(2) {
        None | Some(Value::Nil) => char_len as i64,
        Some(&v) => match v {
            Value::Int(n) => n,
            other => {
                return Err(LispError::wrong_type(
                    heap,
                    "%str-last-index-of",
                    "int",
                    other,
                ));
            }
        },
    };
    // The empty needle matches at every position 0..=len, so the last start strictly before
    // `before` is `before - 1` (clamped). Kept as an explicit branch, exactly as the Brood
    // version had it: the general scan below would loop forever on a zero-width match.
    if needle.is_empty() {
        return Ok(if before <= 0 {
            Value::Nil
        } else if before > char_len as i64 {
            Value::int(char_len as i64)
        } else {
            Value::int(before - 1)
        });
    }
    if before <= 0 {
        return Ok(Value::Nil);
    }
    // The bound is on a match's START (strictly before `before`); the match itself may
    // extend past it. A needle of `k` chars starting at char `c < before` lies within the
    // first `before + k - 1` chars, and any match inside that prefix starts before
    // `before` — so `rfind` over that prefix is exactly the answer. It must be `rfind`:
    // `match_indices` (the previous scan) yields NON-overlapping matches and so skipped
    // the last occurrence whenever it overlapped the one before it —
    // `(last-index-of "xaaay" "aa")` answered 1, the occurrence at 2 never enumerated.
    // Found by the strings fuzz oracle the day it was made to run again (KI-145).
    let needle_chars = needle.chars().count();
    let end_char = (before as usize).saturating_add(needle_chars - 1);
    let end = if end_char >= char_len {
        a.s.len()
    } else {
        a.char_to_byte(h, end_char)
    };
    Ok(match rfind_polled(&a.s[..end], needle)? {
        Some(at) => Value::int(a.byte_to_char(h, at) as i64),
        None => Value::Nil,
    })
}

/// `(%str-splice-diff old new)` — the minimal single splice `[lo hi repl]` that
/// turns `old` into `new`: replace `old[lo, hi)` (0-based CHAR indices) with the
/// string `repl`. The common prefix and suffix are trimmed off (the suffix never
/// overlaps the prefix), so the span is minimal; equal strings give `[n n ""]`.
/// One native byte-level pass snapped to char boundaries. Genuinely needs Rust:
/// this runs per keystroke on every process-hosted editor buffer, where a pure-Brood
/// per-char scan is ~100× slower.
pub(super) fn str_splice_diff(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    // Borrowed, not owned: this runs per keystroke over the WHOLE buffer text (twice).
    // The result is three small values, so the borrows end before the allocation below.
    let shared_heap: &Heap = heap;
    let old = expect_string_ref(shared_heap, "%str-splice-diff", arg(args, 0))?;
    let new = expect_string_ref(shared_heap, "%str-splice-diff", arg(args, 1))?;
    let old_bytes = old.as_bytes();
    let new_bytes = new.as_bytes();
    // Common byte prefix, snapped BACK to a char boundary in both (a boundary in
    // one is a boundary in the other: the prefixes are byte-identical).
    let mut prefix = old_bytes
        .iter()
        .zip(new_bytes.iter())
        .take_while(|(old_byte, new_byte)| old_byte == new_byte)
        .count();
    while prefix > 0 && !old.is_char_boundary(prefix) {
        prefix -= 1;
    }
    // Common byte suffix over the remainders (capped so it can't overlap the
    // prefix), snapped FORWARD (shrunk) to a char boundary in both.
    let max_suffix = (old_bytes.len() - prefix).min(new_bytes.len() - prefix);
    let mut suffix = old_bytes
        .iter()
        .rev()
        .zip(new_bytes.iter().rev())
        .take(max_suffix)
        .take_while(|(old_byte, new_byte)| old_byte == new_byte)
        .count();
    while suffix > 0
        && !(old.is_char_boundary(old_bytes.len() - suffix)
            && new.is_char_boundary(new_bytes.len() - suffix))
    {
        suffix -= 1;
    }
    let start = old[..prefix].chars().count() as i64;
    let end = start + old[prefix..old_bytes.len() - suffix].chars().count() as i64;
    let replacement_text = new[prefix..new_bytes.len() - suffix].to_string();
    let replacement = heap.alloc_string_owned(replacement_text);
    Ok(heap.alloc_vector(vec![Value::int(start), Value::int(end), replacement]))
}

/// `(string/split s &optional sep)` — split `s` into a list of substrings on each
/// occurrence of `sep`, in one O(n) pass. `sep` defaults to a single space: splitting
/// on words is what a bare `split` is reached for, and `(string/split line " ")` was
/// the separator spelled out at nearly every call site. An empty separator splits `s`
/// into its individual characters (1-char strings). Mirrors the semantics of the former
/// pure-Brood `string-split`/`string->list`, but without the O(n²) tail-substring rebuild.
pub(super) fn string_split(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let s = expect_string(heap, "string/split", arg(args, 0))?;
    let sep = match args.get(1) {
        Some(v) => expect_string(heap, "string/split", *v)?,
        None => " ".to_string(),
    };
    let out: Vec<Value> = if sep.is_empty() {
        let mut poll = InterruptPoll::new();
        s.chars()
            .map(|c| {
                poll.tick()?;
                Ok(heap.alloc_string_counted(c.to_string(), 1))
            })
            .collect::<Result<_, LispError>>()?
    } else {
        let mut poll = InterruptPoll::new();
        s.split(sep.as_str())
            .map(|part| {
                poll.advance(1 + (part.len() >> 6) as u32)?;
                Ok(heap.alloc_string(part))
            })
            .collect::<Result<_, LispError>>()?
    };
    Ok(heap.list_from_slice(&out))
}

/// `(string/->codepoints s)` — the characters of `s` as a **vector of integer Unicode
/// codepoints**, one O(n) pass. The random-access text-scanning primitive:
/// parsers (std/regex, std/json, std/encoding) index code points with O(1)
/// `nth` and compare them as ints. Building the same vector in Brood —
/// `(apply vector (map string/char->int (string/->list s)))` — costs a 1-char string
/// allocation per char plus a closure call per char, a large share of a regex
/// workload. Like `string-split`/`string-span`, this is text-access
/// *mechanism*; the parsers themselves stay in Brood.
pub(super) fn string_to_codepoints(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    // Borrowed: the codepoints are ints, so nothing is allocated while the borrow is
    // live — one copy of the string saved per call, on the parsers' hot path.
    let codes: Vec<Value> = {
        let s = expect_string_ref(heap, "string/->codepoints", arg(args, 0))?;
        let mut poll = InterruptPoll::new();
        s.chars()
            .map(|c| {
                poll.tick()?;
                Ok(Value::int(c as i64))
            })
            .collect::<Result<_, LispError>>()?
    };
    Ok(heap.alloc_vector(codes))
}

/// `(%codepoints->string codes)` — a string from a sequence of integer Unicode code
/// points: the **inverse of `string/->codepoints`**, which until now had none.
///
/// Its absence was a real gap, not a convenience. `string/->codepoints` is a native that
/// every text parser in `std/` uses to get an indexable code vector — and every one of them
/// then rebuilt its result with `(apply str (map int->char cs))`, which allocates a seq
/// view, calls a closure per code point to make a **one-character string**, and then
/// concatenates N of those variadically. That is what `std/string.blsp`'s
/// `codepoints->` was, so `json`'s per-string assembly, the regex matcher's and the hex
/// encoder's all paid it. One O(n) pass into a `String` replaces the whole shape.
///
/// Accepts a vector or list (and a `bytes` value, where a byte *is* its code point), so it
/// mirrors what the parsers actually hold. A value that is not an integer, or is not a
/// Unicode scalar (negative, above U+10FFFF, or a surrogate in D800–DFFF), is a clean
/// error naming the offender — a surrogate cannot be a `char`, and letting one through
/// would either panic or silently produce U+FFFD.
pub(super) fn codepoints_to_string(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let arg0 = arg(args, 0);
    // Collect the ints first, so the string is built without a live heap borrow.
    let codes: Vec<i64> = match arg0 {
        Value::Bytes(id) => heap
            .bytes(id)
            .as_bytes()
            .iter()
            .map(|b| *b as i64)
            .collect(),
        Value::Vector(id) => heap
            .vector(id)
            .to_vec()
            .iter()
            .map(int_code)
            .collect::<Result<_, _>>()
            .map_err(|v| bad_codepoint(heap, v))?,
        Value::Pair(_) | Value::Nil => {
            let mut out = Vec::new();
            let mut cur = arg0;
            while let Value::Pair(id) = cur {
                let (h, t) = heap.pair(id);
                out.push(int_code(&h).map_err(|v| bad_codepoint(heap, v))?);
                cur = t;
            }
            out
        }
        other => {
            return Err(LispError::wrong_type(
                heap,
                "%codepoints->string",
                "vector, list or bytes of codepoint ints",
                other,
            ));
        }
    };
    let mut out = String::with_capacity(codes.len());
    let mut poll = InterruptPoll::new();
    for c in codes {
        poll.tick()?;
        match u32::try_from(c).ok().and_then(char::from_u32) {
            Some(ch) => out.push(ch),
            None => {
                return Err(LispError::runtime(format!(
                    "%codepoints->string: {c} is not a Unicode scalar value (0..=0x10FFFF, \
                     excluding the surrogates 0xD800..=0xDFFF)"
                )));
            }
        }
    }
    Ok(heap.alloc_string_owned(out))
}

/// The int in `v`, or `v` itself when it is not one — the error carries the offender so
/// [`codepoints_to_string`] can name it.
fn int_code(v: &Value) -> Result<i64, Value> {
    match v {
        Value::Int(n) => Ok(*n),
        other => Err(*other),
    }
}

fn bad_codepoint(heap: &Heap, v: Value) -> LispError {
    LispError::wrong_type(heap, "%codepoints->string", "codepoint int", v)
}

/// `(string/->graphemes s)` — the **extended grapheme clusters** of `s` as a vector
/// of strings, one O(n) pass. The sibling of `string/->codepoints`, and the unit a
/// human means by "character": `"é"` written as `e` + U+0301 is two code points but
/// one grapheme, and a flag emoji is four code points and one grapheme. Cursor
/// motion, column arithmetic and truncation in `std/editor/*` all want this unit —
/// stepping a cursor by code point splits a cluster and corrupts the text. Not
/// bootstrappable: the boundary rules are UAX #29 tables, not a rule Brood can
/// express. `string/display-width` already segments the same way internally.
pub(super) fn string_to_graphemes(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    use unicode_segmentation::UnicodeSegmentation;
    let s = expect_string(heap, "string/->graphemes", arg(args, 0))?;
    // `true` = *extended* grapheme clusters (UAX #29's recommended default, and
    // what the renderer and `string/display-width` use).
    let mut poll = InterruptPoll::new();
    let parts: Vec<String> = s
        .graphemes(true)
        .map(|g| {
            poll.tick()?;
            Ok(g.to_string())
        })
        .collect::<Result<_, LispError>>()?;
    let vals: Vec<Value> = parts.iter().map(|g| heap.alloc_string(g)).collect();
    Ok(heap.alloc_vector(vals))
}

/// `(string/grapheme-count s)` — how many **extended grapheme clusters** `s` has: the
/// length a human means, and the exclusive upper bound for `grapheme-at`. One O(n)
/// segmentation pass that allocates nothing (`string->graphemes` had to build a
/// vector of n strings just to be counted).
pub(super) fn grapheme_count(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    use unicode_segmentation::UnicodeSegmentation;
    let s = expect_string_ref(heap, "string/grapheme-count", arg(args, 0))?;
    Ok(Value::int(s.graphemes(true).count() as i64))
}

/// `(string/grapheme-at s i)` / `(string/grapheme-at s i default)` — the `i`-th grapheme cluster
/// of `s` as a string, or `default`/`nil` when `i` is out of range (never an error,
/// matching `nth`/`get`).
///
/// Why this is a primitive and not `(nth (string/->graphemes s) i)`: the docs require
/// a cursor to step by *cluster*, so that spelling was the only correct way to read
/// one character — and it builds a vector of every cluster in the string on **every
/// keystroke**. This walks to `i` and stops, allocating one string. The editor's
/// hottest path stops being O(n) in the buffer line's length.
/// The byte offset of character index `ci` in `s` (its length at `ci == chars`), and the
/// character count — `ci` clamped to `[0, chars]`.
fn char_byte(s: &str, ci: i64) -> usize {
    if ci <= 0 {
        return 0;
    }
    s.char_indices()
        .nth(ci as usize)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

/// `(string/next-grapheme s i)` — see the registration (ADR-422).
pub(super) fn string_next_grapheme(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    use unicode_segmentation::GraphemeCursor;
    let i = expect_int(heap, "string/next-grapheme", arg(args, 1))?;
    let s = expect_string_ref(heap, "string/next-grapheme", arg(args, 0))?;
    let at = char_byte(s, i);
    let next = GraphemeCursor::new(at, s.len(), true)
        .next_boundary(s, 0)
        .ok()
        .flatten()
        .unwrap_or(s.len());
    Ok(Value::int(s[..next].chars().count() as i64))
}

/// `(string/prev-grapheme s i)` — see the registration (ADR-422).
pub(super) fn string_prev_grapheme(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    use unicode_segmentation::GraphemeCursor;
    let i = expect_int(heap, "string/prev-grapheme", arg(args, 1))?;
    let s = expect_string_ref(heap, "string/prev-grapheme", arg(args, 0))?;
    let at = char_byte(s, i);
    let prev = GraphemeCursor::new(at, s.len(), true)
        .prev_boundary(s, 0)
        .ok()
        .flatten()
        .unwrap_or(0);
    Ok(Value::int(s[..prev].chars().count() as i64))
}

pub(super) fn grapheme_at(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    use unicode_segmentation::UnicodeSegmentation;
    let i = expect_int(heap, "string/grapheme-at", arg(args, 1))?;
    let default = args.get(2).copied().unwrap_or(Value::nil());
    if i < 0 {
        return Ok(default);
    }
    // Borrowed — the editor reads a cluster per keystroke, so a copy of the line (or the
    // buffer) per call is exactly what this path cannot afford.
    let found = {
        let s = expect_string_ref(heap, "string/grapheme-at", arg(args, 0))?;
        s.graphemes(true).nth(i as usize).map(|g| g.to_string())
    };
    match found {
        Some(g) => Ok(heap.alloc_string_owned(g)),
        None => Ok(default),
    }
}

/// `(string/substring-graphemes s start)` / `(… s start end)` — the half-open cluster range
/// `[start, end)` of `s` as a string, clamped to the ends (so it never errors, like
/// `take`/`drop`). The grapheme-indexed counterpart of `substring`, which is
/// codepoint-indexed and will happily slice a cluster in half — splitting `"é"`
/// (e + U+0301) into a bare `e` and an orphan combining mark.
pub(super) fn substring_graphemes(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    use unicode_segmentation::UnicodeSegmentation;
    let start = expect_int(heap, "string/substring-graphemes", arg(args, 1))?.max(0) as usize;
    let end = match args.get(2) {
        None | Some(Value::Nil) => None,
        Some(_) => {
            Some(expect_int(heap, "string/substring-graphemes", arg(args, 2))?.max(0) as usize)
        }
    };
    let out: String = {
        let s = expect_string_ref(heap, "string/substring-graphemes", arg(args, 0))?;
        match end {
            Some(e) if e <= start => String::new(),
            Some(e) => s.graphemes(true).skip(start).take(e - start).collect(),
            None => s.graphemes(true).skip(start).collect(),
        }
    };
    Ok(heap.alloc_string_owned(out))
}

/// `(string/normalize s form)` — `s` in Unicode normalisation `form`, one of the
/// keywords `:nfc` `:nfd` `:nfkc` `:nfkd`. Text that a human reads as identical can
/// be several different strings — "é" is U+00E9 *or* U+0065 U+0301 — and Brood's `=`
/// is byte-structural, so only normalisation makes those compare equal. Canonical
/// (`nfc`/`nfd`) preserves meaning; compatibility (`nfkc`/`nfkd`) also folds
/// presentation differences (the ligature "ﬁ" → "fi", superscript "²" → "2"), which
/// is right for search and identifier matching and wrong for round-tripping text.
/// One primitive with a form keyword rather than four functions (ADR-011).
pub(super) fn string_normalize(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    use unicode_normalization::UnicodeNormalization;
    let s = expect_string(heap, "string/normalize", arg(args, 0))?;
    let form = arg(args, 1);
    let name = match form {
        Value::Keyword(k) => crate::core::value::symbol_name(k),
        _ => {
            return Err(LispError::wrong_type(
                heap,
                "string/normalize",
                "keyword",
                form,
            ));
        }
    };
    // Polled per character (ADR-491): a normalisation is one pass, but over a whole buffer.
    let mut poll = InterruptPoll::new();
    let mut collect = |chars: &mut dyn Iterator<Item = char>| -> Result<String, LispError> {
        let mut out = String::with_capacity(s.len());
        for c in chars {
            poll.tick()?;
            out.push(c);
        }
        Ok(out)
    };
    let out: String = match name.as_str() {
        "nfc" => collect(&mut s.nfc())?,
        "nfd" => collect(&mut s.nfd())?,
        "nfkc" => collect(&mut s.nfkc())?,
        "nfkd" => collect(&mut s.nfkd())?,
        other => {
            return Err(LispError::runtime(format!(
                "string/normalize: unknown form :{other} (expected :nfc, :nfd, :nfkc or :nfkd)"
            )));
        }
    };
    Ok(heap.alloc_string_owned(out))
}

/// `(math/->fixed x n)` — x rendered with exactly `n` digits after the decimal point
/// (rounded). The one float→text op the language can't bootstrap: `str`/`pr-str`
/// print the shortest round-tripping form (full f64 precision, e.g.
/// `0.015873015873015872`), which is wrong for tabular/console output. An int `x`
/// is promoted, so `(math/->fixed 3 2)` is `"3.00"`. `n` must be non-negative.
pub(super) fn to_fixed(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let x = num_to_f64(heap, "math/->fixed", arg(args, 0))?;
    let n = expect_int(heap, "math/->fixed", arg(args, 1))?;
    if n < 0 {
        return Err(LispError::runtime(format!(
            "math/->fixed: decimal places must be non-negative, got {}",
            n
        ))
        .with_code(crate::error::error_codes::INDEX_OUT_OF_RANGE));
    }
    // Bound the width: `format!("{:.*}", n, x)` materialises an `n`-digit string,
    // so an unbounded `n` (e.g. `(math/->fixed 1.0 1000000000)`) allocates ~1 GB on the
    // Rust side, bypassing the GC/soft-memory cap. An f64 carries ~17 significant
    // digits; past that the tail is just zeros, so 1000 is far beyond any real use
    // while keeping the worst-case alloc to ~1 KB.
    const MAX_DECIMALS: i64 = 1000;
    if n > MAX_DECIMALS {
        return Err(LispError::runtime(format!(
            "math/->fixed: decimal places {n} too large (max {MAX_DECIMALS}); an f64 has \
             ~17 significant digits, so a larger count only pads zeros"
        ))
        .with_code(crate::error::error_codes::INDEX_OUT_OF_RANGE));
    }
    let s = format!("{:.*}", n as usize, x);
    Ok(heap.alloc_string_owned(s))
}

/// `(string/upper s)` — `s` with every character upper-cased. Case folding is
/// Unicode-aware (e.g. `ß` → `SS`), so it leans on the standard library's tables
/// rather than being expressible in Brood.
pub(super) fn upper(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let s = expect_string_ref(heap, "string/upper", arg(args, 0))?;
    let out = case_map(s, str::to_uppercase)?;
    Ok(heap.alloc_string_owned(out))
}

/// `(string/lower s)` — `s` with every character lower-cased (Unicode-aware, like `upper`).
pub(super) fn lower(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let s = expect_string_ref(heap, "string/lower", arg(args, 0))?;
    let out = case_map(s, str::to_lowercase)?;
    Ok(heap.alloc_string_owned(out))
}

/// Bytes of `s` case-mapped between interrupt polls (ADR-491).
const CASE_MAP_PIECE: usize = 4096;

/// `map` (`str::to_uppercase` / `to_lowercase`) over `s` a piece at a time, polling for an
/// interrupt between pieces (ADR-491), with the result the whole-string call would give.
/// Upper-casing is per character. Lower-casing is too except for `Σ`, whose final form
/// depends on its neighbours — so a string holding one is cut only just after ASCII
/// whitespace, which is neither cased nor case-ignorable and so ends the neighbour scan on
/// both sides of the cut exactly as in the whole string.
fn case_map(s: &str, map: fn(&str) -> String) -> Result<String, LispError> {
    let context_free = !s.contains('Σ');
    let mut poll = InterruptPoll::new();
    let mut out = String::with_capacity(s.len());
    let mut start = 0;
    while start < s.len() {
        let mut end = boundary_up(s, start + CASE_MAP_PIECE);
        if !context_free && end < s.len() {
            end = s[end..]
                .find(|c: char| c.is_ascii_whitespace())
                .map_or(s.len(), |at| end + at + 1);
        }
        out.push_str(&map(&s[start..end]));
        poll.advance((end - start).min(u32::MAX as usize) as u32)?;
        start = end;
    }
    Ok(out)
}

pub(super) fn char_to_int(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let s = expect_string_ref(heap, "string/char->int", arg(args, 0))?;
    match s.chars().next() {
        Some(c) => Ok(Value::int(c as i64)),
        None => Err(LispError::runtime("string/char->int: empty string")),
    }
}

pub(super) fn int_to_char(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let n = expect_int(heap, "string/int->char", arg(args, 0))?;
    // Guard the u32 range *before* the cast: `n as u32` would silently truncate a
    // value outside [0, u32::MAX] and could alias a valid codepoint (returning the
    // wrong char) instead of erroring.
    let c = u32::try_from(n)
        .ok()
        .and_then(char::from_u32)
        .ok_or_else(|| {
            LispError::runtime(format!(
                "string/int->char: {} is not a valid Unicode codepoint",
                n
            ))
        })?;
    let mut buf = [0u8; 4];
    Ok(heap.alloc_string(c.encode_utf8(&mut buf)))
}

pub(super) fn string_to_utf8_bytes(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let s = expect_string(heap, "string/->bytes", arg(args, 0))?;
    let bytes = s.as_bytes().to_vec();
    Ok(super::bytes::bytes_to_value(&bytes, heap))
}

pub(super) fn utf8_bytes_to_string(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    // Accepts a `bytes` value, or (leniently) a vector or list of byte ints.
    // Named for `string/bytes->`, its one caller: the message is what the user reads, and it
    // read `%utf8-bytes->string: …`, a primitive nobody called.
    let bytes = super::bytes::collect_bytes("string/bytes->", arg(args, 0), heap)?;
    if args.get(1).is_some_and(|lossy| crate::eval::truthy(*lossy)) {
        return Ok(heap.alloc_string_owned(String::from_utf8_lossy_owned(bytes)));
    }
    match String::from_utf8(bytes) {
        Ok(s) => Ok(heap.alloc_string_owned(s)),
        Err(e) => Err(LispError::runtime(format!(
            "string/bytes->: invalid UTF-8: {e} (pass :lossy to read each bad sequence as U+FFFD)"
        ))),
    }
}

/// `(string/break-opportunities s)` — see the registration. `unicode-linebreak` answers in
/// byte offsets, the end of the text included; the list is character indices, without it.
pub(super) fn string_break_opportunities(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let s = expect_string_ref(heap, "string/break-opportunities", arg(args, 0))?;
    let mut poll = InterruptPoll::new();
    let mut indices: Vec<i64> = Vec::new();
    let (mut byte, mut chars) = (0usize, 0i64);
    for (offset, _) in unicode_linebreak::linebreaks(s) {
        poll.tick()?;
        if offset >= s.len() {
            break;
        }
        chars += s[byte..offset].chars().count() as i64;
        byte = offset;
        indices.push(chars);
    }
    let values: Vec<Value> = indices.into_iter().map(Value::int).collect();
    Ok(heap.alloc_vector(values))
}

/// `(string/scripts s)` — the Unicode scripts of `s`'s characters as keywords, in order of
/// first appearance, Common / Inherited / Unknown left out (ADR-710). The property needs
/// Unicode's tables, which is why this is a primitive; the mixed-script RULE over it
/// (`string/mixed-script?`, TR39's single-script test with Han's allowed companions) is
/// Brood in std.
pub(super) fn string_scripts(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    use unicode_script::{Script, UnicodeScript};
    let s = expect_string_ref(heap, "string/scripts", arg(args, 0))?;
    let mut poll = InterruptPoll::new();
    let mut seen: Vec<Script> = Vec::new();
    for character in s.chars() {
        poll.tick()?;
        let script = character.script();
        if matches!(script, Script::Common | Script::Inherited | Script::Unknown) {
            continue;
        }
        if !seen.contains(&script) {
            seen.push(script);
        }
    }
    let values: Vec<Value> = seen
        .into_iter()
        .map(|script| {
            let name = script.full_name().to_lowercase().replace('_', "-");
            Value::keyword(value::intern(&name))
        })
        .collect();
    Ok(heap.alloc_vector(values))
}
