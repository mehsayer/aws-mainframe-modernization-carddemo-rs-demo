//! COBTUPDT (job MNTTRDB2): batch maintenance of the DB2 table CARDDEMO.TRANSACTION_TYPE from a file of
//! 53-byte records: column 1 `A` add, `U` update, `D` delete, `*` comment; columns 2-3 the type; 4-53 the
//! description. Source: `cobol/app/app-transaction-type-db2/cbl/COBTUPDT.cbl`.
//!
//! Kept as in the original:
//! * WS-RETURN-MSG (80 bytes) is never cleared: each STRING overwrites only its own length, so a shorter message
//!   shows the end of the previous one (`No records found.TRANSACTION_TYPE table. SQLCODE: -803`).
//! * 9999-ABEND only DISPLAYs the message and sets RETURN-CODE 4; processing goes on. Every SQL statement is a
//!   CALL (DSNHLI), which sets RETURN-CODE again (0), so the step ends with 4 only if no statement followed the
//!   last error.

use crate::ctx::{Abend, StepCtx, StepResult};
use cobol::text;
use db2::Db2;

const REC_LEN: usize = 53;

struct Ws<'a> {
    db: Db2<'a>,
    /// WS-RETURN-MSG PIC X(80) VALUE SPACES
    return_msg: [u8; 80],
    /// WS-VAR-SQLCODE PIC ----9
    var_sqlcode: String,
    /// WS-INPUT-REC: INPUT-REC-TYPE X(1), INPUT-REC-NUMBER X(2), INPUT-REC-DESC X(50), VALUE SPACES
    input_rec: [u8; REC_LEN],
    lastrec: bool,
    return_code: i32,
}

impl Ws<'_> {
    fn rec_type(&self) -> u8 {
        self.input_rec[0]
    }
    fn rec_number(&self) -> &[u8] {
        &self.input_rec[1..3]
    }
    fn rec_desc(&self) -> &[u8] {
        &self.input_rec[3..53]
    }
    /// STRING ... DELIMITED BY SIZE INTO WS-RETURN-MSG: only the bytes written change.
    fn string_into_msg(&mut self, parts: &[&[u8]]) {
        let joined: Vec<u8> = parts.concat();
        let n = joined.len().min(self.return_msg.len());
        self.return_msg[..n].copy_from_slice(&joined[..n]);
    }
    /// MOVE SQLCODE TO WS-VAR-SQLCODE (PIC ----9), after a statement (CALL 'DSNHLI' sets RETURN-CODE 0).
    fn after_sql(&mut self, sqlcode: i32) {
        self.var_sqlcode = cobol::edit::edit(cobol::Dec::from(sqlcode), "----9");
        self.return_code = 0;
    }
}

/// The program: 0001-OPEN-FILES falls through into 1001-READ-NEXT-RECORDS, which ends with STOP RUN.
pub fn run(ctx: &mut StepCtx) -> StepResult {
    let mut ws = Ws {
        db: Db2::new(ctx.vsam),
        return_msg: [b' '; 80],
        var_sqlcode: String::new(),
        input_rec: [b' '; REC_LEN],
        lastrec: false,
        return_code: 0,
    };
    let mut f = open_files(ctx)?;
    read_next_records(ctx, &mut ws, &mut f);
    Ok(ws.return_code)
}

/// 0001-OPEN-FILES. The original goes on after OPEN FILE NOT OK and then reads the unopened file for ever
/// (status 47, never AT END); the Rust step ends there instead (abend U0999).
fn open_files(ctx: &mut StepCtx) -> Result<crate::seqfile::SeqIn, Abend> {
    match ctx.input("INPFILE", REC_LEN) {
        Ok(f) => {
            ctx.display("OPEN FILE OK");
            Ok(f)
        }
        Err(_) => {
            ctx.display("OPEN FILE NOT OK");
            Err(Abend(999))
        }
    }
}

