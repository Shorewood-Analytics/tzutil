# tzutil

This utility finds the current time zone so it can be stashed dynamically against the TZ variable.

libc takes the zone from `/etc/localtime` ([tzset(3)](https://man7.org/linux/man-pages/man3/tzset.3.html)), so tzutil reads it first. It tries, in order:

1. the `/etc/localtime` symlink target
2. `/etc/timezone`, when `/etc/localtime` is missing or does not name a zone.
   If `/etc/localtime` is a file (a copy, or a link outside zoneinfo) whose current rules differ from those of the zone `/etc/timezone` names, tzutil exits with an error instead of printing the stale name. The current rules are the POSIX TZ string at the end of a TZif file. Byte differences alone are not a conflict, because a host's file mounted into a container often comes from another tzdata build.
3. `timedatectl show -p Timezone --value`
4. the [`iana-time-zone`](https://docs.rs/iana-time-zone) crate, as a last-resort fallback

A stale `/etc/timezone` beside a `/etc/localtime` symlink is ignored with a warning on stderr. This is what `timedatectl set-timezone` leaves on Debian 12, which updates only the symlink. When the two files name aliases of the same zone (`US/Mountain` and `America/Denver`), the symlink's name is printed without a warning.

Limits:

- With `/etc/localtime` missing, libc uses UTC, but tzutil still prints the zone in `/etc/timezone`. Mounting `/etc/timezone` into a container is a common way to pass a zone in.
- A name that cannot be checked is printed as it is. That includes a name with no installed zone file, or a file without a TZif footer. Names are checked for format only, so a dangling `/etc/localtime` symlink's name is printed too.
- Only the zone goes to stdout. Warnings and errors go to stderr, and an error exits 1. `export TZ=$(tzutil)` then sets an empty `TZ`, which glibc treats as UTC, so check the exit status.

## Build & run

```sh
cargo build --release
./target/release/tzutil
```

## Test

```sh
cargo test
```
