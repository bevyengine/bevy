---
title: Input messages have timestamps
pull_requests: [27116, 27239, 27311]
---

Bevy now tracks input timestamps on a best-effort basis.
Doing so has required a few breaking changes.

The following message types now have a `timestamp: InputTimestamp` field:
  - `KeyboardInput`
  - `MouseButtonInput`, `MouseMotion`, `MouseWheel`
  - `CursorMoved`, `RawCursorMoved`
  - `TouchInput`
  - `GamepadConnectionEvent`, `GamepadButtonChangedEvent`, `GamepadButtonStateChangedEvent`, `GamepadAxisChangedEvent`, `RawGamepadButtonChangedEvent`, `RawGamepadAxisChangedEvent`
  - `PointerInput`

This change is mirrored across their constructors when it exists.

When constructing these timestamps in tests where the timestamp doesn't matter,
you can simply use `InputTimestamp::default()`.
For a more realistic synthetic timestamp, use `InputTimestamp::synthetic` with'
`Time<Real>::elapsed`.

If you have implemented your own input backend, you should follow
the guidance in `Timestamp::Source`, using the most accurate timestamp you
have available, and report the provenance accurately.
