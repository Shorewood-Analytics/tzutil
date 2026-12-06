# tzutil

This utility finds the current time zone so it can be stashed dynamically against the TZ variable.

libc takes the zone from `/etc/localtime` ([tzset(3)](https://man7.org/linux/man-pages/man3/tzset.3.html)), so that file decides. tzutil tries, in order:

1. the `/etc/localtime` symlink target
2. `/etc/timezone`, when `/etc/localtime` is missing or does not name a zone.
   If `/etc/localtime` is a file (a copy, or a link outside zoneinfo) whose data differs from the zone `/etc/timezone` names, tzutil exits with an error instead of printing the stale name.
3. `timedatectl show -p Timezone --value`
4. the [`iana-time-zone`](https://docs.rs/iana-time-zone) crate, as a last-resort fallback

A stale `/etc/timezone` beside a `/etc/localtime` symlink is ignored with a warning on stderr. This is what `timedatectl set-timezone` leaves on Debian 12, which updates only the symlink.

## Build & run

```sh
cargo build --release
./target/release/tzutil
```

## Test

```sh
cargo test
```
