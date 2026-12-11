use alloc::{
    borrow::Cow,
    boxed::Box,
    string::{String, ToString},
    vec::Vec,
};
use bevy_platform::cell::SyncCell;
use core::{
    any::Any,
    error::Error,
    fmt::{Debug, Display, Write},
};

/// The built in "universal" Bevy error type. This has a blanket [`From`] impl for any type that implements Rust's [`Error`],
/// meaning it can be used as a "catch all" error.
///
/// # Severity
///
/// Each [`BevyError`] carries a [`Severity`] value that indicates how serious the error is.
/// While the levels within [`Severity`] correspond to traditional logging levels,
/// these levels are fundamentally advisory metadata.
/// The fallback error handler ultimately has discretion to respond to each of these errors
/// according to its configuration.
/// The error handler ultimately has discretion to respond to each of these errors according to its configuration.
/// You can change the behavior of the fallback handler by modifying the [`FallbackErrorHandler`] resource.
///
/// By default, errors without an assigned severity use [`Severity::Panic`], and will cause your application to panic.
/// You can change the severity of an error by using [`with_severity`], or [`map_severity`] on any [`Result`] type.
///
/// [`FallbackErrorHandler`]: crate::error::handler::FallbackErrorHandler
/// [`with_severity`]: ResultSeverityExt::with_severity
/// [`map_severity`]: ResultSeverityExt::map_severity
///
/// # Backtraces
///
/// When used with the `backtrace` Cargo feature, it can capture a backtrace when the error is constructed (generally in the [`From`] impl).
///
/// To enable backtrace capture on supported platforms,
/// set the `RUST_BACKTRACE` environment variable.
/// See [`Backtrace::capture`] for details.
///
/// When the error is printed, the backtrace will be displayed.
/// By default, the backtrace will be trimmed down to filter out noise.
/// To see the full backtrace, set the `BEVY_BACKTRACE=full` environment variable.
///
/// [`Backtrace::capture`]: https://doc.rust-lang.org/std/backtrace/struct.Backtrace.html#method.capture
///
/// # Context
///
/// You can attach a context message to a [`Result`] or [`Option`] value to turn it into
/// a [`Result`] with a [`BevyError`] using [`context`] or [`with_context`].
/// The resulting error will have the message passed to [`context`] added to it.
///
/// [`context`]: ContextExt::context
/// [`with_context`]: ContextExt::with_context
///
/// # Usage
///
/// ```
/// # use bevy_ecs::prelude::*;
///
/// fn fallible_system() -> Result<(), BevyError> {
///     // This will result in Rust's built-in ParseIntError, which will automatically
///     // be converted into a BevyError with an additional message.
///     let parsed: usize = "I am not a number".parse().context("failed to parse number")?;
///     Ok(())
/// }
/// ```
pub struct BevyError {
    inner: Box<InnerBevyError>,
}

impl BevyError {
    /// Constructs a new [`BevyError`] with the given [`Severity`].
    ///
    /// The error will be stored as a `Box<dyn Error + Send + Sync>`.
    ///
    /// The easiest way to use this is to pass in a string.
    /// This works because any type that can be converted into a `Box<dyn Error + Send + Sync>` can be used,
    /// and [`str`] is one such type.
    ///
    /// # Examples
    ///
    /// ```
    /// # use bevy_ecs::error::{BevyError, Severity};
    ///
    /// fn some_function(val: i64) -> Result<(), BevyError> {
    ///     if val < 0 {
    ///         // Consider using the bevy_error! or even the bail! macro for format! support
    ///         let error =
    ///             BevyError::new(Severity::Panic, format!("Value can't be negative {val}"));
    ///         return Err(error);
    ///     }
    ///
    ///     // ...
    ///     Ok(())
    /// }
    /// ```
    pub fn new<E>(severity: Severity, error: E) -> Self
    where
        Box<dyn Error + Sync + Send>: From<E>,
    {
        Self::from(error).with_severity(severity)
    }

    /// Constructs a new [`BevyError`] with the given [`Severity`].
    ///
    /// Like [`BevyError::new`], but if the `backtrace` cargo feature is enabled
    /// it will use the supplied backtrace instead of capturing a new one.
    #[cfg(feature = "std")]
    pub fn new_with_backtrace<E>(
        severity: Severity,
        error: E,
        backtrace: std::backtrace::Backtrace,
    ) -> Self
    where
        Box<dyn Error + Sync + Send>: From<E>,
    {
        #[cfg(not(feature = "backtrace"))]
        drop(backtrace);
        BevyError {
            inner: Box::new(InnerBevyError {
                error: error.into(),
                severity,
                context: Vec::new(),
                panic_payload: None,
                #[cfg(feature = "backtrace")]
                backtrace,
            }),
        }
    }

    /// Creates a new [`BevyError`] with the [`Severity::Ignore`] severity.
    ///
    /// This is a shorthand for <code>[BevyError::new(Severity::Ignore, error)](BevyError::new)</code>.
    pub fn ignore<E>(error: E) -> Self
    where
        Box<dyn Error + Send + Sync>: From<E>,
    {
        Self::new(Severity::Ignore, error)
    }

