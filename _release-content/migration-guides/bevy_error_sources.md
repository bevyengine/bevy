---
title: Bevy errors no longer return their cause from `Error::source`
pull_requests: [26663]
---

`BevyError`'s `Display` now prints the `Error::source` chain of the error it wraps as a "Caused by:" list, numbered when there are several, and `{:#}` prints the whole chain on one line. Its `Debug` output now matches `Display`, and neither ends with a newline.

If your error both interpolates its cause and returns it from `source()`, ie `#[error("Could not load: {0}")]` with `#[from]`, the cause is now printed twice, so pick one.

```rs
// prints the cause twice
#[error("Could not load shader: {0}")]
Io(#[from] std::io::Error),
// prints the cause once, via `source()`
#[error("Could not load shader")]
Io(#[from] std::io::Error),
```

Bevy errors take the other option, they print their cause in their own message and no longer return it from `source()`. Code walking a Bevy error's `source()` chain, ie to find a `std::io::Error`, should match on the error's variant instead. Some Bevy errors that previously hid their cause now include it in their message, and `ReadAssetBytesError::Io::source` was renamed to `error`.

Entity commands returning a `Result<T, E>` now require `E: Into<BevyError>` instead of `E: Debug + Display`, so custom error types should implement `Error`. `EntityCommandError` no longer implements `Error` or `Display`, convert it to a `BevyError` to print it. Error handlers that downcast to `EntityCommandError<E>` should downcast to `E` or `EntityMutableFetchError` instead.
