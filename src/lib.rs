// SPDX-License-Identifier: GPL-3.0-or-later
//! SigmaOS-fstrim engine — faithful port of util-linux 2.41.3
//! `sys-utils/fstrim.c` (594 lines) plus the libmount/libblkid/sysfs
//! subset it uses (mount/fstab/mountinfo/swaps parsing, option and
//! fstype matching, spec/tag resolution, sysfs discard detection) and
//! lib/strutils.c (`ul_parse_size`, `size_to_human_string`,
//! `ul_optstr_next`).
//!
//! `unsafe` is used for the libc calls — no safe-std equivalent exists.

#![warn(missing_docs)]

use std::ffi::CStr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileTypeExt;
use std::sync::OnceLock;

static PROG: OnceLock<Vec<u8>> = OnceLock::new();

/// Set the program name used in diagnostics (raw argv bytes).
pub fn set_prog(name: &[u8]) {
    let _ = PROG.set(name.to_vec());
}

fn prog() -> &'static [u8] {
    PROG.get().map(Vec::as_slice).unwrap_or(b"fstrim")
}

/// Write bytes to the real glibc `stdout` FILE.
pub fn stdout_write_bytes(b: &[u8]) {
    if b.is_empty() {
        return;
    }
    // SAFETY: stdout is a valid FILE*; fwrite on a plain buffer.
    unsafe {
        libc::fwrite(b.as_ptr() as *const libc::c_void, 1, b.len(), stdout);
    }
}

/// Write a string to stdout.
pub fn stdout_write(s: &str) {
    stdout_write_bytes(s.as_bytes());
}

extern "C" {
    /// The real glibc `stdout` global.
    static stdout: *mut libc::FILE;
}

/// Write bytes to stderr without panicking.
pub fn stderr_write_bytes(s: &[u8]) {
    use std::io::Write;
    let mut e = std::io::stderr().lock();
    let _ = e.write_all(s);
    let _ = e.flush();
}

/// Write a string to stderr without panicking.
pub fn stderr_write(s: &str) {
    stderr_write_bytes(s.as_bytes());
}

/// `warnx`: `<prog>: <msg>`.
pub fn warnx(msg: &str) {
    warnx_b(msg.as_bytes());
}

/// `warnx` on raw bytes — C `%s` writes bytes verbatim.
pub fn warnx_b(msg: &[u8]) {
    let mut b = Vec::with_capacity(prog().len() + msg.len() + 3);
    b.extend_from_slice(prog());
    b.extend_from_slice(b": ");
    b.extend_from_slice(msg);
    b.push(b'\n');
    stderr_write_bytes(&b);
}

/// `warn`: `<prog>: <msg>: <strerror(errno)>` with the given errno.
pub fn warn_errno(msg: &str, errno: i32) {
    warn_errno_b(msg.as_bytes(), errno);
}

/// `warn` on raw bytes.
pub fn warn_errno_b(msg: &[u8], errno: i32) {
    let mut b = Vec::with_capacity(prog().len() + msg.len() + 40);
    b.extend_from_slice(prog());
    b.extend_from_slice(b": ");
    b.extend_from_slice(msg);
    b.extend_from_slice(b": ");
    b.extend_from_slice(&errno_str_b(errno));
    b.push(b'\n');
    stderr_write_bytes(&b);
}

/// `errx`: `<prog>: <msg>` then exit `code`.
pub fn errx(code: i32, msg: &str) -> ! {
    errx_b(code, msg.as_bytes())
}

/// `errx` on raw bytes.
pub fn errx_b(code: i32, msg: &[u8]) -> ! {
    let mut b = Vec::with_capacity(prog().len() + msg.len() + 3);
    b.extend_from_slice(prog());
    b.extend_from_slice(b": ");
    b.extend_from_slice(msg);
    b.push(b'\n');
    stderr_write_bytes(&b);
    close_stdout_or_exit(code);
}

/// `err`: `<prog>: <msg>: <strerror(errno)>` then exit `code`.
pub fn err_errno(code: i32, msg: &str, errno: i32) -> ! {
    err_errno_b(code, msg.as_bytes(), errno)
}

/// `err` on raw bytes.
pub fn err_errno_b(code: i32, msg: &[u8], errno: i32) -> ! {
    let mut b = Vec::with_capacity(prog().len() + msg.len() + 40);
    b.extend_from_slice(prog());
    b.extend_from_slice(b": ");
    b.extend_from_slice(msg);
    b.extend_from_slice(b": ");
    b.extend_from_slice(&errno_str_b(errno));
    b.push(b'\n');
    stderr_write_bytes(&b);
    close_stdout_or_exit(code);
}

/// Bare `Try 'prog --help' ...` line then exit `code`.
pub fn tryhelp_exit(code: i32) -> ! {
    let mut b = Vec::new();
    b.extend_from_slice(b"Try '");
    b.extend_from_slice(prog());
    b.extend_from_slice(b" --help' for more information.\n");
    stderr_write_bytes(&b);
    close_stdout_or_exit(code);
}

/// `strerror(3)` text.
pub fn errno_str(e: i32) -> String {
    String::from_utf8_lossy(&errno_str_b(e)).into_owned()
}

/// `strerror(3)` raw bytes.
pub fn errno_str_b(e: i32) -> Vec<u8> {
    // SAFETY: strerror returns a pointer to a static/thread-local
    // buffer; contents are copied out immediately.
    unsafe {
        let p = libc::strerror(e);
        if p.is_null() {
            Vec::new()
        } else {
            CStr::from_ptr(p).to_bytes().to_vec()
        }
    }
}

fn errno_now() -> i32 {
    // SAFETY: thread-local errno.
    unsafe { *libc::__errno_location() }
}

/// Flush stdout; `Err(errno)` on pending write error (`close_stdout`).
pub fn flush_stdout() -> Result<(), i32> {
    // SAFETY: stdout is a valid FILE* for the process lifetime.
    // C's flush_standard_stream zeroes errno first: a pre-set ferror
    // flag returns EOF with errno == 0 → bare "write error".
    unsafe {
        *libc::__errno_location() = 0;
        if libc::ferror(stdout) != 0 {
            return Err(0);
        }
        libc::fflush(stdout);
        if libc::ferror(stdout) != 0 {
            return Err(errno_now());
        }
    }
    Ok(())
}

/// `close_stdout_atexit` behaviour — also the C `exit()` tail for every
/// diagnostic path (errx/err/errtryhelp all run atexit handlers).
/// Write failure prints `write error` and always exits 1, like C.
pub fn close_stdout_or_exit(code: i32) -> ! {
    if let Err(e) = flush_stdout() {
        if e == 0 {
            let mut b = Vec::new();
            b.extend_from_slice(prog());
            b.extend_from_slice(b": write error\n");
            stderr_write_bytes(&b);
        } else {
            let mut b = Vec::new();
            b.extend_from_slice(prog());
            b.extend_from_slice(b": write error: ");
            b.extend_from_slice(&errno_str_b(e));
            b.push(b'\n');
            stderr_write_bytes(&b);
        }
        std::process::exit(1);
    }
    std::process::exit(code);
}

/// Apply the locale from the environment.
pub fn init() {
    // SAFETY: setlocale is a plain libc call.
    unsafe {
        libc::setlocale(libc::LC_ALL, c"".as_ptr());
    }
}

// ---------------------------------------------------------------------------
// strutils.c number parsers — str2num_or_err / str2unum_or_err and the
// ul_strtos64 / ul_strtou64 cores they wrap.
// ---------------------------------------------------------------------------

fn cstr(s: &[u8]) -> std::ffi::CString {
    std::ffi::CString::new(s).unwrap_or_default()
}

/// Result of a strtoimax/strtoumax scan: value, consumed byte count,
/// errno as left by libc.
struct Scan {
    consumed: usize,
    errno: i32,
}

fn scan_i64(s: &[u8], base: i32) -> (i64, Scan) {
    let cs = cstr(s);
    // SAFETY: strtoimax parses a NUL-terminated buffer; endptr and errno
    // are read before `cs` is dropped.
    unsafe {
        let mut end: *mut libc::c_char = std::ptr::null_mut();
        *libc::__errno_location() = 0;
        // strtoimax ≡ strtoll on LP64 (glibc aliases them).
        let v = libc::strtoll(cs.as_ptr(), &mut end, base) as i64;
        let e = errno_now();
        let consumed = if end.is_null() {
            0
        } else {
            end.offset_from(cs.as_ptr()) as usize
        };
        (v, Scan { consumed, errno: e })
    }
}

fn scan_u64(s: &[u8], base: i32) -> (u64, Scan) {
    let cs = cstr(s);
    // SAFETY: strtoumax parses a NUL-terminated buffer.
    unsafe {
        let mut end: *mut libc::c_char = std::ptr::null_mut();
        *libc::__errno_location() = 0;
        // strtoumax ≡ strtoull on LP64.
        let v = libc::strtoull(cs.as_ptr(), &mut end, base) as u64;
        let e = errno_now();
        let consumed = if end.is_null() {
            0
        } else {
            end.offset_from(cs.as_ptr()) as usize
        };
        (v, Scan { consumed, errno: e })
    }
}

/// `ul_strtos64`: Ok(num) or Err(-errno).
fn ul_strtos64(s: &[u8], base: i32) -> Result<i64, i32> {
    if s.is_empty() {
        return Err(libc::EINVAL);
    }
    let (v, sc) = scan_i64(s, base);
    if sc.errno != 0 {
        return Err(-sc.errno);
    }
    if sc.consumed == 0 || sc.consumed < s.len() {
        // str == end || (end && *end)
        return Err(libc::EINVAL);
    }
    Ok(v)
}

/// `ul_strtou64`: Ok(num) or Err(-errno). Mirrors the C two-pass
/// strtoimax-then-strtoumax flow, including the `tmp < 0 → ERANGE`
/// shortcut that never calls strtoumax for negatives.
fn ul_strtou64(s: &[u8], base: i32) -> Result<u64, i32> {
    if s.is_empty() {
        return Err(libc::EINVAL);
    }
    // First pass: strtoimax into tmp (signed).
    let (tmp, sc1) = scan_i64(s, base);
    if tmp < 0 {
        return Err(-libc::ERANGE);
    }
    // errno was zeroed before strtoimax; C then zeroes it again before
    // strtoumax — a stale ERANGE from pass one is cleared.
    let (v, sc2) = scan_u64(s, base);
    if sc2.errno != 0 {
        return Err(-sc2.errno);
    }
    if sc2.consumed == 0 || sc2.consumed < s.len() {
        return Err(libc::EINVAL);
    }
    let _ = sc1;
    Ok(v)
}

/// `str2num_or_err(str, base, errmesg, low, up)` — exits on error.
/// Returns the parsed i64 (callers truncate to their target width).
pub fn str2num_or_err(s: &[u8], base: i32, errmesg: &[u8], low: i64, up: i64) -> i64 {
    let (num, rc) = match ul_strtos64(s, base) {
        Ok(v) => (v, 0),
        Err(e) => (0, e),
    };
    // C checks the global errno left by ul_strtos64 / the range check;
    // rc == -errno preserves that exactly.
    let erc = if rc == 0 && ((low != 0 && num < low) || (up != 0 && num > up)) {
        -libc::ERANGE
    } else {
        rc
    };
    if erc != 0 {
        let mut m = errmesg.to_vec();
        m.extend_from_slice(b": '");
        m.extend_from_slice(s);
        m.push(b'\'');
        if erc == -libc::ERANGE {
            err_errno_b(1, &m, libc::ERANGE);
        }
        errx_b(1, &m);
    }
    num
}

/// `str2unum_or_err(str, base, errmesg, up)`.
pub fn str2unum_or_err(s: &[u8], base: i32, errmesg: &[u8], up: u64) -> u64 {
    let (num, rc) = match ul_strtou64(s, base) {
        Ok(v) => (v, 0),
        Err(e) => (0, e),
    };
    let erc = if rc == 0 && up != 0 && num > up {
        -libc::ERANGE
    } else {
        rc
    };
    if erc != 0 {
        let mut m = errmesg.to_vec();
        m.extend_from_slice(b": '");
        m.extend_from_slice(s);
        m.push(b'\'');
        if erc == -libc::ERANGE {
            err_errno_b(1, &m, libc::ERANGE);
        }
        errx_b(1, &m);
    }
    num
}

/// `strtos32_or_err(s, errmesg)` = str2num_or_err base 10, i32 range.
pub fn strtos32_or_err(s: &[u8], errmesg: &[u8]) -> i32 {
    str2num_or_err(s, 10, errmesg, i32::MIN as i64, i32::MAX as i64) as i32
}

/// `strtou32_or_err(s, errmesg)` = str2unum_or_err base 10, u32 max.
pub fn strtou32_or_err(s: &[u8], errmesg: &[u8]) -> u32 {
    str2unum_or_err(s, 10, errmesg, u32::MAX as u64) as u32
}
// ---------------------------------------------------------------------------
// fstrim.c — FITRIM ioctl driver plus the libmount/libblkid/sysfs subset it
// uses: {m,fs}tab + mountinfo + swaps parsing, option matching, tag
// resolution and sysfs discard detection. Faithful port of util-linux
// 2.41.3 sys-utils/fstrim.c, libmount (tab_parse/fs/utils/optstr/optmap/
// cache), lib/strutils.c (ul_parse_size, size_to_human_string,
// ul_optstr_next, streq_paths), lib/mangle.c, libblkid evaluate/cache
// read path and lib/sysfs.c + lib/path.c helpers.
// ---------------------------------------------------------------------------

/// `MNT_EX_*` exit codes (libmount).
pub const MNT_EX_SUCCESS: i32 = 0;
/// All trims failed (or no usable table).
pub const MNT_EX_FAIL: i32 = 32;
/// Some trims failed, some succeeded.
pub const MNT_EX_SOMEOK: i32 = 64;

/// `STATFS_AUTOFS_MAGIC`.
const STATFS_AUTOFS_MAGIC: i64 = 0x187;

/// `FITRIM` = `_IOWR('X', 121, struct fstrim_range)` — 24-byte struct.
const FITRIM_REQ: libc::c_ulong = (3 << 30) | (24 << 16) | ((b'X' as u64) << 8) | 121;

/// `struct fstrim_range` — kernel rewrites `len`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FstrimRange {
    /// Discard start offset.
    pub start: u64,
    /// Discard length.
    pub len: u64,
    /// Minimum extent length.
    pub minlen: u64,
}

