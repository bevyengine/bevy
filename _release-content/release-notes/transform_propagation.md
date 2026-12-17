---
title: Faster transform propagation
authors: ["@SkiFire13"]
pull_requests: [26229]
---

Every "physical" object in a game has a transform (translation-rotation-scale).
They also tend to occupy a position inside of a deeply nested hierarchy of objects.
We want to ensure that moving the parent entity should move its children along with it,
which means that we need to do **transform propagation**: taking changes to the parent's translation/rotation/scale, and passing it down to each of their children, recursively.

As a result, in many large-scale games and projects, transform propagation is a serious fraction of the CPU-time each frame,
and presents a serious barrier on the maximum size of the scene you can run on any given hardware.

There are two main improvements in Bevy 0.21: smarter tree-walking, and the use of summary change ticks.
Previously, we would look for entire *trees* which were dirty (had a changed `Transform` somewhere in it).
Now, we're looking for roots of dirty *subtrees*, reducing the number of tree-walking stepsrequired and improving parallelization
of the work that needs to be done by splitting it across non-overlapping subtrees.

We've also turned on summary change ticks for `Transform`, `GlobalTransform` and `Children`,
speeding up reading (but not writing) change detection ticks, and making it faster to identify the entities we need to worry about.
See the [corresponding release note](TODO) for more details!

TODO BENCHMARK TABLE.

These benefits stack on top of the existing [`StaticTransformOptimizations`].
If your game is mostly static objects (e.g. level geometry, scenery), you should try enabling that
to see if your performance is improved further!
