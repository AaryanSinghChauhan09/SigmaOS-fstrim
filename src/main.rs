// SPDX-License-Identifier: GPL-3.0-or-later
//! `fstrim` — discard unused blocks on a mounted filesystem.
//!
//! Faithful port of util-linux 2.41.3 `sys-utils/fstrim.c` plus the
//! libmount/libblkid/sysfs subset it uses.

#![forbid(unsafe_code)]

use sigmaos_fstrim as ft;
use std::env;
use std::os::unix::ffi::OsStrExt;
use std::sync::OnceLock;

static ARGV0: OnceLock<Vec<u8>> = OnceLock::new();
static PROG: OnceLock<Vec<u8>> = OnceLock::new();

fn argv0_raw() -> &'static [u8] {
    ARGV0.get().map(Vec::as_slice).unwrap_or(b"fstrim")
}
fn prog() -> &'static [u8] {
    PROG.get().map(Vec::as_slice).unwrap_or(b"fstrim")
}

fn basename(a0: &[u8]) -> Vec<u8> {
    match a0.iter().rposition(|&c| c == b'/') {
        Some(i) => a0[i + 1..].to_vec(),
        None => a0.to_vec(),
    }
}

fn usage() -> ! {
    let p = prog();
    let mut out = Vec::new();
    out.extend_from_slice(b"\nUsage:\n ");
    out.extend_from_slice(p);
    out.extend_from_slice(b" [options] <-A|-a|mount point>\n\n");
    out.extend_from_slice(b"Discard unused blocks on a mounted filesystem.\n\n");
    out.extend_from_slice(b"Options:\n");
    out.extend_from_slice(b" -a, --all                trim mounted filesystems\n");
    out.extend_from_slice(b" -A, --fstab              trim filesystems from /etc/fstab\n");
    out.extend_from_slice(
        b" -I, --listed-in <list>   trim filesystems listed in specified files\n",
    );
    out.extend_from_slice(
        b" -o, --offset <num>       the offset in bytes to start discarding from\n",
    );
    out.extend_from_slice(b" -l, --length <num>       the number of bytes to discard\n");
    out.extend_from_slice(b" -m, --minimum <num>      the minimum extent length to discard\n");
    out.extend_from_slice(b" -t, --types <list>       limit the set of filesystem types\n");
    out.extend_from_slice(b" -v, --verbose            print number of discarded bytes\n");
    out.extend_from_slice(
        b"     --quiet-unsupported  suppress error messages if trim unsupported\n",
    );
    out.extend_from_slice(b" -n, --dry-run            does everything, but trim\n\n");
    out.extend_from_slice(b" -h, --help          display this help\n");
    out.extend_from_slice(b" -V, --version       display version\n\n");
    out.extend_from_slice(b"Arguments:\n");
    out.extend_from_slice(b" Values for <num> may be followed by a suffix: KiB, MiB,\n");
    out.extend_from_slice(b" GiB, TiB, PiB, EiB, ZiB, or YiB (where the \"iB\" is optional).\n\n");
    out.extend_from_slice(b"For more details see fstrim(8).\n");
    ft::stdout_write_bytes(&out);
    ft::close_stdout_or_exit(0);
}

fn version() -> ! {
    let mut b = prog().to_vec();
    b.extend_from_slice(b" from util-linux 2.41.3\n");
    ft::stdout_write_bytes(&b);
    ft::close_stdout_or_exit(0);
}

/// glibc getopt diagnostic + Try-line then exit 1 (`errtryhelp`).
fn gopt_err(msg: &[u8]) -> ! {
    let mut b = Vec::with_capacity(argv0_raw().len() + msg.len() + 3);
    b.extend_from_slice(argv0_raw());
    b.extend_from_slice(b": ");
    b.extend_from_slice(msg);
    b.push(b'\n');
    ft::stderr_write_bytes(&b);
    let mut t = Vec::new();
    t.extend_from_slice(b"Try '");
    t.extend_from_slice(prog());
    t.extend_from_slice(b" --help' for more information.\n");
    ft::stderr_write_bytes(&t);
    ft::close_stdout_or_exit(1);
}

/// Short-option "invalid option" diagnostic.
fn gopt_invalid(c: u8) -> ! {
    let mut b = argv0_raw().to_vec();
    b.extend_from_slice(b": invalid option -- '");
    b.push(c);
    b.extend_from_slice(b"'\n");
    ft::stderr_write_bytes(&b);
    let mut t = Vec::new();
    t.extend_from_slice(b"Try '");
    t.extend_from_slice(prog());
    t.extend_from_slice(b" --help' for more information.\n");
    ft::stderr_write_bytes(&t);
    ft::close_stdout_or_exit(1);
}

