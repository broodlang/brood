//! CHAMP map operations (child of heap).
use super::*;

/// `%map-int-add` past the i64 range. Deliberately the same sentence as
/// [`crate::core::table::incr`]'s: the linear-map optimizer rewrites one into the
/// other, so the two must fail the same way (see [`Heap::map_int_add`]).
/// The fused walk found something it cannot add in place — the stored value is not an
/// `i64`, or the sum leaves i64 — so `map_int_add` takes the general path instead.
struct NotPlainInt;

impl Heap {
    // ===== map operations (ADR-040: CHAMP — see `core/map_champ.rs`) =====
    //
    // Every op returns a fresh `Value::Map` handle; the trie is path-copied
    // from root to the touched leaf, with the rest structurally shared.
    // None of these mutate any existing `MapNode` — the slab is append-only
    // from the language's point of view, which is what makes RUNTIME/PRELUDE
    // maps safely shareable across processes.

    /// Allocate a fresh empty map — a single root `MapNode` with no
    /// entries. Used by `(hash-map)` with no args and as the starting
    /// point for `map_from_pairs`.
    pub fn alloc_empty_map(&mut self) -> Value {
        let idx = alloc_slot!(self, maps, MapNode::default());
        Value::map(MapId::local_gen(idx, self.local_epoch))
    }

    /// The value `key` maps to, by structural equality, or `None` if absent.
    /// O(log₁₆ N) — one 4-bit hash slice + one bitmap test per trie level.
    pub fn map_get(&self, id: MapId, key: Value) -> Option<Value> {
        if let Value::Keyword(name) = key {
            return self.map_get_named(id, name, Self::hash_keyword(name));
        }
        let hash = self.hash_value(key);
        self.champ_get(id, key, hash, 0)
    }

    /// [`map_get`](Self::map_get) for a keyword key whose [`hash_keyword`](Self::hash_keyword)
    /// is already known. A keyword equals only the keyword of the same id, so each entry is
    /// one comparison of two integers, and the walk is a loop over the trie's levels.
    #[inline]
    pub fn map_get_named(&self, id: MapId, name: Symbol, hash: u64) -> Option<Value> {
        let is_named = |key: &Value| matches!(key, Value::Keyword(own) if *own == name);
        let mut node = self.map_node(id);
        let mut rest = hash;
        loop {
            if node.is_collision {
                return node
                    .data
                    .iter()
                    .find(|(key, _)| is_named(key))
                    .map(|(_, value)| *value);
            }
            let slot = map_champ::slot_at(rest, 0);
            let bit = map_champ::slot_mask(slot);
            if node.data_map & bit != 0 {
                let (key, value) = &node.data[map_champ::rank(node.data_map, slot)];
                return is_named(key).then_some(*value);
            }
            if node.node_map & bit == 0 {
                return None;
            }
            node = self.map_node(node.children[map_champ::rank(node.node_map, slot)]);
            rest >>= map_champ::BITS_PER_LEVEL;
        }
    }

    fn champ_get(&self, id: MapId, key: Value, hash: u64, depth: u32) -> Option<Value> {
        let node = self.map_node(id);
        if node.is_collision {
            return node
                .data
                .iter()
                .find(|(k, _)| self.equal(*k, key))
                .map(|(_, v)| *v);
        }
        let slot = map_champ::slot_at(hash, depth);
        let bit = map_champ::slot_mask(slot);
        if node.data_map & bit != 0 {
            let i = map_champ::rank(node.data_map, slot);
            let (k, v) = node.data[i];
            if self.equal(k, key) { Some(v) } else { None }
        } else if node.node_map & bit != 0 {
            let j = map_champ::rank(node.node_map, slot);
            self.champ_get(node.children[j], key, hash, depth + 1)
        } else {
            None
        }
    }

    /// A fresh map with `key` bound to `val` — replaces or inserts in
    /// O(log₁₆ N). Path-copies only the nodes from root to the touched
    /// leaf; every other node is structurally shared with the input map.
    pub fn map_assoc(&mut self, id: MapId, key: Value, val: Value) -> Value {
        let hash = self.hash_value(key);
        // A lone assoc has no build-local node to reuse — copy-on-write (`None`).
        let new_root = self.champ_assoc(id, key, val, hash, 0, None);
        Value::map(new_root)
    }

    /// A fresh map with `key`'s value incremented by `delta`, or `delta` itself when
    /// `key` is absent: **exactly** `(assoc m key (+ (get m key 0) delta))`. The common
    /// case — an `i64` under the key (or nothing) and a sum that fits — is a **single
    /// trie walk**, the read and write fused into one path-copy traversal instead of
    /// two. Everything else is the two-walk general form with the real `+`: a float or
    /// a bignum under the key adds as `+` adds, an i64 overflow **promotes** to a bignum
    /// as `+` promotes, and a non-number under the key is `+`'s own error.
    ///
    /// That exactness is load-bearing, not a nicety: the linear-map rewrite
    /// (`eval/compile/inline.rs`) turns this call — and the idiomatic `assoc`/`get`
    /// spelling — on a provably-linear accumulator into [`crate::core::table::add`],
    /// which is the same `+` over a table. The two paths agree on every input, so
    /// `BROOD_LINMAP=0` cannot change a program's answer
    /// (`scripts/fuzz/generators/linmap.py` checks the two arms agree).
    pub fn map_int_add(&mut self, id: MapId, key: Value, delta: i64) -> Result<Value, LispError> {
        let hash = self.hash_value(key);
        if let Ok(new_root) = self.champ_int_add(id, key, delta, hash, 0) {
            return Ok(Value::map(new_root));
        }
        let old = self.map_get(id, key).unwrap_or(Value::int(0));
        let new = crate::builtins::numeric::add_values(self, old, Value::int(delta))?;
        Ok(self.map_assoc(id, key, new))
    }

    /// `old + delta` when both are plain `i64`s and the sum fits; otherwise
    /// [`NotPlainInt`], and the caller takes the general path.
    fn int_add_checked(&self, old: Value, delta: i64) -> Result<Value, NotPlainInt> {
        match old {
            Value::Int(n) => n.checked_add(delta).map(Value::int).ok_or(NotPlainInt),
            _ => Err(NotPlainInt),
        }
    }

