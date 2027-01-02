use std::{env, ffi::OsString};

pub(crate) mod install;

pub(crate) fn program() -> OsString {
    env::var_os("BEVY_CLI_CARGO").unwrap_or("cargo".into())
}