/// `struct fstrim_control`.
pub struct FstrimControl {
    /// Trim range (start/len/minlen).
    pub range: FstrimRange,
    /// `-t` fstype pattern (raw bytes).
    pub type_pattern: Option<Vec<u8>>,
    /// `-v`.
    pub verbose: bool,
    /// `--quiet-unsupported`.
    pub quiet_unsupp: bool,
    /// `-n` dry run.
    pub dryrun: bool,
}

impl FstrimControl {
    /// `struct fstrim_control ctl = { .range = { .len = ULLONG_MAX } }`.
    pub fn new() -> Self {
        FstrimControl {
            range: FstrimRange {
                start: 0,
                len: u64::MAX,
                minlen: 0,
            },
            type_pattern: None,
            verbose: false,
            quiet_unsupp: false,
            dryrun: false,
        }
    }
}

impl Default for FstrimControl {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// strutils.c — ul_optstr_next + the mnt_optstr_* locate/remove helpers.
// ---------------------------------------------------------------------------

/// One parsed option item: name range, optional `=value` range and the
/// offset just past the item (`,` skipped or end).
struct OptItem {
    name: (usize, usize),
    value: Option<(usize, usize)>,
    next: usize,
}

/// `ul_optstr_next(optstr, &name, &namesz, &value, &valsz)`.
///
/// `s` is the remaining option string. Returns `Ok(Some(item))`,
/// `Ok(None)` at end of string, `Err(-EINVAL)` on parse error.
fn optstr_next(s: &[u8]) -> Result<Option<OptItem>, i32> {
    // trim leading commas
    let mut base = 0usize;
    while base < s.len() && s[base] == b',' {
        base += 1;
    }
    if base >= s.len() {
        return Ok(None);
    }
    let mut start: Option<usize> = None;
    let mut open_quote = false;
    let mut sep: Option<usize> = None;
    let mut stop: Option<usize> = None;
    let mut p = base;
    while p < s.len() {
        let c = s[p];
        if start.is_none() && c == b'=' {
            return Err(-22); // -EINVAL
        }
        if start.is_none() {
            start = Some(p);
        }
        if c == b'"' {
            open_quote = !open_quote;
        }
        if open_quote {
            p += 1;
            continue;
        }
        if sep.is_none() && p > start.unwrap() && c == b'=' {
            sep = Some(p);
        }
        if c == b',' && (p == base || s[p - 1] != b'\\') {
            stop = Some(p);
        } else if p + 1 == s.len() {
            stop = Some(p + 1);
        }
        if let (Some(st), Some(sp_)) = (start, stop) {
            if sp_ <= st {
                return Err(-22);
            }
            let name = (st, sep.unwrap_or(sp_));
            let value = sep.map(|sv| (sv + 1, sp_));
            // *optstr = *stop ? stop + 1 : stop
            let next = if sp_ < s.len() { sp_ + 1 } else { sp_ };
            return Ok(Some(OptItem { name, value, next }));
        }
        p += 1;
    }
    Ok(None)
}

/// `mnt_optstr_locate_option` — find first option whose name matches
/// `name` (exact, `namesz` bytes). Returns (begin, end, value-range)
/// as absolute offsets into `s`; `end` points at `,` or len.
/// `struct libmnt_optloc` — located option span.
struct OptLoc {
    /// name start (absolute).
    begin: usize,
    /// ',' or end position (absolute).
    end: usize,
    /// value range when `name=value`.
    value: Option<(usize, usize)>,
}

/// `mnt_optstr_locate_option` — first option whose name equals `name`
/// (`namesz` bytes; empty name => not found). Returns Ok(Some(loc)),
/// Ok(None) = rc 1, Err(e) = negative rc.
fn optstr_locate(s: &[u8], name: &[u8]) -> Result<Option<OptLoc>, i32> {
    if name.is_empty() {
        return Ok(None);
    }
    let mut off = 0usize;
    loop {
        match optstr_next(&s[off..])? {
            None => return Ok(None),
            Some(it) => {
                let nsz = it.name.1 - it.name.0;
                if nsz == name.len() && s[off + it.name.0..off + it.name.1] == *name {
                    // ol.end: ',' before next item or end
                    let rel_next = it.next;
                    let end = if rel_next > 0
                        && rel_next - 1 < s.len() - off
                        && s[off + rel_next - 1] == b','
                    {
                        off + rel_next - 1
                    } else {
                        off + rel_next
                    };
                    return Ok(Some(OptLoc {
                        begin: off + it.name.0,
                        end,
                        value: it.value.map(|v| (off + v.0, off + v.1)),
                    }));
                }
                off += it.next;
                if off >= s.len() {
                    return Ok(None);
                }
            }
        }
    }
}

/// `mnt_optstr_remove_option_at` on a mutable buffer.
fn optstr_remove_at(s: &mut Vec<u8>, begin: usize, mut end: usize) {
    if (begin == 0 || s[begin - 1] == b',') && end < s.len() && s[end] == b',' {
        end += 1;
    }
    s.drain(begin..end);
    if begin > 0 && begin == s.len() && s[begin - 1] == b',' {
        s.truncate(begin - 1);
    }
}

/// `mnt_optstr_remove_option` — 0 removed / 1 not found / <0 error.
fn optstr_remove(s: &mut Vec<u8>, name: &[u8]) -> i32 {
    match optstr_locate(s, name) {
        Err(e) => e,
        Ok(None) => 1,
        Ok(Some(loc)) => {
            optstr_remove_at(s, loc.begin, loc.end);
            0
        }
    }
}

/// `mnt_match_options(optstr, pattern)` — optstr.c port.
///
/// `optstr` may be `None` (C NULL). Returns 1 on match.
pub fn match_options(optstr: Option<&[u8]>, pattern: &[u8]) -> i32 {
    let os = optstr.unwrap_or(b"");
    // C: (!pattern && !optstr) -> 1; (pattern && optstr && !*pattern &&
    // !*optstr) -> 1; (!pattern) -> 0. pattern is never NULL here; an
    // empty pattern never enters the item loop -> returns initial 1.
    if pattern.is_empty() {
        return 1;
    }
    let mut match_ = true;
    let mut pat_pos = 0usize; // absolute offset into `pattern`
    while match_ {
        let pat = &pattern[pat_pos..];
        let item = match optstr_next(pat) {
            Err(_) => return 0,
            Ok(None) => break,
            Ok(Some(it)) => it,
        };
        // item positions relative to `pat`; `pat` starts at pat_pos.
        let name_start = pat_pos + item.name.0;
        let name_end = pat_pos + item.name.1;
        let mut name = &pattern[name_start..name_end];
        let patval: Option<&[u8]> = item.value.map(|v| &pattern[pat_pos + v.0..pat_pos + v.1]);
        pat_pos += item.next;

        let mut no = false;
        if name.first() == Some(&b'+') {
            name = &name[1..];
        } else if name.starts_with(b"no") {
            no = true;
            name = &name[2..];
            // `!*name || *name == ','` — *name is the byte right after
            // the stripped prefix in the pattern buffer: for name=="no"
            // that is the item delimiter ('=' value, ',' next, or NUL).
            // namesz==0 happens only when the item name was exactly "no".
            if name.is_empty() {
                let after = if name_end < pattern.len() {
                    pattern[name_end]
                } else {
                    0
                };
                if after == 0 || after == b',' {
                    return 0; // alone "no" keyword is error
                }
            }
        }

        // mnt_optstr_get_option path
        let rc = if !os.is_empty() && !name.is_empty() {
            match optstr_locate(os, name) {
                Err(_) => return 0,
                Ok(Some(loc)) => {
                    // value compare only when pattern value non-empty
                    // (patvalsz > 0 in C)
                    if let Some(pv) = patval.filter(|v| !v.is_empty()) {
                        match loc.value {
                            Some((a, b)) if b - a == pv.len() && os[a..b] == *pv => 0,
                            _ => 1,
                        }
                    } else {
                        0
                    }
                }
                Ok(None) => 1,
            }
        } else if name.is_empty() {
            0 // empty pattern name matches
        } else {
            1 // not found in empty/NULL optstr
        };

        match rc {
            0 => match_ = !no, // found
            1 => match_ = no,  // not found
            _ => match_ = false,
        }
    }
    match_ as i32
}
/// `mnt_match_fstype` — comma list, `no` prefix negation.
pub fn match_fstype(type_: &[u8], pattern: &[u8]) -> i32 {
    if pattern.is_empty() {
        return if type_.is_empty() { 1 } else { 0 };
    }
    // type NULL can't happen for parsed entries; C would crash — we
    // treat empty type as non-match except empty pattern (handled).
    let mut no = false;
    let mut pat = pattern;
    if pat.starts_with(b"no") {
        no = true;
        pat = &pat[2..];
    }
    // walk comma-separated items; match is case-insensitive on the
    // item vs type with ',' or end delimiter.
    let mut p = 0usize;
    loop {
        let item_start = p;
        while p < pat.len() && pat[p] != b',' {
            p += 1;
        }
        let item = &pat[item_start..p];
        // negated item "no<type>"
        if item.starts_with(b"no") {
            let rest = &item[2..];
            if rest.eq_ignore_ascii_case(type_) && (item.len() == rest.len() + 2) {
                // p[len+2] delimiter is ',' or end by construction
                return 0;
            }
        }
        if item.eq_ignore_ascii_case(type_) {
            return if no { 0 } else { 1 };
        }
        if p >= pat.len() {
            break;
        }
        p += 1; // skip ','
        if p >= pat.len() {
            break;
        }
    }
    if no {
        1
    } else {
        0
    }
}

// ---------------------------------------------------------------------------
// mangle.c — \ooo decoding used by all table parsers.
// ---------------------------------------------------------------------------

fn is_isoctal(c: u8) -> bool {
    (b'0'..=b'7').contains(&c)
}

fn skip_nonspaces(s: &[u8]) -> usize {
    let mut i = 0;
    while i < s.len() && s[i] != b' ' && s[i] != b'\t' {
        i += 1;
    }
    i
}

/// `unmangle(s, &end)` — decode \ooo escapes in the first
/// space/tab-delimited token. Returns (bytes, end_offset) or None for
/// an empty token.
fn unmangle(s: &[u8]) -> Option<(Vec<u8>, usize)> {
    let e = skip_nonspaces(s);
    if e == 0 {
        return None;
    }
    let token = &s[..e];
    let mut out = Vec::with_capacity(token.len());
    let mut i = 0;
    while i < token.len() {
        if token[i] == b'\\'
            && i + 3 < token.len() + 1
            && i + 3 <= token.len()
            && is_isoctal(token[i + 1])
            && is_isoctal(token[i + 2])
            && is_isoctal(token[i + 3])
        {
            out.push((token[i + 1] & 7) * 64 + (token[i + 2] & 7) * 8 + (token[i + 3] & 7));
            i += 4;
        } else {
            out.push(token[i]);
            i += 1;
        }
    }
    Some((out, e))
}

// ---------------------------------------------------------------------------
// strutils.c — streq_paths.
// ---------------------------------------------------------------------------

/// `next_path_segment` — skip runs of '/', return segment start+len.
fn next_path_segment(s: &[u8]) -> Option<(usize, usize)> {
    let mut start = 0usize;
    while start + 1 < s.len() && s[start] == b'/' && s[start + 1] == b'/' {
        start += 1;
    }
    if start >= s.len() || s[start] == 0 {
        return None;
    }
    // C checks *start=='/' handled above; segment ends at '/' or NUL
    let mut sz = 1usize;
    let mut p = start + 1;
    while p < s.len() && s[p] != b'/' {
        sz += 1;
        p += 1;
    }
    Some((start, sz))
}

/// `streq_paths(a, b)` — segment-wise compare ignoring redundant slashes.
pub fn streq_paths(a: Option<&[u8]>, b: Option<&[u8]>) -> bool {
    let (mut a, mut b) = match (a, b) {
        (Some(x), Some(y)) => (x, y),
        _ => return false,
    };
    loop {
        let sa = next_path_segment(a);
        let sb = next_path_segment(b);
        let asz = sa.map(|(_, z)| z).unwrap_or(0);
        let bsz = sb.map(|(_, z)| z).unwrap_or(0);
        // end of the path
        if asz + bsz == 0 {
            return true;
        }
        // ignore trailing slash
        if asz + bsz == 1 {
            let a_slash = sa.map(|(st, _)| a[st] == b'/').unwrap_or(false);
            let b_slash = sb.map(|(st, _)| b[st] == b'/').unwrap_or(false);
            if a_slash || b_slash {
                return true;
            }
        }
        let (Some((ai, an)), Some((bi, bn))) = (sa, sb) else {
            break;
        };
        if an != bn || a[ai..ai + an] != b[bi..bi + bn] {
            break;
        }
        a = &a[ai + an..];
        b = &b[bi + bn..];
    }
    false
}

// ---------------------------------------------------------------------------
// libmount fs flags + classification lists.
// ---------------------------------------------------------------------------

const MNT_FS_KERNEL: u32 = 1;
const MNT_FS_PSEUDO: u32 = 2;
const MNT_FS_NET: u32 = 4;
const MNT_FS_SWAP: u32 = 8;

/// `mnt_fstype_is_pseudofs` — sorted list, case-sensitive bsearch.
fn fstype_is_pseudofs(t: &[u8]) -> bool {
    const PSEUDO: &[&[u8]] = &[
        b"anon_inodefs",
        b"apparmorfs",
        b"autofs",
        b"bdev",
        b"binder",
        b"binfmt_misc",
        b"bpf",
        b"cgroup",
        b"cgroup2",
        b"configfs",
        b"cpuset",
        b"debugfs",
        b"devfs",
        b"devpts",
        b"devtmpfs",
        b"dlmfs",
        b"dmabuf",
        b"drm",
        b"efivarfs",
        b"fuse",
        b"fuse.archivemount",
        b"fuse.avfsd",
        b"fuse.dumpfs",
        b"fuse.encfs",
        b"fuse.gvfs-fuse-daemon",
        b"fuse.gvfsd-fuse",
        b"fuse.lxcfs",
        b"fuse.portal",
        b"fuse.rofiles-fuse",
        b"fuse.vmware-vmblock",
        b"fuse.xwmfs",
        b"fusectl",
        b"hugetlbfs",
        b"ipathfs",
        b"mqueue",
        b"nfsd",
        b"none",
        b"nsfs",
        b"overlay",
        b"pidfs",
        b"pipefs",
        b"proc",
        b"pstore",
        b"ramfs",
        b"resctrl",
        b"rootfs",
        b"rpc_pipefs",
        b"securityfs",
        b"selinuxfs",
        b"smackfs",
        b"sockfs",
        b"spufs",
        b"sysfs",
        b"tmpfs",
        b"tracefs",
        b"vboxsf",
        b"virtiofs",
    ];
    PSEUDO.binary_search(&t).is_ok()
}

/// `mnt_fstype_is_netfs`.
fn fstype_is_netfs(t: &[u8]) -> bool {
    t == b"cifs"
        || t == b"smb3"
        || t == b"smbfs"
        || t.starts_with(b"nfs")
        || t == b"afs"
        || t == b"ncpfs"
        || t == b"glusterfs"
        || t == b"fuse.curlftpfs"
        || t == b"fuse.sshfs"
        || t.starts_with(b"9p")
}

// ---------------------------------------------------------------------------
// blkid tag parsing (tag.c) + mnt_valid_tagname.
// ---------------------------------------------------------------------------

/// `mnt_valid_tagname`.
fn valid_tagname(t: &[u8]) -> bool {
    matches!(t, b"ID" | b"UUID" | b"LABEL" | b"PARTUUID" | b"PARTLABEL")
}

/// `blkid_parse_tag_string` — split "NAME=value" at first '=', strip
/// matching quotes around value. Returns (name, value).
fn parse_tag_string(token: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let eq = token.iter().position(|&c| c == b'=')?;
    let mut name = token[..eq].to_vec();
    let mut value = token[eq + 1..].to_vec();
    if value.first() == Some(&b'"') || value.first() == Some(&b'\'') {
        let q = value[0];
        value.remove(0);
        let qi = value.iter().rposition(|&c| c == q)?;
        value.truncate(qi);
    }
    if value.is_empty() {
        return None; // C: *value ? strdup : NULL -> ret_val NULL -> parse fails when ret_val requested
    }
    Some((std::mem::take(&mut name), value))
}

// ---------------------------------------------------------------------------
// libmount table model.
// ---------------------------------------------------------------------------

/// `struct libmnt_fs` subset used by fstrim.
#[derive(Default)]
pub struct MntFs {
    /// mountinfo numeric id.
    pub id: i32,
    /// mountinfo parent id.
    pub parent: i32,
    /// device number (maj:min encoded).
    pub devno: u64,
    /// mount root within source.
    pub root: Option<Vec<u8>>,
    /// mount target.
    pub target: Option<Vec<u8>>,
    /// VFS options (mountinfo field 6).
    pub vfs_optstr: Option<Vec<u8>>,
    /// FS-specific options (mountinfo field 10 / fstab merged result is
    /// stored in `optstr` directly).
    pub fs_optstr: Option<Vec<u8>>,
    /// effective options string (fstab: raw column; mountinfo: merged).
    pub optstr: Option<Vec<u8>>,
    /// mountinfo optional fields.
    pub opt_fields: Option<Vec<u8>>,
    /// source spec/path.
    pub source: Option<Vec<u8>>,
    /// parsed tag name when source is NAME=value.
    pub tagname: Option<Vec<u8>>,
    /// parsed tag value.
    pub tagval: Option<Vec<u8>>,
    /// filesystem type.
    pub fstype: Option<Vec<u8>>,
    /// fstab dump frequency.
    pub freq: i32,
    /// fstab fsck pass number.
    pub passno: i32,
    /// MNT_FS_* flags.
    pub flags: u32,
}

impl MntFs {
    /// `__mnt_fs_set_fstype_ptr` — set fstype + classification flags.
    pub fn set_fstype(&mut self, t: Vec<u8>) {
        self.flags &= !(MNT_FS_PSEUDO | MNT_FS_NET | MNT_FS_SWAP);
        self.fstype = Some(t.clone());
        if fstype_is_pseudofs(&t) {
            self.flags |= MNT_FS_PSEUDO;
        } else if fstype_is_netfs(&t) {
            self.flags |= MNT_FS_NET;
        } else if t == b"swap" {
            self.flags |= MNT_FS_SWAP;
        }
    }

