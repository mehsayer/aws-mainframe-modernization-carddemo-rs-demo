//! DB2 module, phase 2: the original COBTUPDT (EXEC SQL through CDSQL.so) runs on a data store with `cobbatch`.
#![cfg(unix)]
use std::process::Command;

#[test]
fn cobtupdt_applies_its_input_to_the_table() {
    assert!(
        cobridge::modules_dir().join("COBTUPDT.so").exists(),
        "build the modules first: python3 rust/cobridge/cicsprep.py"
    );
    let dir = std::env::temp_dir().join(format!("cobtupdt-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("store.db");
    let inp = dir.join("INPFILE.dat");
    let recs = ["*COMMENT", "A08NEW TYPE EIGHT", "A01DUPLICATE", "U02PAYMENT CHANGED", "U55NO SUCH", "D08", "D01", "X99BAD"];
    let data: Vec<u8> = recs.iter().flat_map(|r| format!("{r:<53}").into_bytes()).collect();
    std::fs::write(&inp, data).unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_cobbatch"))
        .args([db.to_str().unwrap(), "COBTUPDT"])
        .env("DD_INPFILE", &inp)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    // the last record has an invalid type: 9999-ABEND sets RETURN-CODE 4, no SQL statement follows to reset it
    assert_eq!(out.status.code(), Some(4), "{text}{}", String::from_utf8_lossy(&out.stderr));
    assert!(lines.contains(&"RECORD INSERTED SUCCESSFULLY"), "{text}");
    assert!(lines.contains(&"Error accessing: TRANSACTION_TYPE table. SQLCODE: -803"), "{text}");
    // WS-RETURN-MSG is never cleared: the shorter message is laid over the previous one
    assert!(lines.contains(&"No records found.TRANSACTION_TYPE table. SQLCODE: -803"), "{text}");
    assert!(lines.contains(&"Error accessing: TRANSACTION_TYPE table. SQLCODE: -532"), "{text}");

    let v = vsam::Vsam::open(&db).unwrap();
    let types = db2::Db2::new(&v).types(false).unwrap();
    let keys: Vec<&[u8]> = types.iter().map(|r| &r.tr_type[..]).collect();
    assert_eq!(keys, [b"01", b"02", b"03", b"04", b"05", b"06", b"07"]);
    let mut changed = b"PAYMENT CHANGED".to_vec();
    changed.resize(50, b' '); // a PIC X(50) host variable keeps its blanks in the VARCHAR column
    assert_eq!(types[1].description, changed);
    std::fs::remove_dir_all(&dir).ok();
}
