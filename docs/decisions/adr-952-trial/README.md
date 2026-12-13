# ADR-952's trial bake and measures (75, 2026-12-13)

Scratch tools of the trial, kept for whoever makes the bake real in womanblend's
`blender/grow-hair.py` (they are not part of brood's build):

- `newbake-any.py` (BAKE_DIR, fibre width): T̄(1) and T̄(¼) a hair point, the hair alone, 2 mm
  voxels, 32 rays, 8 cm, written as a woman's `:visibility` (`newvis<part>.bin`, x and y).
- `headopen3.py GLB WIDTH START_STEPS`: z, her body's openness, cosine-weighted about the side most
  open (body mesh as a 2-voxel shell, 64 rays, 0.6 m), and w, the hairs crossed toward that open
  side from START_STEPS voxels out.
- `glbmesh.py`: a glb's meshes read without a library.
- `crossings.py`, `ambient.py`: the true crossings and sky transmittance against the old bake.
- `regions.py OUT LABEL`: GPU ÷ trace per hair region of a scene-parity pair.
- `sweep2.txt`: the deep slab's albedo over σ and β (`deep_hair::what_a_deep_head_of_fibres_returns`),
  what `colour_of_absorption` is fitted to.

The dumps they read (`pos<part>.bin`, `strand<part>.bin`: a woman's hair glb's points, two
vertices a point) were written by a prelude over `womanblend-hair/uploaded`; womanblend's
experiments/75/adr952/ holds them and the preludes.