    /// Creates a new [`BevyError`] with the [`Severity::Trace`] severity.
    ///
    /// This is a shorthand for <code>[BevyError::new(Severity::Trace, error)](BevyError::new)</code>.
    pub fn trace<E>(error: E) -> Self
    where
        Box<dyn Error + Send + Sync>: From<E>,
    {
        Self::new(Severity::Trace, error)
    }

    /// Creates a new [`BevyError`] with the [`Severity::Debug`] severity.
    ///
    /// This is a shorthand for <code>[BevyError::new(Severity::Debug, error)](BevyError::new)</code>.
    pub fn debug<E>(error: E) -> Self
    where
        Box<dyn Error + Send + Sync>: From<E>,
    {
        Self::new(Severity::Debug, error)
    }

    /// Creates a new [`BevyError`] with the [`Severity::Info`] severity.
    ///
    /// This is a shorthand for <code>[BevyError::new(Severity::Info, error)](BevyError::new)</code>.
    pub fn info<E>(error: E) -> Self
    where
        Box<dyn Error + Send + Sync>: From<E>,
    {
        Self::new(Severity::Info, error)
    }

    /// Creates a new [`BevyError`] with the [`Severity::Warning`] severity.
    ///
    /// This is a shorthand for <code>[BevyError::new(Severity::Warning, error)](BevyError::new)</code>.
    pub fn warning<E>(error: E) -> Self
    where
        Box<dyn Error + Send + Sync>: From<E>,
    {
        Self::new(Severity::Warning, error)
    }

    /// Creates a new [`BevyError`] with the [`Severity::Error`] severity.
    ///
    /// This is a shorthand for <code>[BevyError::new(Severity::Error, error)](BevyError::new)</code>.
    pub fn error<E>(error: E) -> Self
    where
        Box<dyn Error + Send + Sync>: From<E>,
    {
        Self::new(Severity::Error, error)
    }

    /// Creates a new [`BevyError`] with the [`Severity::Panic`] severity.
    ///
    /// This is a shorthand for <code>[BevyError::new(Severity::Panic, error)](BevyError::new)</code>.
    pub fn panic<E>(error: E, payload: Box<dyn Any + Send>) -> Self
    where
        Box<dyn Error + Send + Sync>: From<E>,
    {
        Self::new(Severity::Panic, error).with_payload(payload)
    }

    /// Checks if the internal error is of the given type.
    pub fn is<E: Error + 'static>(&self) -> bool {
        self.inner.error.is::<E>()
    }

    /// Attempts to downcast the internal error to the given type.
    pub fn downcast_ref<E: Error + 'static>(&self) -> Option<&E> {
        self.inner.error.downcast_ref::<E>()
    }

    /// Returns the wrapped error, without any context messages or backtrace.
    pub fn inner(&self) -> &(dyn Error + Send + Sync + 'static) {
        &*self.inner.error
    }

    /// Consumes this error, returning the wrapped error.
    ///
    /// Any context messages, backtrace and panic payload are discarded.
    pub fn into_inner(self) -> Box<dyn Error + Send + Sync + 'static> {
        self.inner.error
    }

    /// Iterates over the wrapped error and its chain of [`Error::source`] causes,
    /// starting with the wrapped error itself.
    ///
    /// Context messages are not included, see [`ContextExt`].
    ///
    /// This is useful for custom error handlers that want to report every cause.
    /// See [`FallbackErrorHandler`](crate::error::FallbackErrorHandler).
    ///
    /// # Examples
    ///
    /// ```
    /// # use bevy_ecs::error::{BevyError, ErrorContext};
    /// fn report_causes(error: BevyError, _ctx: ErrorContext) {
    ///     for cause in error.chain() {
    ///         println!("caused by: {cause}");
    ///     }
    /// }
    ///
    /// let error = BevyError::from("disk on fire");
    /// let messages: Vec<String> = error.chain().map(ToString::to_string).collect();
    /// assert_eq!(messages, ["disk on fire"]);
    /// ```
    pub fn chain(&self) -> impl Iterator<Item = &(dyn Error + 'static)> {
        let inner: &(dyn Error + 'static) = self.inner();
        core::iter::successors(Some(inner), |&error| error.source())
    }

    /// Context messages, most recent first, followed by [`Self::chain`].
    fn messages(&self) -> impl Iterator<Item = Message<'_>> {
        // context is stored oldest first
        self.inner
            .context
            .iter()
            .rev()
            .map(|message| Message::Context(message.trim()))
            .chain(self.chain().map(Message::Error))
    }

    fn format_backtrace(&self, _f: &mut impl Write) -> core::fmt::Result {
        #[cfg(feature = "backtrace")]
        {
            let f = _f;
            let backtrace = &self.inner.backtrace;
            if let std::backtrace::BacktraceStatus::Captured = backtrace.status() {
                // TODO: Cache
                let full_backtrace = std::env::var("BEVY_BACKTRACE").is_ok_and(|val| val == "full");

                let backtrace_str = backtrace.to_string();
                let mut skip_next_location_line = false;
                for line in backtrace_str.split('\n') {
                    if !full_backtrace {
                        if skip_next_location_line {
                            if line.starts_with("             at") {
                                continue;
                            }
                            skip_next_location_line = false;
                        }
                        if line.contains("std::backtrace_rs::backtrace::") {
                            skip_next_location_line = true;
                            continue;
                        }
                        if line.contains(": std::backtrace::Backtrace::")
                            || line.contains(": <std::backtrace::Backtrace>::")
                        {
                            skip_next_location_line = true;
                            continue;
                        }
                        if line.contains("<bevy_ecs::error::bevy_error::BevyError as core::convert::From<E>>::from") {
                            skip_next_location_line = true;
                            continue;
                        }
                        if line.contains("<core::result::Result<T,F> as core::ops::try_trait::FromResidual<core::result::Result<core::convert::Infallible,E>>>::from_residual") {
                            skip_next_location_line = true;
                            continue;
                        }
                        if line.contains("__rust_begin_short_backtrace") {
                            break;
                        }
                        if line.contains("bevy_ecs::observer::Observers::invoke::{{closure}}") {
                            break;
                        }
                    }
                    writeln!(f, "{line}")?;
                }
                if !full_backtrace {
                    if std::thread::panicking() {
                        SKIP_NORMAL_BACKTRACE.set(true);
                    }
                    writeln!(f, "{FILTER_MESSAGE}")?;
                }
            }
        }
        Ok(())
    }
}

