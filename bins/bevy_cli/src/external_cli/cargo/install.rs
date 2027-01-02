use std::{
    ffi::OsStr,
    io::{self, IsTerminal, Write},
    process::Command,
};

use crate::external_cli::{CommandExt, Package};

/// Whether to install missing programs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AutoInstall {
    /// Ask the user first.
    AskUser,
    /// Install without asking.
    Always,
}

impl AutoInstall {
    /// Returns whether to install, and asks the user with `prompt` when that is needed. It is an error
    /// when nobody can answer.
    #[expect(clippy::print_stderr, reason = "This is a question to the user.")]
    pub(crate) fn confirm(self, prompt: &str) -> anyhow::Result<bool> {
        if self == Self::Always {
            return Ok(true);
        }
        anyhow::ensure!(
            io::stdin().is_terminal(),
            "{prompt} Nobody can answer here, so use `--yes` to confirm"
        );
        eprint!("{prompt} [y/N] ");
        io::stderr().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        Ok(matches!(answer.trim().to_lowercase().as_str(), "y" | "yes"))
    }
}

/// Checks whether the program is installed, by asking for its version.
pub(crate) fn is_installed<P: AsRef<OsStr>>(program: P) -> bool {
    let output = Command::new(program).arg("--version").output();
    output.is_ok_and(|output| output.status.success())
}

/// Installs the program if it is missing. Returns whether it was.
pub(crate) fn if_needed(
    program: &OsStr,
    package: &Package,
    auto_install: AutoInstall,
) -> anyhow::Result<bool> {
    if is_installed(program) {
        return Ok(false);
    }
    let program = program.to_string_lossy();
    let name = package.name.to_string_lossy();
    let prompt = format!("`{program}` is missing. Install it with `cargo install {name}`?");
    anyhow::ensure!(
        auto_install.confirm(&prompt)?,
        "`{program}` is needed for this"
    );
    CommandExt::new(super::program())
        .args(["install", "--locked"])
        .arg(&package.name)
        .ensure_status(auto_install)?;
    Ok(true)
}