    fn champ_int_add(
        &mut self,
        id: MapId,
        key: Value,
        delta: i64,
        hash: u64,
        depth: u32,
    ) -> Result<MapId, NotPlainInt> {
        let node = self.map_node(id);
        let is_collision = node.is_collision;
        let data_map = node.data_map;
        let node_map = node.node_map;

        if is_collision {
            let pos = self
                .map_node(id)
                .data
                .iter()
                .position(|(k, _)| self.equal(*k, key));
            match pos {
                Some(i) => {
                    let old_v = self.map_node(id).data[i].1;
                    let new_val = self.int_add_checked(old_v, delta)?;
                    let mut new_data = self.map_node(id).data.clone();
                    let size = self.map_node(id).size;
                    new_data[i].1 = new_val;
                    return Ok(self.alloc_map_node(MapNode {
                        size,
                        data_map: 0,
                        node_map: 0,
                        is_collision: true,
                        data: new_data,
                        children: SmallVec::new(),
                    }));
                }
                None => {
                    let new_val = Value::int(delta);
                    let node = self.map_node(id);
                    let mut new_data = node.data.clone();
                    let size = node.size + 1;
                    new_data.push((key, new_val));
                    return Ok(self.alloc_map_node(MapNode {
                        size,
                        data_map: 0,
                        node_map: 0,
                        is_collision: true,
                        data: new_data,
                        children: SmallVec::new(),
                    }));
                }
            }
        }

        let slot = map_champ::slot_at(hash, depth);
        let bit = map_champ::slot_mask(slot);

        if data_map & bit != 0 {
            let i = map_champ::rank(data_map, slot);
            let (existing_k, existing_v) = self.map_node(id).data[i];
            if self.equal(existing_k, key) {
                let new_val = self.int_add_checked(existing_v, delta)?;
                let node = self.map_node(id);
                let mut new_data = node.data.clone();
                new_data[i].1 = new_val;
                return Ok(self.alloc_map_node(MapNode {
                    size: node.size,
                    data_map,
                    node_map,
                    is_collision: false,
                    data: new_data,
                    children: node.children.clone(),
                }));
            }
            // Key absent — insert delta as new entry, splitting the slot.
            let other_hash = self.hash_value(existing_k);
            let new_val = Value::int(delta);
            let child_id = self.champ_split(
                existing_k,
                existing_v,
                other_hash,
                key,
                new_val,
                hash,
                depth + 1,
            );
            let new_data_map = data_map ^ bit;
            let new_node_map = node_map | bit;
            let child_pos = map_champ::rank(new_node_map, slot);
            let node = self.map_node(id);
            let mut new_data = node.data.clone();
            new_data.remove(i);
            let mut new_children = node.children.clone();
            new_children.insert(child_pos, child_id);
            return Ok(self.alloc_map_node(MapNode {
                size: node.size + 1,
                data_map: new_data_map,
                node_map: new_node_map,
                is_collision: false,
                data: new_data,
                children: new_children,
            }));
        }

        if node_map & bit != 0 {
            let j = map_champ::rank(node_map, slot);
            let old_child = self.map_node(id).children[j];
            let old_child_size = self.map_node(old_child).size;
            let new_child = self.champ_int_add(old_child, key, delta, hash, depth + 1)?;
            let new_child_size = self.map_node(new_child).size;
            let node = self.map_node(id);
            let mut new_children = node.children.clone();
            new_children[j] = new_child;
            return Ok(self.alloc_map_node(MapNode {
                size: node.size + new_child_size - old_child_size,
                data_map,
                node_map,
                is_collision: false,
                data: node.data.clone(),
                children: new_children,
            }));
        }

        // Empty slot — insert key → delta.
        let new_val = Value::int(delta);
        let new_data_map = data_map | bit;
        let new_data_pos = map_champ::rank(new_data_map, slot);
        let node = self.map_node(id);
        let mut new_data = node.data.clone();
        new_data.insert(new_data_pos, (key, new_val));
        Ok(self.alloc_map_node(MapNode {
            size: node.size + 1,
            data_map: new_data_map,
            node_map,
            is_collision: false,
            data: new_data,
            children: node.children.clone(),
        }))
    }

    /// True iff `id` names a node *this transient build allocated*, so it is
    /// safe to mutate in place (see `docs/archive/transients.md`). The rule is a single
    /// integer compare because `alloc_slot!` only ever appends to the nursery
    /// and GC cannot fire mid-build: a node whose nursery index is `>= watermark`
    /// (the slab length captured at build entry) was created by this build; any
    /// input node — older nursery slot, tenured `old` generation, or a shared
    /// PRELUDE/RUNTIME region — fails the test and is copied instead. `None`
    /// watermark is copy-on-write mode: nothing is owned.
    #[inline]
    fn is_owned(id: MapId, watermark: Option<usize>) -> bool {
        match watermark {
            Some(w) => id.region() == LOCAL && !id.is_old() && id.index() >= w,
            None => false,
        }
    }

