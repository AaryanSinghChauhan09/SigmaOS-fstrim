// SPDX-License-Identifier: GPL-3.0-or-later
//! Integration tests for sigmaos_fstrim public surface.

use sigmaos_fstrim as ft;

#[test]
fn test_parse_size_suffixes() {
    // plain bytes
    assert_eq!(ft::parse_size(b"1024"), Ok(1024));
    assert_eq!(ft::parse_size(b"0"), Ok(0));
    // K/M/G powers of 1024; KiB/MiB explicit; KB decimal 1000
    assert_eq!(ft::parse_size(b"1K"), Ok(1024));
    assert_eq!(ft::parse_size(b"1KiB"), Ok(1024));
    assert_eq!(ft::parse_size(b"1KB"), Ok(1000));
    assert_eq!(ft::parse_size(b"2M"), Ok(2 * 1024 * 1024));
    assert_eq!(ft::parse_size(b"1G"), Ok(1 << 30));
    assert_eq!(ft::parse_size(b"1T"), Ok(1 << 40));
    // decimal point fraction
    assert_eq!(ft::parse_size(b"1.5K"), Ok(1536));
    // whitespace + signs
    assert_eq!(ft::parse_size(b"  42"), Ok(42));
    // trailing whitespace rejected (verified vs oracle)
    assert_eq!(ft::parse_size(b"  42  "), Err(-22));
    // errors are negative errno
    assert_eq!(ft::parse_size(b""), Err(-22));
    assert_eq!(ft::parse_size(b"-5"), Err(-22));
    assert_eq!(ft::parse_size(b"abc"), Err(-22));
    assert!(ft::parse_size(b"99999999999999999999999999").is_err());
}

#[test]
fn test_size_to_human_3letter() {
    // verified byte-identical against the C size_to_human_string
    // (SIZE_SUFFIX_3LETTER|SIZE_SUFFIX_SPACE) compiled standalone.
    let cases: &[(u64, &str)] = &[
        (0, "0 B"),
        (1, "1 B"),
        (512, "512 B"),
        (1023, "1023 B"),
        (1024, "1 KiB"),
        (1025, "1 KiB"),
        (1075, "1 KiB"),
        (1126, "1.1 KiB"),
        (1536, "1.5 KiB"),
        (2048, "2 KiB"),
        (1048575, "1024 KiB"),
        (1048576, "1 MiB"),
        (1048577, "1 MiB"),
        (1546188, "1.5 MiB"),
        (1099511627776, "1 TiB"),
        (1125899906842624, "1 PiB"),
        (1152921504606846976, "1 EiB"),
        (u64::MAX, "16 EiB"),
    ];
    for (n, want) in cases {
        assert_eq!(
            String::from_utf8(ft::size_to_human_3letter(*n)).unwrap(),
            *want,
            "n={n}"
        );
    }
}

#[test]
fn test_match_fstype() {
    // exact + case-insensitive list match
    assert_eq!(ft::match_fstype(b"ext4", b"ext4"), 1);
    assert_eq!(ft::match_fstype(b"EXT4", b"ext4"), 1);
    assert_eq!(ft::match_fstype(b"ext4", b"xfs,ext4,btrfs"), 1);
    assert_eq!(ft::match_fstype(b"ext4", b"xfs"), 0);
    // "no" prefix negation
    assert_eq!(ft::match_fstype(b"ext4", b"noext4"), 0);
    assert_eq!(ft::match_fstype(b"xfs", b"noext4"), 1);
    assert_eq!(ft::match_fstype(b"xfs", b"noext4,xfs"), 0);
}

