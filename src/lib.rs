//! Resolve a configured time zone without guessing a location.
use std::fs;
use std::path::Path;

/// Accept exact IANA names and links, except the unconfigured Factory zone.
pub fn is_valid_iana_tz(tz: &str) -> bool {
    tz != "Factory" && jiff_tzdb::get(tz).is_some_and(|(name, _)| name == tz)
}

type Candidate = Result<Option<String>, String>;

fn candidate(name: &str) -> Candidate {
    validate_candidate(name.strip_prefix("posix/").unwrap_or(name))
}

fn validate_candidate(tz: &str) -> Candidate {
    if tz.starts_with("right/") || matches!(tz, "posixrules" | "Factory" | "localtime") {
        return Err(format!(
            "Unsupported special timezone {tz}. Set TZ to an explicit IANA name"
        ));
    }
    Ok(is_valid_iana_tz(tz).then(|| tz.to_owned()))
}

/// Resolve an explicit TZ first, otherwise inspect the host. A bad override
/// fails closed so that a provisioning typo cannot select the build host.
pub fn get_system_timezone() -> Result<String, String> {
    if let Some(value) = std::env::var_os("TZ") {
        let name = value.to_str().ok_or("TZ must be a UTF-8 IANA name")?;
        return candidate(name.strip_prefix(':').unwrap_or(name))?.ok_or_else(|| {
            format!(
                "Invalid TZ. Expected an IANA name from tzdb {}",
                jiff_tzdb::VERSION
            )
        });
    }
    detect_host(Path::new("/etc"))
}

fn detect_host(etc: &Path) -> Result<String, String> {
    // Check for leap-second or special links even if the text file looks valid.
    let local = detect_from_etc_localtime(&etc.join("localtime"))?;
    if let Some(tz) = detect_from_etc_timezone(&etc.join("timezone"))?.or(local) {
        return Ok(tz);
    }
    #[cfg(target_os = "linux")]
    if let Some(tz) = detect_from_timedatectl()? {
        return Ok(tz);
    }
    if let Ok(name) = iana_time_zone::get_timezone() {
        if let Some(tz) = candidate(&name)? {
            return Ok(tz);
        }
    }
    Err("Could not determine system timezone. Set TZ to an explicit IANA name".into())
}

fn detect_from_etc_timezone(path: &Path) -> Candidate {
    match fs::read_to_string(path) {
        Ok(name) => candidate(name.trim()),
        Err(_) => Ok(None),
    }
}

fn detect_from_etc_localtime(path: &Path) -> Candidate {
    let mut current = path.to_owned();
    let mut first = None;
    for _ in 0..40 {
        let Ok(target) = fs::read_link(&current) else {
            // A copied TZif file may also have leap records. The header's
            // tzh_leapcnt is a big-endian u32 at offset 28 (RFC 9636).
            use std::io::Read;
            let mut header = [0; 32];
            if current.is_file()
                && fs::File::open(&current)
                    .and_then(|mut f| f.read_exact(&mut header))
                    .is_ok()
                && &header[..4] == b"TZif"
                && header[28..] != [0; 4]
            {
                return Err("Leap-second timezone cannot be represented by an IANA name".into());
            }
            return Ok(first);
        };
        current = current.parent().unwrap_or(Path::new("")).join(target);
        if let Some(name) = extract_tz_from_zoneinfo_path(&current) {
            // Keep the first alias, but don't mask a later right/ target.
            first = first.or(validate_candidate(&name)?);
        }
    }
    Ok(None)
}

fn extract_tz_from_zoneinfo_path(path: &Path) -> Option<String> {
    let (_, tz) = path.to_str()?.split_once("/zoneinfo/")?;
    let tz = tz.strip_prefix("posix/").unwrap_or(tz);
    (!tz.is_empty()).then(|| tz.to_owned())
}

#[cfg(target_os = "linux")]
fn detect_from_timedatectl() -> Candidate {
    use std::process::Command;
    let mut cmd = Command::new("/usr/bin/timedatectl");
    cmd.args(["show", "-p", "Timezone", "--value"]);
    match bounded_output(&mut cmd, std::time::Duration::from_secs(5)) {
        Some((success, bytes)) => parse_timedatectl_output(success, &bytes),
        None => Ok(None),
    }
}

#[cfg(target_os = "linux")]
fn bounded_output(
    cmd: &mut std::process::Command,
    timeout: std::time::Duration,
) -> Option<(bool, Vec<u8>)> {
    use std::io::Read;
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    // Read only after exit. Limit output and never wait for inherited descriptors.
    let (reader, writer) = UnixStream::pair().ok()?;
    reader.set_nonblocking(true).ok()?;
    let mut child = cmd
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(OwnedFd::from(writer))
        .spawn()
        .ok()?;
    cmd.stdout(Stdio::null());
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut bytes = Vec::new();
                reader.take(257).read_to_end(&mut bytes).ok()?;
                return (bytes.len() <= 256).then_some((status.success(), bytes));
            }
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