/// This type exists (rather than having a `BevyError(Box<dyn InnerBevyError)`) to make [`BevyError`] use a "thin pointer" instead of
/// a "fat pointer", which reduces the size of our `Result` by a `usize`. This does introduce an extra indirection, but error handling is a "cold path".
/// We don't need to optimize it to that degree.
/// PERF: We could probably have the best of both worlds with a "custom vtable" impl, but that's not a huge priority right now and the code simplicity
/// of the current impl is nice.
struct InnerBevyError {
    error: Box<dyn Error + Send + Sync + 'static>,
    context: Vec<Cow<'static, str>>,
    severity: Severity,
    // The panic payload from `catch_unwind` is a `Box<dyn Any + Send>`. We need `BevyError` to be `Sync` so we store that
    // in a `SyncCell`. We store it in an `Option` because we ownership of the payload to do things with it.
    panic_payload: Option<SyncCell<Box<dyn Any + Send>>>,
    #[cfg(feature = "backtrace")]
    backtrace: std::backtrace::Backtrace,
}

/// Indicates how severe a [`BevyError`] is.
///
/// These levels correspond to traditional logging levels,
/// but the severity is advisory metadata used by error handlers to decide how to react (for example: ignore, log, or panic).
///
/// To change the behavior of unhandled errors returned from systems,
/// you can modify the [fallback error handler], and read the [`Severity`] stored inside of each [`BevyError`].
///
/// You can change the severity of an error (including assigning an error severity) to an ordinary result
/// by calling [`with_severity`] or [`map_severity`].
///
/// [`with_severity`]: ResultSeverityExt::with_severity
/// [`map_severity`]: ResultSeverityExt::map_severity
/// [fallback error handler]: crate::error::handler::FallbackErrorHandler
#[derive(Debug, Clone, Copy, PartialEq, Eq, Ord, PartialOrd)]
pub enum Severity {
    /// The error can be safely ignored, and can be completely discarded.
    Ignore,
    /// The error can be ignored, unless verbose debugging is required.
    Trace,
    /// The error can be safely ignored, but may need to be surfaced during debugging.
    Debug,
    /// Nothing has gone wrong, but the error is useful to the user and should be reported.
    Info,
    /// Something unexpected but recoverable happened.
    ///
    /// Something has probably gone wrong.
    Warning,
    /// A real error occurred, but the program may continue.
    Error,
    /// A fatal error; the program cannot continue.
    Panic,
}

impl BevyError {
    /// Returns the severity of this error.
    pub fn severity(&self) -> Severity {
        self.inner.severity
    }

    /// Returns this error with its severity overridden.
    ///
    /// Note that this doesn't change the underlying error value;
    /// only the [`Severity`] metadata used by the error handler.
    pub fn with_severity(mut self, severity: Severity) -> Self {
        self.inner.severity = severity;
        self
    }

    /// Adds a panic payload to the error.
    /// This allows the panic to be resumed with [`Self::take_payload`] in the error handler.
    pub fn with_payload(mut self, payload: Box<dyn Any + Send>) -> Self {
        self.inner.panic_payload = Some(SyncCell::new(payload));
        self
    }

