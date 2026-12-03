//! EXEC SQL of the original DB2 programs (COTRTLIC, COTRTUPC, COBTUPDT) on the `db2` crate.
//!
//! `rust/cobridge/cicsprep.py` turns every statement into
//! `CALL 'CDSQL' USING BY CONTENT 'Dn' <descriptor pieces> BY REFERENCE <host variables> SQLCA`;
//! `CDSQL.so` (`cdsql.c`) forwards the call to [`cdsql`], which reads the arguments through libcob's parameter API,
//! runs the statement and fills the program's SQLCA. The descriptor is `SQL <op> [<cursor>] T=<types>` (C character,
//! V VARCHAR, N numeric, one letter per host variable in source order). `DSNTIAC.so` forwards the program's own
//! `CALL 'DSNTIAC'` to [`dsntiac_entry`].
//!
//! The store is the task's (online, inside the CICS bridge) or the one given to [`run_batch`]. Cursors live until
//! the end of the program, a SYNCPOINT (Db2 closes cursors without WITH HOLD at a commit) or CLOSE.

// Without libcob (Windows) nothing calls the entry points, which are only reached through CDSQL.so / DSNTIAC.so.
#![cfg_attr(not(unix), allow(dead_code))]

use crate::{cob, guarded, param_bytes, CTX};
use db2::{Db2, Sqlca, TypeCursor, TypeCursorKind, TypeFilter};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{c_int, CString};

thread_local! {
    /// The store of a batch program run by [`run_batch`].
    static BATCH: Cell<*const vsam::Vsam> = const { Cell::new(std::ptr::null()) };
    static CURSORS: RefCell<HashMap<String, TypeCursor>> = RefCell::new(HashMap::new());
}

/// Close every cursor (end of a program, SYNCPOINT).
pub(crate) fn close_cursors() {
    CURSORS.with(|c| c.borrow_mut().clear());
}

/// Point CDSQL.so and DSNTIAC.so at the bridge. They are loaded here first, from the module directory, so libcob's
/// own load of them later finds the same objects. Without them (modules built before the DB2 module) nothing is
/// done: only the DB2 programs need them.
#[cfg(unix)]
pub(crate) fn install() {
    use libc::{dlopen, dlsym, RTLD_GLOBAL, RTLD_NOW};
    for (module, symbol, entry) in [
        ("CDSQL.so", "cdsql_entry", cdsql as *const () as usize),
        ("DSNTIAC.so", "dsntiac_entry", dsntiac_entry as *const () as usize),
    ] {
        let path = crate::modules_dir().join(module);
        let (Ok(p), Ok(s)) = (CString::new(path.to_string_lossy().as_bytes()), CString::new(symbol)) else { continue };
        let h = unsafe { dlopen(p.as_ptr(), RTLD_NOW | RTLD_GLOBAL) };
        if h.is_null() {
            continue;
        }
        let slot = unsafe { dlsym(h, s.as_ptr()) } as *mut usize;
        if !slot.is_null() {
            unsafe { slot.write(entry) };
        }
    }
}

#[cfg(not(unix))]
pub(crate) fn install() {}

/// Run a batch program of the DB2 module (COBTUPDT) on `store`: Db2 statements autocommit (the program has no
/// commit of its own, and ends with STOP RUN, which ends the process with its RETURN-CODE). Returns the program's
/// return code if it ends with GOBACK instead.
pub fn run_batch(program: &str, store: &vsam::Vsam) -> Result<i32, String> {
    crate::start()?;
    let name = CString::new(program).map_err(|e| e.to_string())?;
    if crate::in_cobol_call(|| unsafe { (cob().resolve)(name.as_ptr()) }).is_null() {
        return Err(format!("program {program} not found in {}", crate::modules_dir().display()));
    }
    let prev = BATCH.with(|b| b.replace(store));
    close_cursors();
    let rc = crate::in_cobol_call(|| unsafe { (cob().call)(name.as_ptr(), 0, std::ptr::null_mut()) });
    crate::sysout::flush();
    close_cursors();
    BATCH.with(|b| b.set(prev));
    Ok(rc)
}

fn store() -> Option<&'static vsam::Vsam> {
    let ctx = CTX.with(|c| c.get());
    if !ctx.is_null() {
        return Some(unsafe { (*(*ctx).task).vsam });
    }
    let b = BATCH.with(|b| b.get());
    (!b.is_null()).then(|| unsafe { &*b })
}

/// The CDSQL entry point. A panic is caught (the statement then fails with SQLCODE -904, Db2's "resource
/// unavailable"), so none unwinds into libcob.
extern "C" fn cdsql() -> c_int {
    guarded(statement).unwrap_or_else(|| {
        guarded(|| write_sqlca(&Call::read(), &Sqlca::error(-904, &[b"CARDDEMO", b"bridge failure"])));
        0
    })
}

struct Call {
    words: Vec<String>,
    types: Vec<u8>,
    /// libcob parameter number of the first host variable
    first: c_int,
}

