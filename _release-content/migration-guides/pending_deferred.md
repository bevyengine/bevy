---
title: "Checking pending deferred work in custom systems and buffers"
pull_requests: [27247]
---

The multithreaded executor can skip an unconditional `ApplyDeferred` sync point
when completed systems have no pending work. An unrelated system may still be
running. To observe its commands, order the reader after the producer with
`.after()` or `.chain()`.

- Manual `System` implementations must implement
  `has_pending_deferred(&mut self, world_has_commands: bool) -> bool`.
  Keep setting `SystemStateFlags::DEFERRED` for systems that can defer work.
  A wrapper should forward the check to every inner system it applies and
  return `true` if any of them has work.
- Manual `SystemBuffer` implementations must implement the same method.
  Return `false` only when skipping `apply` would have no effect. If a buffer
  flushes the world's queue, include `world_has_commands` in that decision.
  Returning `true` preserves unconditional application.
- For a manual `SystemParam`, keep calling `SystemMeta::set_has_deferred` if
  the parameter can defer work. Override
  `has_pending_deferred(state: &mut Self::State, world_has_commands: bool) -> bool`
  to forward to any wrapped parameters or report whether there is work.
  The default returns `true` for compatibility. Derived parameters forward
  the check automatically.

`DeferredWorld` now registers deferred work. Ordered successors see commands
it adds to the world's queue even when the producer has no `Commands` parameter.
