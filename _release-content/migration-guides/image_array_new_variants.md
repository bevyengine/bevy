---
title: "New `ImageArrayLayout` and `TextureReinterpretationError` variants"
pull_requests: [27036]
---

- `ImageArrayLayout` has a new variant: `PaddedGrid`
- `TextureReinterpretationError` has new variants: `InvalidAtlasRect`, `MismatchedImages`, `MissingData`
- exhaustive `match`es on either enum need new arms for those variants