    /// `__mnt_fs_set_source_ptr` — set source + optional tag split.
    pub fn set_source(&mut self, source: Vec<u8>) {
        self.tagname = None;
        self.tagval = None;
        if let Some((t, v)) = parse_tag_string(&source) {
            if !valid_tagname(&t) {
                // parsable but unknown tag — ignore
            } else {
                self.tagname = Some(t);
                self.tagval = Some(v);
            }
        }
        self.source = Some(source);
    }

    /// `mnt_fs_is_pseudofs`.
    pub fn is_pseudofs(&self) -> bool {
        self.flags & MNT_FS_PSEUDO != 0
    }
    /// `mnt_fs_is_netfs`.
    pub fn is_netfs(&self) -> bool {
        self.flags & MNT_FS_NET != 0
    }
    /// `mnt_fs_is_swaparea`.
    pub fn is_swaparea(&self) -> bool {
        self.flags & MNT_FS_SWAP != 0
    }
    /// `mnt_fs_is_kernel`.
    #[allow(dead_code)]
    pub fn is_kernel(&self) -> bool {
        self.flags & MNT_FS_KERNEL != 0
    }

    /// `mnt_fs_get_srcpath` — NULL when source is a NAME=value tag.
    pub fn srcpath(&self) -> Option<&[u8]> {
        if self.tagname.is_some() {
            None
        } else {
            self.source.as_deref()
        }
    }

    /// `mnt_fs_streq_target`.
    pub fn streq_target(&self, path: &[u8]) -> bool {
        streq_paths(self.target.as_deref(), Some(path))
    }

    /// `mnt_fs_streq_srcpath`.
    pub fn streq_srcpath(&self, path: &[u8]) -> bool {
        let p = self.srcpath();
        if !self.is_pseudofs() {
            return streq_paths(p, Some(path));
        }
        match (p, path.is_empty()) {
            (None, true) => true,
            (Some(a), _) => a == path,
            _ => false,
        }
    }

    /// `mnt_fs_get_fstype`.
    pub fn fstype(&self) -> &[u8] {
        self.fstype.as_deref().unwrap_or(b"")
    }

    /// `mnt_fs_get_options`.
    pub fn options(&self) -> Option<&[u8]> {
        self.optstr.as_deref()
    }
}

/// Table formats (`MNT_FMT_*`).
const FMT_GUESS: i32 = 0;
const FMT_FSTAB: i32 = 1;
const FMT_MOUNTINFO: i32 = 2;
const FMT_SWAPS: i32 = 4;

/// `struct libmnt_table` subset.
pub struct MntTable {
    entries: Vec<MntFs>,
    fmt: i32,
}

impl MntTable {
    fn new(fmt: i32) -> Self {
        MntTable {
            entries: Vec::new(),
            fmt,
        }
    }
    /// `mnt_table_is_empty`.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    /// entry count.
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    /// mutable entry access.
    pub fn get_mut(&mut self, i: usize) -> &mut MntFs {
        &mut self.entries[i]
    }
    /// entry access.
    pub fn get(&self, i: usize) -> &MntFs {
        &self.entries[i]
    }
    /// append.
    fn push(&mut self, fs: MntFs) {
        self.entries.push(fs);
    }
}

/// Iteration direction (`MNT_ITER_*`).
#[derive(Clone, Copy, PartialEq)]
pub enum IterDir {
    /// `MNT_ITER_FORWARD`.
    Forward,
    /// `MNT_ITER_BACKWARD`.
    Backward,
}

/// `struct libmnt_iter` — index cursor over the table.
struct Iter {
    pos: isize,
    dir: IterDir,
    len: usize,
}

impl Iter {
    fn new(dir: IterDir, len: usize) -> Self {
        Iter {
            pos: if dir == IterDir::Forward {
                0
            } else {
                len as isize - 1
            },
            dir,
            len,
        }
    }
    /// `mnt_table_next_fs` — returns entry index.
    fn next(&mut self) -> Option<usize> {
        if self.pos < 0 || self.pos >= self.len as isize {
            return None;
        }
        let i = self.pos as usize;
        self.pos += if self.dir == IterDir::Forward { 1 } else { -1 };
        Some(i)
    }
}

// ---------------------------------------------------------------------------
// tab_parse.c — line parsers.
// ---------------------------------------------------------------------------

fn skip_sep(s: &[u8], mut i: usize) -> usize {
    while i < s.len() && (s[i] == b' ' || s[i] == b'\t') {
        i += 1;
    }
    i
}

fn skip_nonsep(s: &[u8], mut i: usize) -> usize {
    while i < s.len() && s[i] != b' ' && s[i] != b'\t' {
        i += 1;
    }
    i
}

/// `next_s32` — strtol base 10 into i32 (truncating), delimiter must be
/// space/tab/NUL and errno==0 for rc=0. Returns (end, ok).
fn next_s32(s: &[u8], mut i: usize) -> (usize, bool) {
    // strtol: skip isspace, optional sign, digits
    while i < s.len() && matches!(s[i], b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
        i += 1;
    }
    let start = i;
    if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
        i += 1;
    }
    let mut v: i64 = 0;
    let mut any = false;
    while i < s.len() && s[i].is_ascii_digit() {
        any = true;
        v = v.saturating_mul(10).saturating_add((s[i] - b'0') as i64);
        i += 1;
    }
    if !any {
        return (start, false);
    }
    if s[start] == b'-' {
        v = -v;
    }
    // errno==0 required; emulate ERANGE on |v|>i64::MAX — saturating
    // already clamps; C strtol clamps to LONG_MAX/MIN. We track via
    // saturating: treat overflow as clamped value (i64::MAX/MIN).
    let end_ok = i >= s.len() || s[i] == b' ' || s[i] == b'\t';
    // return value via out-param pattern not needed: caller re-parses
    let _ = v;
    (i, end_ok)
}

/// Parse an i32 field like next_s32 but return the value too.
fn parse_s32_field(s: &[u8], i: usize) -> (i32, usize, bool) {
    let (end, ok) = next_s32(s, i);
    // re-parse value with strtol semantics
    let mut j = i;
    while j < s.len() && matches!(s[j], b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
        j += 1;
    }
    let neg = s.get(j) == Some(&b'-');
    if neg || s.get(j) == Some(&b'+') {
        j += 1;
    }
    let mut v: i64 = 0;
    let mut overflow = false;
    while j < end && j < s.len() && s[j].is_ascii_digit() {
        let d = (s[j] - b'0') as i64;
        if v > (i64::MAX - d) / 10 {
            overflow = true;
        }
        v = v.saturating_mul(10).saturating_add(d);
        j += 1;
    }
    if overflow {
        v = if neg { i64::MIN } else { i64::MAX };
    }
    if neg {
        v = -v;
    }
    // C: int num = strtol(...) — truncate to 32 bits
    let val = v as i32;
    // rc==0 only when errno==0 and delimiter ok; ERANGE -> rc!=0
    (val, end, ok && !overflow)
}

/// `mnt_parse_table_line` — fstab/{m,fs}tab line.
fn parse_table_line(fs: &mut MntFs, line: &[u8]) -> Result<(), ()> {
    fs.freq = 0;
    fs.passno = 0;
    let mut i = 0usize;
    // (1) source
    let (src, e) = unmangle(&line[i..]).ok_or(())?;
    i += e;
    fs.set_source(src);
    i = skip_sep(line, i);
    // (2) target
    let (tgt, e) = unmangle(&line[i..]).ok_or(())?;
    i += e;
    fs.target = Some(tgt);
    i = skip_sep(line, i);
    // (3) fstype
    let (fst, e) = unmangle(&line[i..]).ok_or(())?;
    i += e;
    fs.set_fstype(fst);
    i = skip_sep(line, i);
    // (4) options (optional)
    if let Some((opts, e)) = unmangle(&line[i..]) {
        i += e;
        fs.optstr = Some(opts);
        i = skip_sep(line, i);
        if i >= line.len() {
            return Ok(());
        }
        return parse_freq_passno(fs, line, i);
    }
    Ok(())
}

/// freq/passno tail of `mnt_parse_table_line`.
fn parse_freq_passno(fs: &mut MntFs, line: &[u8], mut i: usize) -> Result<(), ()> {
    // (5) freq (optional)
    let (end, ok) = next_s32(line, i);
    if end < line.len() && line[end] != 0 && !ok {
        return Err(());
    }
    // value: strtol -> int truncation
    fs.freq = s32_at(line, i);
    i = skip_sep(line, end);
    if i >= line.len() {
        return Ok(());
    }
    // (6) passno
    let (end2, ok2) = next_s32(line, i);
    if end2 < line.len() && line[end2] != 0 && !ok2 {
        return Err(());
    }
    fs.passno = s32_at(line, i);
    Ok(())
}

/// strtol-base-10 value at position (truncated to i32).
fn s32_at(s: &[u8], i: usize) -> i32 {
    let mut j = i;
    while j < s.len() && matches!(s[j], b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
        j += 1;
    }
    let neg = s.get(j) == Some(&b'-');
    if neg || s.get(j) == Some(&b'+') {
        j += 1;
    }
    let mut v: i64 = 0;
    let mut ovf = false;
    while j < s.len() && s[j].is_ascii_digit() {
        let d = (s[j] - b'0') as i64;
        if v > (i64::MAX - d) / 10 {
            ovf = true;
        }
        v = v.saturating_mul(10).saturating_add(d);
        j += 1;
    }
    if ovf {
        v = if neg { i64::MIN } else { i64::MAX };
    }
    if neg {
        v = -v;
    }
    v as i32
}