    /// Insert/replace `key → val`, in O(log₁₆ N). `watermark` selects the write
    /// strategy: `None` path-copies every touched node (the immutable
    /// contract — used by `map_assoc` and all single-op callers); `Some(w)`
    /// runs the **transient build** — every node this build owns
    /// ([`is_owned`]) is rewritten in place instead of re-allocated, collapsing
    /// the per-level `SmallVec` clone + slab push. The *structural* decisions
    /// (slot, bitmap, rank, position, size) are identical to the copy-on-write
    /// arm, so both produce the byte-identical canonical CHAMP shape — only the
    /// write differs (mutate the owned slot vs. allocate a fresh one).
    fn champ_assoc(
        &mut self,
        id: MapId,
        key: Value,
        val: Value,
        hash: u64,
        depth: u32,
        watermark: Option<usize>,
    ) -> MapId {
        let owned = Self::is_owned(id, watermark);
        // Snapshot the node fields we need — releases the immutable borrow
        // on `self` before we go allocating new slots.
        let node = self.map_node(id);
        let is_collision = node.is_collision;
        let data_map = node.data_map;
        let node_map = node.node_map;

        if is_collision {
            // At max depth — all entries share the full hash. Linear scan
            // by `equal`.
            let pos = self
                .map_node(id)
                .data
                .iter()
                .position(|(k, _)| self.equal(*k, key));
            match pos {
                Some(i) => {
                    if owned {
                        self.local.maps[id.index()].data[i].1 = val;
                        return id;
                    }
                    let mut new_data = self.map_node(id).data.clone();
                    let size = self.map_node(id).size;
                    new_data[i].1 = val;
                    return self.alloc_map_node(MapNode {
                        size,
                        data_map: 0,
                        node_map: 0,
                        is_collision: true,
                        data: new_data,
                        children: SmallVec::new(),
                    });
                }
                None => {
                    if owned {
                        let n = &mut self.local.maps[id.index()];
                        n.data.push((key, val));
                        n.size += 1;
                        return id;
                    }
                    let node = self.map_node(id);
                    let mut new_data = node.data.clone();
                    let size = node.size + 1;
                    new_data.push((key, val));
                    return self.alloc_map_node(MapNode {
                        size,
                        data_map: 0,
                        node_map: 0,
                        is_collision: true,
                        data: new_data,
                        children: SmallVec::new(),
                    });
                }
            }
        }

        let slot = map_champ::slot_at(hash, depth);
        let bit = map_champ::slot_mask(slot);

        // Case 1: slot already holds an inline (k, v) entry.
        if data_map & bit != 0 {
            let i = map_champ::rank(data_map, slot);
            let (existing_k, existing_v) = self.map_node(id).data[i];
            if self.equal(existing_k, key) {
                // Overwrite. If the value is identical by `equal`, we could
                // return id unchanged — but assoc's contract is "returns a
                // fresh map", and callers can dedup themselves if they care.
                if owned {
                    self.local.maps[id.index()].data[i].1 = val;
                    return id;
                }
                let node = self.map_node(id);
                let mut new_data = node.data.clone();
                new_data[i].1 = val;
                let new_node = MapNode {
                    size: node.size,
                    data_map,
                    node_map,
                    is_collision: false,
                    data: new_data,
                    children: node.children.clone(),
                };
                return self.alloc_map_node(new_node);
            }
            // Different key hashed to same slot. Split: turn this inline
            // entry into a child sub-node holding both pairs. (The child is
            // freshly allocated, so it is auto-owned for the rest of the build.)
            let other_hash = self.hash_value(existing_k);
            let child_id = self.champ_split(
                existing_k,
                existing_v,
                other_hash,
                key,
                val,
                hash,
                depth + 1,
            );
            let new_data_map = data_map ^ bit;
            let new_node_map = node_map | bit;
            let child_pos = map_champ::rank(new_node_map, slot);
            if owned {
                let n = &mut self.local.maps[id.index()];
                n.data.remove(i);
                n.children.insert(child_pos, child_id);
                n.data_map = new_data_map;
                n.node_map = new_node_map;
                n.size += 1;
                return id;
            }
            let node = self.map_node(id); // re-borrow after the recursive alloc
            let mut new_data = node.data.clone();
            new_data.remove(i);
            let mut new_children = node.children.clone();
            new_children.insert(child_pos, child_id);
            let new_node = MapNode {
                size: node.size + 1,
                data_map: new_data_map,
                node_map: new_node_map,
                is_collision: false,
                data: new_data,
                children: new_children,
            };
            return self.alloc_map_node(new_node);
        }

        // Case 2: slot holds a child sub-node — recurse, then patch the
        // child handle.
        if node_map & bit != 0 {
            let j = map_champ::rank(node_map, slot);
            let old_child = self.map_node(id).children[j];
            let old_child_size = self.map_node(old_child).size;
            let new_child = self.champ_assoc(old_child, key, val, hash, depth + 1, watermark);
            let new_child_size = self.map_node(new_child).size;
            if owned {
                let n = &mut self.local.maps[id.index()];
                n.children[j] = new_child;
                n.size = n.size + new_child_size - old_child_size;
                return id;
            }
            let node = self.map_node(id);
            let mut new_children = node.children.clone();
            new_children[j] = new_child;
            let new_node = MapNode {
                size: node.size + new_child_size - old_child_size,
                data_map,
                node_map,
                is_collision: false,
                data: node.data.clone(),
                children: new_children,
            };
            return self.alloc_map_node(new_node);
        }

        // Case 3: empty slot — insert a fresh inline entry.
        let new_data_map = data_map | bit;
        let new_data_pos = map_champ::rank(new_data_map, slot);
        if owned {
            let n = &mut self.local.maps[id.index()];
            n.data.insert(new_data_pos, (key, val));
            n.data_map = new_data_map;
            n.size += 1;
            return id;
        }
        let node = self.map_node(id);
        let mut new_data = node.data.clone();
        new_data.insert(new_data_pos, (key, val));
        let new_node = MapNode {
            size: node.size + 1,
            data_map: new_data_map,
            node_map,
            is_collision: false,
            data: new_data,
            children: node.children.clone(),
        };
        self.alloc_map_node(new_node)
    }

    /// Build a sub-node holding two entries with different keys but
    /// possibly the same slot at `depth`. Recursively descends until
    /// the two keys' hash slices diverge (or until [`MAX_DEPTH`], where
    /// it spawns a collision leaf). Used by `champ_assoc`'s split case.
    //
    // 8 args: two (k, v, h) triples + depth + &mut self. Bundling the
    // triples into a struct adds noise for an internal-only helper called
    // from one site.
    #[allow(clippy::too_many_arguments)]
    fn champ_split(
        &mut self,
        k1: Value,
        v1: Value,
        h1: u64,
        k2: Value,
        v2: Value,
        h2: u64,
        depth: u32,
    ) -> MapId {
        if depth >= MAX_DEPTH {
            // Hash exhausted — both keys hash identically. Collision leaf.
            let mut data = SmallVec::<[(Value, Value); 4]>::new();
            data.push((k1, v1));
            data.push((k2, v2));
            return self.alloc_map_node(MapNode {
                size: 2,
                data_map: 0,
                node_map: 0,
                is_collision: true,
                data,
                children: SmallVec::new(),
            });
        }
        let s1 = map_champ::slot_at(h1, depth);
        let s2 = map_champ::slot_at(h2, depth);
        if s1 == s2 {
            // Still colliding at this level — recurse.
            let child = self.champ_split(k1, v1, h1, k2, v2, h2, depth + 1);
            let bit = map_champ::slot_mask(s1);
            let mut children = SmallVec::<[MapId; 4]>::new();
            children.push(child);
            return self.alloc_map_node(MapNode {
                size: 2,
                data_map: 0,
                node_map: bit,
                is_collision: false,
                data: SmallVec::new(),
                children,
            });
        }
        // Diverged: two inline entries in the new node, ordered by slot.
        let (lo_slot, lo_kv, hi_slot, hi_kv) = if s1 < s2 {
            (s1, (k1, v1), s2, (k2, v2))
        } else {
            (s2, (k2, v2), s1, (k1, v1))
        };
        let data_map = map_champ::slot_mask(lo_slot) | map_champ::slot_mask(hi_slot);
        let mut data = SmallVec::<[(Value, Value); 4]>::new();
        data.push(lo_kv);
        data.push(hi_kv);
        self.alloc_map_node(MapNode {
            size: 2,
            data_map,
            node_map: 0,
            is_collision: false,
            data,
            children: SmallVec::new(),
        })
    }

    /// A fresh map with `key` removed; a clone of the same shape if
    /// `key` was absent. Path-copies the affected branch; collapses
    /// singleton sub-trees into the parent's inline data (the CHAMP
    /// canonicalisation rule that keeps the tree shallow).
    pub fn map_dissoc(&mut self, id: MapId, key: Value) -> Value {
        let hash = self.hash_value(key);
        let new_root = self.champ_dissoc(id, key, hash, 0);
        Value::map(new_root)
    }