/// `err_exclusive_options` conflict — message then plain exit(1).
fn excl_err() -> ! {
    let mut b = Vec::new();
    b.extend_from_slice(prog());
    b.extend_from_slice(b": mutually exclusive arguments: --fstab --listed-in --all\n");
    ft::stderr_write_bytes(&b);
    ft::close_stdout_or_exit(1);
}

/// Long-only `--quiet-unsupported` (CHAR_MAX + 1).
const OPT_QUIET_UNSUPP: i32 = 128;

/// longopts[] in declaration order: (name, val, has_arg).
/// arg: 0 none, 1 required.
const LONGOPTS: &[(&str, i32, u8)] = &[
    ("all", b'a' as i32, 0),
    ("fstab", b'A' as i32, 0),
    ("help", b'h' as i32, 0),
    ("listed-in", b'I' as i32, 1),
    ("version", b'V' as i32, 0),
    ("offset", b'o' as i32, 1),
    ("length", b'l' as i32, 1),
    ("minimum", b'm' as i32, 1),
    ("types", b't' as i32, 1),
    ("verbose", b'v' as i32, 0),
    ("quiet-unsupported", OPT_QUIET_UNSUPP, 0),
    ("dry-run", b'n' as i32, 0),
];

struct State {
    ctl: ft::FstrimControl,
    /// `all` flag.
    all: bool,
    /// `tabs` — fstab/mountinfo/listed-in path.
    tabs: Vec<u8>,
    /// excl_st[0] — first-seen member of {'A','I','a'} or 0.
    excl: i32,
}

/// getopt_long("AahI:l:m:no:t:Vv") emulation — permuting;
/// `POSIXLY_CORRECT` stops at the first non-option.
/// Returns the operand args (non-options, in order).
fn getopt(args: &[Vec<u8>], st: &mut State) -> Vec<Vec<u8>> {
    let posix = env::var_os("POSIXLY_CORRECT").is_some();
    let mut operands: Vec<Vec<u8>> = Vec::new();
    let mut i = 0usize;
    let mut boundary = false;
    while i < args.len() {
        let a = &args[i];
        if boundary {
            operands.push(a.clone());
            i += 1;
            continue;
        }
        let b = a.as_slice();
        if b == b"--" {
            boundary = true;
            i += 1;
            continue;
        }
        if b.len() <= 1 || b[0] != b'-' {
            if posix {
                operands.extend(args[i..].iter().cloned());
                break;
            }
            operands.push(a.clone());
            i += 1;
            continue;
        }
        if b[1] == b'-' {
            // long option
            let body = &b[2..];
            let eq = body.iter().position(|&c| c == b'=');
            let (name, attached) = match eq {
                Some(pp) => (&body[..pp], Some(&body[pp + 1..])),
                None => (body, None),
            };
            let mut cands: Vec<&'static str> = Vec::new();
            for (lname, _, _) in LONGOPTS {
                if lname.as_bytes().starts_with(name) {
                    cands.push(*lname);
                }
            }
            let chosen = if cands.len() == 1 {
                cands[0]
            } else if cands.iter().any(|l| l.as_bytes() == name) {
                *cands.iter().find(|l| l.as_bytes() == name).unwrap()
            } else if cands.is_empty() {
                let mut m = Vec::with_capacity(b.len() + 22);
                m.extend_from_slice(b"unrecognized option '");
                m.extend_from_slice(b);
                m.extend_from_slice(b"'");
                gopt_err(&m);
            } else {
                let mut m = Vec::new();
                m.extend_from_slice(b"option '");
                m.extend_from_slice(b);
                m.extend_from_slice(b"' is ambiguous; possibilities:");
                for l in &cands {
                    m.extend_from_slice(b" '--");
                    m.extend_from_slice(l.as_bytes());
                    m.push(b'\'');
                }
                gopt_err(&m);
            };
            let (_, val, kind) = LONGOPTS
                .iter()
                .find(|(l, _, _)| l.as_bytes() == chosen.as_bytes())
                .unwrap();
            let optarg: Option<Vec<u8>> = match (kind, attached) {
                (1, Some(v)) => Some(v.to_vec()),
                (1, None) => {
                    i += 1;
                    if i >= args.len() {
                        let mut m = b"option '--".to_vec();
                        m.extend_from_slice(chosen.as_bytes());
                        m.extend_from_slice(b"' requires an argument");
                        gopt_err(&m);
                    }
                    Some(args[i].clone())
                }
                (_, Some(_)) => {
                    let mut m = b"option '--".to_vec();
                    m.extend_from_slice(chosen.as_bytes());
                    m.extend_from_slice(b"' doesn't allow an argument");
                    gopt_err(&m);
                }
                _ => None,
            };
            excl_check(st, *val);
            apply(st, *val, optarg.as_deref());
            i += 1;
            continue;
        }
        // short cluster — getopt string "AahI:l:m:no:t:Vv"
        let mut j = 1usize;
        while j < b.len() {
            let c = b[j];
            let (val, need_arg) = match c {
                b'A' | b'a' | b'h' | b'I' | b'l' | b'm' | b'n' | b'o' | b't' | b'V' | b'v' => {
                    (c as i32, matches!(c, b'I' | b'l' | b'm' | b'o' | b't'))
                }
                _ => gopt_invalid(c),
            };
            let optarg: Option<Vec<u8>> = if need_arg {
                if j + 1 < b.len() {
                    Some(b[j + 1..].to_vec())
                } else {
                    i += 1;
                    if i >= args.len() {
                        let mut m = Vec::with_capacity(40);
                        m.extend_from_slice(b"option requires an argument -- '");
                        m.push(c);
                        m.push(b'\'');
                        gopt_err(&m);
                    }
                    Some(args[i].clone())
                }
            } else {
                None
            };
            excl_check(st, val);
            apply(st, val, optarg.as_deref());
            if need_arg || optarg.is_some() {
                j = b.len();
            }
            j += 1;
        }
        i += 1;
    }
    operands
}