/// `mnt_parse_mountinfo_line`.
fn parse_mountinfo_line(fs: &mut MntFs, line: &[u8]) -> Result<(), ()> {
    fs.flags |= MNT_FS_KERNEL;
    let mut i = 0usize;
    // (1) id
    let (id, e, ok) = parse_s32_field(line, i);
    if e >= line.len() || !ok {
        return Err(());
    }
    fs.id = id;
    i = skip_sep(line, e);
    // (2) parent
    let (par, e, ok) = parse_s32_field(line, i);
    if e >= line.len() || !ok {
        return Err(());
    }
    fs.parent = par;
    i = skip_sep(line, e);
    // (3) maj:min
    let (maj, min, e) = parse_majmin(line, i).ok_or(())?;
    fs.devno = makedev(maj, min);
    i = skip_nonsep(line, e);
    i = skip_sep(line, i);
    // (4) mountroot
    let (root, e) = unmangle(&line[i..]).ok_or(())?;
    i += e;
    fs.root = Some(root);
    i = skip_sep(line, i);
    // (5) target
    let (tgt, e) = unmangle(&line[i..]).ok_or(())?;
    i += e;
    fs.target = Some(tgt);
    i = skip_sep(line, i);
    // (6) vfs options
    let (vfs, e) = unmangle(&line[i..]).ok_or(())?;
    i += e;
    fs.vfs_optstr = Some(vfs);
    // (7) optional fields terminated by " - "
    let sep = find_subslice(&line[i..], b" - ").ok_or(())? + i;
    if sep > i + 1 {
        fs.opt_fields = Some(line[i + 1..sep].to_vec());
    }
    i = skip_sep(line, sep + 3);
    // (8) fstype
    let (fst, e) = unmangle(&line[i..]).ok_or(())?;
    i += e;
    fs.set_fstype(fst);
    // (9) source — maybe empty (two spaces)
    if i >= line.len() {
        return Err(());
    } else if line[i] == b' ' && i + 1 < line.len() && line[i + 1] == b' ' {
        fs.set_source(Vec::new());
        // note: s NOT advanced past the spaces here; skip_separator next
    } else {
        i = skip_sep(line, i);
        let (src, e) = unmangle(&line[i..]).ok_or(())?;
        i += e;
        fs.set_source(src);
    }
    i = skip_sep(line, i);
    // (10) fs options (required)
    let (fso, _e) = unmangle(&line[i..]).ok_or(())?;
    fs.fs_optstr = Some(fso.clone());
    // merge VFS and FS options
    fs.optstr = merge_optstr(fs.vfs_optstr.as_deref(), Some(&fso));
    Ok(())
}

/// `mnt_parse_swaps_line` — /proc/swaps format.
fn parse_swaps_line(fs: &mut MntFs, line: &[u8]) -> Result<(), ()> {
    let mut i = 0usize;
    // (1) source — strip PATH_DELETED_SUFFIX " (deleted)"
    let (mut src, e) = unmangle(&line[i..]).ok_or(())?;
    i += e;
    const DEL: &[u8] = b" (deleted)";
    if src.ends_with(DEL) {
        src.truncate(src.len() - DEL.len());
    }
    fs.set_source(src);
    i = skip_sep(line, i);
    // (2) swaptype
    let (st, e) = unmangle(&line[i..]).ok_or(())?;
    i += e;
    let _swaptype = st;
    i = skip_sep(line, i);
    // (3) size u64
    let (_size, e, ok) = parse_u64_field(line, i);
    if e >= line.len() || !ok {
        return Err(());
    }
    i = skip_sep(line, e);
    // (4) used u64
    let (_used, e, ok) = parse_u64_field(line, i);
    if e >= line.len() || !ok {
        return Err(());
    }
    i = skip_sep(line, e);
    // (5) priority s32 — rc checked even at EOL
    let (_pri, _e, ok) = parse_s32_field(line, i);
    if !ok {
        return Err(());
    }
    fs.set_fstype(b"swap".to_vec());
    fs.flags |= MNT_FS_SWAP;
    Ok(())
}

/// Parse "maj:min" at position.
fn parse_majmin(s: &[u8], i: usize) -> Option<(u32, u32, usize)> {
    let mut j = i;
    let mut maj: u64 = 0;
    let mut any = false;
    while j < s.len() && s[j].is_ascii_digit() {
        any = true;
        maj = maj * 10 + (s[j] - b'0') as u64;
        j += 1;
    }
    if !any || j >= s.len() || s[j] != b':' {
        return None;
    }
    j += 1;
    let mut min: u64 = 0;
    let mut any2 = false;
    while j < s.len() && s[j].is_ascii_digit() {
        any2 = true;
        min = min * 10 + (s[j] - b'0') as u64;
        j += 1;
    }
    if !any2 {
        return None;
    }
    Some((maj as u32, min as u32, j))
}

/// u64 decimal field like next_u64 (strtoumax base 10).
fn parse_u64_field(s: &[u8], i: usize) -> (u64, usize, bool) {
    let mut j = i;
    while j < s.len() && matches!(s[j], b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
        j += 1;
    }
    let mut v: u64 = 0;
    let mut any = false;
    while j < s.len() && s[j].is_ascii_digit() {
        any = true;
        v = v.saturating_mul(10).saturating_add((s[j] - b'0') as u64);
        j += 1;
    }
    if !any {
        return (0, i, false);
    }
    let ok = j >= s.len() || s[j] == b' ' || s[j] == b'\t';
    (v, j, ok)
}

fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

// ---------------------------------------------------------------------------
// merge_optstr + optstr remove helpers (fs.c / optstr.c).
// ---------------------------------------------------------------------------

/// `mnt_optstr_remove_option` returning C-style rc (0 removed).
fn optstr_remove_rc(s: &mut Vec<u8>, name: &[u8]) -> i32 {
    optstr_remove(s, name)
}

/// `merge_optstr(vfs, fs)` — merge two option strings with rw/ro
/// normalization. `p` is the "vfs,fs" body; result = "ro,"/"rw," + p.
fn merge_optstr(vfs: Option<&[u8]>, fs: Option<&[u8]>) -> Option<Vec<u8>> {
    match (vfs, fs) {
        (None, None) => None,
        (Some(a), None) | (None, Some(a)) => Some(a.to_vec()),
        (Some(a), Some(b)) => {
            if a == b {
                return Some(a.to_vec());
            }
            let mut p: Vec<u8> = Vec::with_capacity(a.len() + b.len() + 1);
            p.extend_from_slice(a);
            p.push(b',');
            p.extend_from_slice(b);
            let mut rw = 0i32;
            rw += (optstr_remove_rc(&mut p, b"rw") == 0) as i32;
            rw += (optstr_remove_rc(&mut p, b"rw") == 0) as i32;
            let mut ro = 0i32;
            if rw != 2 {
                ro += (optstr_remove_rc(&mut p, b"ro") == 0) as i32;
                if ro + rw < 2 {
                    ro += (optstr_remove_rc(&mut p, b"ro") == 0) as i32;
                }
            }
            let mut res = Vec::with_capacity(p.len() + 4);
            if p.is_empty() {
                res.extend_from_slice(if ro != 0 { b"ro" } else { b"rw" });
            } else {
                res.extend_from_slice(if ro != 0 { b"ro," } else { b"rw," });
                res.extend_from_slice(&p);
            }
            Some(res)
        }
    }
}

// ---------------------------------------------------------------------------
// Table parsing driver.
// ---------------------------------------------------------------------------

/// `guess_table_format`.
fn guess_table_format(line: &[u8]) -> i32 {
    // sscanf "%u %u"
    let i = 0usize;
    let (a_ok, e1) = scan_u_dec(line, i);
    if a_ok {
        // sscanf skips whitespace between; %u %u requires two numbers
        let j = skip_sep(line, e1);
        let (b_ok, _) = scan_u_dec(line, j);
        if b_ok {
            return FMT_MOUNTINFO;
        }
    }
    if line.starts_with(b"Filename\t") {
        return FMT_SWAPS;
    }
    FMT_FSTAB
}

fn scan_u_dec(s: &[u8], mut i: usize) -> (bool, usize) {
    while i < s.len() && matches!(s[i], b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
        i += 1;
    }
    let st = i;
    while i < s.len() && s[i].is_ascii_digit() {
        i += 1;
    }
    (i > st, i)
}

/// Parse one table file into a `MntTable`. Returns None on open/parse
/// failure (like `mnt_new_table_from_file` NULL).
pub fn table_from_file(filename: &[u8]) -> Option<MntTable> {
    let path = std::path::Path::new(std::ffi::OsStr::from_bytes(filename));
    // mnt_is_path: exists (any type)
    if std::fs::metadata(path).is_err() {
        return None;
    }
    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(_) => return None,
    };
    Some(parse_table_stream(&data, filename))
}

/// `mnt_table_parse_stream` — iterate lines, skip blanks/comments,
/// guess format on first data line, parse per format; recoverable
/// errors skip the line.
pub fn parse_table_stream(data: &[u8], _filename: &[u8]) -> MntTable {
    let mut tb = MntTable::new(FMT_GUESS);
    let mut fmt = FMT_GUESS;
    // split into lines keeping \n handling: getline semantics — a final
    // line without '\n' is still parsed.
    let mut pos = 0usize;
    while pos <= data.len() {
        if pos == data.len() {
            break;
        }
        let nl = data[pos..]
            .iter()
            .position(|&c| c == b'\n')
            .map(|x| pos + x);
        let (mut line, next) = match nl {
            Some(n) => (&data[pos..n], n + 1),
            None => (&data[pos..], data.len()),
        };
        pos = next;
        // strip trailing \r
        if line.last() == Some(&b'\r') {
            line = &line[..line.len() - 1];
        }
        // skip_blank + skip empty/'#'
        let mut i = 0usize;
        while i < line.len() && (line[i] == b' ' || line[i] == b'\t') {
            i += 1;
        }
        let content = &line[i..];
        if content.is_empty() || content[0] == b'#' {
            continue;
        }
        if fmt == FMT_GUESS {
            fmt = guess_table_format(content);
            tb.fmt = fmt;
            if fmt == FMT_SWAPS {
                // skip swap header line
                continue;
            }
        }
        let mut fs = MntFs::default();
        let rc = match fmt {
            FMT_FSTAB => parse_table_line(&mut fs, content),
            FMT_MOUNTINFO => parse_mountinfo_line(&mut fs, content),
            FMT_SWAPS => {
                if content.starts_with(b"Filename\t") {
                    continue;
                }
                parse_swaps_line(&mut fs, content)
            }
            _ => Err(()),
        };
        if rc.is_ok() {
            if fmt == FMT_MOUNTINFO {
                kernel_fs_postparse(&mut tb, &mut fs);
            }
            tb.push(fs);
        }
        // recoverable errors: skip line
    }
    tb
}

/// `kernel_fs_postparse` — /dev/root canonicalization via
/// mnt_guess_system_root (computed lazily once per file).
fn kernel_fs_postparse(tb: &mut MntTable, fs: &mut MntFs) {
    let src = fs.srcpath().map(|s| s.to_vec());
    if let Some(s) = src {
        if s == b"/dev/root" {
            // pa->sysroot cached per file — emulate with a table field?
            // For simplicity compute once per call site is wrong; the C
            // code caches in pa. We cache on the table via a thread-local
            // is overkill — store in a static? Use a field.
            // (Handled by caller via SYSROOT_CACHE below.)
            let _ = tb;
            let _ = fs;
        }
    }
}

// ---------------------------------------------------------------------------
// mnt_table_uniq_fs.
// ---------------------------------------------------------------------------

/// `mnt_table_uniq_fs` — de-duplicate. `forward` = MNT_UNIQ_FORWARD.
/// `cmp(a, b)` returns 0 when entries are duplicates (C convention:
/// cmp!=0 keeps scanning).
pub fn table_uniq_fs<F: Fn(&MntFs, &MntFs) -> i32>(tb: &mut MntTable, forward: bool, cmp: F) {
    if tb.entries.is_empty() {
        return;
    }
    let dir = if forward {
        IterDir::Forward
    } else {
        IterDir::Backward
    };
    let n = tb.entries.len();
    let mut removed = vec![false; n];
    let order: Vec<usize> = {
        let mut it = Iter::new(dir, n);
        let mut v = Vec::with_capacity(n);
        while let Some(i) = it.next() {
            v.push(i);
        }
        v
    };
    for (pos, &i) in order.iter().enumerate() {
        if removed[i] {
            continue;
        }
        let mut want = true;
        for &j in order.iter().take(pos) {
            if removed[j] {
                continue;
            }
            // cmp(tb, x, fs): x is the earlier entry in iteration order
            if cmp(&tb.entries[j], &tb.entries[i]) == 0 {
                want = false;
                break;
            }
        }
        if !want {
            removed[i] = true;
        }
    }
    // rebuild preserving order
    let mut kept = Vec::with_capacity(n);
    for (i, fs) in std::mem::take(&mut tb.entries).into_iter().enumerate() {
        if !removed[i] {
            kept.push(fs);
        }
    }
    tb.entries = kept;
}

/// `uniq_fs_target_cmp` — duplicates when streq_target equal.
pub fn uniq_target_cmp(a: &MntFs, b: &MntFs) -> i32 {
    let tgt = b.target.as_deref().unwrap_or(b"");
    if a.streq_target(tgt) {
        0
    } else {
        1
    }
}

/// `uniq_fs_source_cmp` — duplicates when srcpath equal (non-pseudo/net).
pub fn uniq_source_cmp(a: &MntFs, b: &MntFs) -> i32 {
    if a.is_pseudofs() || a.is_netfs() || b.is_pseudofs() || b.is_netfs() {
        return 1;
    }
    let src = b.srcpath().unwrap_or(b"");
    if a.streq_srcpath(src) {
        0
    } else {
        1
    }
}

