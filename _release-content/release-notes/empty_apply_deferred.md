---
title: "Skipping empty deferred sync points"
authors: ["@Dingtaiqi"]
pull_requests: [27247]
---

A system can take `Commands` but only queue changes occasionally. Previously,
an ordered chain of such systems could make the multithreaded executor wait
for unrelated tasks at every sync point, even on frames with no commands.

The executor now skips unconditional `ApplyDeferred` sync points when completed
systems have nothing to apply. Chains can then continue alongside independent
work. Queued changes still become visible to ordered successors, and sync
points with run conditions still evaluate those conditions.

The idea for this optimization came from [issue #27233](https://github.com/bevyengine/bevy/issues/27233).
