---
title: Faster UI with improved layout extraction and retained rendering
authors: ["@ickshonpe", "@nuts-rice", "@PPakalns"]
pull_requests: [25289, 25191, 27093]
---

UI rendering is now much faster.

UI layout is now extracted to the render world only when it changes.
Node and text vertices are retained on the GPU between frames, and only changed vertices are rebuilt and uploaded (except on WebGL2 and other platforms without storage buffer support).

`many_buttons` stress test

| build | args | 0.20.1 frame time (ms) | 0.21 frame time (ms) | change |
| --- | --- | --- | --- | --- |
| debug | `(none)` | 411.21 | 58.96 | -85.7% |
| debug | `--text` | 1033.92 | 199.03 | -80.7% |
| debug | `--overflow-clip` | 415.93 | 59.39 | -85.7% |
| debug | `--relayout` | 512.07 | 422.76 | -17.4% |
| debug | `--text --recompute-text` | 3373.38 | 3638.53 | +7.9% |
| release | `(none)` | 31.40 | 6.47 | -79.4% |
| release | `--text` | 85.26 | 14.68 | -82.8% |
| release | `--overflow-clip` | 31.70 | 6.67 | -79.0% |
| release | `--relayout` | 53.62 | 25.84 | -51.8% |
| release | `--text --recompute-text` | 210.62 | 211.20 | +0.3% |