    /// Use in an error handler to take the payload and use it to resume unwinding or
    /// add it to logging.
    pub fn take_payload(&mut self) -> Option<Box<dyn Any + Send>> {
        self.inner.panic_payload.take().map(SyncCell::to_inner)
    }
}

/// Extension methods for annotating errors with a [`Severity`].
pub trait ResultSeverityExt<T, E>: Sized {
    /// Overrides the [`Severity`] of the error if this result is `Err`.
    /// This does not change control flow; it only annotates the error.
    ///
    /// # Example
    /// ```
    /// # use bevy_ecs::error::{BevyError, ResultSeverityExt, Severity};
    /// fn fallible() -> Result<(), BevyError> {
    ///     // This failure is expected in some contexts, so we downgrade its severity.
    ///     let _parsed: usize = "I am not a number"
    ///         .parse()
    ///         .with_severity(Severity::Warning)?;
    ///     Ok(())
    /// }
    /// ```
    ///
    /// For more fine grained control see [`Result::map_severity`](ResultSeverityExt::map_severity)
    fn with_severity(self, severity: Severity) -> Result<T, BevyError>;

    /// Overrides the [`Severity`] of the error if this result is `Err`.
    /// This does not change control flow; it only annotates the error.
    ///
    /// # Example
    /// ```
    /// # use bevy_ecs::error::{BevyError, ResultSeverityExt, Severity};
    /// # use thiserror::Error;
    /// # fn validate(_string: &str) -> Result<usize, ValidationError> {
    /// #     Err(ValidationError::IncorrectVersion)
    /// # }
    ///
    /// #[derive(Error, Debug)]
    /// pub enum ValidationError {
    ///     #[error("Incorrect version")]
    ///     IncorrectVersion,
    ///     #[error("Syntax error")]
    ///     SyntaxError,
    /// }
    ///
    /// fn fallible() -> Result<(), BevyError> {
    ///     // This failure is expected in some contexts, so we downgrade its severity.
    ///     let _parsed: usize = validate("I am not a number")
    ///         .map_severity(|e| match e {
    ///             ValidationError::IncorrectVersion => Severity::Debug,
    ///             ValidationError::SyntaxError => Severity::Error,
    ///         })?;
    ///     Ok(())
    /// }
    /// ```
    ///
    /// If you don't need to inspect the error, use [`Result::with_severity`](ResultSeverityExt::with_severity)
    fn map_severity(self, f: impl FnOnce(&E) -> Severity) -> Result<T, BevyError>;

    /// Overrides the severity of the error with [`Severity::Ignore`]. See [`Result::with_severity`]
    ///
    /// This is shorthand for `self.with_severity(Severity::Ignore)`
    fn ignore(self) -> Result<T, BevyError> {
        self.with_severity(Severity::Ignore)
    }

    /// Overrides the severity of the error with [`Severity::Trace`]. See [`Result::with_severity`]
    ///
    /// This is shorthand for `self.with_severity(Severity::Trace)`
    fn trace(self) -> Result<T, BevyError> {
        self.with_severity(Severity::Trace)
    }

    /// Overrides the severity of the error with [`Severity::Info`]. See [`Result::with_severity`]
    ///
    /// This is shorthand for `self.with_severity(Severity::Info)`
    fn info(self) -> Result<T, BevyError> {
        self.with_severity(Severity::Info)
    }

    /// Overrides the severity of the error with [`Severity::Warning`]. See [`Result::with_severity`]
    ///
    /// This is shorthand for `self.with_severity(Severity::Warning)`
    fn warn(self) -> Result<T, BevyError> {
        self.with_severity(Severity::Warning)
    }

    /// Overrides the severity of the error with [`Severity::Error`]. See [`Result::with_severity`]
    ///
    /// This is shorthand for `self.with_severity(Severity::Error)`
    fn error(self) -> Result<T, BevyError> {
        self.with_severity(Severity::Error)
    }

    /// Overrides the severity of the error with [`Severity::Panic`]. See [`Result::with_severity`]
    ///
    /// This is shorthand for `self.with_severity(Severity::Panic)`
    fn panic(self) -> Result<T, BevyError> {
        self.with_severity(Severity::Panic)
    }
}

impl<T, E> ResultSeverityExt<T, E> for Result<T, E>
where
    E: Into<BevyError>,
{
    fn with_severity(self, severity: Severity) -> Result<T, BevyError> {
        self.map_err(|e| e.into().with_severity(severity))
    }

    fn map_severity(self, f: impl FnOnce(&E) -> Severity) -> Result<T, BevyError> {
        self.map_err(|e| {
            let severity = f(&e);
            e.into().with_severity(severity)
        })
    }
}