#[test]
fn test_match_options() {
    assert_eq!(ft::match_options(Some(b"rw,relatime"), b"ro"), 0);
    assert_eq!(ft::match_options(Some(b"ro,relatime"), b"ro"), 1);
    assert_eq!(ft::match_options(Some(b"rw"), b"noro"), 1);
    assert_eq!(ft::match_options(Some(b"ro"), b"noro"), 0);
    // "+" is stripped from the *pattern* name only; the optstr entry
    // keeps its literal "+foo" name, so "foo" does not match it.
    assert_eq!(ft::match_options(Some(b"foo"), b"+foo"), 1);
    assert_eq!(ft::match_options(Some(b"+foo"), b"foo"), 0);
    assert_eq!(ft::match_options(Some(b"+foo"), b"++foo"), 1);
    // foo=value pattern-value check
    assert_eq!(
        ft::match_options(Some(b"errors=remount-ro"), b"errors=remount-ro"),
        1
    );
    assert_eq!(
        ft::match_options(Some(b"errors=panic"), b"errors=remount-ro"),
        0
    );
}

#[test]
fn test_streq_paths() {
    assert!(ft::streq_paths(Some(b"/a/b"), Some(b"/a/b")));
    assert!(ft::streq_paths(Some(b"/a/b/"), Some(b"/a/b")));
    assert!(!ft::streq_paths(Some(b"/a/b"), Some(b"/a/c")));
    assert!(!ft::streq_paths(Some(b"/a/b"), Some(b"/a/b/c")));
}

#[test]
fn test_parse_table_stream_mountinfo() {
    let data = b"36 35 8:1 / /home rw,relatime shared:8 - ext4 /dev/sda1 rw,errors=remount-ro\n";
    let t = ft::parse_table_stream(data, b"/proc/self/mountinfo");
    assert_eq!(t.len(), 1);
    let fs = t.get(0);
    assert_eq!(fs.target.as_deref(), Some(b"/home".as_slice()));
    assert_eq!(fs.srcpath(), Some(b"/dev/sda1".as_slice()));
    assert_eq!(fs.fstype(), b"ext4");
    assert!(fs.is_kernel());
}

#[test]
fn test_parse_table_stream_fstab() {
    let data = b"# comment\nUUID=abc /mnt ext4 defaults 0 1\nnone /proc proc defaults 0 0\n";
    let t = ft::parse_table_stream(data, b"/etc/fstab");
    assert_eq!(t.len(), 2);
    assert_eq!(t.get(0).target.as_deref(), Some(b"/mnt".as_slice()));
    assert!(!t.get(0).is_kernel());
}

#[test]
fn test_parse_table_stream_escapes() {
    // \040 space unescaping in mountinfo target
    let data = b"40 1 8:2 / /mnt/my\\040dir rw - ext4 /dev/sda2 rw\n";
    let t = ft::parse_table_stream(data, b"/x");
    assert_eq!(t.get(0).target.as_deref(), Some(b"/mnt/my dir".as_slice()));
}

#[test]
fn test_get_mountpoint_root() {
    assert_eq!(ft::get_mountpoint(b"/"), Some(b"/".to_vec()));
    // /tmp is a mountpoint on some hosts but not others — derive the
    // expectation from st_dev instead of assuming the runner layout.
    use std::os::unix::fs::MetadataExt;
    let tmp_dev = std::fs::metadata("/tmp").unwrap().dev();
    let root_dev = std::fs::metadata("/").unwrap().dev();
    let expected = if tmp_dev != root_dev {
        b"/tmp".to_vec()
    } else {
        b"/".to_vec()
    };
    assert_eq!(ft::get_mountpoint(b"/tmp"), Some(expected));
}

#[test]
fn test_is_directory() {
    assert!(ft::is_directory(b"/tmp", true));
    assert!(!ft::is_directory(b"/nonexistent-xyz", true));
    assert!(!ft::is_directory(b"/etc/passwd", true));
}

#[test]
fn test_fstrim_control_default() {
    let c = ft::FstrimControl::new();
    assert_eq!(c.range.len, u64::MAX);
    assert_eq!(c.range.start, 0);
    assert_eq!(c.range.minlen, 0);
    assert!(!c.dryrun && !c.verbose && !c.quiet_unsupp);
    assert!(c.type_pattern.is_none());
}