/// `err_exclusive_options(c, longopts, excl, excl_st)` — group {'A','I','a'}.
/// excl[e][0] <= c gate: only 'A'(65),'I'(73),'a'(97) can match; first
/// seen is stored, a *different* member triggers the conflict exit.
fn excl_check(st: &mut State, c: i32) {
    if !(c == b'A' as i32 || c == b'I' as i32 || c == b'a' as i32) {
        return;
    }
    if st.excl == 0 {
        st.excl = c;
    } else if st.excl != c {
        excl_err();
    }
}

const C_A: i32 = b'A' as i32;
const C_I: i32 = b'I' as i32;
const C_L: i32 = b'l' as i32;
const C_O: i32 = b'o' as i32;
const C_M: i32 = b'm' as i32;
const C_N: i32 = b'n' as i32;
const C_T: i32 = b't' as i32;
const C_V: i32 = b'v' as i32;
const C_LOWA: i32 = b'a' as i32;
const C_H: i32 = b'h' as i32;
const C_VV: i32 = b'V' as i32;

/// The C switch body.
fn apply(st: &mut State, val: i32, arg: Option<&[u8]>) {
    let a = arg.unwrap_or(b"");
    match val {
        C_A => {
            st.all = true;
            st.tabs = b"/etc/fstab".to_vec();
        }
        C_LOWA => {
            st.all = true;
            st.tabs = b"/proc/self/mountinfo".to_vec();
        }
        C_I => {
            st.all = true;
            st.tabs = a.to_vec();
        }
        C_N => st.ctl.dryrun = true,
        C_L => {
            st.ctl.range.len = ft::strtosize_or_err(a, b"failed to parse length");
        }
        C_O => {
            st.ctl.range.start = ft::strtosize_or_err(a, b"failed to parse offset");
        }
        C_M => {
            st.ctl.range.minlen = ft::strtosize_or_err(a, b"failed to parse minimum extent length");
        }
        C_T => st.ctl.type_pattern = Some(a.to_vec()),
        C_V => st.ctl.verbose = true,
        OPT_QUIET_UNSUPP => st.ctl.quiet_unsupp = true,
        C_H => usage(),
        C_VV => version(),
        _ => unreachable!(),
    }
}

fn main() {
    let args: Vec<Vec<u8>> = env::args_os()
        .map(|a| a.as_os_str().as_bytes().to_vec())
        .collect();
    if let Some(a0) = args.first() {
        let _ = ARGV0.set(a0.clone());
        let _ = PROG.set(basename(a0));
    }
    ft::set_prog(prog());
    ft::init();

    let optargs: Vec<Vec<u8>> = args.iter().skip(1).cloned().collect();
    let mut st = State {
        ctl: ft::FstrimControl::new(),
        all: false,
        tabs: Vec::new(),
        excl: 0,
    };
    let operands = getopt(&optargs, &mut st);

    // C: if (!all) { optind==argc -> errx; path = argv[optind++]; }
    //     if (optind != argc) -> warnx + errtryhelp.
    let mut path: Option<&[u8]> = None;
    if !st.all {
        if operands.is_empty() {
            ft::errx_b(1, b"no mountpoint specified");
        }
        path = Some(&operands[0]);
    }
    let expected = if st.all { 0 } else { 1 };
    if operands.len() != expected {
        ft::warnx_b(b"unexpected number of arguments");
        ft::tryhelp_exit(1);
    }

    let code = ft::run(&st.ctl, st.all, &st.tabs, path);
    ft::close_stdout_or_exit(code);
}
