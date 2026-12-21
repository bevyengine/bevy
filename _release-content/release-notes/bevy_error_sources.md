---
title: Error sources in `BevyError`
authors: ["@mrchantey"]
pull_requests: [26663]
---

`BevyError` now prints the full cause of the error it wraps. Third party errors often keep their cause in `Error::source` rather than their message, so until now the most useful part of the error was hidden.

```sh
# before
dispatch failure

# after
dispatch failure

Caused by:
    no credentials provided
```

When there are several causes they are numbered, and `{:#}` prints the whole chain on one line, ie `dispatch failure: no credentials provided`.

Bevy's own errors now include their cause in their message instead of returning it from `source()`, following the Rust guideline that an error should do one or the other but never both. Custom error handlers can walk `BevyError::chain()` without Bevy's errors being printed twice.

```rs
fn my_handler(error: BevyError, _cx: ErrorContext) {
    for cause in error.chain() {
        error!("{cause}");
    }
}
```

```sh
# before
Could not load shader: Input/output error (os error 5)
Input/output error (os error 5)

# after
Could not load shader: Input/output error (os error 5)
```