/// `mnt_table_find_target` — native target match only (no cache set by
/// fstrim, so canonical passes are skipped; "/" is absolute anyway).
pub fn table_find_target(tb: &MntTable, path: &[u8], dir: IterDir) -> Option<usize> {
    let mut it = Iter::new(dir, tb.entries.len());
    while let Some(i) = it.next() {
        if tb.entries[i].streq_target(path) {
            return Some(i);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// strutils.c — ul_parse_size / strtosize_or_err.
// ---------------------------------------------------------------------------

/// `strtoumax(s, &end, 0)` semantics: skip isspace, optional sign,
/// 0x-hex / 0-octal / decimal. Returns (value, end_index, erange).
fn strtoumax0(s: &[u8]) -> (u64, usize, bool) {
    let mut i = 0usize;
    while i < s.len() && matches!(s[i], b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
        i += 1;
    }
    let start = i;
    let mut neg = false;
    if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
        neg = s[i] == b'-';
        i += 1;
    }
    let mut v: u64 = 0;
    let mut any = false;
    let mut erange = false;
    let mul_add = |v: &mut u64, d: u64, base: u64, er: &mut bool| {
        if *v > (u64::MAX - d) / base {
            *er = true;
            *v = u64::MAX;
        } else {
            *v = *v * base + d;
        }
    };
    if i + 1 < s.len() && s[i] == b'0' && (s[i + 1] == b'x' || s[i + 1] == b'X') {
        // need at least one hex digit after 0x else it's "0" + suffix
        let h = i + 2;
        if h < s.len() && s[h].is_ascii_hexdigit() {
            i = h;
            while i < s.len() && s[i].is_ascii_hexdigit() {
                any = true;
                let d = (s[i] as char).to_digit(16).unwrap() as u64;
                mul_add(&mut v, d, 16, &mut erange);
                i += 1;
            }
        } else {
            // "0x" with no hex digits -> parses "0", end at 'x'
            v = 0;
            any = true;
            i += 1; // consume '0' only
        }
    } else if i < s.len() && s[i] == b'0' {
        // octal: consume '0' then 0-7 digits
        v = 0;
        any = true;
        i += 1;
        while i < s.len() && (b'0'..=b'7').contains(&s[i]) {
            let d = (s[i] - b'0') as u64;
            mul_add(&mut v, d, 8, &mut erange);
            i += 1;
        }
    } else {
        while i < s.len() && s[i].is_ascii_digit() {
            any = true;
            let d = (s[i] - b'0') as u64;
            mul_add(&mut v, d, 10, &mut erange);
            i += 1;
        }
    }
    if !any {
        return (0, start, false);
    }
    if neg {
        v = v.wrapping_neg();
    }
    (v, i, erange)
}

/// `do_scale_by_power` — multiply by base^power with ERANGE check.
fn scale_by_power(x: &mut u64, base: u64, power: i32) -> Result<(), i32> {
    let mut p = power;
    while p > 0 {
        p -= 1;
        if u64::MAX / base < *x {
            return Err(-34); // -ERANGE
        }
        *x *= base;
    }
    Ok(())
}

/// `ul_parse_size` — Ok(bytes) or Err(-errno).
pub fn parse_size(s: &[u8]) -> Result<u64, i32> {
    if s.is_empty() {
        return Err(-22);
    }
    // skip isspace; reject '-'
    let mut i = 0usize;
    while i < s.len() && matches!(s[i], b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
        i += 1;
    }
    if i < s.len() && s[i] == b'-' {
        return Err(-22);
    }
    let (mut x, end, erange) = strtoumax0(s);
    // end==str: strtoumax sets endptr=str when no conversion — detect
    // by checking whether a digit (or 0x) follows ws+sign.
    let mut j = 0usize;
    while j < s.len() && matches!(s[j], b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
        j += 1;
    }
    let mut k = j;
    if k < s.len() && (s[k] == b'+' || s[k] == b'-') {
        k += 1;
    }
    let has_digits = k < s.len()
        && (s[k].is_ascii_digit()
            || (s[k] == b'0'
                && k + 1 < s.len()
                && (s[k + 1] == b'x' || s[k + 1] == b'X')
                && k + 2 < s.len()
                && s[k + 2].is_ascii_hexdigit()));
    if !has_digits {
        return Err(if erange { -34 } else { -22 });
    }
    if erange && (x == u64::MAX || x == 0) {
        return Err(-34);
    }
    if end >= s.len() {
        return Ok(x); // !*end -> done
    }
    let mut p = &s[end..];
    let mut frac: u64 = 0;
    let mut frac_zeros = 0i32;
    let mut base: u64 = 1024;
    let pwr: i32;
    // check_suffix loop
    loop {
        let at = |n: usize| -> u8 {
            if n < p.len() {
                p[n]
            } else {
                0
            }
        };
        if at(1) == b'i' && (at(2) == b'B' || at(2) == b'b') && at(3) == 0 {
            base = 1024;
        } else if (at(1) == b'B' || at(1) == b'b') && at(2) == 0 {
            base = 1000;
        } else if at(1) != 0 {
            // decimal point?
            let dp = decimal_point();
            if !dp.is_empty()
                && frac == 0
                && at(0) != 0
                && p.len() >= dp.len()
                && &p[..dp.len()] == dp.as_slice()
            {
                let fstr = &p[dp.len()..];
                // skip '0's counting frac_zeros
                let mut fi = 0usize;
                while fi < fstr.len() && fstr[fi] == b'0' {
                    frac_zeros += 1;
                    fi += 1;
                }
                let digits = &fstr[fi..];
                if digits.first().is_some_and(u8::is_ascii_digit) {
                    let (fv, fend_rel, fer) = strtoumax0(digits);
                    if fer && (fv == u64::MAX || fv == 0) {
                        return Err(-34);
                    }
                    // `if (frac && (!end || !*end))` — frac nonzero and
                    // the char after digits is NUL -> EINVAL.
                    let after = dp.len() + fi + fend_rel;
                    if fv != 0 && after >= p.len() {
                        return Err(-22);
                    }
                    frac = fv;
                    p = &p[after..];
                } else {
                    // C: end = (char *) p — p stays after the zeros.
                    frac = 0;
                    p = &p[dp.len() + fi..];
                }
                continue; // goto check_suffix
            }
            return Err(-22);
        }
        // single-char suffix (p[1]==0)
        let c = p[0];
        pwr = if let Some(idx) = b"KMGTPEZY".iter().position(|&l| l == c) {
            idx as i32 + 1
        } else if let Some(idx) = b"kmgtpezy".iter().position(|&l| l == c) {
            idx as i32 + 1
        } else {
            return Err(-22);
        };
        break;
    }
    scale_by_power(&mut x, base, pwr)?;
    if frac != 0 && pwr != 0 {
        // frac_base = base^pwr (do_scale_by_power, rc ignored)
        let mut frac_base: u64 = 1;
        let _ = scale_by_power(&mut frac_base, base, pwr);
        let mut frac_div: u64 = 10;
        let mut f = frac;
        while frac_div < f {
            if frac_div <= u64::MAX / 10 {
                frac_div *= 10;
            } else {
                f /= 10;
            }
        }
        for _ in 0..frac_zeros {
            if frac_div <= u64::MAX / 10 {
                frac_div *= 10;
            } else {
                f /= 10;
            }
        }
        let mut frac_poz: u64 = 1;
        loop {
            let seg = f % 10;
            let seg_div = frac_div / frac_poz;
            f /= 10;
            frac_poz = frac_poz.wrapping_mul(10);
            if seg != 0 && seg_div / seg != 0 {
                x = x.wrapping_add(frac_base / (seg_div / seg));
            }
            if f == 0 {
                break;
            }
        }
    }
    Ok(x)
}

/// `strtosize_or_err` wrappers.
pub fn strtosize_or_err(s: &[u8], errmsg: &[u8]) -> u64 {
    match parse_size(s) {
        Ok(v) => v,
        Err(e) => {
            // strtosize_or_err: errno ? err(1,"%s: '%s'",..) : errx(1,..)
            let mut m = errmsg.to_vec();
            m.extend_from_slice(b": '");
            m.extend_from_slice(s);
            m.push(b'\'');
            let en = if e < 0 { -e } else { e };
            if en != 0 {
                err_errno_b(1, &m, en);
            } else {
                errx_b(1, &m);
            }
        }
    }
}

/// locale decimal point (localeconv()->decimal_point).
fn decimal_point() -> Vec<u8> {
    unsafe {
        let lc = libc::localeconv();
        if lc.is_null() || (*lc).decimal_point.is_null() {
            return b".".to_vec();
        }
        let p = (*lc).decimal_point;
        let mut n = 0usize;
        while *p.add(n) != 0 {
            n += 1;
        }
        std::slice::from_raw_parts(p as *const u8, n).to_vec()
    }
}

// ---------------------------------------------------------------------------
// size_to_human_string — SIZE_SUFFIX_3LETTER | SIZE_SUFFIX_SPACE.
// ---------------------------------------------------------------------------

/// `size_to_human_string(SIZE_SUFFIX_3LETTER | SIZE_SUFFIX_SPACE, n)`.
/// `size_to_human_string(SIZE_SUFFIX_3LETTER | SIZE_SUFFIX_SPACE, n)`.
pub fn size_to_human_3letter(n: u64) -> Vec<u8> {
    // get_exp: exponent (2^x=n) in KiB..YiB range steps of 10.
    let mut shft = 10u32;
    while shft <= 60 && n >= (1u64 << shft) {
        shft += 10;
    }
    let exp = shft - 10;
    let c = b"BKMGTPE"[if exp == 0 { 0 } else { (exp / 10) as usize }];
    let mut dec: u64 = if exp == 0 { n } else { n >> exp };
    let mut frac: u64 = if exp == 0 { 0 } else { n & ((1u64 << exp) - 1) };

    // suffix = ' ' + c (+ "iB" when 3LETTER and c != 'B')
    let mut suffix = vec![b' ', c];
    if c != b'B' {
        suffix.extend_from_slice(b"iB");
    }

    // round to 1 decimal digit
    if frac != 0 {
        if frac >= u64::MAX / 1000 {
            frac = ((frac / 1024) * 1000) / (1u64 << (exp - 10));
        } else {
            frac = (frac * 1000) / (1u64 << exp);
        }
        frac = (frac + 50) / 100 * 10;
        if frac == 100 {
            dec += 1;
            frac = 0;
        }
    }

    let mut out = Vec::new();
    if frac != 0 {
        out.extend_from_slice(dec.to_string().as_bytes());
        out.extend_from_slice(&decimal_point());
        // "%02"PRIu64 then remove one potential trailing '0'
        let mut fb = format!("{:02}", frac).into_bytes();
        if fb.last() == Some(&b'0') {
            fb.pop();
        }
        out.extend_from_slice(&fb);
        out.extend_from_slice(&suffix);
    } else {
        out.extend_from_slice(dec.to_string().as_bytes());
        out.extend_from_slice(&suffix);
    }
    out
}

// ---------------------------------------------------------------------------
// dev_t helpers (glibc gnu_dev_makedev encoding).
// ---------------------------------------------------------------------------

fn makedev(maj: u32, min: u32) -> u64 {
    let maj = maj as u64;
    let min = min as u64;
    ((maj & 0xfff) << 8) | (min & 0xff) | ((maj & !0xfff) << 32) | ((min & !0xff) << 12)
}

fn major(dev: u64) -> u32 {
    (((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff)) as u32
}

fn minor(dev: u64) -> u32 {
    ((dev & 0xff) | ((dev >> 12) & !0xff)) as u32
}

// ---------------------------------------------------------------------------
// lib/path.c subset — sysfs path context with ENOENT->parent redirect.
// ---------------------------------------------------------------------------

/// `struct path_cxt` for /sys/dev/block/<maj>:<min>.
pub struct SysfsCtx {
    /// Directory path bytes.
    dir: Vec<u8>,
    /// Encoded dev_t.
    pub devno: u64,
    /// Whole-disk parent context.
    parent: Option<std::rc::Rc<SysfsCtx>>,
}

fn path_exists_dir(p: &[u8]) -> bool {
    let path = std::path::Path::new(std::ffi::OsStr::from_bytes(p));
    std::fs::metadata(path).map(|m| m.is_dir()).unwrap_or(false)
}

impl SysfsCtx {
    /// `ul_new_sysfs_path(dev, NULL, NULL)` — NULL when dir missing.
    pub fn new(devno: u64) -> Option<SysfsCtx> {
        let dir = format!("/sys/dev/block/{}:{}", major(devno), minor(devno)).into_bytes();
        if !path_exists_dir(&dir) {
            return None;
        }
        Some(SysfsCtx {
            dir,
            devno,
            parent: None,
        })
    }

    /// `sysfs_blkdev_set_parent`.
    pub fn set_parent(&mut self, parent: std::rc::Rc<SysfsCtx>) {
        self.parent = Some(parent);
    }

    fn join(&self, rel: &[u8]) -> Vec<u8> {
        let mut p = self.dir.clone();
        p.push(b'/');
        p.extend_from_slice(rel);
        p
    }

    /// `ul_path_access(pc, F_OK, path)` — single ENOENT redirect.
    pub fn access_fok(&self, rel: &[u8]) -> i32 {
        let p = self.join(rel);
        let path = std::path::Path::new(std::ffi::OsStr::from_bytes(&p));
        match std::fs::metadata(path) {
            Ok(_) => 0,
            Err(e) => {
                let en = errno_of(&e);
                if en == 2 {
                    if let Some(par) = &self.parent {
                        let pp = par.join(rel);
                        let ppath = std::path::Path::new(std::ffi::OsStr::from_bytes(&pp));
                        if std::fs::metadata(ppath).is_ok() {
                            return 0;
                        }
                        // second failure: return its errno? C retries
                        // once and returns that rc — for F_OK check we
                        // only need ==0.
                        return -errno_of_opt(ppath);
                    }
                }
                -en
            }
        }
    }

    /// `ul_path_open` + read_all — ENOENT redirect once.
    /// Returns file bytes (not NUL-stripped).
    fn read_raw(&self, rel: &[u8]) -> Result<Vec<u8>, i32> {
        let p = self.join(rel);
        match std::fs::read(std::path::Path::new(std::ffi::OsStr::from_bytes(&p))) {
            Ok(d) => Ok(d),
            Err(e) => {
                let en = errno_of(&e);
                if en == 2 {
                    if let Some(par) = &self.parent {
                        let pp = par.join(rel);
                        return std::fs::read(std::path::Path::new(std::ffi::OsStr::from_bytes(
                            &pp,
                        )))
                        .map_err(|e2| errno_of(&e2));
                    }
                }
                Err(en)
            }
        }
    }

    /// `ul_path_read_string` — read + strip one trailing '\n'.
    pub fn read_string(&self, rel: &[u8]) -> Option<Vec<u8>> {
        let mut d = self.read_raw(rel).ok()?;
        if d.last() == Some(&b'\n') {
            d.pop();
        }
        Some(d)
    }

    /// `ul_path_scanf(pc, path, "%"SCNu64)` -> rc==1 ? 0 : -1.
    pub fn read_u64(&self, rel: &[u8]) -> Result<u64, i32> {
        let d = self.read_raw(rel).map_err(|_| -1i32)?;
        match scanf_u64(&d) {
            Some(v) => Ok(v),
            None => Err(-1),
        }
    }

    /// `ul_path_scanf(pc, path, "%d")` -> value or None on rc!=1.
    pub fn scanf_d(&self, rel: &[u8]) -> Option<i32> {
        let d = self.read_raw(rel).ok()?;
        scanf_i32(&d)
    }

    /// `ul_path_readlink(pc, buf, size, NULL)` — readlink of dir itself.
    pub fn readlink_self(&self) -> Option<Vec<u8>> {
        let p = std::path::Path::new(std::ffi::OsStr::from_bytes(&self.dir));
        std::fs::read_link(p).ok().map(|t| {
            use std::os::unix::ffi::OsStrExt;
            t.as_os_str().as_bytes().to_vec()
        })
    }

    /// `ul_path_opendir(pc, rel)` — list entry names.
    pub fn listdir(&self, rel: &[u8]) -> Option<Vec<Vec<u8>>> {
        let p = self.join(rel);
        let path = std::path::Path::new(std::ffi::OsStr::from_bytes(&p));
        let rd = std::fs::read_dir(path).ok()?;
        let mut v = Vec::new();
        for e in rd.flatten() {
            use std::os::unix::ffi::OsStrExt;
            v.push(e.file_name().as_bytes().to_vec());
        }
        Some(v)
    }
}

fn errno_of(e: &std::io::Error) -> i32 {
    e.raw_os_error().unwrap_or(0)
}

fn errno_of_opt(p: &std::path::Path) -> i32 {
    match std::fs::metadata(p) {
        Ok(_) => 0,
        Err(e) => errno_of(&e),
    }
}

/// fscanf "%d" — skip ws, optional sign, digits; 1 item or EOF.
fn scanf_i32(d: &[u8]) -> Option<i32> {
    let mut i = 0usize;
    while i < d.len() && matches!(d[i], b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
        i += 1;
    }
    let mut neg = false;
    if i < d.len() && (d[i] == b'+' || d[i] == b'-') {
        neg = d[i] == b'-';
        i += 1;
    }
    let st = i;
    let mut v: i64 = 0;
    while i < d.len() && d[i].is_ascii_digit() {
        v = v.saturating_mul(10).saturating_add((d[i] - b'0') as i64);
        i += 1;
    }
    if i == st {
        return None;
    }
    if neg {
        v = -v;
    }
    Some(v as i32)
}

/// fscanf "%"SCNu64 — skip ws, digits (strtoul semantics: optional sign).
fn scanf_u64(d: &[u8]) -> Option<u64> {
    let mut i = 0usize;
    while i < d.len() && matches!(d[i], b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
        i += 1;
    }
    let mut neg = false;
    if i < d.len() && (d[i] == b'+' || d[i] == b'-') {
        neg = d[i] == b'-';
        i += 1;
    }
    let st = i;
    let mut v: u64 = 0;
    while i < d.len() && d[i].is_ascii_digit() {
        v = v.wrapping_mul(10).wrapping_add((d[i] - b'0') as u64);
        i += 1;
    }
    if i == st {
        return None;
    }
    if neg {
        v = v.wrapping_neg();
    }
    Some(v)
}

/// `read_devno` — fscanf "%d:%d" then makedev.
fn read_devno(path: &[u8]) -> u64 {
    let d = match std::fs::read(std::path::Path::new(std::ffi::OsStr::from_bytes(path))) {
        Ok(d) => d,
        Err(_) => return 0,
    };
    let s = String::from_utf8_lossy(&d);
    let mut it = s.split(':');
    let maj: u64 = it.next().and_then(|x| x.trim().parse().ok()).unwrap_or(0);
    let min: u64 = it.next().and_then(|x| x.trim().parse().ok()).unwrap_or(0);
    if it.next().is_none() && maj > 0 || min > 0 {
        // fscanf needs exactly 2 conversions; parse both
    }
    // faithful: require two ints separated by ':'
    let parts: Vec<&str> = s.trim().split(':').collect();
    if parts.len() == 2 {
        if let (Ok(a), Ok(b)) = (
            parts[0].trim().parse::<u64>(),
            parts[1].trim().parse::<u64>(),
        ) {
            return makedev(a as u32, b as u32);
        }
    }
    0
}

// ---------------------------------------------------------------------------
// sysfs.c — devname<->devno, wholedisk, devpath.
// ---------------------------------------------------------------------------

/// '!' <-> '/' conversion helpers.
fn sys_to_dev(name: &mut [u8]) {
    for c in name.iter_mut() {
        if *c == b'!' {
            *c = b'/';
        }
    }
}

fn dev_to_sys(name: &mut [u8]) {
    for c in name.iter_mut() {
        if *c == b'/' {
            *c = b'!';
        }
    }
}

/// `__sysfs_devname_to_devno(prefix, name, parent)` — prefix always "".
fn devname_to_devno(prefix: &[u8], name_in: &[u8], parent: Option<&[u8]>) -> u64 {
    let _ = prefix; // always "" in our call graph
    let mut name = name_in.to_vec();
    if name.starts_with(b"/dev/") {
        let path = std::path::Path::new(std::ffi::OsStr::from_bytes(&name));
        if let Ok(md) = std::fs::metadata(path) {
            use std::os::unix::fs::MetadataExt;
            return md.rdev();
        }
        name = name[5..].to_vec();
    }
    dev_to_sys(&mut name);
    let name_sys = name.clone();
    let parent_sys = parent.map(|p| {
        let mut q = p.to_vec();
        dev_to_sys(&mut q);
        q
    });

    let read_at = |rel: &[u8]| -> u64 {
        let mut p = b"/sys/block/".to_vec();
        p.extend_from_slice(rel);
        p.extend_from_slice(b"/dev");
        read_devno(&p)
    };

    if let Some(par) = &parent_sys {
        if !name_in.starts_with(b"dm-") {
            let mut rel = par.clone();
            rel.push(b'/');
            rel.extend_from_slice(&name_sys);
            let d = read_at(&rel);
            if d != 0 {
                return d;
            }
            // C: goto done after this attempt regardless of result
            return 0;
        }
    }

    let rel = name_sys.clone();
    let mut d = read_at(&rel);
    if d == 0 {
        if let Some(par) = &parent_sys {
            if parent.is_some_and(|pp| name_in.starts_with(pp)) {
                let mut r2 = par.clone();
                r2.push(b'/');
                r2.extend_from_slice(&name_sys);
                d = read_at(&r2);
            }
        }
    }
    if d == 0 {
        // /sys/block/<name>/device/dev
        let mut p = b"/sys/block/".to_vec();
        p.extend_from_slice(&name_sys);
        p.extend_from_slice(b"/device/dev");
        d = read_devno(&p);
    }
    d
}

/// `sysfs_devname_to_devno(name)`.
pub fn sysfs_devname_to_devno(name: &[u8]) -> u64 {
    devname_to_devno(b"", name, None)
}

/// `sysfs_blkdev_get_slave` — first entry of dir/"slaves" or NULL.
fn blkdev_get_slave(pc: &SysfsCtx) -> Option<Vec<u8>> {
    let names = pc.listdir(b"slaves")?;
    if names.len() != 1 {
        return None;
    }
    Some(names.into_iter().next().unwrap())
}

/// `get_dm_wholedisk` — slave devname -> devno.
fn get_dm_wholedisk(pc: &SysfsCtx) -> Result<u64, i32> {
    let name = blkdev_get_slave(pc).ok_or(-1)?;
    let d = devname_to_devno(b"", &name, None);
    if d == 0 {
        Err(-1)
    } else {
        Ok(d)
    }
}

/// `sysfs_blkdev_get_wholedisk(pc, NULL, 0, &disk)`.
fn blkdev_get_wholedisk(pc: &SysfsCtx) -> Result<u64, i32> {
    let is_part = pc.access_fok(b"partition") == 0;
    if !is_part {
        let mut dm_disk: Option<u64> = None;
        if let Some(uuid) = pc.read_string(b"dm/uuid") {
            let prefix = uuid.split(|&c| c == b'-').next().unwrap_or(&[]);
            if prefix.len() >= 4 && prefix[..4].eq_ignore_ascii_case(b"part") {
                if let Ok(d) = get_dm_wholedisk(pc) {
                    dm_disk = Some(d);
                }
            }
        }
        if let Some(d) = dm_disk {
            return Ok(d);
        }
    }
    if !is_part {
        return Ok(pc.devno);
    }
    // partitioned device
    let link = pc.readlink_self().ok_or(-1)?;
    // stripoff_last_component twice
    let mut linkpath = link;
    let _ = strip_last_component(&mut linkpath);
    let mut name = strip_last_component(&mut linkpath).ok_or(-1)?;
    sys_to_dev(&mut name);
    let d = devname_to_devno(b"", &name, None);
    if d == 0 {
        return Err(-1);
    }
    Ok(d)
}

/// stripoff_last_component — truncate at last '/', return basename bytes.
fn strip_last_component(path: &mut Vec<u8>) -> Option<Vec<u8>> {
    let pos = path.iter().rposition(|&c| c == b'/')?;
    let comp = path[pos + 1..].to_vec();
    path.truncate(pos);
    Some(comp)
}

/// `sysfs_blkdev_get_name` — basename of readlink, '!'->'/'.
fn blkdev_get_name(pc: &SysfsCtx) -> Option<Vec<u8>> {
    let link = pc.readlink_self()?;
    let pos = link.iter().rposition(|&c| c == b'/')? + 1;
    let mut name = link[pos..].to_vec();
    sys_to_dev(&mut name);
    Some(name)
}

/// `sysfs_blkdev_get_path` — "/dev/<name>" verified against devno.
fn blkdev_get_path(pc: &SysfsCtx) -> Option<Vec<u8>> {
    let name = blkdev_get_name(pc)?;
    let mut p = b"/dev/".to_vec();
    p.extend_from_slice(&name);
    let path = std::path::Path::new(std::ffi::OsStr::from_bytes(&p));
    let md = std::fs::metadata(path).ok()?;
    use std::os::unix::fs::MetadataExt;
    if md.file_type().is_block_device() && md.rdev() == pc.devno {
        Some(p)
    } else {
        None
    }
}

/// `sysfs_devno_to_devpath`.
fn devno_to_devpath(devno: u64) -> Option<Vec<u8>> {
    let pc = SysfsCtx::new(devno)?;
    blkdev_get_path(&pc)
}

// ---------------------------------------------------------------------------
// blkid tag evaluation (udev links + /run/blkid/blkid.tab cache).
// ---------------------------------------------------------------------------

const PATH_DEV_BYUUID: &[u8] = b"/dev/disk/by-uuid";
const PATH_DEV_BYLABEL: &[u8] = b"/dev/disk/by-label";
const PATH_DEV_BYID: &[u8] = b"/dev/disk/by-id";
const PATH_DEV_BYPARTLABEL: &[u8] = b"/dev/disk/by-partlabel";
const PATH_DEV_BYPARTUUID: &[u8] = b"/dev/disk/by-partuuid";

fn is_whitelisted(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b"#+-.:=@_".contains(&c)
}

/// `blkid_encode_string` — minimal UTF-8 validation port.
fn blkid_encode_string(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 2);
    let mut i = 0usize;
    while i < s.len() {
        let c = s[i];
        // utf8_encoded_valid_unichar — multi-byte seqs copied verbatim
        let seqlen = utf8_seqlen(&s[i..]);
        if seqlen > 1 && i + seqlen <= s.len() {
            out.extend_from_slice(&s[i..i + seqlen]);
            i += seqlen;
            continue;
        }
        if c == b'\\' || !is_whitelisted(c) {
            out.extend_from_slice(format!("\\x{:02x}", c).as_bytes());
        } else {
            out.push(c);
        }
        i += 1;
    }
    out
}

/// UTF-8 sequence length at position (0 = invalid, 1 = ascii).
fn utf8_seqlen(s: &[u8]) -> usize {
    if s.is_empty() {
        return 0;
    }
    let c = s[0];
    if c < 0x80 {
        return 1;
    }
    let (need, min) = if c >= 0xf0 {
        (4usize, 0x10000u32)
    } else if c >= 0xe0 {
        (3, 0x800)
    } else if c >= 0xc0 {
        (2, 0x80)
    } else {
        return 0;
    };
    if s.len() < need {
        return 0;
    }
    // validate continuation bytes + overlong/surrogate checks (simplified)
    for &b in &s[1..need] {
        if b & 0xc0 != 0x80 {
            return 0;
        }
    }
    let cp = utf8_decode(&s[..need]);
    if cp < min || (0xd800..0xe000).contains(&cp) || cp > 0x10ffff {
        return 0;
    }
    need
}

fn utf8_decode(s: &[u8]) -> u32 {
    let c = s[0];
    if c < 0x80 {
        return c as u32;
    }
    if c < 0xe0 {
        ((c as u32 & 0x1f) << 6) | (s[1] as u32 & 0x3f)
    } else if c < 0xf0 {
        ((c as u32 & 0x0f) << 12) | ((s[1] as u32 & 0x3f) << 6) | (s[2] as u32 & 0x3f)
    } else {
        ((c as u32 & 0x07) << 18)
            | ((s[1] as u32 & 0x3f) << 12)
            | ((s[2] as u32 & 0x3f) << 6)
            | (s[3] as u32 & 0x3f)
    }
}

/// `evaluate_by_udev`.
fn evaluate_by_udev(token: &[u8], value: &[u8]) -> Option<Vec<u8>> {
    let dir: &[u8] = match token {
        b"UUID" => PATH_DEV_BYUUID,
        b"LABEL" => PATH_DEV_BYLABEL,
        b"PARTLABEL" => PATH_DEV_BYPARTLABEL,
        b"PARTUUID" => PATH_DEV_BYPARTUUID,
        b"ID" => PATH_DEV_BYID,
        _ => return None,
    };
    let enc = blkid_encode_string(value);
    let mut dev = dir.to_vec();
    dev.push(b'/');
    dev.extend_from_slice(&enc);
    let path = std::path::Path::new(std::ffi::OsStr::from_bytes(&dev));
    let md = std::fs::metadata(path).ok()?;
    use std::os::unix::fs::FileTypeExt;
    if !md.file_type().is_block_device() {
        return None;
    }
    canonicalize_path(&dev)
}

/// `canonicalize_path` — realpath + dm-name conversion.
fn canonicalize_path(path: &[u8]) -> Option<Vec<u8>> {
    if path.is_empty() {
        return None;
    }
    let c_path = std::ffi::CString::new(path).ok()?;
    let rp = unsafe { libc::realpath(c_path.as_ptr(), std::ptr::null_mut()) };
    if rp.is_null() {
        // strdup(path) fallback
        return Some(path.to_vec());
    }
    let s = unsafe { std::ffi::CStr::from_ptr(rp) }.to_bytes().to_vec();
    unsafe { libc::free(rp as *mut libc::c_void) };
    // is_dm_devname: "/dm-N" + S_ISBLK
    if let Some(pos) = s.iter().rposition(|&c| c == b'/') {
        if s.len() > pos + 4 && &s[pos..pos + 4] == b"/dm-" && s[pos + 4].is_ascii_digit() {
            if let Some(dm) = canonicalize_dm_name(&s[pos + 1..]) {
                return Some(dm);
            }
        }
    }
    Some(s)
}

/// `canonicalize_dm_name` — /sys/block/<pt>/dm/name -> /dev/mapper/<n>.
fn canonicalize_dm_name(ptname: &[u8]) -> Option<Vec<u8>> {
    if ptname.is_empty() {
        return None;
    }
    let mut p = b"/sys/block/".to_vec();
    p.extend_from_slice(ptname);
    p.extend_from_slice(b"/dm/name");
    let d = std::fs::read(std::path::Path::new(std::ffi::OsStr::from_bytes(&p))).ok()?;
    if d.len() <= 1 {
        return None;
    }
    let mut name = d;
    if name.last() == Some(&b'\n') {
        name.pop();
    }
    let mut res = b"/dev/mapper/".to_vec();
    res.extend_from_slice(&name);
    // access(path, F_OK)
    if std::fs::metadata(std::path::Path::new(std::ffi::OsStr::from_bytes(&res))).is_ok() {
        Some(res)
    } else {
        None
    }
}

/// blkid cache entry.
#[derive(Default)]
struct BlkidDev {
    name: Vec<u8>,
    tags: Vec<(Vec<u8>, Vec<u8>)>,
    pri: i64,
    devno: u64,
    time: u64,
    utime: u64,
}

/// Parse /run/blkid/blkid.tab (or $BLKID_FILE).
fn read_blkid_cache() -> Vec<BlkidDev> {
    let file = std::env::var_os("BLKID_FILE")
        .map(|v| v.as_bytes().to_vec())
        .unwrap_or_else(|| b"/run/blkid/blkid.tab".to_vec());
    let data = match std::fs::read(std::path::Path::new(std::ffi::OsStr::from_bytes(&file))) {
        Ok(d) => d,
        Err(_) => return Vec::new(),
    };
    parse_blkid_tab(&data)
}

/// blkid_parse_line port — lines `<device TAG="v" ...>NAME</device>`.
fn parse_blkid_tab(data: &[u8]) -> Vec<BlkidDev> {
    let mut devs = Vec::new();
    for raw in data.split(|&c| c == b'\n') {
        let line = strip_line(raw);
        if line.is_empty() || line[0] == b'#' {
            continue;
        }
        if !line.starts_with(b"<device") {
            continue;
        }
        // parse_dev: find '>' then name up to '<' of "</device>"
        let Some(gt) = line.iter().position(|&c| c == b'>') else {
            continue;
        };
        // attrs between "<device" and ">"
        let attr_start = 7.min(line.len());
        let attrs = &line[attr_start..gt];
        // name: after '>' skip blanks to word end; then "</device>"
        let mut ni = gt + 1;
        while ni < line.len() && (line[ni] == b' ' || line[ni] == b'\t') {
            ni += 1;
        }
        let ns = ni;
        while ni < line.len()
            && !(line[ni] == b' ' || line[ni] == b'\t' || line[ni] == b'<' || line[ni] == b'>')
        {
            ni += 1;
        }
        if ni - ns <= 1 {
            continue;
        }
        let name = line[ns..ni].to_vec();
        // rest must contain "</device>" (parse_end)
        let rest = &line[ni..];
        let mut rp = 0usize;
        while rp < rest.len() && (rest[rp] == b' ' || rest[rp] == b'\t') {
            rp += 1;
        }
        if !rest[rp..].starts_with(b"</device>") {
            // parse_end fails -> parse_tag loop ends -> but dev kept?
            // C: parse_end checked inside parse_dev after '>'; failure
            // only logs, doesn't fail. Keep going.
        }
        let mut dev = BlkidDev {
            name,
            ..Default::default()
        };
        // parse tags from attrs: NAME="value" or NAME=value tokens
        parse_blkid_attrs(attrs, &mut dev);
        // C drops devs with no TYPE tag — but TYPE may appear as tag;
        // check bid_type via tags
        if !dev.tags.iter().any(|(n, _)| n == b"TYPE") {
            continue;
        }
        devs.push(dev);
    }
    devs
}

/// strip_line — skip leading blanks, strip trailing isspace.
fn strip_line(s: &[u8]) -> &[u8] {
    let mut a = 0usize;
    while a < s.len() && (s[a] == b' ' || s[a] == b'\t') {
        a += 1;
    }
    let mut b = s.len();
    while b > a && matches!(s[b - 1], b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
        b -= 1;
    }
    &s[a..b]
}

/// parse_token/parse_tag over the attr string.
fn parse_blkid_attrs(attrs: &[u8], dev: &mut BlkidDev) {
    let mut cp = attrs;
    while let Some(eq_rel) = cp.iter().position(|&c| c == b'=') {
        // name = strip_line(cp up to '=')
        let name_raw = &cp[..eq_rel];
        let name = strip_line(name_raw).to_vec();
        if name.is_empty() {
            break;
        }
        // value after '=' skip blanks
        let mut vi = eq_rel + 1;
        while vi < cp.len() && (cp[vi] == b' ' || cp[vi] == b'\t') {
            vi += 1;
        }
        let (value, next) = if vi < cp.len() && cp[vi] == b'"' {
            // quoted: find closing '"' handling \" escapes
            let mut j = vi + 1;
            let mut val = Vec::new();
            let mut closed = false;
            while j < cp.len() {
                if cp[j] == b'\\' && j + 1 < cp.len() {
                    val.push(cp[j + 1]);
                    j += 2;
                    continue;
                }
                if cp[j] == b'"' {
                    closed = true;
                    j += 1;
                    break;
                }
                val.push(cp[j]);
                j += 1;
            }
            if !closed {
                break; // unbalanced -> parse error ends tags
            }
            (val, j)
        } else {
            // unquoted: skip_over_word
            let mut j = vi;
            while j < cp.len() {
                let ch = cp[j];
                if ch == b'\\' {
                    j += 2;
                    continue;
                }
                if ch == b' ' || ch == b'\t' || ch == b'<' || ch == b'>' {
                    break;
                }
                j += 1;
            }
            (cp[vi..j].to_vec(), j)
        };
        // DEVNO/PRI/TIME special tags
        match name.as_slice() {
            b"DEVNO" => {
                dev.devno = parse_u64_prefix(&value).unwrap_or(0);
            }
            b"PRI" => {
                dev.pri = parse_i64_prefix(&value).unwrap_or(0);
            }
            b"TIME" => {
                if let Some((sec, usec)) = parse_time(&value) {
                    dev.time = sec;
                    dev.utime = usec;
                }
            }
            _ => dev.tags.push((name, value)),
        }
        cp = &cp[next.min(cp.len())..];
        if cp.is_empty() {
            break;
        }
    }
}

fn parse_u64_prefix(v: &[u8]) -> Option<u64> {
    let s = std::str::from_utf8(v).ok()?;
    s.trim().parse().ok()
}

fn parse_i64_prefix(v: &[u8]) -> Option<i64> {
    let s = std::str::from_utf8(v).ok()?;
    s.trim().parse().ok()
}

fn parse_time(v: &[u8]) -> Option<(u64, u64)> {
    let s = std::str::from_utf8(v).ok()?;
    let mut it = s.split('.');
    let sec: u64 = it.next()?.trim().parse().ok()?;
    let usec = it
        .next()
        .map(|x| x.trim().parse().unwrap_or(0))
        .unwrap_or(0);
    Some((sec, usec))
}

/// `blkid_find_dev_with_tag` — cache-only approximation (no re-probe).
fn find_dev_with_tag<'a>(
    cache: &'a [BlkidDev],
    token: &[u8],
    value: &[u8],
) -> Option<&'a BlkidDev> {
    // head = first tag named `token` encountered (all tags share head)
    let mut best: Option<&BlkidDev> = None;
    let mut best_pri = i64::MIN;
    for dev in cache {
        for (n, v) in &dev.tags {
            if n == token && v == value {
                // access(name, F_OK)
                if std::fs::metadata(std::path::Path::new(std::ffi::OsStr::from_bytes(&dev.name)))
                    .is_ok()
                    && dev.pri > best_pri
                {
                    best = Some(dev);
                    best_pri = dev.pri;
                }
            }
        }
    }
    best
}

