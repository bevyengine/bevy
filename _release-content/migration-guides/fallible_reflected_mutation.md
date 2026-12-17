---
title: Mutating components through reflection returns errors instead of panicking
pull_requests: [TODO]
---

Reflection methods no longer panic when attempting to modify immutable components (as all derived relations are), instead returning an error.

Like usual, when attempting to modify immutable components, you should be removing and then reinserting them, or for relations specifically, prefer the relationship-specific helper methods such as `add_related` or `detach_child`.

Specifically, the following methods now return errors rather than panicking:

- `ReflectComponent::reflect_mut` and `ReflectComponent::reflect_unchecked_mut` now return `Result<Mut<dyn Reflect>, ReflectComponentError>` instead of `Option<Mut<dyn Reflect>>`: `ReflectComponentError::Immutable` for immutable components (previously a panic), and `ReflectComponentError::MissingComponent` if the component is absent (previously `None`).
- `ReflectComponent::apply` now returns `Result<(), ReflectComponentError>`: `Immutable` and `MissingComponent` were both panics.
- `ReflectBundle::apply` now returns `Result<(), ReflectComponentError>`, returning the error of the first component that fails. Components applied before it keep their new values.
- The matching function pointers on `ReflectComponentFns` (`apply`, `reflect_mut`, `reflect_unchecked_mut`) and `ReflectBundleFns` (`apply`) return these results too, so custom implementations need updating.

Handle these in the usual way: bubbling them up, handling them as expected failures, or unwrapping if, for some reason, you want to keep panicking.

For the overwhelming majority of users, these changes will only require modifications where the methods are called, as these trait methods are generated via reflection derive macros.

These improvements carry through to BRP, which relies on reflection,
and `world.mutate_components` no longer panics on immutable components.

As additional cleanup during this work:

- `World::get_reflect_mut` has a new `GetComponentReflectError::ImmutableComponent` variant. Immutable components were previously misreported as `EntityDoesNotHaveComponent`.
- With BRP, `world.mutate_components` path edits on immutable components and relationships now work, and edits to relationships (like `ChildOf`'s `.0`) reparent correctly. The edit is made on a copy, cloned through reflection, which then replaces the original, to avoid invalid state produced by a failed transaction.
