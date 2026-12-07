# Bundled assets

## Fonts

`DejaVuSansMono.ttf`, `DejaVuSansMono-Bold.ttf`, `DejaVuSansMono-Oblique.ttf`, and
`DejaVuSansMono-BoldOblique.ttf` are the [DejaVu
fonts](https://dejavu-fonts.github.io/), bundled (via `include_bytes!`) into the
`gui` feature's windowed display backend (`src/gui.rs`) so a GUI frontend needs
no system font discovery. The four styles are the default `:mono` font family —
regular / bold / italic (oblique) / bold-italic — selected per face (a face's
`:bold`/`:italic` choose the style; `:family` selects another registered family).
DejaVu is released under a permissive Bitstream Vera / Arev free license (free to
use, bundle, and redistribute). They are used only when the crate is built with
`--features gui`.

## Area lights' fit

`ltc_ggx.bin` is the fit of linearly transformed cosines to GGX that the GPU painter's area
lights read (ADR-896, `src/host/gui/gpu/area_lights.rs`): Heitz, Dupuy, Hill and Neubelt's
64 × 64 tables, the inverse matrices' four varying terms then the magnitude, the Fresnel share,
an unused zero and the horizon-clipped sphere's form factor, each entry four little-endian
`f32`s, the roughness across and `√(1 − cos θ)` down: the numbers of `fit/results/ltc.js` in
<https://github.com/selfshadow/ltc_code> (commit 31e5e96b5, 2019-04-14),
written as binary unchanged. They are used only when the crate is built with `--features
gui-gpu`. Reference: Eric Heitz, Jonathan Dupuy, Stephen Hill and David Neubelt, "Real-Time
Polygonal-Light Shading with Linearly Transformed Cosines", ACM Transactions on Graphics
(Proceedings of ACM SIGGRAPH 2016) 35(4), 2016. Their licence:

```text
Copyright (c) 2017, Eric Heitz, Jonathan Dupuy, Stephen Hill and David Neubelt.
All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

* If you use (or adapt) the source code in your own work, please include a
  reference to the paper:

  Real-Time Polygonal-Light Shading with Linearly Transformed Cosines.
  Eric Heitz, Jonathan Dupuy, Stephen Hill and David Neubelt.
  ACM Transactions on Graphics (Proceedings of ACM SIGGRAPH 2016) 35(4), 2016.
  Project page: https://eheitzresearch.wordpress.com/415-2/

* Redistributions of source code must retain the above copyright notice, this
  list of conditions and the following disclaimer.

* Redistributions in binary form must reproduce the above copyright notice,
  this list of conditions and the following disclaimer in the documentation
  and/or other materials provided with the distribution.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```