#[cfg(any(target_os = "linux", test))]
fn parse_timedatectl_output(success: bool, stdout: &[u8]) -> Candidate {
    if !success {
        return Ok(None);
    }
    candidate(String::from_utf8_lossy(stdout).trim())
}
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;
    use tempfile::tempdir;

    /// Writes a fake tzdata file at `<root>/usr/share/zoneinfo/<zone>`,
    /// creating its parent directories, and returns its path.
    fn fake_zone(root: &Path, zone: &str) -> PathBuf {
        let path = root.join("usr/share/zoneinfo").join(zone);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "fake tzdata").unwrap();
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
                detect_from_etc_timezone(&path).unwrap(),
                Some("America/Denver".to_string())
            );
        }

        #[test]
        fn trims_surrounding_whitespace() {
            let dir = tempdir().unwrap();
            let path = dir.path().join("timezone");
            fs::write(&path, "  Europe/London  \n").unwrap();
            assert_eq!(
                detect_from_etc_timezone(&path).unwrap(),
                Some("Europe/London".to_string())
            );
        }

        #[test]
        fn missing_file_returns_none() {
            let dir = tempdir().unwrap();
            let path = dir.path().join("does-not-exist");
            assert_eq!(detect_from_etc_timezone(&path).unwrap(), None);
        }

        #[test]
        fn invalid_contents_returns_none() {
            let dir = tempdir().unwrap();
            let path = dir.path().join("timezone");
            fs::write(&path, "not a timezone!!").unwrap();
            assert_eq!(detect_from_etc_timezone(&path).unwrap(), None);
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
                detect_from_etc_localtime(&link).unwrap(),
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
        fn right_prefix_is_visible_for_rejection() {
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
                detect_from_etc_localtime(&link).unwrap(),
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
                detect_from_etc_localtime(&link).unwrap(),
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
                detect_from_etc_localtime(&link).unwrap(),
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
                detect_from_etc_localtime(&link).unwrap(),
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
                detect_from_etc_localtime(&link).unwrap(),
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
            assert_eq!(detect_from_etc_localtime(&a).unwrap(), None);
        }

        #[test]
        fn non_symlink_returns_none() {
            let dir = tempdir().unwrap();
            let path = dir.path().join("localtime");
            fs::write(&path, "not a symlink").unwrap();
            assert_eq!(detect_from_etc_localtime(&path).unwrap(), None);
        }

        #[test]
        fn missing_path_returns_none() {
            let dir = tempdir().unwrap();
            let path = dir.path().join("does-not-exist");
            assert_eq!(detect_from_etc_localtime(&path).unwrap(), None);
        }
    }

    mod timedatectl_tests {
        use super::*;

        #[test]
        fn successful_output_is_used() {
            assert_eq!(
                parse_timedatectl_output(true, b"Asia/Tokyo\n").unwrap(),
                Some("Asia/Tokyo".to_string())
            );
        }

        #[test]
        fn failed_command_returns_none() {
            assert_eq!(
                parse_timedatectl_output(false, b"Asia/Tokyo\n").unwrap(),
                None
            );
        }

        #[test]
        fn empty_output_returns_none() {
            assert_eq!(parse_timedatectl_output(true, b"").unwrap(), None);
        }

        #[test]
        fn invalid_output_returns_none() {
            assert_eq!(parse_timedatectl_output(true, b"not@valid").unwrap(), None);
        }
    }
    #[test]
    fn exact_names_only() {
        for bad in [
            "America/Nowhere",
            "Etc/GMT+99",
            "utc",
            "CST",
            "A//B",
            "US/../UTC",
            "Factory",
            "posixrules",
            "right/UTC",
            "Etc/Unknown",
        ] {
            assert!(!is_valid_iana_tz(bad), "{bad}");
        }
        for name in [
            "US/Mountain",
            "Etc/UTC",
            "Asia/Calcutta",
            "America/Coyhaique",
        ] {
            assert!(is_valid_iana_tz(name), "{name}");
        }
    }

    #[test]
    fn invalid_text_falls_through_to_link() {
        let d = tempdir().unwrap();
        fs::write(d.path().join("timezone"), "Europe/Atlantis").unwrap();
        symlink(
            "/var/db/timezone/zoneinfo/Europe/Paris",
            d.path().join("localtime"),
        )
        .unwrap();
        assert_eq!(detect_host(d.path()).unwrap(), "Europe/Paris");
        fs::write(d.path().join("timezone"), "UTC").unwrap();
        assert_eq!(detect_host(d.path()).unwrap(), "UTC");
    }

    #[test]
    fn special_links_cannot_hide_behind_text_or_alias() {
        for name in ["right/UTC", "posixrules", "Factory"] {
            let d = tempdir().unwrap();
            fs::write(d.path().join("timezone"), "UTC").unwrap();
            let target = fake_zone(d.path(), name);
            let alias = d.path().join("usr/share/zoneinfo/UTC");
            symlink(target, &alias).unwrap();
            symlink(alias, d.path().join("localtime")).unwrap();
            assert!(detect_host(d.path()).unwrap_err().contains("special"));
        }
    }

    #[test]
    fn copied_leap_file_is_rejected() {
        let d = tempdir().unwrap();
        let mut header = [0u8; 44];
        header[..4].copy_from_slice(b"TZif");
        header[31] = 27;
        fs::write(d.path().join("localtime"), header).unwrap();
        assert!(detect_host(d.path()).unwrap_err().contains("Leap"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn helper_exits_or_times_out() {
        use std::{
            process::Command,
            time::{Duration, Instant},
        };
        let result =
            bounded_output(Command::new("/bin/echo").arg("UTC"), Duration::from_secs(2)).unwrap();
        assert_eq!(result, (true, b"UTC\n".to_vec()));
        let now = Instant::now();
        assert!(bounded_output(
            Command::new("/bin/sleep").arg("10"),
            Duration::from_millis(50)
        )
        .is_none());
        assert!(now.elapsed() < Duration::from_secs(5));
    }
}