/// 1001-READ-NEXT-RECORDS
fn read_next_records(ctx: &mut StepCtx, ws: &mut Ws, f: &mut crate::seqfile::SeqIn) {
    read_records(ctx, ws, f);
    while !ws.lastrec {
        treat_record(ctx, ws);
        read_records(ctx, ws, f);
    }
    // 2001-CLOSE-STOP, then STOP RUN
}

/// 1002-READ-RECORDS: READ ... INTO WS-INPUT-REC AT END MOVE 'Y' TO LASTREC.
fn read_records(ctx: &mut StepCtx, ws: &mut Ws, f: &mut crate::seqfile::SeqIn) {
    match f.read() {
        Some(r) => {
            let n = r.len().min(REC_LEN);
            ws.input_rec[..n].copy_from_slice(&r[..n]);
            ws.input_rec[n..].fill(b' ');
        }
        None => ws.lastrec = true,
    }
    if !ws.lastrec {
        ctx.display(format!("PROCESSING   {}", text::s(&ws.input_rec)));
    }
}

/// 1003-TREAT-RECORD
fn treat_record(ctx: &mut StepCtx, ws: &mut Ws) {
    match ws.rec_type() {
        b'A' => {
            ctx.display("ADDING RECORD");
            insert_db(ctx, ws);
        }
        b'U' => {
            ctx.display("UPDATING RECORD");
            update_db(ctx, ws);
        }
        b'D' => {
            ctx.display("DELETING RECORD");
            delete_db(ctx, ws);
        }
        b'*' => ctx.display("IGNORING COMMENTED LINE"),
        _ => {
            ws.string_into_msg(&[b"ERROR: TYPE NOT VALID"]);
            abend(ctx, ws);
        }
    }
}

fn sql_error(ws: &mut Ws) {
    let code = ws.var_sqlcode.clone();
    ws.string_into_msg(&[b"Error accessing:", b" TRANSACTION_TYPE table. SQLCODE:", code.as_bytes()]);
}

/// 10031-INSERT-DB
fn insert_db(ctx: &mut StepCtx, ws: &mut Ws) {
    let ca = ws.db.insert_type(ws.rec_number(), ws.rec_desc());
    ws.after_sql(ca.sqlcode);
    if ca.sqlcode == 0 {
        ctx.display("RECORD INSERTED SUCCESSFULLY");
    } else if ca.sqlcode < 0 {
        sql_error(ws);
        abend(ctx, ws);
    }
}

/// 10032-UPDATE-DB
fn update_db(ctx: &mut StepCtx, ws: &mut Ws) {
    let ca = ws.db.update_type(ws.rec_number(), ws.rec_desc());
    ws.after_sql(ca.sqlcode);
    match ca.sqlcode {
        0 => ctx.display("RECORD UPDATED SUCCESSFULLY"),
        100 => {
            ws.string_into_msg(&[b"No records found."]);
            abend(ctx, ws);
        }
        c if c < 0 => {
            sql_error(ws);
            abend(ctx, ws);
        }
        _ => {}
    }
}

/// 10033-DELETE-DB
fn delete_db(ctx: &mut StepCtx, ws: &mut Ws) {
    let ca = ws.db.delete_type(ws.rec_number());
    ws.after_sql(ca.sqlcode);
    match ca.sqlcode {
        0 => ctx.display("RECORD DELETED SUCCESSFULLY"),
        100 => {
            ws.string_into_msg(&[b"No records found."]);
            abend(ctx, ws);
        }
        c if c < 0 => {
            sql_error(ws);
            abend(ctx, ws);
        }
        _ => {}
    }
}

/// 9999-ABEND: DISPLAY WS-RETURN-MSG, MOVE 4 TO RETURN-CODE (and carry on).
fn abend(ctx: &mut StepCtx, ws: &mut Ws) {
    ctx.display(text::s(&ws.return_msg));
    ws.return_code = 4;
}
