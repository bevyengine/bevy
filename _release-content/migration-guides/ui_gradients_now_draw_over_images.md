---
title: "`Gradient`s now draw over `ImageNode`s"
pull_requests: [25289]
---

An `ImageNode` is no longer a discrete phase item. Instead, it is queued together with its node's border and background as a single item. Consequently, gradients, which used to be drawn below images, are now drawn above the whole combined node item.
