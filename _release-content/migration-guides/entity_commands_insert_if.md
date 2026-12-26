---
title: "`EntityCommands::insert_if`"
pull_requests: []
---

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
