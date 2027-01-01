---
title: "`ThreadedBlendGraph::computed_masks` is indexed by traversal position"
pull_requests: [26871]
---

`ThreadedBlendGraph::computed_masks` is now parallel to `ThreadedBlendGraph::threaded_graph` instead of being indexed by node index, since a node with multiple parents can have a different mask under each parent.