/// `blkid_evaluate_tag` — udev then scan (default config).
fn blkid_evaluate_tag(token: &[u8], value: &[u8]) -> Option<Vec<u8>> {
    if let Some(r) = evaluate_by_udev(token, value) {
        return Some(r);
    }
    // evaluate_by_scan
    let cache = read_blkid_cache();
    find_dev_with_tag(&cache, token, value).map(|d| d.name.clone())
}

/// `mnt_resolve_tag` (no cache — fstrim's cache only affects path cache,
/// tag results identical).
fn resolve_tag(token: &[u8], value: &[u8]) -> Option<Vec<u8>> {
    blkid_evaluate_tag(token, value)
}

/// `mnt_resolve_path` = canonicalize_path (cache only dedups).
fn resolve_path(path: &[u8]) -> Option<Vec<u8>> {
    canonicalize_path(path)
}

/// `mnt_resolve_spec`.
fn resolve_spec(spec: &[u8]) -> Option<Vec<u8>> {
    if spec.is_empty() {
        return None;
    }
    // blkid_parse_tag_string + mnt_valid_tagname
    if let Some((t, v)) = parse_tag_string(spec) {
        if valid_tagname(&t) {
            return resolve_tag(&t, &v);
        }
    }
    resolve_path(spec)
}