    fn champ_dissoc(&mut self, id: MapId, key: Value, hash: u64, depth: u32) -> MapId {
        let node = self.map_node(id);
        let is_collision = node.is_collision;

        if is_collision {
            let pos = node.data.iter().position(|(k, _)| self.equal(*k, key));
            let Some(i) = pos else {
                return self.clone_map_node(id);
            };
            let mut new_data = node.data.clone();
            new_data.remove(i);
            return self.alloc_map_node(MapNode {
                size: node.size - 1,
                data_map: 0,
                node_map: 0,
                is_collision: true,
                data: new_data,
                children: SmallVec::new(),
            });
        }

        let slot = map_champ::slot_at(hash, depth);
        let bit = map_champ::slot_mask(slot);
        let data_map = node.data_map;
        let node_map = node.node_map;

        // Case 1: inline entry at this slot.
        if data_map & bit != 0 {
            let i = map_champ::rank(data_map, slot);
            if !self.equal(node.data[i].0, key) {
                return self.clone_map_node(id); // key absent
            }
            let new_data_map = data_map ^ bit;
            let mut new_data = node.data.clone();
            new_data.remove(i);
            return self.alloc_map_node(MapNode {
                size: node.size - 1,
                data_map: new_data_map,
                node_map,
                is_collision: false,
                data: new_data,
                children: node.children.clone(),
            });
        }

        // Case 2: child sub-node at this slot — recurse and patch.
        if node_map & bit != 0 {
            let j = map_champ::rank(node_map, slot);
            let old_child = node.children[j];
            let old_child_size = self.map_node(old_child).size;
            let new_child = self.champ_dissoc(old_child, key, hash, depth + 1);
            let new_child_node = self.map_node(new_child);
            let new_child_size = new_child_node.size;
            if new_child_size == old_child_size {
                // No change (key was absent below).
                return self.clone_map_node(id);
            }
            // Promote: if the child shrunk to a singleton (one entry, no
            // children — branch *or* collision leaf), inline it here.
            // Collision leaves are legitimate singletons: the surviving
            // entry's hash still routes through this slot at this depth,
            // so inlining is safe and keeps the trie shallow.
            if new_child_node.is_singleton() {
                let (kk, vv) = new_child_node.data[0];
                let node = self.map_node(id);
                let new_node_map = node_map ^ bit;
                let new_data_map = data_map | bit;
                let mut new_children = node.children.clone();
                new_children.remove(j);
                let new_data_pos = map_champ::rank(new_data_map, slot);
                let mut new_data = node.data.clone();
                new_data.insert(new_data_pos, (kk, vv));
                return self.alloc_map_node(MapNode {
                    size: node.size - 1,
                    data_map: new_data_map,
                    node_map: new_node_map,
                    is_collision: false,
                    data: new_data,
                    children: new_children,
                });
            }
            // If the child is now empty entirely, drop the reference.
            if new_child_node.is_empty() {
                let node = self.map_node(id);
                let new_node_map = node_map ^ bit;
                let mut new_children = node.children.clone();
                new_children.remove(j);
                return self.alloc_map_node(MapNode {
                    size: node.size - 1,
                    data_map,
                    node_map: new_node_map,
                    is_collision: false,
                    data: node.data.clone(),
                    children: new_children,
                });
            }
            // Otherwise just swap the child handle.
            let node = self.map_node(id);
            let mut new_children = node.children.clone();
            new_children[j] = new_child;
            return self.alloc_map_node(MapNode {
                size: node.size - old_child_size + new_child_size,
                data_map,
                node_map,
                is_collision: false,
                data: node.data.clone(),
                children: new_children,
            });
        }

        // Case 3: empty slot — key absent.
        self.clone_map_node(id)
    }

    /// Build a canonical map from raw `(key, value)` pairs, applying
    /// last-wins de-dup by structural equality. Used by the `{ }` literal
    /// reader path and `(hash-map …)`. Folds `assoc` over a fresh empty
    /// root — O(N log N) overall, in line with CHAMP's per-op cost.
    pub fn map_from_pairs(&mut self, pairs: Vec<(Value, Value)>) -> Value {
        self.map_from_pair_iter(pairs)
    }

    /// [`map_from_pairs`](Self::map_from_pairs) over any source of pairs — for a caller
    /// (a literal's staged operands, an inline buffer) that would otherwise build a
    /// throwaway `Vec` only to hand it over.
    pub fn map_from_pair_iter(&mut self, pairs: impl IntoIterator<Item = (Value, Value)>) -> Value {
        // GC-quiet in-place build: the fresh root is allocated at `watermark`, so
        // it and every node below it is build-owned and rewritten in place — no
        // per-`assoc` path-copy. This is purely an implementation detail of
        // *constructing* a fresh immutable map (no `Value` is ever mutable, and GC
        // can't fire mid-builtin); the result is the byte-identical canonical CHAMP
        // shape a copy-on-write fold would yield.
        let watermark = Some(self.local.maps.len());
        let mut current = match self.alloc_empty_map().unpack() {
            ValueRef::Map(id) => id,
            _ => unreachable!("alloc_empty_map returns Value::Map"),
        };
        for (k, v) in pairs {
            let hash = self.hash_value(k);
            current = self.champ_assoc(current, k, v, hash, 0, watermark);
        }
        Value::map(current)
    }

    /// Pour `pairs` into the existing map `into` via a transient build. The
    /// input `into` is *not* build-owned (it was allocated before the watermark),
    /// so the first `assoc` path-copies its touched nodes once; every node
    /// allocated thereafter is owned and mutated in place. Backs `(into m …)` /
    /// `zipmap` / `select-keys` in the prelude. The result equals the
    /// copy-on-write `(reduce assoc into pairs)`.
    pub fn map_from_pairs_into(&mut self, into: MapId, pairs: Vec<(Value, Value)>) -> Value {
        let watermark = Some(self.local.maps.len());
        let mut current = into;
        for (k, v) in pairs {
            let hash = self.hash_value(k);
            current = self.champ_assoc(current, k, v, hash, 0, watermark);
        }
        Value::map(current)
    }

    /// Build a **set** (`Value::Set`) from `elems`: a CHAMP of `elem → true`,
    /// deduped by structural equality (the trie collapses duplicate keys), wrapped
    /// as a set. Same GC-quiet in-place build as `map_from_pairs`; the result is a
    /// fresh immutable value. Backs the `#{…}` reader literal, `set` construction,
    /// and `from_message` reconstruction.
    pub fn set_from_elems(&mut self, elems: Vec<Value>) -> Value {
        self.set_from_elem_iter(elems)
    }

    /// [`set_from_elems`](Self::set_from_elems) over any source of elements (`%set`'s
    /// argument slice, without copying it into a `Vec` first).
    pub fn set_from_elem_iter(&mut self, elems: impl IntoIterator<Item = Value>) -> Value {
        let watermark = Some(self.local.maps.len());
        let mut current = match self.alloc_empty_map().unpack() {
            ValueRef::Map(id) => id,
            _ => unreachable!("alloc_empty_map returns Value::Map"),
        };
        for e in elems {
            let hash = self.hash_value(e);
            current = self.champ_assoc(current, e, Value::Bool(true), hash, 0, watermark);
        }
        Value::set(current)
    }