/// Extension methods for adding additional context messages to a [`BevyError`]
pub trait ContextExt<T>: Sized {
    /// Annotate the error with a context message.
    ///
    /// # Example
    /// ```
    /// # use bevy_ecs::error::{BevyError, ContextExt};
    /// fn fallible() -> Result<(), BevyError> {
    ///     // Produces a `BevyError` with the message
    ///     // "failed to parse number: invalid digit found in string"
    ///     let _parsed: usize = "I am not a number"
    ///         .parse()
    ///         .context("failed to parse number")?;
    ///
    ///     Ok(())
    /// }
    /// ```
    fn context<C>(self, context: C) -> Result<T, BevyError>
    where
        C: Into<Cow<'static, str>>,
    {
        self.with_context(move || context)
    }

    /// Annotate the error with a context message from a closure
    ///
    /// # Example
    /// ```
    /// # use bevy_ecs::error::{BevyError, ContextExt};
    /// # use std::fs;
    /// fn fallible() -> Result<(), BevyError> {
    ///     let path = "some_file.txt";
    ///     let _message = fs::read_to_string(path)
    ///         .with_context(|| format!("failed to read {path}"))?;
    ///
    ///     Ok(())
    /// }
    /// ```
    fn with_context<C>(self, context: impl FnOnce() -> C) -> Result<T, BevyError>
    where
        C: Into<Cow<'static, str>>;
}
impl<T, E> ContextExt<T> for Result<T, E>
where
    E: Into<BevyError>,
{
    fn with_context<C>(self, context: impl FnOnce() -> C) -> Result<T, BevyError>
    where
        C: Into<Cow<'static, str>>,
    {
        match self {
            Ok(v) => Ok(v),
            Err(error) => {
                let mut error = error.into();
                let message = context().into();
                error.inner.context.push(message);
                Err(error)
            }
        }
    }
}

impl<T> ContextExt<T> for Option<T> {
    fn with_context<C>(self, context: impl FnOnce() -> C) -> Result<T, BevyError>
    where
        C: Into<Cow<'static, str>>,
    {
        match self {
            Some(v) => Ok(v),
            None => {
                let message = context().into();

                Err(message.into())
            }
        }
    }
}

// NOTE: writing the impl this way gives us From<&str> ... nice!
impl<E> From<E> for BevyError
where
    Box<dyn Error + Send + Sync + 'static>: From<E>,
{
    #[cold]
    fn from(error: E) -> Self {
        BevyError {
            inner: Box::new(InnerBevyError {
                error: error.into(),
                severity: Severity::Panic,
                context: Vec::new(),
                panic_payload: None,
                #[cfg(feature = "backtrace")]
                backtrace: std::backtrace::Backtrace::capture(),
            }),
        }
    }
}

impl Display for BevyError {
    /// Writes the most recent context message, then any older context and the wrapped error's
    /// [`Error::source`] chain as a "Caused by:" list, numbered when there are several, then the
    /// backtrace if captured.
    ///
    /// The alternate flag (`{:#}`) instead writes every message on one line, ie `a: b: c`,
    /// for embedding in another message.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // a lone context message reads better inline with the error it describes
        let head_len = if self.inner.context.len() == 1 { 2 } else { 1 };
        for (index, message) in self.messages().take(head_len).enumerate() {
            if index > 0 {
                f.write_str(": ")?;
            }
            write!(f, "{message}")?;
        }
        if f.alternate() {
            for message in self.messages().skip(head_len) {
                write!(f, ": {message}")?;
            }
            return Ok(());
        }

        // number several causes so a multi-line cause can't be mistaken for two, like anyhow
        let cause_count = self.messages().skip(head_len).count();
        if cause_count > 0 {
            f.write_str("\n\nCaused by:")?;
        }
        for (index, cause) in self.messages().skip(head_len).enumerate() {
            let indent = if cause_count > 1 {
                write!(f, "\n{index:>5}: ")?;
                "       "
            } else {
                f.write_str("\n    ")?;
                "    "
            };
            write!(Indented { inner: f, indent }, "{cause}")?;
        }

        #[cfg(feature = "backtrace")]
        {
            let mut backtrace = String::new();
            self.format_backtrace(&mut backtrace)?;
            if !backtrace.is_empty() {
                write!(f, "\n\n{}", backtrace.trim_end())?;
            }
        }
        Ok(())
    }
}

impl Debug for BevyError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // Formats the same as `Display` so unwrapping a `BevyError` reports every cause,
        // like std's `std::error::Report`.
        Display::fmt(self, f)
    }
}

/// A context message or an error in a [`BevyError`]'s chain.
enum Message<'a> {
    Context(&'a str),
    Error(&'a (dyn Error + 'static)),
}

impl Display for Message<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Context(message) => f.write_str(message),
            Self::Error(error) => Display::fmt(error, f),
        }
    }
}

/// Indents every line after the first to align with its "Caused by:" entry.
struct Indented<'a, W> {
    inner: &'a mut W,
    indent: &'static str,
}

impl<W: Write> Write for Indented<'_, W> {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        for (index, line) in text.split('\n').enumerate() {
            if index > 0 {
                self.inner.write_char('\n')?;
                self.inner.write_str(self.indent)?;
            }
            self.inner.write_str(line)?;
        }
        Ok(())
    }
}

