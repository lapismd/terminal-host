use lapis_terminal_service::{EnvInherit, PtyService, ShellCommand};
use std::{
    path::Path,
    time::{Duration, Instant},
};

fn collect(service: &PtyService, id: uuid::Uuid) -> (String, Option<i32>) {
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut cursor = 0;
    let mut bytes = Vec::new();
    loop {
        let output = service
            .read(id, cursor, Duration::from_millis(100))
            .unwrap();
        cursor = output.cursor;
        bytes.extend(output.bytes);
        if !output.running {
            return (
                String::from_utf8_lossy(&bytes).into_owned(),
                output.exit_code,
            );
        }
        assert!(Instant::now() < deadline, "shell did not finish");
    }
}

#[test]
fn host_arguments_and_environment_reach_a_real_pty_without_interpolation() {
    let root = tempfile::tempdir().unwrap();
    let mut command = ShellCommand::login_interactive(Path::new("/bin/bash"));
    command.args = ["--noprofile", "--norc", "-ic", "test -t 0 && test -t 1 || exit 1; printf '%s\\n' \"$HOST_VALUE\"; printf '%s:%s:%s\\n' \"$TERM\" \"$COLORTERM\" \"$TERM_PROGRAM\"; exit 7"].map(Into::into).into();
    command.env.push((
        "HOST_VALUE".into(),
        "literal $(touch SHOULD_NOT_EXIST) `echo nope` spaces".into(),
    ));
    for name in ["TERM", "COLORTERM", "TERM_PROGRAM"] {
        command.env.push((name.into(), "wrong".into()));
    }
    let service = PtyService::with_command(root.path(), command).unwrap();
    let id = service.create(None, 80, 24).unwrap();
    let (output, code) = collect(&service, id);
    assert!(
        output.contains("literal $(touch SHOULD_NOT_EXIST) `echo nope` spaces\r\n"),
        "{output}"
    );
    assert!(
        output.contains("xterm-256color:truecolor:lapis-terminal"),
        "{output}"
    );
    assert!(!root.path().join("SHOULD_NOT_EXIST").exists());
    assert_eq!(code, Some(7));
}

#[test]
fn existing_constructor_retains_login_interactive_shell() {
    let root = tempfile::tempdir().unwrap();
    let service = PtyService::new(root.path(), Path::new("/bin/bash")).unwrap();
    let id = service.create(None, 80, 24).unwrap();
    service
        .write(
            id,
            b"shopt -q login_shell && [[ $- == *i* ]] && printf 'LOGIN_INTERACTIVE_OK\\n'; exit\n",
        )
        .unwrap();
    assert!(collect(&service, id).0.contains("LOGIN_INTERACTIVE_OK\r\n"));
}

#[test]
fn custom_command_still_requires_an_absolute_program() {
    let root = tempfile::tempdir().unwrap();
    assert!(
        PtyService::with_command(
            root.path(),
            ShellCommand::login_interactive(Path::new("bash"))
        )
        .is_err()
    );
}

#[test]
fn a_per_session_command_overrides_the_service_default_for_that_launch_only() {
    let root = tempfile::tempdir().unwrap();
    let service = PtyService::new(root.path(), Path::new("/bin/bash")).unwrap();
    let mut command = ShellCommand::login_interactive(Path::new("/bin/sh"));
    command.args = ["-c", "printf 'PER_SESSION:%s\\n' \"$LAUNCH\"; exit 3"]
        .map(Into::into)
        .into();
    command.env.push(("LAUNCH".into(), "override".into()));
    let custom = service.create_with(None, 80, 24, &command).unwrap();
    let (output, code) = collect(&service, custom);
    assert!(output.contains("PER_SESSION:override\r\n"), "{output}");
    assert_eq!(code, Some(3));

    let default = service.create(None, 80, 24).unwrap();
    service
        .write(
            default,
            b"shopt -q login_shell && printf 'DEFAULT_SHELL_OK:%s\\n' \"${LAUNCH:-unset}\"; exit\n",
        )
        .unwrap();
    assert!(
        collect(&service, default)
            .0
            .contains("DEFAULT_SHELL_OK:unset\r\n")
    );
}

#[test]
fn a_per_session_command_requires_an_absolute_program_and_the_admitted_cwd() {
    let root = tempfile::tempdir().unwrap();
    let service = PtyService::new(root.path(), Path::new("/bin/bash")).unwrap();
    let relative = ShellCommand::login_interactive(Path::new("bash"));
    assert!(service.create_with(None, 80, 24, &relative).is_err());
    let absolute = ShellCommand::login_interactive(Path::new("/bin/sh"));
    assert!(service.create_with(Some(".."), 80, 24, &absolute).is_err());
}

#[test]
fn an_inherit_allowlist_keeps_other_host_variables_out_of_the_shell() {
    // Set once for this test binary; no other test reads these names.
    unsafe {
        std::env::set_var("LAPIS_TEST_HOST_SECRET", "leaked-secret");
        std::env::set_var("LAPIS_TEST_ALLOWED", "kept-value");
    }
    let root = tempfile::tempdir().unwrap();
    let service = PtyService::new(root.path(), Path::new("/bin/bash")).unwrap();
    let mut command = ShellCommand::login_interactive(Path::new("/bin/sh"));
    command.args = [
        "-c",
        "printf 'SECRET:%s ALLOWED:%s HOST:%s TERM:%s\\n' \"${LAPIS_TEST_HOST_SECRET:-unset}\" \"${LAPIS_TEST_ALLOWED:-unset}\" \"${HOST_SET:-unset}\" \"$TERM\"",
    ]
    .map(Into::into)
    .into();
    command.env.push(("HOST_SET".into(), "explicit".into()));
    command.inherit = EnvInherit::Only(vec![
        "LAPIS_TEST_ALLOWED".into(),
        "LAPIS_TEST_MISSING".into(),
    ]);
    let id = service.create_with(None, 80, 24, &command).unwrap();
    let (output, _) = collect(&service, id);
    assert!(
        output.contains("SECRET:unset ALLOWED:kept-value HOST:explicit TERM:xterm-256color\r\n"),
        "{output}"
    );

    command.inherit = EnvInherit::All;
    let id = service.create_with(None, 80, 24, &command).unwrap();
    assert!(collect(&service, id).0.contains("SECRET:leaked-secret"));
}