    /// The elements of a set, in the CHAMP's deterministic-per-shape order (the
    /// keys of the backing trie — the values are all `true` and dropped).
    pub fn set_elems(&self, id: MapId) -> Vec<Value> {
        let mut out = Vec::with_capacity(self.map_size(id));
        self.fold_entries(id, &mut |k, _v| out.push(k));
        out
    }

    /// All entries in the map, walked depth-first through the trie.
    /// Order is deterministic per shape (slot-index ascending at each
    /// level, then collision-leaf order) but is **not** insertion order
    /// — ADR-040's one contract change vs ADR-030. Callers that need an
    /// ordered set should sort the result.
    pub fn map_entries(&self, id: MapId) -> Vec<(Value, Value)> {
        let mut out = Vec::with_capacity(self.map_size(id));
        self.collect_entries_into(id, &mut out);
        out
    }

    /// [`map_entries`](Self::map_entries) sorted by key, in the order `sort` gives: how a map,
    /// a set and a record are written out (ADR-1016). Keys that order the same and are not
    /// equal (`1` and `1.0`, two functions) keep the trie's order between them.
    pub fn map_entries_in_key_order(&self, id: MapId) -> Vec<(Value, Value)> {
        let mut entries = self.map_entries(id);
        entries.sort_by(|(one, _), (other, _)| self.value_cmp(*one, *other));
        entries
    }

    fn collect_entries_into(&self, id: MapId, out: &mut Vec<(Value, Value)>) {
        let node = self.map_node(id);
        for &kv in &node.data {
            out.push(kv);
        }
        if !node.is_collision {
            // children are in slot-ascending order — that's our traversal.
            for &child in &node.children {
                self.collect_entries_into(child, out);
            }
        }
    }

    /// Walk every entry in the map, calling `f(k, v)` on each. Borrow-friendly
    /// alternative to `map_entries` when the caller doesn't need a Vec — used by
    /// `hash_value_into` where allocating per call would be wasteful.
    pub fn fold_entries(&self, id: MapId, f: &mut dyn FnMut(Value, Value)) {
        let node = self.map_node(id);
        for &(k, v) in &node.data {
            f(k, v);
        }
        if !node.is_collision {
            for &child in &node.children {
                self.fold_entries(child, f);
            }
        }
    }

    /// [`fold_entries`](Self::fold_entries) that can stop: the walk ends at the first
    /// `Err`, which it returns. Same order as `map_entries`, read straight off the trie —
    /// for a caller that would otherwise copy every entry into a `Vec` only to walk it
    /// with `?` (the message copier, under the L1 mailbox lock).
    pub fn try_fold_entries<E, F>(&self, id: MapId, f: &mut F) -> Result<(), E>
    where
        F: FnMut(Value, Value) -> Result<(), E>,
    {
        let node = self.map_node(id);
        for &(k, v) in &node.data {
            f(k, v)?;
        }
        if !node.is_collision {
            for &child in &node.children {
                self.try_fold_entries(child, f)?;
            }
        }
        Ok(())
    }

    /// The map's **first** entry in the same traversal order `map_entries` uses,
    /// or `None` when empty. O(depth), allocating nothing — `(first m)` must not
    /// copy every entry out just to take the head (which is what calling
    /// `map_entries().next()` would do, making a hand-written `first`/`rest` walk
    /// over a map O(n²)).
    pub fn map_first_entry(&self, id: MapId) -> Option<(Value, Value)> {
        let node = self.map_node(id);
        if let Some(&kv) = node.data.first() {
            return Some(kv);
        }
        if !node.is_collision {
            for &child in &node.children {
                if let Some(kv) = self.map_first_entry(child) {
                    return Some(kv);
                }
            }
        }
        None
    }

    /// Number of entries in the map. O(1) — every node tracks the size
    /// of its own subtree, so the root's `size` is the answer.
    pub fn map_size(&self, id: MapId) -> usize {
        self.map_node(id).size as usize
    }

    /// Allocate a new map node — the path-copy primitive every assoc /
    /// dissoc step ends with. Returns the `MapId` (not a `Value`) so
    /// internal callers can stitch children together before wrapping the
    /// root in `Value::Map`.
    fn alloc_map_node(&mut self, node: MapNode) -> MapId {
        let idx = alloc_slot!(self, maps, node);
        MapId::local_gen(idx, self.local_epoch)
    }

    /// A fresh root `MapNode` slot holding the same shape as `id`. The
    /// child handles are reused (structural sharing extends one level
    /// out from the root), so this is `O(branching)`, not deep. Used by
    /// `dissoc` when the key was absent — the surface contract is
    /// "every op returns a fresh map handle", and an unconditional
    /// root clone keeps that honest without touching the unchanged
    /// subtree.
    fn clone_map_node(&mut self, id: MapId) -> MapId {
        let node = self.map_node(id);
        let cloned = MapNode {
            size: node.size,
            data_map: node.data_map,
            node_map: node.node_map,
            is_collision: node.is_collision,
            data: node.data.clone(),
            children: node.children.clone(),
        };
        self.alloc_map_node(cloned)
    }

    /// The single chokepoint for materialising a `Value::Str` into LOCAL. Routes
    /// by size: strings of [`SHARED_BLOB_THRESHOLD`] bytes or more allocate an
    /// `Arc<SharedBlob>` so a later cross-process send can ship a handle
    /// instead of copying the bytes; smaller strings stay inline because
    /// atomic-refcount traffic dominates the per-byte memcpy at small sizes.
    /// Every `String -> Value::Str` path must come through here — don't add a
    /// second allocator that bypasses the threshold.
    /// Build a **failure** value (see [`crate::core::value::Value::Failure`]) carrying
    /// `:message`. The one place a failure is constructed in the kernel, so its shape
    /// stays in one spot: a CHAMP map re-wrapped as its own kind.
    pub fn alloc_failure(&mut self, message: &str) -> Value {
        let key = Value::Keyword(crate::core::value::intern("message"));
        let msg = self.alloc_string(message);
        match self.map_from_pairs(vec![(key, msg)]) {
            Value::Map(id) => Value::failure(id),
            other => other,
        }
    }

    /// The `:message` a failure carries, as a Rust `String` — `None` for anything
    /// that is not a failure. The host-side twin of the `%failure-message` primitive.
    pub fn failure_message(&self, v: Value) -> Option<String> {
        let Value::Failure(id) = v else {
            return None;
        };
        let key = Value::Keyword(crate::core::value::intern("message"));
        match self.map_get(id, key) {
            Some(Value::Str(s)) => Some(self.string(s).to_string()),
            _ => None,
        }
    }

