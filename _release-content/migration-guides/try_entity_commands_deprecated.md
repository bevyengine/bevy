---
title: Try entity commands are now been deprecated
pull_requests: [26766]
---

The try `EntityCommands` are now becoming the default behavior, which means these commands are being deprecated.

The deprecated commands are

`try_insert_by_id`
`try_insert`
`try_insert_if`
`try_insert_if_new_and`
`try_insert_if_new`
`try_remove_if`
`try_remove`
`try_despawn`

These `EntityEntryCommands` are also deprecated
`or_try_insert`
`or_try_insert_with`

These changes are being made for a few reasons

1. Systems cannot actually handle these errors as by the time they are encountered they in a different system.
2. There are many valid cases where an item can be despawned and it doesn't really matter which e.g. you don't care which bullet killed the enemy.
3. Crashes are really bad and these failed commands often occur due to library code that you can't just fix.


If you wish to log failing cases you can use the new `*_or_error` versions of these commands. 

These `EntityCommands` can be used instead for erroring 

`insert_by_id_or_err`
`insert_or_error`
`insert_if_or_error`
`insert_if_new_and_or_error`
`remove_if_or_error`
`remove_or_error`
`despawn_or_error`

These `EntityEntryCommands` can have be used for erroring
`or_insert_or_error`
`or_insert_with_or_error`

```rust
/// 0.20
commands.entity(entity).try_insert(SomeComponent);
commands.entity(entity).try_despawn();
commands.entity(entity).despawn();

/// 0.21
commands.entity(entity).insert(SomeComponent);
commands.entity(entity).despawn();
commands.entity(entity).despawn_or_error();
```
