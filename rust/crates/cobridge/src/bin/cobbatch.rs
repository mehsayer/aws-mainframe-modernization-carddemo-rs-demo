//! Run a batch program of the original DB2 module (COBTUPDT, compiled by `rust/cobridge/cicsprep.py`) on a data
//! store, as `rust/difftest/run.py` needs it:
//!
//!   cobbatch <store.db> <PROGRAM>
//!
//! Files are assigned as for any GnuCOBOL program (`DD_<name>` environment variables). The process ends with the
//! program's return code (STOP RUN). Db2 statements autocommit.
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [store, program] = args.as_slice() else {
        eprintln!("usage: cobbatch <store.db> <PROGRAM>");
        std::process::exit(2);
    };
    let store = match vsam::Vsam::open(store) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("cobbatch: cannot open {store}: {e}");
            std::process::exit(2);
        }
    };
    match cobridge::run_batch(program, &store) {
        Ok(rc) => std::process::exit(rc),
        Err(e) => {
            eprintln!("cobbatch: {e}");
            std::process::exit(2);
        }
    }
}