    /// Allocate a string by copying `s`. A builtin that has just built a fresh `String`
    /// should hand it over with [`alloc_string_owned`](Self::alloc_string_owned) instead:
    /// this copies it again (twice over the shared threshold — once here, once into the
    /// blob) and recounts its chars.
    pub fn alloc_string(&mut self, s: &str) -> Value {
        let entry = if s.len() >= SHARED_BLOB_THRESHOLD {
            LocalString::shared(SharedBlob::from_text(s))
        } else {
            LocalString::inline(s.to_string())
        };
        self.alloc_string_entry(entry)
    }

    /// Allocate a string that takes ownership of `s` — its buffer becomes the slab entry
    /// (or the shared blob, at [`SHARED_BLOB_THRESHOLD`] bytes and over) with no copy.
    pub fn alloc_string_owned(&mut self, s: String) -> Value {
        let entry = if s.len() >= SHARED_BLOB_THRESHOLD {
            LocalString::shared(SharedBlob::from_owned_text(s))
        } else {
            LocalString::inline(s)
        };
        self.alloc_string_entry(entry)
    }

    /// [`alloc_string_owned`](Self::alloc_string_owned) when the caller already knows `s`
    /// holds `chars` Unicode scalars — a slice cut by char range, a rope's `len_chars` —
    /// so the O(n) recount is skipped too. The count must be exact (debug builds check).
    pub fn alloc_string_counted(&mut self, s: String, chars: usize) -> Value {
        let entry = if s.len() >= SHARED_BLOB_THRESHOLD {
            LocalString::shared_counted(SharedBlob::from_owned_text(s), chars)
        } else {
            LocalString::inline_counted(s, chars)
        };
        self.alloc_string_entry(entry)
    }

    fn alloc_string_entry(&mut self, entry: LocalString) -> Value {
        self.note_fresh_buffer(entry.buffer_bytes());
        let idx = alloc_slot!(self, strings, entry);
        Value::str_(StrId::local_gen(idx, self.local_epoch))
    }

    /// Materialise a `Value::Rope` into LOCAL from an owned `ropey::Rope`
    /// (ADR-045). Bump-only like the other allocators; the rope's internal
    /// `Arc` nodes mean this stores one cheap handle, not a byte copy.
    pub fn alloc_rope(&mut self, r: ropey::Rope) -> Value {
        let idx = alloc_slot!(self, ropes, r);
        Value::rope(RopeId::local_gen(idx, self.local_epoch))
    }

    /// Resolve a rope handle to its `&ropey::Rope`. LOCAL slots are the common
    /// case; RUNTIME holds a rope `def`'d to a global (shared read-only across
    /// the runtime's processes). There is no PRELUDE rope (see `to_prelude`).
    pub fn rope(&self, id: RopeId) -> &ropey::Rope {
        match id.region() {
            LOCAL if id.is_old() => {
                local_gc_check!(old, self, id, "rope");
                &self.old().ropes[id.index()]
            }
            LOCAL => {
                local_gc_check!(nursery, self, id, "rope");
                &self.local.ropes[id.index()]
            }
            RUNTIME => self
                .code_gen_ref(id.code_gen())
                .ropes
                .get(id.index())
                .expect("runtime rope handle"),
            _ => unreachable!("Rope handles live only in LOCAL or RUNTIME"),
        }
    }

    /// The **single chokepoint** for turning a `num_bigint::BigInt` back into a
    /// Brood integer, enforcing the normalize invariant: if `n` fits in `i64`
    /// it returns `Value::Int` (demotion); otherwise it allocates a LOCAL
    /// `Value::BigInt`. Every arithmetic/bitwise path that computes in BigInt
    /// space funnels its result through here, so an `Int` and a `BigInt` are
    /// always numerically disjoint — which is what lets equality/hashing/
    /// comparison treat them as never-equal. Use this, never `alloc_bigint`,
    /// for the *result* of a computation.
    pub fn int_from_bigint(&mut self, n: num_bigint::BigInt) -> Value {
        use num_traits::ToPrimitive;
        match n.to_i64() {
            Some(i) => Value::int(i),
            None => self.alloc_bigint(n),
        }
    }

    /// Materialise a `Value::BigInt` into LOCAL from an owned `num_bigint::BigInt`
    /// (mirrors [`alloc_string`](Self::alloc_string)). **Does not normalize** —
    /// the caller must already know `n` is outside the i64 range (the reader for
    /// an over-range literal, or the demotion-checked [`int_from_bigint`]). A
    /// `debug_assert!` guards the invariant.
    pub fn alloc_bigint(&mut self, n: num_bigint::BigInt) -> Value {
        debug_assert!(
            {
                use num_traits::ToPrimitive;
                n.to_i64().is_none()
            },
            "alloc_bigint given an i64-range value (breaks the normalize invariant); \
             use int_from_bigint for computed results"
        );
        let idx = alloc_slot!(self, bigints, n);
        Value::bigint(BigIntId::local_gen(idx, self.local_epoch))
    }

    region_ref!(
        /// Resolve a bignum handle to its `&num_bigint::BigInt`. LOCAL is the common
        /// case; RUNTIME holds a bignum `def`'d to a global or baked into shared code;
        /// PRELUDE a bignum literal frozen into the prelude (none today, but the path
        /// mirrors `string`). Honours the GC epoch tripwire like every leaf.
        bigint,
        BigIntId,
        bigints,
        num_bigint::BigInt,
        "runtime bigint handle"
    );

    /// Materialise a `Value::Decimal` into LOCAL from an owned `bigdecimal::BigDecimal`
    /// (mirrors [`alloc_bigint`](Self::alloc_bigint)). Unlike a bignum there is no
    /// normalize-into-`Int` invariant — a decimal is stored as-is.
    pub fn alloc_decimal(&mut self, n: bigdecimal::BigDecimal) -> Value {
        let idx = alloc_slot!(self, decimals, n);
        Value::decimal(DecimalId::local_gen(idx, self.local_epoch))
    }

    region_ref!(
        /// Resolve a decimal handle to its `&bigdecimal::BigDecimal` (mirrors
        /// [`bigint`](Self::bigint)). Honours the GC epoch tripwire like every leaf.
        decimal,
        DecimalId,
        decimals,
        bigdecimal::BigDecimal,
        "runtime decimal handle"
    );

    /// Materialise an exact `Value::Ratio` from an owned `num_rational::BigRational`
    /// (mirrors [`alloc_decimal`](Self::alloc_decimal)). Enforces the normalize
    /// invariant: a `BigRational` is always reduced with a positive denominator, and
    /// a **denominator of 1 is an integer** — so it is demoted to `Int`/`BigInt`
    /// (via [`int_from_bigint`](Self::int_from_bigint)), and a `Value::Ratio` is
    /// therefore never integer-valued (so it never numerically equals an integer).
    pub fn alloc_ratio(&mut self, n: num_rational::BigRational) -> Value {
        use num_traits::One;
        if n.denom().is_one() {
            return self.int_from_bigint(n.numer().clone());
        }
        let idx = alloc_slot!(self, ratios, n);
        Value::ratio(RatioId::local_gen(idx, self.local_epoch))
    }

