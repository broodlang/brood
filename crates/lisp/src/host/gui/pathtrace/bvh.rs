//! A bounding volume hierarchy over any primitives that have boxes (ADR-886): built top-down by
//! the surface area heuristic over binned centroids (Wald, "On fast Construction of SAH-based
//! Bounding Volume Hierarchies", 2007), stored flat in depth-first order with the second child's
//! index in each interior node (pbrt's `LinearBVHNode`), so it can be handed to a GPU or a
//! wavefront tracer as two arrays as it is.
//!
//! It knows nothing of what its primitives are: a query takes a closure that intersects the
//! primitive of a given index, and the hierarchy only decides which to ask.

use super::vector::Vector;

/// An axis-aligned box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub low: Vector,
    pub high: Vector,
}

impl Bounds {
    pub const EMPTY: Bounds = Bounds {
        low: Vector::splat(f32::INFINITY),
        high: Vector::splat(f32::NEG_INFINITY),
    };

    pub fn of_point(point: Vector) -> Bounds {
        Bounds {
            low: point,
            high: point,
        }
    }

    pub fn grow(self, point: Vector) -> Bounds {
        Bounds {
            low: self.low.min(point),
            high: self.high.max(point),
        }
    }

    pub fn union(self, other: Bounds) -> Bounds {
        Bounds {
            low: self.low.min(other.low),
            high: self.high.max(other.high),
        }
    }

    /// Grown by `margin` every way.
    pub fn padded(self, margin: f32) -> Bounds {
        Bounds {
            low: self.low - Vector::splat(margin),
            high: self.high + Vector::splat(margin),
        }
    }

    pub fn centre(self) -> Vector {
        (self.low + self.high) * 0.5
    }

    pub fn is_empty(self) -> bool {
        self.low.x > self.high.x || self.low.y > self.high.y || self.low.z > self.high.z
    }

    /// Half its surface area (the heuristic only compares areas).
    pub fn half_area(self) -> f32 {
        if self.is_empty() {
            return 0.0;
        }
        let extent = self.high - self.low;
        extent.x * extent.y + extent.y * extent.z + extent.z * extent.x
    }

    /// The ray's parameters entering and leaving the box, if it meets it within `[0, far]`.
    #[inline]
    pub fn slab(&self, origin: Vector, inverse_direction: Vector, far: f32) -> Option<f32> {
        let mut near = 0.0f32;
        let mut far = far;
        for axis in 0..3 {
            let first = (self.low[axis] - origin[axis]) * inverse_direction[axis];
            let second = (self.high[axis] - origin[axis]) * inverse_direction[axis];
            let (entering, leaving) = if first <= second {
                (first, second)
            } else {
                (second, first)
            };
            // (NaN, from 0 × ∞ on a slab's plane, keeps the old bound)
            if entering > near {
                near = entering;
            }
            if leaving < far {
                far = leaving;
            }
        }
        // (a little slack, so a flat box a ray grazes is not missed by rounding)
        (near <= far * 1.000_000_4).then_some(near)
    }
}

/// One node: an interior node's second child is at `offset` (its first follows it); a leaf's
/// primitives are `order[offset .. offset + count]`.
#[derive(Clone, Copy, Debug)]
pub struct Node {
    pub bounds: Bounds,
    pub offset: u32,
    /// The leaf's primitive count; 0 for an interior node.
    pub count: u16,
    /// An interior node's split axis, which decides the order its children are visited in.
    pub axis: u8,
}

/// The hierarchy: its nodes, the root first, and the primitives' indices in leaf order.
#[derive(Clone, Debug, Default)]
pub struct Bvh {
    pub nodes: Vec<Node>,
    pub order: Vec<u32>,
}

/// The bins a split is chosen over, along the longest axis of the centroids' box.
const BINS: usize = 16;
/// The most primitives a leaf holds.
const LEAF_MOST: usize = 4;
/// The heuristic's cost of a traversal step, against one primitive intersection's 1.
const TRAVERSAL_COST: f32 = 0.5;

