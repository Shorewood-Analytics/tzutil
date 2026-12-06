use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Detects the host's configured IANA timezone.
///
/// libc reads /etc/localtime (tzset(3), localtime(5)), so that file decides:
/// 1. /etc/localtime symlink target
/// 2. /etc/timezone, when /etc/localtime is missing or does not name a zone.
///    If /etc/localtime is a file (a copy, or a link outside zoneinfo) whose
///    data differs from the zone /etc/timezone names, the stale name is not
///    printed: this is an error.
/// 3. timedatectl show -p Timezone --value
/// 4. iana-time-zone crate (fallback; native equivalent of Python's tzlocal)
///
/// A stale /etc/timezone beside a /etc/localtime symlink (as left by
/// `timedatectl set-timezone` on Debian 12) is ignored with a warning.
pub fn get_system_timezone() -> Result<String, String> {
    let zoneinfo = std::env::var_os("TZDIR")
        .map_or_else(|| PathBuf::from("/usr/share/zoneinfo"), PathBuf::from);
    let detection = detect_from_files(
        Path::new("/etc/localtime"),
        Path::new("/etc/timezone"),
        &zoneinfo,
    );
    let (tz, warning) = resolve(detection, || {
        detect_from_timedatectl().or_else(detect_from_iana_crate)
    })?;
    if let Some(warning) = warning {
        eprintln!("WARNING: {warning}");
    }
    Ok(tz)
}

/// Uses the fallback sources only when the files name no zone. A conflict is
/// final: the iana-time-zone fallback would read the same stale /etc/timezone.
fn resolve(
    detection: FileDetection,
    fallback: impl FnOnce() -> Option<String>,
) -> Result<(String, Option<String>), String> {
    match detection {
        FileDetection::Found(tz, warning) => Ok((tz, warning)),
        FileDetection::Conflict(error) => Err(error),
        FileDetection::NotFound => fallback()
            .map(|tz| (tz, None))
            .ok_or_else(|| "Could not determine system timezone from any source".to_string()),
    }
}

/// What /etc/localtime and /etc/timezone say together.
#[derive(Debug, PartialEq)]
enum FileDetection {
    /// A zone name, and a warning for stderr when /etc/timezone was ignored.
    Found(String, Option<String>),
    /// /etc/timezone names a zone whose data differs from /etc/localtime.
    Conflict(String),
    /// Neither file names a zone.
    NotFound,
}

/// Decides between /etc/localtime and /etc/timezone. `zoneinfo` is the tzdata
/// directory used to check a name from /etc/timezone against the data in
/// /etc/localtime; the paths are parameters so a synthetic root can be tested.
fn detect_from_files(localtime: &Path, timezone: &Path, zoneinfo: &Path) -> FileDetection {
    let named = detect_from_etc_timezone(timezone);
    if let Some(tz) = detect_from_etc_localtime(localtime) {
        // An alias (US/Mountain beside America/Denver) has the same data and is not stale.
        let warning = named
            .filter(|name| *name != tz && !same_data(localtime, &zoneinfo.join(name)))
            .map(|name| {
                format!(
                    "ignoring {} ({name}): {} points to {tz}, which is what libc uses",
                    timezone.display(),
                    localtime.display()
                )
            });
        return FileDetection::Found(tz, warning);
    }
    let Some(name) = named else {
        return FileDetection::NotFound;
    };
    // /etc/localtime exists but names no zone: a copied file, or a link outside zoneinfo.
    // Its data is what libc uses, so a name whose data differs is stale. A name whose
    // zone file cannot be read cannot be checked and is kept, as before.
    if fs::metadata(localtime).is_ok_and(|meta| meta.is_file()) {
        if let (Ok(local), Ok(zone)) = (fs::read(localtime), fs::read(zoneinfo.join(&name))) {
            if local != zone {
                return FileDetection::Conflict(format!(
                    "{} names {name}, but {} holds a different zone's data, and libc uses {1}; \
                     make {1} a symlink to the intended zone or correct {0}",
                    timezone.display(),
                    localtime.display()
                ));
            }
        }
    }
    FileDetection::Found(name, None)
}

/// Whether two files can both be read and hold the same bytes.
fn same_data(a: &Path, b: &Path) -> bool {
    matches!((fs::read(a), fs::read(b)), (Ok(x), Ok(y)) if x == y)
}