impl Call {
    fn read() -> Call {
        let pieces: usize = unsafe { cobol::text::s(param_bytes(1)) }.trim().get(1..).and_then(|n| n.parse().ok()).unwrap_or(1);
        let desc: String = (0..pieces).map(|i| unsafe { cobol::text::s(param_bytes(2 + i as c_int)) }).collect();
        let mut words: Vec<String> = desc.split_whitespace().map(String::from).collect();
        let types = match words.last().and_then(|w| w.strip_prefix("T=")) {
            Some(t) => t.as_bytes().to_vec(),
            None => vec![],
        };
        if !types.is_empty() {
            words.pop();
        }
        Call { words, types, first: 2 + pieces as c_int }
    }
    fn param(&self, i: usize) -> c_int {
        self.first + i as c_int
    }
    fn sqlca(&self) -> &'static mut [u8] {
        unsafe { param_bytes(self.param(self.types.len())) }
    }
    /// The value of input host variable i (1-based in Db2's messages).
    fn input(&self, i: usize) -> Result<Vec<u8>, Sqlca> {
        let b = unsafe { param_bytes(self.param(i)) };
        match self.types[i] {
            b'V' => db2::varchar_in(b, i + 1).map(<[u8]>::to_vec),
            b'N' => Ok(unsafe { (cob().get_s64)(self.param(i)) }.to_string().into_bytes()),
            _ => Ok(b.to_vec()),
        }
    }
    /// Store a string into output host variable i; true when it was truncated.
    fn output(&self, i: usize, v: &[u8]) -> bool {
        let b = unsafe { param_bytes(self.param(i)) };
        match self.types[i] {
            b'V' => db2::varchar_out(b, v),
            _ => {
                let n = v.len().min(b.len());
                b[..n].copy_from_slice(&v[..n]);
                b[n..].fill(b' ');
                n < v.len()
            }
        }
    }
    fn output_num(&self, i: usize, v: i64) {
        unsafe { (cob().put_s64)(self.param(i), v) }
    }
    /// The filter host variables of COUNT and the cursors, at positions 1, 2, 4, 5 (3 and 6 repeat the flags).
    fn filter(&self) -> Result<TypeFilter, Sqlca> {
        Ok(TypeFilter { type_flag: self.input(1)?, type_cd: self.input(2)?, desc_flag: self.input(4)?, desc_filter: self.input(5)? })
    }
}

fn statement() -> c_int {
    let call = Call::read();
    let ca = match store() {
        Some(s) => execute(&call, &Db2::new(s)),
        None => Sqlca::error(-904, &[b"CARDDEMO", b"no data store"]),
    };
    write_sqlca(&call, &ca);
    0
}

fn write_sqlca(call: &Call, ca: &Sqlca) {
    let area = call.sqlca();
    let bytes = ca.to_bytes();
    let n = area.len().min(bytes.len());
    area[..n].copy_from_slice(&bytes[..n]);
}

fn execute(c: &Call, db: &Db2) -> Sqlca {
    let run = || -> Result<Sqlca, Sqlca> {
        let op = c.words.get(1).map(String::as_str).unwrap_or("");
        Ok(match op {
            "DUMMY" => {
                let (ca, v) = db.select_dummy();
                if let Some(v) = v {
                    c.output_num(0, v);
                }
                ca
            }
            "SELTYPE" => {
                let (mut ca, row) = db.select_type(&c.input(2)?);
                if let Some(r) = row {
                    ca.truncated = c.output(0, &r.tr_type) | c.output(1, &r.description);
                }
                ca
            }
            "INSTYPE" => db.insert_type(&c.input(0)?, &c.input(1)?),
            "UPDTYPE" => db.update_type(&c.input(1)?, &c.input(0)?),
            "DELTYPE" => db.delete_type(&c.input(0)?),
            "COUNT" => {
                let (ca, n) = db.count_types(&c.filter()?);
                if ca.sqlcode == 0 {
                    c.output_num(0, n);
                }
                ca
            }
            "OPEN" | "FETCH" | "CLOSE" => {
                let name = c.words.get(2).cloned().unwrap_or_default();
                let Some(kind) = TypeCursorKind::from_name(&name) else {
                    return Ok(Sqlca::error(-504, &[name.as_bytes()]));
                };
                CURSORS.with(|cs| -> Result<Sqlca, Sqlca> {
                    let mut cs = cs.borrow_mut();
                    let cur = cs.entry(name).or_insert_with(|| TypeCursor::new(kind));
                    Ok(match op {
                        "OPEN" => cur.open(db, &c.input(0)?, &c.filter()?),
                        "CLOSE" => cur.close(),
                        _ => {
                            let (mut ca, row) = cur.fetch();
                            if let Some(r) = row {
                                ca.truncated = c.output(0, &r.tr_type) | c.output(1, &r.description);
                            }
                            ca
                        }
                    })
                })?
            }
            other => Sqlca::error(-84, &[other.as_bytes()]),
        })
    };
    run().unwrap_or_else(|ca| ca)
}

/// The DSNTIAC entry point: (SQLCA, message area, record length as a fullword).
extern "C" fn dsntiac_entry(sqlca: *const u8, area: *mut u8, lrecl: *const u8) -> c_int {
    guarded(|| {
        let ca = Sqlca::from_bytes(unsafe { std::slice::from_raw_parts(sqlca, Sqlca::LEN) });
        let l = i32::from_be_bytes(unsafe { std::slice::from_raw_parts(lrecl, 4) }.try_into().unwrap());
        let declared = i16::from_be_bytes(unsafe { [*area, *area.add(1)] }).max(0) as usize;
        let area = unsafe { std::slice::from_raw_parts_mut(area, 2 + declared) };
        db2::dsntiac(&ca, area, l)
    })
    .unwrap_or(16)
}