#[cfg(feature = "backtrace")]
const FILTER_MESSAGE: &str = "note: Some \"noisy\" backtrace lines have been filtered out. Run with `BEVY_BACKTRACE=full` for a verbose backtrace.";

#[cfg(feature = "backtrace")]
std::thread_local! {
    static SKIP_NORMAL_BACKTRACE: core::cell::Cell<bool> =
        const { core::cell::Cell::new(false) };
}

/// When called, this will skip the currently configured panic hook when a [`BevyError`] backtrace has already been printed.
#[cfg(feature = "backtrace")]
#[expect(clippy::print_stdout, reason = "Allowed behind `std` feature gate.")]
pub fn bevy_error_panic_hook(
    current_hook: impl Fn(&std::panic::PanicHookInfo),
) -> impl Fn(&std::panic::PanicHookInfo) {
    move |info| {
        if SKIP_NORMAL_BACKTRACE.replace(false) {
            if let Some(payload) = info.payload_as_str() {
                std::println!("{payload}");
            }
            return;
        }

        current_hook(info);
    }
}

/// Creates a new [`BevyError`] from a string.
///
/// Strings can be formatted like the [`format!`](std::format!) macro. Severity
/// can optionally be provided to change it from the default [`Severity::Panic`].
/// This can be done by adding the severity as the fist argument.
///
/// # Example
/// ```
/// use bevy_ecs::{bevy_error, error::{BevyError, Severity}};
///
/// fn this_will_fail(value: u32) -> Result<(), BevyError> {
///     if value == 0 {
///         return Err(bevy_error!(Severity::Debug, "A debug message"));
///     } else {
///         return Err(bevy_error!("We can even do formatting {value}, {}", "hello"));
///     }
/// }
/// ```
#[macro_export]
macro_rules! bevy_error {
    ($fmt:literal) => {
        $crate::error::BevyError::new($crate::error::Severity::Panic, $fmt)
    };
    ($fmt:literal, $($arg:tt)*) => {
        $crate::error::BevyError::new($crate::error::Severity::Panic, $crate::__macro_exports::format!($fmt, $($arg)*))
    };
    ($severity:expr, $fmt:literal) => {
        $crate::error::BevyError::new($severity, $fmt)
    };
    ($severity:expr, $fmt:literal, $($arg:tt)*) => {
        $crate::error::BevyError::new($severity, $crate::__macro_exports::format!($fmt, $($arg)*))
    };
    ($severity:expr) => {
        compile_error!("missing error message")
    };
}

/// Returns early with an error.
///
/// Equivalent to <code>return Err([bevy_error!(\...)](bevy_error!))</code>
/// As a result the returned error defaults to [`Severity::Panic`]. As with
/// `bevy_error!` the severity can be changed by providing a severity as the
/// first argument. To return early only when a condition is false, use
/// [`ensure!`](crate::ensure!).
///
/// # Example
/// ```
/// use bevy_ecs::{bail, error::{BevyError, Severity}};
///
/// fn do_some_stuff(val: i32) -> Result<(), BevyError> {
///     if val < 0 {
///         bail!(Severity::Warning, "Something is broken: {}", val);
///     } else if val == 0 {
///         bail!("Value really can't be zero");
///     }
///
///     // ...
///     Ok(())
/// }
/// ```
#[macro_export]
macro_rules! bail {
    ($($args:tt)+) => {
        return core::result::Result::Err($crate::bevy_error!($($args)*))
    };
}

/// Returns early with an error if a condition is false.
///
/// Equivalent to <code>if !condition { [bail!](bail!)(\...) }</code>. As with
/// [`bail!`], the returned error defaults to [`Severity::Panic`], and the
/// severity can be changed by providing it after the condition.
///
/// # Example
/// ```
/// use bevy_ecs::{ensure, error::{BevyError, Severity}};
///
/// fn validate_score(score: i32) -> Result<(), BevyError> {
///     ensure!(score >= 0, "score must not be negative: {}", score);
///     ensure!(score <= 100, Severity::Warning, "score is too high: {}", score);
///     Ok(())
/// }
/// ```
#[macro_export]
macro_rules! ensure {
    ($condition:expr, $($args:tt)+) => {
        if !$condition {
            $crate::bail!($($args)*);
        }
    };
}

#[cfg(test)]
mod tests {
    use crate::error::BevyError;
    use crate::error::ContextExt;
    use alloc::{string::ToString, vec::Vec};

