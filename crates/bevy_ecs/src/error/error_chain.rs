use core::{
    error::Error,
    fmt::{Display, Formatter, Result},
};

/// Displays an error followed by each of its [`Error::source`] causes on one line, ie `a: b: c`.
///
/// Bevy errors print their cause in their own message rather than returning it from
/// [`Error::source`], so nothing is printed twice. Some third-party errors only print a short
/// message and return their cause from [`Error::source`], so a Bevy error wrapping one should
/// print it with this instead.
///
/// # Examples
///
/// ```
/// # use bevy_ecs::error::ErrorChain;
/// #[derive(Debug, thiserror::Error)]
/// #[error("connection failed")]
/// struct ConnectionError(#[source] std::io::Error);
///
/// #[derive(Debug, thiserror::Error)]
/// #[error("Could not fetch asset: {}", ErrorChain(.0))]
/// struct FetchError(ConnectionError);
///
/// let error = FetchError(ConnectionError(std::io::Error::other("timed out")));
/// assert_eq!(
///     error.to_string(),
///     "Could not fetch asset: connection failed: timed out"
/// );
/// ```
#[derive(Debug, Clone, Copy)]
pub struct ErrorChain<'a>(pub &'a (dyn Error + 'static));

impl Display for ErrorChain<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> Result {
        write!(f, "{}", self.0)?;
        let mut source = self.0.source();
        while let Some(cause) = source {
            write!(f, ": {cause}")?;
            source = cause.source();
        }
        Ok(())
    }
}
