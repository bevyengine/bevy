//! Runs other programs, such as `cargo`.

use core::fmt;
use std::{
    ffi::{OsStr, OsString},
    process::{Command, ExitStatus},
};

use anyhow::Context;
use cargo::install::AutoInstall;

pub(crate) mod cargo;

/// A package that `cargo install` can install.
#[derive(Debug, Default)]
pub(crate) struct Package {
    /// The name of the package.
    pub(crate) name: OsString,
}

/// A [`Command`] that can install its program.
pub(crate) struct CommandExt {
    /// The package that the program can be installed with.
    package: Option<Package>,
    inner: Command,
}

impl CommandExt {
    /// Creates a command for the given program.
    pub(crate) fn new<S: AsRef<OsStr>>(program: S) -> Self {
        Self {
            package: None,
            inner: Command::new(program),
        }
    }

    /// Defines the package that is installed when the program is missing.
    pub(crate) fn require_package(&mut self, package: Package) -> &mut Self {
        self.package = Some(package);
        self
    }

    /// Adds an argument.
    pub(crate) fn arg<S: AsRef<OsStr>>(&mut self, arg: S) -> &mut Self {
        self.inner.arg(arg);
        self
    }

    /// Adds multiple arguments.
    pub(crate) fn args<I, S>(&mut self, args: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.inner.args(args);
        self
    }

    /// Runs the command and waits for it to succeed. When it fails because its program is missing,
    /// installs that and tries again.
    pub(crate) fn ensure_status(
        &mut self,
        auto_install: AutoInstall,
    ) -> anyhow::Result<ExitStatus> {
        let mut status = self.inner.status();
        if !status.as_ref().is_ok_and(ExitStatus::success)
            && let Some(package) = &self.package
            && cargo::install::if_needed(self.inner.get_program(), package, auto_install)?
        {
            status = self.inner.status();
        }
        let status = status.with_context(|| format!("cannot run `{self}`"))?;
        anyhow::ensure!(status.success(), "`{self}` failed with {status}");
        Ok(status)
    }
}

impl fmt::Display for CommandExt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.inner.get_program().to_string_lossy())?;
        self.inner
            .get_args()
            .try_for_each(|arg| write!(f, " {}", arg.to_string_lossy()))
    }
}