// ---------------------------------------------------------------------------
// utils.c — mnt_get_mountpoint, mnt_guess_system_root, cmdline.
// ---------------------------------------------------------------------------

/// safe_stat st_dev — fstatat AT_NO_AUTOMOUNT.
fn safe_stat_dev(path: &[u8]) -> Option<u64> {
    let c = std::ffi::CString::new(path).ok()?;
    unsafe {
        let mut st: libc::stat = std::mem::zeroed();
        let rc = libc::fstatat(libc::AT_FDCWD, c.as_ptr(), &mut st, libc::AT_NO_AUTOMOUNT);
        if rc == 0 {
            Some(st.st_dev)
        } else {
            None
        }
    }
}

/// stat for is_directory — plain stat follows symlinks.
fn stat_is_dir(path: &[u8]) -> Option<bool> {
    let c = std::ffi::CString::new(path).ok()?;
    unsafe {
        let mut st: libc::stat = std::mem::zeroed();
        if libc::stat(c.as_ptr(), &mut st) == 0 {
            Some((st.st_mode & libc::S_IFMT) == libc::S_IFDIR)
        } else {
            None
        }
    }
}

/// `is_directory(path, silent)`.
pub fn is_directory(path: &[u8], silent: bool) -> bool {
    match stat_is_dir(path) {
        Some(true) => true,
        Some(false) => {
            if !silent {
                let m = b": not a directory".to_vec();
                let mut full = path.to_vec();
                full.extend_from_slice(&m);
                warnx_b(&full);
            }
            false
        }
        None => {
            if !silent {
                let mut m = b"stat of ".to_vec();
                m.extend_from_slice(path);
                m.extend_from_slice(b" failed");
                warn_errno_b(&m, errno_now());
            }
            false
        }
    }
}

/// `mnt_get_mountpoint` — st_dev boundary walk.
pub fn get_mountpoint(path: &[u8]) -> Option<Vec<u8>> {
    if path.is_empty() {
        return None;
    }
    let mut mnt = path.to_vec();
    if mnt == b"/" {
        return Some(mnt);
    }
    let mut base = safe_stat_dev(&mnt)?;
    while let Some(slash) = mnt.iter().rposition(|&c| c == b'/') {
        // stripoff_last_component: NUL at last '/', return ptr past it.
        // The basename bytes stay in the buffer — restoring '/' brings
        // back the whole pre-strip string.
        let before = mnt.clone();
        mnt.truncate(slash);
        // stat(*mnt ? mnt : "/")
        let probe: &[u8] = if mnt.is_empty() { b"/" } else { &mnt };
        let dir = safe_stat_dev(probe)?;
        if dir != base {
            // *(p-1)='/' — p-1 is the '/' slot; result == `before`.
            return Some(before);
        }
        base = dir;
        // while (*(mnt+1) != '\0'): any mnt longer than 1 byte (or the
        // empty-string stale-byte case, which strip-fails next round)
        // continues; len<=1 always terminates at "/" below.
        if mnt.len() <= 1 {
            break;
        }
    }
    Some(b"/".to_vec())
}

/// `mnt_get_kernel_cmdline_option("root=")`.
fn kernel_cmdline_root() -> Option<Vec<u8>> {
    let data = std::fs::read("/proc/cmdline").ok()?;
    let mut buf = data;
    // fgets BUFSIZ — first "line"; cmdline has no newline typically
    if let Some(nl) = buf.iter().position(|&c| c == b'\n') {
        buf.truncate(nl);
    }
    if buf.is_empty() {
        return None;
    }
    // strstr " -- " -> cut
    if let Some(pos) = find_subslice(&buf, b" -- ") {
        buf.truncate(pos);
    } else if buf.last() == Some(&b'\n') {
        buf.pop();
    }
    let name = b"root=";
    let mut res: Option<Vec<u8>> = None;
    let mut pos = 0usize;
    while let Some(found) = find_subslice(&buf[pos..], name).map(|x| pos + x) {
        pos = found;
        // prev char must be blank or start
        if pos > 0 && !(buf[pos - 1] == b' ' || buf[pos - 1] == b'\t') {
            pos += 1;
            continue;
        }
        // val=1: v = p+len; skip to end of arg
        let vstart = pos + name.len();
        let mut e = vstart;
        while e < buf.len() && !(buf[e] == b' ' || buf[e] == b'\t') {
            e += 1;
        }
        let end = e >= buf.len();
        res = Some(buf[vstart..e].to_vec());
        if end {
            break;
        }
        pos = e;
    }
    res
}

fn isxdigit_string(s: &[u8]) -> bool {
    !s.is_empty() && s.iter().all(|c| c.is_ascii_hexdigit())
}

/// `mnt_guess_system_root(0, cache, &path)` — devno=0 path.
fn guess_system_root() -> Option<Vec<u8>> {
    let spec = kernel_cmdline_root()?;
    // "maj:min"
    if let Some((maj, min)) = parse_umajmin(&spec) {
        if let Some(d) = devno_to_devpath(makedev(maj, min)) {
            return Some(d);
        }
    } else if isxdigit_string(&spec) {
        // strtoul hex + kernel new_decode_dev
        let s = std::str::from_utf8(&spec).unwrap_or("");
        if let Ok(n) = u32::from_str_radix(s, 16) {
            let x = (n & 0xfff00) >> 8;
            let y = (n & 0xff) | ((n >> 12) & 0xfff00);
            if let Some(d) = devno_to_devpath(makedev(x, y)) {
                return Some(d);
            }
        }
    } else {
        // devname or PARTUUID= etc.
        return resolve_spec(&spec);
    }
    None
}