fn detect_from_etc_timezone(path: &Path) -> Option<String> {
    let tz = fs::read_to_string(path).ok()?.trim().to_string();
    is_valid_iana_tz(&tz).then_some(tz)
}

/// Upper bound on symlink hops followed from /etc/localtime (matches Linux's
/// MAXSYMLINKS), so a link loop terminates instead of spinning forever.
const MAX_SYMLINK_HOPS: usize = 40;

/// Follows the /etc/localtime symlink chain and returns the zone name from the
/// first hop whose target is a valid zoneinfo path. Stopping at the first such
/// hop (rather than canonicalizing) keeps aliases like `US/Mountain` intact.
fn detect_from_etc_localtime(path: &Path) -> Option<String> {
    let mut current = path.to_path_buf();
    for _ in 0..MAX_SYMLINK_HOPS {
        let target = fs::read_link(&current).ok()?;
        if let Some(tz) = extract_tz_from_zoneinfo_path(&target).filter(|tz| is_valid_iana_tz(tz)) {
            return Some(tz);
        }
        // Relative targets are relative to the directory holding the link.
        current = current.parent().unwrap_or(Path::new("")).join(&target);
    }
    None
}

/// Extracts the IANA timezone name from a zoneinfo path, e.g.
/// `/usr/share/zoneinfo/America/Denver` -> `America/Denver`.
///
/// A leading `posix/` directory is dropped: `posix/` zones are the plain
/// zones under another path, and `posix/America/Denver` is not an IANA ID.
/// `right/` (leap-second) zones are kept as-is on purpose: they keep a
/// different clock, so stripping them would shift `TZ` by the leap seconds.
fn extract_tz_from_zoneinfo_path(path: &Path) -> Option<String> {
    const MARKER: &str = "/zoneinfo/";
    let path_str = path.to_str()?;
    let idx = path_str.find(MARKER)?;
    let tz = &path_str[idx + MARKER.len()..];
    let tz = tz.strip_prefix("posix/").unwrap_or(tz);
    (!tz.is_empty()).then(|| tz.to_string())
}

fn detect_from_timedatectl() -> Option<String> {
    let output = Command::new("timedatectl")
        .args(["show", "-p", "Timezone", "--value"])
        .output()
        .ok()?;
    parse_timedatectl_output(output.status.success(), &output.stdout)
}

fn parse_timedatectl_output(success: bool, stdout: &[u8]) -> Option<String> {
    if !success {
        return None;
    }
    let tz = String::from_utf8_lossy(stdout).trim().to_string();
    is_valid_iana_tz(&tz).then_some(tz)
}

fn detect_from_iana_crate() -> Option<String> {
    let tz = iana_time_zone::get_timezone().ok()?;
    is_valid_iana_tz(&tz).then_some(tz)
}

/// Validates that a string matches IANA timezone format.
///
/// IANA timezones are typically Continent/City or have multiple parts.
/// Examples: America/Denver, Europe/London, UTC, Etc/UTC, Etc/GMT+5
fn is_valid_iana_tz(tz: &str) -> bool {
    fn is_valid_component(part: &str) -> bool {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+'))
    }

    if tz.is_empty() {
        return false;
    }
    if tz.contains('/') {
        tz.split('/').all(is_valid_component)
    } else {
        is_valid_component(tz)
    }
}

