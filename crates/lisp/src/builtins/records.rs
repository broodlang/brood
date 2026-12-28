//! The record value kind's primitives (ADR-542): build one, test for one, read its id and
//! fields.
use super::args::{arg, expect_keyword};
use crate::core::heap::Heap;
use crate::core::value::{EnvId, Value};
use crate::error::{LispError, LispResult};

/// Every primitive this file contributes: the kernel half of a record (ADR-542). A record is
/// its own `Value` kind, so Brood cannot construct or take one apart without a primitive —
/// the language has no way to make a new tag. `defrecord`, `record?`, `record-id` and
/// `fields` in the prelude are the policy over these.
pub(super) fn register(primitives: &mut super::Primitives) {
    use super::signature_types::*;
    use crate::core::value::Arity;
    use crate::types::Sig;
    primitives.def(
        "%record",
        Arity::exact(2),
        // `any`, not `record`: the checker types a `%record` call itself, as the record shape
        // it models a record by, until it moves to a `Record` tag (ADR-542, step 3).
        Sig::new(vec![kw, map_ty.union(nil_ty)], any),
        &["id", "fields"],
        "A record of identity id (a keyword, `:point` or `:geo/point`) over the field map fields. The primitive behind a `defrecord` constructor.",
        record_new,
    );
    primitives.def(
        "%record?",
        Arity::exact(1),
        Sig::new(vec![any], bool_ty),
        &["x"],
        "Whether x is a record.",
        record_p,
    );
    primitives.def(
        "%record-id",
        Arity::exact(1),
        Sig::new(vec![any], kw.union(nil_ty)),
        &["x"],
        "The identity of record x, opaque or not, as a keyword, else nil.",
        record_id,
    );
    primitives.def(
        "%record-fields",
        Arity::exact(1),
        Sig::new(vec![any], map_ty),
        &["x"],
        "The fields of record x as a plain map; raises for anything that is not a record.",
        record_fields,
    );
    primitives.def(
        "%opaque",
        Arity::exact(2),
        // `any`: the checker types the call itself, as `%record`'s.
        Sig::new(vec![kw, map_ty.union(nil_ty)], any),
        &["id", "fields"],
        "An opaque record of identity id over the field map fields (ADR-1026). The primitive behind the constructor of a `(defrecord … :opaque)`.",
        opaque_new,
    );
    primitives.def(
        "%opaque-open",
        Arity::exact(2),
        Sig::new(vec![any, kw], map_ty),
        &["x", "id"],
        "The fields of x as a plain map when x is an opaque record of identity id; raises for anything else. The primitive behind its accessors.",
        opaque_open,
    );
    primitives.def(
        "%opaque-fields",
        Arity::exact(1),
        Sig::new(vec![any], map_ty.union(nil_ty)),
        &["x"],
        "The fields of opaque record x as a plain map, else nil. The primitive behind `reflect/reveal`.",
        opaque_fields,
    );
}

/// `(%opaque id fields)`: `%record`'s value, opaque.
pub(super) fn opaque_new(args: &[Value], env: EnvId, heap: &mut Heap) -> LispResult {
    Ok(match record_new(args, env, heap)? {
        Value::Record { id, fields } => Value::opaque(id, fields),
        other => other,
    })
}

/// `(%opaque-open x id)`: the rule is `Heap::opaque_open_inline`, shared with the VM and the JIT.
pub(super) fn opaque_open(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = expect_keyword(heap, "%opaque-open", arg(args, 1))?;
    heap.opaque_open_inline(arg(args, 0), Value::keyword(id))
        .ok_or_else(|| {
            // Named by the record, not the primitive: this is what `(account-balance 5)` says.
            let name = crate::core::value::symbol_name(id);
            LispError::wrong_type(heap, &name, "a value of this opaque record", arg(args, 0))
        })
}

/// `(%opaque-fields x)`.
pub(super) fn opaque_fields(args: &[Value], _: EnvId, _: &mut Heap) -> LispResult {
    Ok(match arg(args, 0) {
        Value::Opaque { fields, .. } => Value::map(fields),
        _ => Value::nil(),
    })
}

/// `(%record id fields)`: a record over `fields` (a map; `nil` is the empty one).
pub(super) fn record_new(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    let id = expect_keyword(heap, "%record", arg(args, 0))?;
    let fields = match arg(args, 1) {
        Value::Map(fields) => fields,
        Value::Nil => match heap.map_from_pairs(Vec::new()) {
            Value::Map(fields) => fields,
            _ => {
                return Err(LispError::runtime(
                    "%record: could not build an empty field map",
                ));
            }
        },
        other => {
            return Err(LispError::wrong_type(
                heap,
                "%record",
                "map of fields",
                other,
            ));
        }
    };
    Ok(Value::record(id, fields))
}

/// `(%record? x)`.
pub(super) fn record_p(args: &[Value], _: EnvId, _: &mut Heap) -> LispResult {
    Ok(Value::Bool(matches!(arg(args, 0), Value::Record { .. })))
}

/// `(%record-id x)`: the identity as a keyword, or `nil` for anything else.
pub(super) fn record_id(args: &[Value], _: EnvId, _: &mut Heap) -> LispResult {
    Ok(match arg(args, 0) {
        Value::Record { id, .. } | Value::Opaque { id, .. } => Value::Keyword(id),
        _ => Value::nil(),
    })
}

/// `(%record-fields r)`: the field map. A non-record raises — the prelude's `fields` asks
/// `%record?` first — so the result is always a map, which is what the checker is told.
pub(super) fn record_fields(args: &[Value], _: EnvId, heap: &mut Heap) -> LispResult {
    match arg(args, 0) {
        Value::Record { fields, .. } => Ok(Value::map(fields)),
        other => Err(LispError::wrong_type(
            heap,
            "%record-fields",
            "record",
            other,
        )),
    }
}
