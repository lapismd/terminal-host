use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

/// Immutable launch policy supplied by the native host, never a terminal client.
#[derive(Clone, Debug)]
pub struct ShellCommand {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
    /// Which of the host process's environment the shell inherits.
    pub inherit: EnvInherit,
}

/// Inherited environment for a launch. `Only` clears the host environment and
/// passes just the named variables that are set, so host secrets stay out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum EnvInherit {
    #[default]
    All,
    Only(Vec<OsString>),
}

impl ShellCommand {
    /// Preserve the service's original login-interactive launch defaults.
    pub fn login_interactive(program: &Path) -> Self {
        Self {
            program: program.into(),
            args: vec!["-il".into()],
            env: Vec::new(),
            inherit: EnvInherit::All,
        }
    }
}
