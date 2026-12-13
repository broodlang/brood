# per hair point: the sky open past her body alone (hair not counted), cosine-weighted about the
# direction most open (the bent normal), and written into the trial bake's third channel
import numpy as np, sys, os, time
sys.path.insert(0, os.path.dirname(__file__))
from glbmesh import load, accessor
D = os.environ["BAKE_DIR"]; glb = sys.argv[1]
VOXEL = 0.004; REACH = 0.6; RAYS = 64
HAIR_VOXEL = 0.002; HAIR_REACH = 0.08; FIBRE = float(sys.argv[2]); START_STEPS = int(sys.argv[3])
js, binary = load(glb)
primitive = js['meshes'][0]['primitives'][0]
positions = accessor(js, binary, primitive['attributes']['POSITION']).astype(np.float64)
triangles = accessor(js, binary, primitive['indices']).reshape(-1, 3).astype(np.int64)
parts = []; points = []; strands = []
for index in (0, 1):
    p = np.fromfile(f"{D}/pos{index}.bin", np.float32).reshape(-1, 3)
    parts.append(len(p)); points.append(0.5 * (p[0::2] + p[1::2]))
    strands.append(np.fromfile(f"{D}/strand{index}.bin", np.float32)[0::2])
points = np.concatenate(points).astype(np.float64); strand_ids = np.concatenate(strands)
# the hair's density, fibre length a voxel times its width (newbake-any's)
same = strand_ids[1:] == strand_ids[:-1]; seg_a = points[:-1][same]; seg_b = points[1:][same]
hair_low = points.min(0) - HAIR_REACH; hair_high = points.max(0) + HAIR_REACH
hair_shape = np.ceil((hair_high - hair_low) / HAIR_VOXEL).astype(int) + 1
hair_grid = np.zeros(hair_shape, np.float32)
lengths = np.linalg.norm(seg_b - seg_a, axis=1); pieces = np.maximum(1, np.ceil(lengths / 0.001).astype(int))
repeat = np.repeat(np.arange(len(seg_a)), pieces); first = np.cumsum(pieces) - pieces
within = np.arange(repeat.size) - np.repeat(first, pieces); along = (within + 0.5) / np.repeat(pieces, pieces)
at = seg_a[repeat] + (seg_b - seg_a)[repeat] * along[:, None]
cells_h = np.floor((at - hair_low) / HAIR_VOXEL).astype(int)
np.add.at(hair_grid, (cells_h[:, 0], cells_h[:, 1], cells_h[:, 2]), (lengths / pieces)[repeat].astype(np.float32))
hair_grid *= FIBRE / HAIR_VOXEL ** 3
low = points.min(0) - REACH; high = points.max(0) + REACH
shape = np.ceil((high - low) / VOXEL).astype(int) + 1
shell = np.zeros(shape, bool)
corner_a, corner_b, corner_c = positions[triangles[:, 0]], positions[triangles[:, 1]], positions[triangles[:, 2]]
longest = np.maximum.reduce([np.linalg.norm(corner_b - corner_a, axis=1), np.linalg.norm(corner_c - corner_b, axis=1), np.linalg.norm(corner_a - corner_c, axis=1)])
for divisions in np.unique(np.maximum(1, np.ceil(longest / (VOXEL * 0.5)).astype(int))):
    chosen = np.maximum(1, np.ceil(longest / (VOXEL * 0.5)).astype(int)) == divisions
    grid_u, grid_v = np.meshgrid(np.arange(divisions + 1), np.arange(divisions + 1))
    keep = grid_u + grid_v <= divisions
    weights_u = grid_u[keep] / divisions; weights_v = grid_v[keep] / divisions
    samples = (corner_a[chosen][:, None] * (1 - weights_u - weights_v)[None, :, None]
               + corner_b[chosen][:, None] * weights_u[None, :, None] + corner_c[chosen][:, None] * weights_v[None, :, None]).reshape(-1, 3)
    cells = np.floor((samples - low) / VOXEL).astype(int)
    inside = np.all((cells >= 0) & (cells < shape), axis=1)
    cells = cells[inside]; shell[cells[:, 0], cells[:, 1], cells[:, 2]] = True