    region_ref!(
        /// Resolve a ratio handle to its `&num_rational::BigRational` (mirrors
        /// [`decimal`](Self::decimal)). Honours the GC epoch tripwire like every leaf.
        ratio,
        RatioId,
        ratios,
        num_rational::BigRational,
        "runtime ratio handle"
    );

    /// Read any *rationalisable* exact number (`Int`, `BigInt`, or `Ratio`) as an
    /// owned `num_rational::BigRational`, for the ratio arithmetic path. Returns
    /// `None` for a `Float` (inexact — the float-contagion path handles that), a
    /// `Decimal` (converted explicitly at the call site), or a non-number.
    pub fn as_bigrational(&self, v: Value) -> Option<num_rational::BigRational> {
        use num_rational::BigRational;
        match v.unpack() {
            ValueRef::Int(i) => Some(BigRational::from_integer(num_bigint::BigInt::from(i))),
            ValueRef::BigInt(id) => Some(BigRational::from_integer(self.bigint(id).clone())),
            ValueRef::Ratio(id) => Some(self.ratio(id).clone()),
            _ => None,
        }
    }

    /// Materialise a `Value::Bytes` into LOCAL from an `Arc<SharedBlob>` of raw bytes
    /// (mirrors [`alloc_bigint`](Self::alloc_bigint)). Byte-clean — the bytes
    /// are arbitrary, never assumed UTF-8.
    pub fn alloc_bytes(&mut self, blob: Arc<SharedBlob>) -> Value {
        // A blob only this handle holds is fresh; one already shared was counted where it
        // was made (and may be large and held by many heaps), so a re-wrap costs nothing.
        if Arc::strong_count(&blob) == 1 {
            self.note_fresh_buffer(blob.len());
        }
        let idx = alloc_slot!(self, bytes, blob);
        Value::bytes(BytesId::local_gen(idx, self.local_epoch))
    }

    region_ref!(
        /// Resolve a bytes handle to its `&Arc<SharedBlob>` (mirrors
        /// [`bigint`](Self::bigint)). Honours the GC epoch tripwire. The
        /// caller reads `.as_bytes()` — raw bytes, never decoded as UTF-8 text.
        bytes,
        BytesId,
        bytes,
        Arc<SharedBlob>,
        "runtime bytes handle"
    );

    /// Read any integer `Value` (`Int` or `BigInt`) as an owned
    /// `num_bigint::BigInt`, promoting an `Int`. The bridge the arithmetic
    /// primitives use to compute in a single (big) domain. Returns `None` for a
    /// non-integer value.
    pub fn as_bigint(&self, v: Value) -> Option<num_bigint::BigInt> {
        match v.unpack() {
            ValueRef::Int(i) => Some(num_bigint::BigInt::from(i)),
            ValueRef::BigInt(id) => Some(self.bigint(id).clone()),
            _ => None,
        }
    }

