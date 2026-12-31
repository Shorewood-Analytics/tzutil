# tzutil

Run `tzutil` without arguments to print one configured IANA time zone and a newline.
Success exits 0. Detection failure exits 1 with an error on stderr and empty stdout.
The utility never edits configuration, writes an environment file, or looks up a location.

## Bootstrap

Build with a current stable Rust toolchain and the committed lockfile.

```sh
cargo build --release --locked
zone=$(./target/release/tzutil) || exit 1
export TZ="$zone"
```

Run this on the intended host before starting containers. For Compose, pass
`TZ: "${TZ:?set TZ on the host}"` under the service's `environment`.
A UTC container reports its own configuration. For a remote installation, supply
the site's known zone explicitly, for example `TZ=America/Denver tzutil`.
For Home Assistant, use the validated site value for the application's
`time_zone` setting when provisioning it. A process environment variable alone
doesn't establish the site's location. Consumers need their own compatible rules
and alias data to apply offsets and daylight saving time.

For Rust, pin the reviewed checkout in your build and use
`tzutil = { path = "../tzutil", version = "=0.2.0" }` under dependencies.
Call `tzutil::get_system_timezone() -> Result<String, String>` for detection
or `tzutil::is_valid_iana_tz(&str) -> bool` for strict identifier validation.

## Resolution

1. An explicit `TZ` wins. Accept a case-sensitive name or link, optionally
   prefixed by a colon. Empty, unknown, absolute path and unsupported POSIX
   rule values fail immediately. Unset `TZ` to inspect the host.
2. Prefer trimmed `/etc/timezone`, then the first recognized name in the
   `/etc/localtime` symlink chain (up to 40 hops). A named target works even
   when its data file is missing. Copied files alone cannot identify a zone.
3. On Linux, try `/usr/bin/timedatectl show -p Timezone --value` with a
   five-second timeout, then use the platform fallback from
   [iana-time-zone](https://docs.rs/iana-time-zone/0.1.65/iana_time_zone/)
   on supported systems, including Core Foundation on macOS.
   Missing or unrecognized host candidates fall through. No default is invented.

Strip one `posix/` prefix. Reject `right/`, TZif leap records, `posixrules`,
`localtime` and the unconfigured `Factory` placeholder. These are errors even
when another host source appears valid. An explicit override skips host checks.

Exact names and aliases (including `UTC`, `Etc/UTC` and `US/Mountain`) are
preserved. [jiff-tzdb 1.0.0](https://docs.rs/jiff-tzdb/1.0.0/jiff_tzdb/)
embeds [IANA 2026f](https://data.iana.org/time-zones/releases/tzdata2026f.tar.gz).
Membership works offline without installed tzdata. When upgrading, update the
exact dependency, lockfile and documented release together and rerun tests.

## Development

Use `just build`, `just test`, `just lint`, `just package` (clean checkout)
or `just install`. Direct Cargo commands are listed in the justfile.
For a static Linux x86-64 bootstrap binary, install the Rust target with
`rustup target add x86_64-unknown-linux-musl` and run
`cargo build --release --locked --target x86_64-unknown-linux-musl`.
