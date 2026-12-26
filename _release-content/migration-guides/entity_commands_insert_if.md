---
title: "`EntityCommands::insert_if` takes `bool`"
pull_requests: [27225]
---

`EntityCommands::insert_if`, `insert_if_new_and`, `try_insert_if`, and `try_insert_if_new_and` now accept `bool` instead of `impl FnOnce() -> bool`, since the condition was already evaluated eagerly when queueing the command.

```diff
-commands.entity(id).insert_if(bundle, || enabled);
+commands.entity(id).insert_if(bundle, enabled);

-commands.entity(id).insert_if_new_and(bundle, || enabled);
+commands.entity(id).insert_if_new_and(bundle, enabled);

-commands.entity(id).try_insert_if(bundle, || enabled);
+commands.entity(id).try_insert_if(bundle, enabled);

-commands.entity(id).try_insert_if_new_and(bundle, || enabled);
+commands.entity(id).try_insert_if_new_and(bundle, enabled);
```