    /// The integer `v` (`Int`/`BigInt`) to compute with, a bignum lent and not copied —
    /// panics on anything else.
    pub(crate) fn bigint_ref(&self, v: Value) -> std::borrow::Cow<'_, num_bigint::BigInt> {
        match v.unpack() {
            ValueRef::BigInt(id) => std::borrow::Cow::Borrowed(self.bigint(id)),
            _ => std::borrow::Cow::Owned(self.bigint_of(v)),
        }
    }

    /// Like [`as_bigint`](Self::as_bigint) but for a context that already knows
    /// `v` is an integer (`Int`/`BigInt`) — panics otherwise. Used by
    /// `value_cmp`'s integer arms, which match-guard on integer-ness first.
    pub(crate) fn bigint_of(&self, v: Value) -> num_bigint::BigInt {
        self.as_bigint(v).expect("bigint_of on a non-integer value")
    }

    /// Read any *exact* number (`Int`, `BigInt`, or `Decimal`) as an owned
    /// `bigdecimal::BigDecimal`, for the decimal arithmetic path. Returns `None`
    /// for a `Float` (inexact — the float-contagion path handles that) or a
    /// non-number.
    pub fn as_bigdecimal(&self, v: Value) -> Option<bigdecimal::BigDecimal> {
        match v.unpack() {
            ValueRef::Int(i) => Some(bigdecimal::BigDecimal::from(i)),
            ValueRef::BigInt(id) => Some(bigdecimal::BigDecimal::from(self.bigint(id).clone())),
            ValueRef::Decimal(id) => Some(self.decimal(id).clone()),
            _ => None,
        }
    }

    /// Install a pre-existing TEXT `Arc<SharedBlob>` (one [`local_shared_blob`] handed
    /// out) as a new LOCAL string slot; a raw-bytes blob panics in `LocalString::shared`.
    /// Used by the receive path ([`crate::process::message::from_message`]):
    /// the sender already bumped the refcount via `Arc::clone` for the
    /// `Message`, so installing it here is just slot bookkeeping — no copy.
    pub(crate) fn alloc_string_from_shared(&mut self, blob: Arc<SharedBlob>) -> Value {
        let idx = alloc_slot!(self, strings, LocalString::shared(blob));
        Value::str_(StrId::local_gen(idx, self.local_epoch))
    }

    /// A LOCAL string slot, routed to the nursery or old generation by the
    /// handle's age bit. Caller must have checked `id.region() == LOCAL`. Not
    /// debug-gated — the production `local_shared_blob` path uses it too.
    fn string_slot(&self, id: StrId) -> &LocalString {
        if id.is_old() {
            &self.old().strings[id.index()]
        } else {
            &self.local.strings[id.index()]
        }
    }

    /// Debug-only: the underlying `SharedBlob` address for a LOCAL Shared
    /// string, used by the `%blob-ptr` primitive for identity assertions in
    /// cross-process tests. `None` for an inline string or a non-LOCAL handle.
    /// Does **not** clone the `Arc`, so the read leaves the refcount
    /// untouched. Honours the GC epoch tripwire — a use-after-GC trips an
    /// assertion at the call site, the same as every other LOCAL accessor.
    #[cfg(debug_assertions)]
    pub(crate) fn local_shared_blob_ptr(&self, id: StrId) -> Option<*const SharedBlob> {
        if id.region() != LOCAL {
            return None;
        }
        self.check_epoch_aged(
            id.is_old(),
            id.generation(),
            id.index(),
            "local_shared_blob_ptr",
            id.0,
        );
        match &self.string_slot(id).data {
            StrData::Shared(arc) => Some(Arc::as_ptr(arc)),
            StrData::Inline(_) => None,
        }
    }

    /// Debug-only: the current `Arc::strong_count` for a LOCAL Shared string.
    /// Used by `%blob-strong-count` for leak-check assertions; like
    /// [`Self::local_shared_blob_ptr`] this does not bump the count, so the
    /// reading caller doesn't itself perturb the value it's checking.
    /// Honours the GC epoch tripwire.
    #[cfg(debug_assertions)]
    pub(crate) fn local_shared_blob_strong_count(&self, id: StrId) -> Option<usize> {
        if id.region() != LOCAL {
            return None;
        }
        self.check_epoch_aged(
            id.is_old(),
            id.generation(),
            id.index(),
            "local_shared_blob_strong_count",
            id.0,
        );
        match &self.string_slot(id).data {
            StrData::Shared(arc) => Some(Arc::strong_count(arc)),
            StrData::Inline(_) => None,
        }
    }

    /// If `id` is a LOCAL `Shared` string, return a cloned `Arc<SharedBlob>`
    /// (atomic incr, no byte copy). Otherwise return `None` so the caller
    /// falls back to the byte-copying [`Self::string`] path. Used by
    /// [`crate::process::message::to_message`] to ship big strings between
    /// processes without copying.
    pub(crate) fn local_shared_blob(&self, id: StrId) -> Option<Arc<SharedBlob>> {
        if id.region() != LOCAL {
            return None;
        }
        #[cfg(debug_assertions)]
        self.check_epoch_aged(
            id.is_old(),
            id.generation(),
            id.index(),
            "local_shared_blob",
            id.0,
        );
        match &self.string_slot(id).data {
            StrData::Shared(arc) => Some(Arc::clone(arc)),
            StrData::Inline(_) => None,
        }
    }

    pub fn alloc_closure(&mut self, mut c: Closure) -> ClosureId {
        // Precompute each arm's thin-wrapper redirect once, here at the single
        // closure-construction choke point — every LOCAL closure (`fn`/`defn`,
        // and a message-rebuilt one) flows through here. promote/freeze copy the
        // result verbatim, so it never has to be re-derived per call (see
        // `eval::passthrough_arm` and `ClosureArm::passthrough`).
        // Unique arms (the case here — a freshly-built or message-rebuilt closure):
        // fill each arm's pass-through in place. A *shared* arms (from the template
        // cache) already had its pass-through computed once at parse time, so there is
        // nothing to do — and `get_mut` correctly declines to mutate the shared alloc.
        if let Some(arms) = Arc::get_mut(&mut c.arms) {
            for arm in arms.iter_mut() {
                if arm.passthrough.is_none() {
                    arm.passthrough = self.compute_passthrough(arm);
                }
            }
        }
        let idx = alloc_slot!(self, closures, c);
        ClosureId::local_gen(idx, self.local_epoch)
    }

    /// Like [`alloc_closure`](Self::alloc_closure) but for a closure whose arms already
    /// carry their computed [`Passthrough`] — as a [`ClosureTemplate`]-built one does —
    /// so it skips the per-creation pass-through re-analysis (a RUNTIME-body walk). The
    /// hot closure-creation path (`make_closure_cached`).
    pub fn alloc_closure_pre(&mut self, c: Closure) -> ClosureId {
        let idx = alloc_slot!(self, closures, c);
        ClosureId::local_gen(idx, self.local_epoch)
    }

    /// Analyse whether `arm` is a pure pass-through wrapper — a single body form
    /// `(head p_i p_j …)` with no `&optional`/`&` rest, `head` an ordinary
    /// function reference (not a special form, not one of the arm's own params),
    /// and every argument one of the arm's parameters used directly. Returns the
    /// forwarding `(head, map)` if so. A pure function of the immutable arm, run
    /// once at allocation; mirrors the predicate `eval::passthrough_arm` used to
    /// recompute on every call. (A *self-recursive* redirect — `head` resolving back
    /// to this closure, as in `(defn hog () (hog))` — is detected and broken at the
    /// redirect site, since the closure's own global name isn't known here; see the
    /// redirect loops in `eval::eval` and `compile::dispatch`.)
    pub(crate) fn compute_passthrough(&self, arm: &ClosureArm) -> Option<Passthrough> {
        if !arm.optionals.is_empty() || arm.rest.is_some() || arm.body.len() != 1 {
            return None;
        }
        let (head, mut rest) = match arm.body[0].unpack() {
            ValueRef::Pair(p) => self.pair(p),
            _ => return None,
        };
        let head_sym = match head.unpack() {
            ValueRef::Sym(s) => s,
            _ => return None,
        };
        if crate::eval::is_special_form(head_sym) || arm.params.contains(&head_sym) {
            return None;
        }
        // A wrapper over `proc/interruptible` is entered, not elided (ADR-494): its body's
        // call is what the VM runs as a region, so a `receive` in the window parks. Elided,
        // the redirect would call the builtin, and the receive would block the worker.
        static INTERRUPTIBLE: std::sync::LazyLock<Symbol> =
            std::sync::LazyLock::new(|| crate::core::value::intern("proc/interruptible"));
        if head_sym == *INTERRUPTIBLE {
            return None;
        }
        let mut map: SmallVec<[usize; 4]> = SmallVec::new();
        loop {
            match rest.unpack() {
                ValueRef::Nil => break,
                ValueRef::Pair(p) => {
                    let (a, next) = self.pair(p);
                    let asym = match a.unpack() {
                        ValueRef::Sym(s) => s,
                        _ => return None, // a literal / nested call — not a pure forward
                    };
                    map.push(arm.params.iter().position(|&p| p == asym)?);
                    rest = next;
                }
                _ => return None, // improper arg list
            }
        }
        Some(Passthrough { head, map })
    }

    pub fn alloc_native(&mut self, f: NativeFn) -> Value {
        // Natives are only allocated during the prelude build (then frozen into
        // PRELUDE); the LOCAL natives slab stays empty at runtime and is never
        // collected.
        let idx = alloc_slot!(self, natives, f);
        Value::native(NativeId::local_gen(idx, self.local_epoch))
    }

    /// Build a proper list from a vector of items.
    pub fn list(&mut self, items: Vec<Value>) -> Value {
        self.list_with_tail(items, Value::nil())
    }

    /// Build a list of `items` ending in `tail`. A `Nil` tail gives a proper
    /// list; any other tail gives an improper (dotted) list, e.g. `(1 2 . 3)`.
    pub fn list_with_tail(&mut self, items: Vec<Value>, tail: Value) -> Value {
        let mut acc = tail;
        for item in items.into_iter().rev() {
            acc = self.alloc_pair(item, acc);
        }
        acc
    }

    /// Build a proper list from a slice — no intermediate `Vec`. For the hot path
    /// where the items already live in a buffer, notably a `& rest` parameter's
    /// trailing args (every variadic call, which includes all the arithmetic and
    /// comparison operators).
    pub fn list_from_slice(&mut self, items: &[Value]) -> Value {
        let mut acc = Value::nil();
        for &item in items.iter().rev() {
            acc = self.alloc_pair(item, acc);
        }
        acc
    }
}
