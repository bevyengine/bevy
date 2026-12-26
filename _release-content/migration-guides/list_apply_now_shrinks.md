---
title: "`List::apply` can now shrink the collection size"
pull_requests: [27064]
---

`List::apply` now shrinks the collection to its new size if the list-like collection
you are updating to is shorter.

This is fundamentally a bug fix, but existing programs may have relied on this behavior.
If you want to maintain the size of the collection, you should instead patch new values
in one at a time, by index,
or use `List::apply` and then change the collection's capacity to match afterwards.