fn parse_umajmin(s: &[u8]) -> Option<(u32, u32)> {
    let text = std::str::from_utf8(s).ok()?;
    let mut it = text.split(':');
    let a: u32 = it.next()?.trim().parse().ok()?;
    let b: u32 = it.next()?.trim().parse().ok()?;
    Some((a, b))
}

// ---------------------------------------------------------------------------
// fstrim.c — driver.
// ---------------------------------------------------------------------------

fn warnx_sub3(a: &[u8], b: &[u8], c: &[u8]) {
    let mut m = Vec::with_capacity(a.len() + b.len() + c.len());
    m.extend_from_slice(a);
    m.extend_from_slice(b);
    m.extend_from_slice(c);
    warnx_b(&m);
}

fn warn_errno_sub3(a: &[u8], b: &[u8], c: &[u8], errno: i32) {
    let mut m = Vec::with_capacity(a.len() + b.len() + c.len());
    m.extend_from_slice(a);
    m.extend_from_slice(b);
    m.extend_from_slice(c);
    warn_errno_b(&m, errno);
}

/// `is_unwanted_fs`.
fn is_unwanted_fs(fs: &MntFs, tgt: &[u8], types: Option<&[u8]>) -> bool {
    if fs.is_pseudofs() || fs.is_netfs() || fs.is_swaparea() {
        return true;
    }
    if match_fstype(fs.fstype(), b"autofs") != 0 {
        return true;
    }
    if match_options(fs.options(), b"ro") != 0 {
        return true;
    }
    if match_options(fs.options(), b"+X-fstrim.notrim") != 0 {
        return true;
    }
    if let Some(t) = types {
        if match_fstype(fs.fstype(), t) == 0 {
            return true;
        }
    }
    // O_PATH open + fstatfs autofs magic
    let c = match std::ffi::CString::new(tgt) {
        Ok(c) => c,
        Err(_) => return true,
    };
    unsafe {
        let fd = libc::open(c.as_ptr(), libc::O_PATH | libc::O_CLOEXEC);
        if fd < 0 {
            return true;
        }
        let mut vfs: libc::statfs = std::mem::zeroed();
        let rc = libc::fstatfs(fd, &mut vfs) != 0 || vfs.f_type == STATFS_AUTOFS_MAGIC as _;
        libc::close(fd);
        if rc {
            return true;
        }
    }
    // access(tgt, W_OK)
    let c2 = std::ffi::CString::new(tgt).unwrap();
    let rc = unsafe { libc::access(c2.as_ptr(), libc::W_OK) };
    if rc != 0 {
        let e = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        if e == 30 || e == 13 {
            // EROFS / EACCES
            return true;
        }
    }
    false
}

/// `has_discard(devname, &wholedisk)` — fail-open on any error.
fn has_discard(devname: &[u8], wholedisk: &mut Option<std::rc::Rc<SysfsCtx>>) -> bool {
    let dev = sysfs_devname_to_devno(devname);
    if dev == 0 {
        return true;
    }
    let mut pc = match SysfsCtx::new(dev) {
        Some(p) => p,
        None => return true,
    };
    let disk = match blkdev_get_wholedisk(&pc) {
        Ok(d) if d != 0 => d,
        _ => return true,
    };
    if dev != disk {
        // reuse whole-disk context when it matches, else create new
        let ok = match wholedisk {
            Some(w) => w.devno == disk,
            None => false,
        };
        if !ok {
            *wholedisk = match SysfsCtx::new(disk) {
                Some(w) => Some(std::rc::Rc::new(w)),
                None => return true,
            };
        }
        if let Some(w) = wholedisk {
            pc.set_parent(std::rc::Rc::clone(w));
        }
    }
    // ul_path_read_u64(pc, "queue/discard_granularity")
    let dg = match pc.read_u64(b"queue/discard_granularity") {
        Ok(v) => v,
        Err(_) => return false,
    };
    let rdonly = pc.scanf_d(b"ro").unwrap_or(0);
    dg > 0 && rdonly == 0
}

/// `fstrim_filesystem` — returns 0 ok / 1 unsupported / -errno.
pub fn fstrim_filesystem(ctl: &FstrimControl, path: &[u8], devname: Option<&[u8]>) -> i32 {
    let rpath = match realpath(path) {
        Some(r) => r,
        None => {
            let e = errno_now();
            warn_errno_sub3(b"cannot get realpath: ", path, b"", e);
            return -e;
        }
    };
    let mut range = ctl.range;
    // open(rpath, O_RDONLY)
    let cpath = match std::ffi::CString::new(&rpath[..]) {
        Ok(c) => c,
        Err(_) => return -22,
    };
    let fd = unsafe { libc::open(cpath.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
    if fd < 0 {
        let e = errno_now();
        warn_errno_sub3(b"cannot open ", path, b"", e);
        return -e;
    }
    let rc;
    if ctl.dryrun {
        match devname {
            Some(d) => {
                let mut m = Vec::new();
                m.extend_from_slice(path);
                m.extend_from_slice(b": 0 B (dry run) trimmed on ");
                m.extend_from_slice(d);
                m.push(b'\n');
                stdout_write_bytes(&m);
            }
            None => {
                let mut m = Vec::new();
                m.extend_from_slice(path);
                m.extend_from_slice(b": 0 B (dry run) trimmed\n");
                stdout_write_bytes(&m);
            }
        }
        rc = 0;
    } else {
        let mut r = range;
        let rc_io = unsafe { libc::ioctl(fd, FITRIM_REQ, &mut r as *mut FstrimRange) };
        range = r;
        if rc_io != 0 {
            let e = errno_now();
            match e {
                9 | 25 | 95 | 38 => rc = 1, // EBADF ENOTTY EOPNOTSUPP ENOSYS
                _ => rc = -e,
            }
            if rc < 0 {
                warn_errno_sub3(path, b": FITRIM ioctl failed", b"", e);
            }
        } else {
            if ctl.verbose {
                let s = size_to_human_3letter(range.len);
                match devname {
                    Some(d) => {
                        let mut m = Vec::new();
                        m.extend_from_slice(path);
                        m.extend_from_slice(b": ");
                        m.extend_from_slice(&s);
                        m.extend_from_slice(
                            format!(" ({} bytes) trimmed on ", range.len).as_bytes(),
                        );
                        m.extend_from_slice(d);
                        m.push(b'\n');
                        stdout_write_bytes(&m);
                    }
                    None => {
                        let mut m = Vec::new();
                        m.extend_from_slice(path);
                        m.extend_from_slice(b": ");
                        m.extend_from_slice(&s);
                        m.extend_from_slice(format!(" ({} bytes) trimmed\n", range.len).as_bytes());
                        stdout_write_bytes(&m);
                    }
                }
            }
            rc = 0;
        }
    }
    unsafe { libc::close(fd) };
    rc
}

fn realpath(path: &[u8]) -> Option<Vec<u8>> {
    let c = std::ffi::CString::new(path).ok()?;
    let rp = unsafe { libc::realpath(c.as_ptr(), std::ptr::null_mut()) };
    if rp.is_null() {
        return None;
    }
    let s = unsafe { std::ffi::CStr::from_ptr(rp) }.to_bytes().to_vec();
    unsafe { libc::free(rp as *mut libc::c_void) };
    Some(s)
}
/// `fstrim_all_from_file` — returns MNT_EX_* code or -1 for empty table.
fn fstrim_all_from_file(ctl: &FstrimControl, filename: &[u8]) -> i32 {
    let mut tab = match table_from_file(filename) {
        Some(t) => t,
        None => {
            let e = errno_now();
            // C: mnt_new_table_from_file NULL -> err(32, "failed to
            // parse %s") — errno from fopen preserved? __mnt_new_table_
            // from_file returns NULL with errno set by fopen; err uses
            // errno. If file vanished between stat and open, ENOENT.
            // Our table_from_file returns None without errno tracking;
            // use ENOENT fallback? Better: re-stat to get errno.
            let e2 = file_errno(filename).unwrap_or(e);
            let mut m = b"failed to parse ".to_vec();
            m.extend_from_slice(filename);
            err_errno_b(32, &m, e2);
        }
    };
    if tab.is_empty() {
        return -1;
    }
    let fstab = streq_paths(Some(filename), Some(b"/etc/fstab"));

    // de-duplicate by mountpoints (backward)
    table_uniq_fs(&mut tab, false, uniq_target_cmp);

    if fstab {
        // ensure root FS entry exists
        if table_find_target(&tab, b"/", IterDir::Forward).is_none() {
            if let Some(rootdev) = guess_system_root() {
                let mut fs = MntFs {
                    target: Some(b"/".to_vec()),
                    ..Default::default()
                };
                fs.set_source(rootdev);
                fs.set_fstype(b"auto".to_vec());
                tab.push(fs);
            }
        }
    }

    let mut wholedisk: Option<std::rc::Rc<SysfsCtx>> = None;
    let mut removed = vec![false; tab.len()];

    // canonicalize/filter loop — backward over indices
    let n = tab.len();
    for idx in (0..n).rev() {
        if removed[idx] {
            continue;
        }
        // borrow gymnastics: operate on entries[idx]
        let (drop_it, resolved_src) = {
            let fs = &tab.entries[idx];
            let tgt = fs.target.clone();
            let src0 = fs.srcpath().map(|s| s.to_vec());
            match tgt {
                None => (true, None),
                Some(t) => {
                    if is_unwanted_fs(fs, &t, ctl.type_pattern.as_deref()) {
                        (true, None)
                    } else {
                        (false, src0)
                    }
                }
            }
        };
        if drop_it {
            removed[idx] = true;
            continue;
        }
        // resolve tag source (fstab only — cache non-NULL only for fstab;
        // for -a/-I cache is NULL so srcpath NULL -> removed)
        let mut src = resolved_src;
        if src.is_none() && fstab {
            let spec = tab.entries[idx].source.clone();
            match spec {
                None => {
                    removed[idx] = true;
                    continue;
                }
                Some(sp) => {
                    let r = resolve_spec(&sp);
                    // mnt_fs_set_source(fs, src) — sets source=resolved
                    // (may be NULL -> source stays? C set_source(NULL)
                    // sets source NULL and clears tags? mnt_fs_set_
                    // source_ptr with NULL -> source=NULL)
                    tab.entries[idx].source = r.clone();
                    tab.entries[idx].tagname = None;
                    tab.entries[idx].tagval = None;
                    src = r;
                }
            }
        }
        let src = match src {
            Some(s) if !s.is_empty() && s[0] == b'/' => s,
            _ => {
                removed[idx] = true;
                continue;
            }
        };
        // mountpoint accessibility check
        let tgt = tab.entries[idx].target.clone().unwrap();
        let mp = get_mountpoint(&tgt);
        let overlay = match &mp {
            Some(p) => !streq_paths(Some(p), Some(&tgt)),
            None => true,
        };
        if overlay {
            removed[idx] = true;
            continue;
        }
        if !is_directory(&tgt, true) || !has_discard(&src, &mut wholedisk) {
            removed[idx] = true;
            continue;
        }
    }

    // rebuild table without removed
    let mut kept: Vec<MntFs> = Vec::new();
    for (i, fs) in std::mem::take(&mut tab.entries).into_iter().enumerate() {
        if !removed[i] {
            kept.push(fs);
        }
    }
    tab.entries = kept;

    // de-duplicate by source (forward)
    table_uniq_fs(&mut tab, true, uniq_source_cmp);

    // trim loop — backward
    let mut cnt = 0i32;
    let mut cnt_err = 0i32;
    for i in (0..tab.entries.len()).rev() {
        let fs = &tab.entries[i];
        let tgt = fs.target.clone().unwrap_or_default();
        let src = fs.srcpath().map(|s| s.to_vec());
        cnt += 1;
        let rc = fstrim_filesystem(ctl, &tgt, src.as_deref());
        if rc < 0 {
            cnt_err += 1;
        } else if rc == 1 && !ctl.quiet_unsupp {
            warnx_sub3(&tgt, b": the discard operation is not supported", b"");
        }
    }

    if cnt != 0 && cnt == cnt_err {
        MNT_EX_FAIL
    } else if cnt != 0 && cnt_err != 0 {
        MNT_EX_SOMEOK
    } else {
        MNT_EX_SUCCESS
    }
}

fn file_errno(filename: &[u8]) -> Option<i32> {
    let p = std::path::Path::new(std::ffi::OsStr::from_bytes(filename));
    std::fs::metadata(p).err().and_then(|e| e.raw_os_error())
}

/// `fstrim_all` — colon-separated file list.
pub fn fstrim_all(ctl: &FstrimControl, tabs: &[u8]) -> i32 {
    let mut rc = MNT_EX_FAIL;
    // strtok(list, ":") — consecutive delimiters skipped, empty tokens
    // never returned; trailing delimiters ignored.
    let mut start = 0usize;
    let list = tabs;
    while start <= list.len() {
        // find next ':' or end
        let end = list[start..]
            .iter()
            .position(|&c| c == b':')
            .map(|x| start + x)
            .unwrap_or(list.len());
        if end > start {
            let file = &list[start..end];
            // stat(file) + S_ISREG
            let p = std::path::Path::new(std::ffi::OsStr::from_bytes(file));
            if let Ok(md) = std::fs::metadata(p) {
                if md.file_type().is_file() {
                    rc = fstrim_all_from_file(ctl, file);
                    if rc >= 0 {
                        break;
                    }
                }
            }
        }
        if end >= list.len() {
            break;
        }
        start = end + 1;
    }
    rc
}

/// Main entry — `main()` after getopt. `path` is the single-operand
/// mountpoint (None when -a/-A/-I used). Returns process exit code.
pub fn run(ctl: &FstrimControl, all: bool, tabs: &[u8], path: Option<&[u8]>) -> i32 {
    if all {
        return fstrim_all(ctl, tabs);
    }
    let path = path.unwrap();
    if !is_directory(path, false) {
        return 1;
    }
    let rc = fstrim_filesystem(ctl, path, None);
    let mut rc = rc;
    if rc == 1 && ctl.quiet_unsupp {
        rc = 0;
    }
    if rc == 1 {
        warnx_sub3(path, b": the discard operation is not supported", b"");
    }
    if rc == 0 {
        0
    } else {
        1
    }
}