    #[test]
    #[cfg(not(miri))] // miri backtraces are weird
    #[cfg(not(windows))] // the windows backtrace in this context is ... unhelpful and not worth testing
    #[cfg_attr(
        not(feature = "debug"),
        ignore = "test only works with the `debug` feature enabled"
    )]
    fn filtered_backtrace_test() {
        fn i_fail() -> crate::error::Result {
            let _: usize = "I am not a number".parse()?;
            Ok(())
        }

        let capture_backtrace = std::env::var_os("RUST_BACKTRACE");

        if capture_backtrace.is_none() || capture_backtrace.clone().is_some_and(|s| s == "0") {
            panic!("This test only works if rust backtraces are enabled. Value set was {capture_backtrace:?}. Please set RUST_BACKTRACE to any value other than 0 and run again.")
        }

        let error = i_fail().err().unwrap();
        let debug_message = alloc::format!("{error:?}");
        let mut lines = debug_message.lines().peekable();
        assert_eq!("invalid digit found in string", lines.next().unwrap());
        assert_eq!("", lines.next().unwrap());

        // On mac backtraces can start with Backtrace::create
        // Rust 1.95 changed the format to use angle brackets: <std::backtrace::Backtrace>::create
        // Rust 1.98 stopped inlining create into capture, so more than one of these frames can appear
        while lines.peek().is_some_and(|line| {
            let symbol = line.get(6..).unwrap_or("");
            symbol.starts_with("std::backtrace::Backtrace::")
                || symbol.starts_with("<std::backtrace::Backtrace>::")
        }) {
            lines.next().unwrap();
        }

        let expected_lines = alloc::vec![
            "<bevy_ecs::error::bevy_error::BevyError as core::convert::From<core::num::error::ParseIntError>>::from",
            "<core::result::Result<(), bevy_ecs::error::bevy_error::BevyError> as core::ops::try_trait::FromResidual<core::result::Result<!, core::num::error::ParseIntError>>>::from_residual",
            "bevy_ecs::error::bevy_error::tests::filtered_backtrace_test::i_fail",
            "bevy_ecs::error::bevy_error::tests::filtered_backtrace_test",
            "bevy_ecs::error::bevy_error::tests::filtered_backtrace_test::{closure#0}",
            "<bevy_ecs::error::bevy_error::tests::filtered_backtrace_test::{closure#0} as core::ops::function::FnOnce<()>>::call_once",
        ];

        for expected in expected_lines {
            // On mac, it can sometimes start with an "at" line
            let mut skip = false;
            if let Some(line) = lines.peek()
                && line.starts_with("             at")
            {
                skip = true;
            }

            if skip {
                lines.next().unwrap();
            }

            let line = lines.next().unwrap();
            assert_eq!(&line[6..], expected);
        }
        // To handle any potential "at" line after the expected lines
        let mut skip = false;
        if let Some(line) = lines.peek()
            && line.starts_with("             at")
        {
            skip = true;
        }

        if skip {
            lines.next().unwrap();
        }

        // on linux there is a second call_once
        let mut skip = false;
        if let Some(line) = lines.peek()
            && line.get(6..) == Some("<fn() -> core::result::Result<(), alloc::string::String> as core::ops::function::FnOnce<()>>::call_once")
        {
            skip = true;
        }

        if skip {
            lines.next().unwrap();
        }
        let mut skip = false;
        if let Some(line) = lines.peek()
            && line.starts_with("             at")
        {
            skip = true;
        }

        if skip {
            lines.next().unwrap();
        }
        assert_eq!(super::FILTER_MESSAGE, lines.next().unwrap());
        assert!(lines.next().is_none());
    }

    #[test]
    fn downcasting() {
        #[derive(Debug, PartialEq)]
        struct Fun(i32);

        impl core::fmt::Display for Fun {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                core::fmt::Debug::fmt(&self, f)
            }
        }
        impl core::error::Error for Fun {}

        let new_error = BevyError::new(crate::error::Severity::Debug, Fun(1));

        assert!(new_error.is::<Fun>());
        assert_eq!(new_error.downcast_ref::<Fun>(), Some(&Fun(1)));
    }

    /// Testing the functionality would be difficult so we at least check if it
    /// compiles.
    #[test]
    fn bevy_error_macro() {
        bevy_error!("One arg");
        bevy_error!(crate::error::Severity::Debug, "With severity");
        bevy_error!(
            crate::error::Severity::Debug,
            "With severity and args {}",
            4 / 3
        );

        // This is the pain in the ass one since both args are literals but neither is severity
        bevy_error!("Format string {}", 1 + 2);
    }

    #[test]
    fn bevy_bail_macro() {
        // Simplest way to specify the return type
        fn t(f: impl Fn() -> Result<(), BevyError>) {
            let val = f();

            assert!(val.is_err(), "expected error got {:?}", val);
        }

        t(|| bail!("One arg"));
        t(|| bail!(crate::error::Severity::Debug, "With severity"));
        t(|| {
            bail!(
                crate::error::Severity::Debug,
                "With severity and args {}",
                2
            )
        });
        t(|| bail!("Format string {}", 1 + 2));
    }

    #[test]
    fn bevy_ensure_macro() {
        fn validate(value: i32) -> Result<(), BevyError> {
            ensure!(value != 0, "value must not be zero");
            ensure!(
                value > 0,
                crate::error::Severity::Warning,
                "value must be positive: {}",
                value
            );
            Ok(())
        }

        assert!(validate(1).is_ok());

        let zero = validate(0).unwrap_err();
        assert_eq!(zero.severity(), crate::error::Severity::Panic);
        assert!(zero.to_string().starts_with("value must not be zero"));

        let negative = validate(-1).unwrap_err();
        assert_eq!(negative.severity(), crate::error::Severity::Warning);
        assert!(negative
            .to_string()
            .starts_with("value must be positive: -1"));
    }

    #[test]
    fn context() {
        let empty = None::<i32>;
        let as_result = empty.context("Didn't have anything!");
        assert!(as_result
            .unwrap_err()
            .to_string()
            .starts_with("Didn't have anything!"));

        let err: Result<i32, BevyError> =
            Err(BevyError::new(crate::error::Severity::Debug, "Oh no!"));
        let mut with_context = err.context("Failed");

        assert!(with_context
            .as_ref()
            .unwrap_err()
            .to_string()
            .starts_with("Failed: Oh no!"));

        with_context = with_context.context("Something went wrong");
        assert!(with_context.unwrap_err().to_string().starts_with(
            "Something went wrong

Caused by:
    0: Failed
    1: Oh no!"
        ));
    }

    #[test]
    fn context_downcasting() {
        #[derive(Debug, PartialEq)]
        struct Fun(i32);

        impl core::fmt::Display for Fun {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                core::fmt::Debug::fmt(&self, f)
            }
        }
        impl core::error::Error for Fun {}

        let fun: Result<i32, Fun> = Err(Fun(1));
        let new_error = fun.context("Hello world!");

        assert!(new_error.as_ref().unwrap_err().is::<Fun>());
        assert_eq!(
            new_error.as_ref().unwrap_err().downcast_ref::<Fun>(),
            Some(&Fun(1))
        );

        let new_new_error = new_error.context("Hey there!");

        assert!(new_new_error.as_ref().unwrap_err().is::<Fun>());
        assert_eq!(
            new_new_error.as_ref().unwrap_err().downcast_ref::<Fun>(),
            Some(&Fun(1))
        );
    }

    /// A terse error whose detail lives in its [`Error::source`](core::error::Error::source).
    #[derive(Debug)]
    struct DispatchFailure {
        source: ConnectorError,
    }

    impl core::fmt::Display for DispatchFailure {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            f.write_str("dispatch failure")
        }
    }

    impl core::error::Error for DispatchFailure {
        fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
            Some(&self.source)
        }
    }

    #[derive(Debug)]
    struct ConnectorError(&'static str);

    impl core::fmt::Display for ConnectorError {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            f.write_str(self.0)
        }
    }

    impl core::error::Error for ConnectorError {}

    fn dispatch_failure() -> BevyError {
        dispatch_failure_with("no credentials provided")
    }

    fn dispatch_failure_with(reason: &'static str) -> BevyError {
        BevyError::from(DispatchFailure {
            source: ConnectorError(reason),
        })
    }

    #[test]
    fn inner() {
        let error = dispatch_failure();
        assert!(error.inner().is::<DispatchFailure>());
        assert!(error.into_inner().downcast::<DispatchFailure>().is_ok());
    }

    #[test]
    fn chain() {
        let messages: Vec<_> = dispatch_failure()
            .chain()
            .map(ToString::to_string)
            .collect();
        assert_eq!(messages, ["dispatch failure", "no credentials provided"]);
    }

    #[test]
    fn display_source_chain() {
        assert!(dispatch_failure().to_string().starts_with(
            "dispatch failure

Caused by:
    no credentials provided"
        ));

        let with_context = Err::<(), _>(dispatch_failure())
            .context("failed to upload")
            .unwrap_err();
        assert!(with_context.to_string().starts_with(
            "failed to upload: dispatch failure

Caused by:
    no credentials provided"
        ));

        let without_source = Err::<(), _>(core::fmt::Error)
            .context("failed to upload")
            .unwrap_err();
        assert!(without_source
            .to_string()
            .starts_with("failed to upload: an error occurred when formatting an argument"));
    }

    #[test]
    fn display_alternate_is_inline() {
        let error = Err::<(), _>(dispatch_failure())
            .context("failed to upload")
            .unwrap_err();
        assert_eq!(
            alloc::format!("{error:#}"),
            "failed to upload: dispatch failure: no credentials provided"
        );
    }

    #[test]
    fn display_multiline_cause() {
        assert!(
            dispatch_failure_with("no credentials provided\ncheck your profile")
                .to_string()
                .starts_with(
                    "dispatch failure

Caused by:
    no credentials provided
    check your profile"
                )
        );
    }

    #[test]
    fn bevy_errors_print_their_own_causes() {
        let mut world = crate::world::World::new();
        let entity = world.spawn_empty().id();
        world.despawn(entity);
        let error = BevyError::from(world.try_despawn(entity).unwrap_err());

        let message = error.to_string();
        assert!(message.starts_with("Could not despawn entity: Entity despawned"));
        assert!(!message.contains("Caused by:"));
    }
}