grown = shell.copy()
for axis in range(3):
    grown |= np.roll(shell, 1, axis) | np.roll(shell, -1, axis)
shell = grown
print("shell voxels", shell.sum(), flush=True)
# one answer a 4 mm cell of hair points
cells = np.floor((points - low) / VOXEL).astype(np.int64)
unique_cells, owner = np.unique(cells, axis=0, return_inverse=True)
owner = owner.reshape(-1)
centres = (low + (unique_cells + 0.5) * VOXEL).astype(np.float32)
count = np.arange(RAYS) + 0.5; polar = np.arccos(1 - 2 * count / RAYS); turn = np.pi * (1 + 5 ** 0.5) * count
directions = np.stack([np.cos(turn) * np.sin(polar), np.sin(turn) * np.sin(polar), np.cos(polar)], 1).astype(np.float32)
open_rays = np.zeros((len(centres), RAYS), bool)
steps = int(REACH / VOXEL); lowf = low.astype(np.float32); top = shape - 1
started = time.time()
for ray, direction in enumerate(directions):
    blocked = np.zeros(len(centres), bool)
    for step in range(2, steps + 1):
        c = np.floor((centres + direction * (step * VOXEL) - lowf) / VOXEL).astype(np.int32)
        outside = np.any((c < 0) | (c > top), axis=1)
        np.clip(c, 0, top, out=c)
        blocked |= shell[c[:, 0], c[:, 1], c[:, 2]] & ~outside
    open_rays[:, ray] = ~blocked
    if ray == 0: print("ray time", round(time.time() - started, 1), flush=True)
# per hair point, the hairs crossed along each ray (as the bake's T̄ counts them)
crossed = np.zeros((len(points), RAYS), np.float32)
hair_points = points.astype(np.float32); hair_lowf = hair_low.astype(np.float32); hair_top = hair_shape - 1
for ray, direction in enumerate(directions):
    total = np.zeros(len(points), np.float32)
    for step in range(START_STEPS, int(HAIR_REACH / HAIR_VOXEL) + 1):
        c = np.floor((hair_points + direction * (step * HAIR_VOXEL) - hair_lowf) / HAIR_VOXEL).astype(np.int32)
        np.clip(c, 0, hair_top, out=c)
        total += hair_grid[c[:, 0], c[:, 1], c[:, 2]] * HAIR_VOXEL
    crossed[:, ray] = total
bent = open_rays.astype(np.float32) @ directions
bent /= np.maximum(np.linalg.norm(bent, axis=1, keepdims=True), 1e-6)
cosines = np.maximum(bent @ directions.T, 0.0)
# ∫V cos dω / π over the sphere, by the rays: each ray 4π/RAYS
weighted = (open_rays * cosines).sum(1) * (4.0 / RAYS)
print("cos-weighted openness mean", weighted.mean().round(3), "sphere-open mean", open_rays.mean().round(3))
per_point = weighted[owner].astype(np.float32)
# w: the hairs crossed toward the open side, cosine-weighted about the bent normal over the rays
# open past her body (a strand on the hair's surface 0)
weights = (open_rays * cosines)[owner]
toward_open = (crossed * weights).sum(1) / np.maximum(weights.sum(1), 1e-6)
print("hair crossed toward the open side: mean", toward_open.mean().round(3), "median", np.median(toward_open).round(3), "p90", np.percentile(toward_open, 90).round(3))
offset = 0
for index, count_points in enumerate(parts):
    half = count_points // 2
    existing = np.fromfile(f"{D}/newvis{index}.bin", np.float32).reshape(-1, 4)
    existing[:, 2] = np.repeat(per_point[offset:offset + half], 2)
    existing[:, 3] = np.repeat(toward_open[offset:offset + half].astype(np.float32), 2)
    existing.tofile(f"{D}/newvis{index}.bin"); offset += half
print("written")