fn main() {
    match get_system_timezone() {
        Ok(tz) => println!("{tz}"),
        Err(e) => {
            eprintln!("ERROR: {e}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use tempfile::tempdir;

    /// Writes a fake tzdata file at `<root>/usr/share/zoneinfo/<zone>`,
    /// creating its parent directories, and returns its path.
    fn fake_zone(root: &Path, zone: &str) -> PathBuf {
        let path = root.join("usr/share/zoneinfo").join(zone);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, format!("fake tzdata for {zone}")).unwrap();
        path
    }

    mod is_valid_iana_tz_tests {
        use super::*;

        #[test]
        fn valid_two_part_timezone() {
            assert!(is_valid_iana_tz("America/Denver"));
            assert!(is_valid_iana_tz("Europe/London"));
            assert!(is_valid_iana_tz("Asia/Tokyo"));
        }

        #[test]
        fn valid_three_part_timezone() {
            assert!(is_valid_iana_tz("America/Argentina/Buenos_Aires"));
            assert!(is_valid_iana_tz("America/Indiana/Indianapolis"));
        }

        #[test]
        fn valid_single_part_timezone() {
            assert!(is_valid_iana_tz("UTC"));
            assert!(is_valid_iana_tz("GMT"));
        }

        #[test]
        fn timezone_with_underscores() {
            assert!(is_valid_iana_tz("America/Los_Angeles"));
            assert!(is_valid_iana_tz("America/New_York"));
        }

        #[test]
        fn timezone_with_hyphen_and_plus() {
            assert!(is_valid_iana_tz("Etc/GMT+5"));
        }

        #[test]
        fn invalid_empty_string() {
            assert!(!is_valid_iana_tz(""));
        }

        #[test]
        fn invalid_with_spaces() {
            assert!(!is_valid_iana_tz("America/ Denver"));
        }

        #[test]
        fn invalid_special_characters() {
            assert!(!is_valid_iana_tz("America/Den@ver"));
        }
    }

    mod detect_from_etc_timezone_tests {
        use super::*;

        #[test]
        fn reads_and_trims_valid_contents() {
            let dir = tempdir().unwrap();
            let path = dir.path().join("timezone");
            fs::write(&path, "America/Denver\n").unwrap();
            assert_eq!(
                detect_from_etc_timezone(&path),
                Some("America/Denver".to_string())
            );
        }

        #[test]
        fn trims_surrounding_whitespace() {
            let dir = tempdir().unwrap();
            let path = dir.path().join("timezone");
            fs::write(&path, "  Europe/London  \n").unwrap();
            assert_eq!(
                detect_from_etc_timezone(&path),
                Some("Europe/London".to_string())
            );
        }

        #[test]
        fn missing_file_returns_none() {
            let dir = tempdir().unwrap();
            let path = dir.path().join("does-not-exist");
            assert_eq!(detect_from_etc_timezone(&path), None);
        }

        #[test]
        fn invalid_contents_returns_none() {
            let dir = tempdir().unwrap();
            let path = dir.path().join("timezone");
            fs::write(&path, "not a timezone!!").unwrap();
            assert_eq!(detect_from_etc_timezone(&path), None);
        }
    }

    mod zoneinfo_path_tests {
        use super::*;

        #[test]
        fn extracts_two_part_zone() {
            let path = Path::new("/usr/share/zoneinfo/America/Los_Angeles");
            assert_eq!(
                extract_tz_from_zoneinfo_path(path),
                Some("America/Los_Angeles".to_string())
            );
        }

        #[test]
        fn extracts_three_part_zone() {
            let path = Path::new("/usr/share/zoneinfo/America/Argentina/Buenos_Aires");
            assert_eq!(
                extract_tz_from_zoneinfo_path(path),
                Some("America/Argentina/Buenos_Aires".to_string())
            );
        }

        #[test]
        fn missing_marker_returns_none() {
            let path = Path::new("/some/other/path");
            assert_eq!(extract_tz_from_zoneinfo_path(path), None);
        }

        #[test]
        fn symlink_target_is_resolved_end_to_end() {
            let dir = tempdir().unwrap();
            let target = fake_zone(dir.path(), "America/Los_Angeles");

            let link = dir.path().join("localtime");
            symlink(&target, &link).unwrap();

            assert_eq!(
                detect_from_etc_localtime(&link),
                Some("America/Los_Angeles".to_string())
            );
        }

        #[test]
        fn posix_prefix_is_stripped() {
            assert_eq!(
                extract_tz_from_zoneinfo_path(Path::new(
                    "/usr/share/zoneinfo/posix/America/Denver"
                )),
                Some("America/Denver".to_string())
            );
            assert_eq!(
                extract_tz_from_zoneinfo_path(Path::new("../usr/share/zoneinfo/posix/Etc/UTC")),
                Some("Etc/UTC".to_string())
            );
        }

        #[test]
        fn right_prefix_is_kept() {
            assert_eq!(
                extract_tz_from_zoneinfo_path(Path::new(
                    "/usr/share/zoneinfo/right/America/Denver"
                )),
                Some("right/America/Denver".to_string())
            );
        }

        #[test]
        fn posix_like_names_are_not_mangled() {
            assert_eq!(
                extract_tz_from_zoneinfo_path(Path::new("/usr/share/zoneinfo/posixrules")),
                Some("posixrules".to_string())
            );
            assert_eq!(
                extract_tz_from_zoneinfo_path(Path::new("/usr/share/zoneinfo/posix/")),
                None
            );
        }

        #[test]
        fn posix_symlink_end_to_end() {
            let dir = tempdir().unwrap();
            let target = fake_zone(dir.path(), "posix/America/Denver");

            let link = dir.path().join("localtime");
            symlink(&target, &link).unwrap();

            assert_eq!(
                detect_from_etc_localtime(&link),
                Some("America/Denver".to_string())
            );
        }

        #[test]
        fn two_hop_relative_chain_is_followed() {
            let dir = tempdir().unwrap();
            let target = fake_zone(dir.path(), "America/Denver");

            // localtime -> tz-current (relative) -> .../zoneinfo/America/Denver
            let middle = dir.path().join("tz-current");
            symlink(&target, &middle).unwrap();
            let link = dir.path().join("localtime");
            symlink("tz-current", &link).unwrap();

            assert_eq!(
                detect_from_etc_localtime(&link),
                Some("America/Denver".to_string())
            );
        }

        #[test]
        fn relative_hop_resolves_against_its_own_links_directory() {
            let dir = tempdir().unwrap();
            fake_zone(dir.path(), "Asia/Tokyo");

            // localtime -> var/lib/tz/a (absolute) -> b (relative to var/lib/tz)
            //   -> ../../../usr/share/zoneinfo/Asia/Tokyo (relative to var/lib/tz)
            let lib = dir.path().join("var/lib/tz");
            fs::create_dir_all(&lib).unwrap();
            symlink("../../../usr/share/zoneinfo/Asia/Tokyo", lib.join("b")).unwrap();
            symlink("b", lib.join("a")).unwrap();
            let link = dir.path().join("localtime");
            symlink(lib.join("a"), &link).unwrap();

            assert_eq!(
                detect_from_etc_localtime(&link),
                Some("Asia/Tokyo".to_string())
            );
        }

        #[test]
        fn three_hop_absolute_chain_is_followed() {
            let dir = tempdir().unwrap();
            let target = fake_zone(dir.path(), "Europe/London");

            let lib = dir.path().join("var/lib");
            fs::create_dir_all(&lib).unwrap();
            let second = lib.join("tzlink2");
            symlink(&target, &second).unwrap();
            let first = lib.join("tzlink1");
            symlink(&second, &first).unwrap();
            let link = dir.path().join("localtime");
            symlink(&first, &link).unwrap();

            assert_eq!(
                detect_from_etc_localtime(&link),
                Some("Europe/London".to_string())
            );
        }

        #[test]
        fn first_zoneinfo_hop_wins_so_aliases_are_kept() {
            let dir = tempdir().unwrap();
            let zoneinfo = dir.path().join("usr/share/zoneinfo");
            fake_zone(dir.path(), "America/Denver");
            fs::create_dir_all(zoneinfo.join("US")).unwrap();
            symlink("../America/Denver", zoneinfo.join("US/Mountain")).unwrap();

            let link = dir.path().join("localtime");
            symlink(zoneinfo.join("US/Mountain"), &link).unwrap();

            assert_eq!(
                detect_from_etc_localtime(&link),
                Some("US/Mountain".to_string())
            );
        }

        #[test]
        fn symlink_loop_returns_none() {
            let dir = tempdir().unwrap();
            let a = dir.path().join("a");
            let b = dir.path().join("b");
            symlink(&b, &a).unwrap();
            symlink(&a, &b).unwrap();
            assert_eq!(detect_from_etc_localtime(&a), None);
        }

        #[test]
        fn non_symlink_returns_none() {
            let dir = tempdir().unwrap();
            let path = dir.path().join("localtime");
            fs::write(&path, "not a symlink").unwrap();
            assert_eq!(detect_from_etc_localtime(&path), None);
        }

        #[test]
        fn missing_path_returns_none() {
            let dir = tempdir().unwrap();
            let path = dir.path().join("does-not-exist");
            assert_eq!(detect_from_etc_localtime(&path), None);
        }
    }

    mod timedatectl_tests {
        use super::*;

        #[test]
        fn successful_output_is_used() {
            assert_eq!(
                parse_timedatectl_output(true, b"Asia/Tokyo\n"),
                Some("Asia/Tokyo".to_string())
            );
        }

        #[test]
        fn failed_command_returns_none() {
            assert_eq!(parse_timedatectl_output(false, b"Asia/Tokyo\n"), None);
        }

        #[test]
        fn empty_output_returns_none() {
            assert_eq!(parse_timedatectl_output(true, b""), None);
        }

        #[test]
        fn invalid_output_returns_none() {
            assert_eq!(parse_timedatectl_output(true, b"not@valid"), None);
        }
    }

    mod detect_from_files_tests {
        use super::*;

        /// A synthetic root: (localtime path, timezone path, zoneinfo dir).
        fn paths(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
            fs::create_dir_all(root.join("etc")).unwrap();
            (
                root.join("etc/localtime"),
                root.join("etc/timezone"),
                root.join("usr/share/zoneinfo"),
            )
        }

        #[test]
        fn symlink_wins_over_a_stale_etc_timezone_with_a_warning() {
            // Debian 12 after `timedatectl set-timezone America/Denver`: the link moves, /etc/timezone does not.
            let dir = tempdir().unwrap();
            let (localtime, timezone, zoneinfo) = paths(dir.path());
            symlink(fake_zone(dir.path(), "America/Denver"), &localtime).unwrap();
            fake_zone(dir.path(), "Etc/UTC");
            fs::write(&timezone, "Etc/UTC\n").unwrap();
            match detect_from_files(&localtime, &timezone, &zoneinfo) {
                FileDetection::Found(tz, Some(warning)) => {
                    assert_eq!(tz, "America/Denver");
                    assert!(
                        warning.contains("(Etc/UTC)") && warning.contains("America/Denver"),
                        "{warning}"
                    );
                }
                other => panic!("expected America/Denver with a warning, got {other:?}"),
            }
        }

        #[test]
        fn symlink_wins_even_when_the_stale_zone_is_not_installed() {
            let dir = tempdir().unwrap();
            let (localtime, timezone, zoneinfo) = paths(dir.path());
            symlink(fake_zone(dir.path(), "America/Denver"), &localtime).unwrap();
            fs::write(&timezone, "Europe/London\n").unwrap();
            assert!(matches!(
                detect_from_files(&localtime, &timezone, &zoneinfo),
                FileDetection::Found(tz, Some(_)) if tz == "America/Denver"
            ));
        }

        #[test]
        fn agreeing_files_give_no_warning() {
            let dir = tempdir().unwrap();
            let (localtime, timezone, zoneinfo) = paths(dir.path());
            symlink(fake_zone(dir.path(), "America/Denver"), &localtime).unwrap();
            fs::write(&timezone, "America/Denver\n").unwrap();
            assert_eq!(
                detect_from_files(&localtime, &timezone, &zoneinfo),
                FileDetection::Found("America/Denver".into(), None)
            );
        }

        #[test]
        fn an_alias_with_the_same_data_gives_no_warning() {
            let dir = tempdir().unwrap();
            let (localtime, timezone, zoneinfo) = paths(dir.path());
            let denver = fake_zone(dir.path(), "America/Denver");
            let alias = fake_zone(dir.path(), "US/Mountain");
            fs::copy(&denver, &alias).unwrap();
            symlink(&denver, &localtime).unwrap();
            fs::write(&timezone, "US/Mountain\n").unwrap();
            assert_eq!(
                detect_from_files(&localtime, &timezone, &zoneinfo),
                FileDetection::Found("America/Denver".into(), None)
            );
        }

        #[test]
        fn an_invalid_etc_timezone_beside_a_symlink_is_ignored_silently() {
            let dir = tempdir().unwrap();
            let (localtime, timezone, zoneinfo) = paths(dir.path());
            symlink(fake_zone(dir.path(), "America/Denver"), &localtime).unwrap();
            fs::write(&timezone, "not a zone!\n").unwrap();
            assert_eq!(
                detect_from_files(&localtime, &timezone, &zoneinfo),
                FileDetection::Found("America/Denver".into(), None)
            );
        }

        #[test]
        fn a_copied_file_matching_etc_timezone_is_named() {
            let dir = tempdir().unwrap();
            let (localtime, timezone, zoneinfo) = paths(dir.path());
            fs::copy(fake_zone(dir.path(), "America/Denver"), &localtime).unwrap();
            fs::write(&timezone, "America/Denver\n").unwrap();
            assert_eq!(
                detect_from_files(&localtime, &timezone, &zoneinfo),
                FileDetection::Found("America/Denver".into(), None)
            );
        }

        #[test]
        fn a_copied_file_of_a_different_zone_is_a_conflict_not_a_stale_name() {
            let dir = tempdir().unwrap();
            let (localtime, timezone, zoneinfo) = paths(dir.path());
            fs::copy(fake_zone(dir.path(), "America/Denver"), &localtime).unwrap();
            fake_zone(dir.path(), "Etc/UTC");
            fs::write(&timezone, "Etc/UTC\n").unwrap();
            match detect_from_files(&localtime, &timezone, &zoneinfo) {
                FileDetection::Conflict(error) => {
                    assert!(error.contains("names Etc/UTC"), "{error}")
                }
                other => panic!("expected a conflict, got {other:?}"),
            }
        }

        #[test]
        fn a_link_outside_zoneinfo_is_checked_like_a_copy() {
            let dir = tempdir().unwrap();
            let (localtime, timezone, zoneinfo) = paths(dir.path());
            let custom = dir.path().join("opt/custom-zone");
            fs::create_dir_all(custom.parent().unwrap()).unwrap();
            fs::write(&custom, "custom tzdata").unwrap();
            symlink(&custom, &localtime).unwrap();
            fake_zone(dir.path(), "Etc/UTC");
            fs::write(&timezone, "Etc/UTC\n").unwrap();
            assert!(matches!(
                detect_from_files(&localtime, &timezone, &zoneinfo),
                FileDetection::Conflict(_)
            ));
        }

        #[test]
        fn a_copied_file_with_an_uncheckable_name_keeps_the_name() {
            // No tzdata for the named zone: it cannot be compared, so it is used as before.
            let dir = tempdir().unwrap();
            let (localtime, timezone, zoneinfo) = paths(dir.path());
            fs::write(&localtime, "copied tzdata").unwrap();
            fs::write(&timezone, "America/Denver\n").unwrap();
            assert_eq!(
                detect_from_files(&localtime, &timezone, &zoneinfo),
                FileDetection::Found("America/Denver".into(), None)
            );
        }

        #[test]
        fn a_missing_localtime_falls_back_to_etc_timezone() {
            let dir = tempdir().unwrap();
            let (localtime, timezone, zoneinfo) = paths(dir.path());
            fs::write(&timezone, "America/Denver\n").unwrap();
            assert_eq!(
                detect_from_files(&localtime, &timezone, &zoneinfo),
                FileDetection::Found("America/Denver".into(), None)
            );
        }

        #[test]
        fn nothing_configured_is_not_found() {
            let dir = tempdir().unwrap();
            let (localtime, timezone, zoneinfo) = paths(dir.path());
            fs::write(&localtime, "copied tzdata").unwrap();
            assert_eq!(
                detect_from_files(&localtime, &timezone, &zoneinfo),
                FileDetection::NotFound
            );
        }
    }

    mod resolve_tests {
        use super::*;

        #[test]
        fn a_conflict_is_an_error_and_skips_the_fallbacks() {
            let result = resolve(FileDetection::Conflict("stale".into()), || {
                panic!("fallback must not run")
            });
            assert_eq!(result, Err("stale".to_string()));
        }

        #[test]
        fn a_found_zone_skips_the_fallbacks_and_keeps_its_warning() {
            let found = FileDetection::Found("America/Denver".into(), Some("w".into()));
            let result = resolve(found, || panic!("fallback must not run"));
            assert_eq!(
                result,
                Ok(("America/Denver".to_string(), Some("w".to_string())))
            );
        }

        #[test]
        fn not_found_uses_the_fallbacks() {
            assert_eq!(
                resolve(FileDetection::NotFound, || Some("Etc/UTC".into())),
                Ok(("Etc/UTC".to_string(), None))
            );
            assert!(resolve(FileDetection::NotFound, || None).is_err());
        }
    }
}
