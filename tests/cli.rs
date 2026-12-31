use std::process::{Command, Output};

fn run(tz: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tzutil"))
        .env_clear()
        .env("TZ", tz)
        .output()
        .unwrap()
}

#[test]
fn explicit_name_wins() {
    for (input, expected) in [
        ("UTC", "UTC"),
        (":US/Mountain", "US/Mountain"),
        ("posix/Europe/London", "Europe/London"),
        ("America/New_York", "America/New_York"),
    ] {
        let out = run(input);
        assert!(out.status.success());
        assert_eq!(out.stdout, format!("{expected}\n").as_bytes());
        assert!(out.stderr.is_empty());
    }
}

#[test]
fn invalid_override_never_selects_host() {
    for input in [
        "",
        " ",
        "UTC\n",
        "Africa/Atlantis",
        "/etc/localtime",
        "UTC0",
        "right/UTC",
        "Factory",
        "posixrules",
        ":posix/posix/UTC",
    ] {
        let out = run(input);
        assert_eq!(out.status.code(), Some(1), "{input:?}");
        assert!(out.stdout.is_empty());
        assert!(out.stderr.starts_with(b"ERROR: "));
    }
}