struct Building<'b> {
    bounds: &'b [Bounds],
    centres: Vec<Vector>,
    nodes: Vec<Node>,
}

impl Bvh {
    /// The hierarchy over primitives whose boxes are `bounds` (an empty box is left out).
    pub fn build(bounds: &[Bounds]) -> Bvh {
        let mut order: Vec<u32> = (0..bounds.len() as u32)
            .filter(|index| !bounds[*index as usize].is_empty())
            .collect();
        if order.is_empty() {
            return Bvh::default();
        }
        let mut building = Building {
            bounds,
            centres: bounds.iter().map(|each| each.centre()).collect(),
            nodes: Vec::with_capacity(2 * order.len() / LEAF_MOST + 1),
        };
        let length = order.len();
        building.split(&mut order, 0, length);
        Bvh {
            nodes: building.nodes,
            order,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// The nearest primitive the ray `origin + t·direction` meets for `t` in `(0, far)`:
    /// `intersect(index, far)` answers the parameter at which primitive `index` is met nearer
    /// than `far`, or none. Answers the nearest parameter and its primitive.
    pub fn closest(
        &self,
        origin: Vector,
        direction: Vector,
        far: f32,
        mut intersect: impl FnMut(u32, f32) -> Option<f32>,
    ) -> Option<(f32, u32)> {
        let mut nearest: Option<(f32, u32)> = None;
        let mut far = far;
        self.walk(origin, direction, &mut far, |index, far| {
            if let Some(parameter) = intersect(index, *far) {
                *far = parameter;
                nearest = Some((parameter, index));
            }
            false
        });
        nearest
    }

    /// Whether the ray meets any primitive for which `intersect(index, far)` says it does.
    pub fn any(
        &self,
        origin: Vector,
        direction: Vector,
        far: f32,
        mut intersect: impl FnMut(u32, f32) -> bool,
    ) -> bool {
        let mut far = far;
        let mut found = false;
        self.walk(origin, direction, &mut far, |index, far| {
            found = intersect(index, *far);
            found
        });
        found
    }

    /// Every primitive whose box the ray meets within `far`, handed to `visit` (which records
    /// what it hits; the probes a skin's scattering casts, `subsurface.rs`).
    pub fn each(&self, origin: Vector, direction: Vector, far: f32, mut visit: impl FnMut(u32)) {
        let mut far = far;
        self.walk(origin, direction, &mut far, |index, _| {
            visit(index);
            false
        });
    }

    /// The traversal: front child first by the ray's sign on the node's axis; `leaf` is handed
    /// each primitive of each leaf met and the current far bound, which it may shorten, and
    /// stops the walk by answering true.
    fn walk(
        &self,
        origin: Vector,
        direction: Vector,
        far: &mut f32,
        mut leaf: impl FnMut(u32, &mut f32) -> bool,
    ) {
        if self.nodes.is_empty() {
            return;
        }
        let inverse = direction.map(|component| 1.0 / component);
        let negative = [inverse.x < 0.0, inverse.y < 0.0, inverse.z < 0.0];
        let mut stack = [0u32; 128];
        let mut depth = 0usize;
        let mut current = 0u32;
        loop {
            let node = &self.nodes[current as usize];
            if node.bounds.slab(origin, inverse, *far).is_some() {
                if node.count > 0 {
                    let start = node.offset as usize;
                    for &index in &self.order[start..start + node.count as usize] {
                        if leaf(index, far) {
                            return;
                        }
                    }
                } else {
                    let (first, second) = (current + 1, node.offset);
                    let (near, distant) = if negative[node.axis as usize] {
                        (second, first)
                    } else {
                        (first, second)
                    };
                    if depth < stack.len() {
                        stack[depth] = distant;
                        depth += 1;
                    }
                    current = near;
                    continue;
                }
            }
            if depth == 0 {
                return;
            }
            depth -= 1;
            current = stack[depth];
        }
    }
}

impl Building<'_> {
    /// Build the node over `order[start..end]`, answering its index.
    fn split(&mut self, order: &mut [u32], start: usize, end: usize) -> u32 {
        let index = self.nodes.len() as u32;
        let slice = &order[start..end];
        let bounds = slice.iter().fold(Bounds::EMPTY, |all, each| {
            all.union(self.bounds[*each as usize])
        });
        self.nodes.push(Node {
            bounds,
            offset: start as u32,
            count: 0,
            axis: 0,
        });
        let count = end - start;
        let leaf = |nodes: &mut Vec<Node>| {
            nodes[index as usize].count = count as u16;
            index
        };
        if count <= LEAF_MOST {
            return leaf(&mut self.nodes);
        }
        let centres = slice.iter().fold(Bounds::EMPTY, |all, each| {
            all.grow(self.centres[*each as usize])
        });
        let extent = centres.high - centres.low;
        let axis = if extent.x >= extent.y && extent.x >= extent.z {
            0
        } else if extent.y >= extent.z {
            1
        } else {
            2
        };
        let middle = if extent[axis] <= 0.0 {
            // (every centre on one point: halve the list; nothing better can be had)
            start + count / 2
        } else {
            match self.binned_split(order, start, end, axis, centres, bounds) {
                Some(middle) => middle,
                None if count <= u16::MAX as usize => return leaf(&mut self.nodes),
                None => start + count / 2,
            }
        };
        self.nodes[index as usize].axis = axis as u8;
        self.split(order, start, middle);
        let second = self.split(order, middle, end);
        self.nodes[index as usize].offset = second;
        index
    }

    /// The best split of `order[start..end]` along `axis` by the heuristic, partitioning the
    /// slice there; none when a leaf is cheaper.
    fn binned_split(
        &self,
        order: &mut [u32],
        start: usize,
        end: usize,
        axis: usize,
        centres: Bounds,
        bounds: Bounds,
    ) -> Option<usize> {
        let low = centres.low[axis];
        let scale = BINS as f32 / (centres.high[axis] - low);
        let bin_of = |index: u32| {
            (((self.centres[index as usize][axis] - low) * scale) as usize).min(BINS - 1)
        };
        let mut counts = [0usize; BINS];
        let mut boxes = [Bounds::EMPTY; BINS];
        for &index in &order[start..end] {
            let bin = bin_of(index);
            counts[bin] += 1;
            boxes[bin] = boxes[bin].union(self.bounds[index as usize]);
        }
        // the cost of splitting after each bin: sweep from the left, then from the right
        let mut left_area = [0.0f32; BINS - 1];
        let mut left_count = [0usize; BINS - 1];
        let mut running = Bounds::EMPTY;
        let mut total = 0;
        for bin in 0..BINS - 1 {
            running = running.union(boxes[bin]);
            total += counts[bin];
            left_area[bin] = running.half_area();
            left_count[bin] = total;
        }
        let mut best: Option<(f32, usize)> = None;
        let mut running = Bounds::EMPTY;
        let mut total = 0;
        for bin in (1..BINS).rev() {
            running = running.union(boxes[bin]);
            total += counts[bin];
            let split = bin - 1;
            if left_count[split] == 0 || total == 0 {
                continue;
            }
            let cost =
                left_area[split] * left_count[split] as f32 + running.half_area() * total as f32;
            if best.is_none_or(|(least, _)| cost < least) {
                best = Some((cost, split));
            }
        }
        let (cost, split) = best?;
        let count = end - start;
        let parent_area = bounds.half_area().max(1e-30);
        let split_cost = TRAVERSAL_COST + cost / parent_area;
        if count <= LEAF_MOST * 4 && split_cost >= count as f32 {
            return None;
        }
        // partition: the bins up to `split` first
        let slice = &mut order[start..end];
        let mut front = 0;
        for at in 0..slice.len() {
            if bin_of(slice[at]) <= split {
                slice.swap(front, at);
                front += 1;
            }
        }
        (front > 0 && front < slice.len()).then_some(start + front)
    }
}
