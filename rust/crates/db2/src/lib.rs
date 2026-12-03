//! The DB2 tables of the CardDemo Transaction Type module (`cobol/app/app-transaction-type-db2`), on the same
//! SQLite store as the VSAM emulation, so that a CICS SYNCPOINT or the end of a task commits both together.
//!
//! This is not an SQL engine: the module's programs use about fifteen static SQL statements, and each has one
//! function here that gives the result Db2 for z/OS gives, SQLCODE and SQLCA included. Both the Rust translation
//! and the original COBOL (through the bridge) call these functions.
//!
//! Db2 rules kept here:
//! * Character comparisons pad the shorter operand with blanks and use the EBCDIC collating sequence (the tables
//!   are `CCSID EBCDIC`); keys are stored in EBCDIC, so SQLite's ordering is Db2's.
//! * `LIKE` is case-sensitive and does not pad; `%` matches any string, `_` one character.
//! * A string constant is VARCHAR, so the shipped rows keep their own length (`'PURCHASE'` is 8 bytes).
//! * Assignment to a column: a value longer than the column is an error (-404) unless the excess is blanks.
//! * SQLCODEs: 0, +100, -803, -532, -404, -311, -501, -502; a failure of the store itself is -904.
//!
//! What cannot be checked without Db2 for z/OS, and is our own wording (decision D2.1 of `docs/db2-plan.md`):
//! the message text DSNTIAC formats, and the tokens in SQLERRMC that name physical objects.

use cobol::ebcdic::{EBCDIC_TO_LATIN1, LATIN1_TO_EBCDIC};
use rusqlite::{params, Connection, OptionalExtension};
use std::cmp::Ordering;
use std::collections::VecDeque;

mod seed;
#[cfg(test)]
mod tests;

/// Length of `TR_DESCRIPTION` and `TRC_CAT_DATA` (VARCHAR(50)).
pub const DESC_LEN: usize = 50;

const TYPE_TABLE: &str = "db2_TRANSACTION_TYPE";
const CATG_TABLE: &str = "db2_TRANSACTION_TYPE_CATEGORY";

// ---- SQLCA -------------------------------------------------------------------------------------------------

/// The SQL communication area after a statement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sqlca {
    pub sqlcode: i32,
    /// SQLERRMC: message tokens, separated by X'FF'.
    pub tokens: Vec<u8>,
    /// SQLERRD(3): rows inserted, updated or deleted.
    pub rows: i32,
    /// SQLWARN0 and SQLWARN1 ('W' when a fetched string was truncated).
    pub truncated: bool,
    pub sqlstate: [u8; 5],
}

impl Sqlca {
    /// Size of the COBOL SQLCA (`INCLUDE SQLCA`).
    pub const LEN: usize = 136;

    pub fn ok() -> Self {
        Sqlca { sqlcode: 0, tokens: vec![], rows: 0, truncated: false, sqlstate: *b"00000" }
    }
    fn rows(n: i32) -> Self {
        Sqlca { rows: n, ..Self::ok() }
    }
    pub fn not_found() -> Self {
        Sqlca { sqlcode: 100, sqlstate: *b"02000", ..Self::ok() }
    }
    /// An error with its message tokens.
    pub fn error(sqlcode: i32, tokens: &[&[u8]]) -> Self {
        let state = match sqlcode {
            -803 => b"23505",
            -532 => b"23504",
            -404 => b"22001",
            -311 => b"22501",
            -501 => b"24501",
            -502 => b"24502",
            -911 => b"40001",
            _ => b"57011",
        };
        Sqlca { sqlcode, tokens: tokens.join(&0xFFu8), rows: 0, truncated: false, sqlstate: *state }
    }
    fn store_error(e: rusqlite::Error) -> Self {
        let detail = e.to_string();
        let detail: Vec<u8> = detail.bytes().filter(|b| b.is_ascii_graphic() || *b == b' ').take(60).collect();
        Self::error(-904, &[b"CARDDEMO", &detail])
    }

    /// The SQLCA as the COBOL program sees it (IBM layout, binary fields big-endian as on z/OS and in
    /// GnuCOBOL's default COMP). SQLERRMC is padded with blanks; SQLERRP is `DSN`.
    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let mut b = [b' '; Self::LEN];
        b[0..8].copy_from_slice(b"SQLCA   ");
        b[8..12].copy_from_slice(&(Self::LEN as i32).to_be_bytes());
        b[12..16].copy_from_slice(&self.sqlcode.to_be_bytes());
        let t = &self.tokens[..self.tokens.len().min(70)];
        b[16..18].copy_from_slice(&(t.len() as i16).to_be_bytes());
        b[18..18 + t.len()].copy_from_slice(t);
        b[88..96].copy_from_slice(b"DSN     ");
        for i in 0..6 {
            let v = if i == 2 { self.rows } else { 0 };
            b[96 + 4 * i..100 + 4 * i].copy_from_slice(&v.to_be_bytes());
        }
        if self.truncated {
            b[120] = b'W';
            b[121] = b'W';
        }
        b[131..136].copy_from_slice(&self.sqlstate);
        b
    }

    /// Read an SQLCA back (DSNTIAC is given the program's copy).
    pub fn from_bytes(b: &[u8]) -> Self {
        let i32_at = |o: usize| i32::from_be_bytes(b[o..o + 4].try_into().unwrap());
        let n = (i16::from_be_bytes([b[16], b[17]]).clamp(0, 70)) as usize;
        Sqlca {
            sqlcode: i32_at(12),
            tokens: b[18..18 + n].to_vec(),
            rows: i32_at(104),
            truncated: b[121] == b'W',
            sqlstate: b[131..136].try_into().unwrap(),
        }
    }
}

// ---- Db2 string rules ----------------------------------------------------------------------------------------

/// Compare two character strings as Db2 does: the shorter is padded with blanks, the collating sequence is EBCDIC.
pub fn compare(a: &[u8], b: &[u8]) -> Ordering {
    let n = a.len().max(b.len());
    let at = |s: &[u8], i: usize| LATIN1_TO_EBCDIC[*s.get(i).unwrap_or(&b' ') as usize];
    (0..n).map(|i| at(a, i).cmp(&at(b, i))).find(|o| o.is_ne()).unwrap_or(Ordering::Equal)
}

pub fn equal(a: &[u8], b: &[u8]) -> bool {
    compare(a, b).is_eq()
}

/// `TRIM(s)`: leading and trailing blanks removed.
pub fn trim(s: &[u8]) -> &[u8] {
    let start = s.iter().position(|&c| c != b' ').unwrap_or(s.len());
    let end = s.iter().rposition(|&c| c != b' ').map_or(start, |e| e + 1);
    &s[start..end]
}

/// `value LIKE pattern`: case-sensitive, no padding, `%` any string, `_` any one character.
pub fn like(value: &[u8], pattern: &[u8]) -> bool {
    let (mut v, mut p) = (0, 0);
    let mut back: Option<(usize, usize)> = None; // (pattern after the last %, value position it matched up to)
    while v < value.len() {
        if p < pattern.len() && pattern[p] == b'%' {
            p += 1;
            back = Some((p, v));
        } else if p < pattern.len() && (pattern[p] == b'_' || pattern[p] == value[v]) {
            p += 1;
            v += 1;
        } else if let Some((bp, bv)) = back {
            p = bp;
            v = bv + 1;
            back = Some((bp, bv + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == b'%')
}

/// Assign a string to a character column of `len` bytes: excess bytes must be blanks (else -404);
/// a CHAR column is padded to its length, a VARCHAR column keeps the value's length.
fn assign(value: &[u8], len: usize, pad: bool, column: &str) -> Result<Vec<u8>, Sqlca> {
    if value.len() > len && value[len..].iter().any(|&c| c != b' ') {
        return Err(Sqlca::error(-404, &[column.as_bytes()]));
    }
    let mut v = value[..value.len().min(len)].to_vec();
    if pad {
        v.resize(len, b' ');
    }
    Ok(v)
}

/// Read a VARCHAR host variable (level-49 pair: S9(4) COMP length, then the text): the value is the first
/// `length` bytes of the text. A negative length or one beyond the text area is -311 (`hv` = host variable number).
pub fn varchar_in(area: &[u8], hv: usize) -> Result<&[u8], Sqlca> {
    let n = i16::from_be_bytes([area[0], area[1]]);
    if n < 0 || n as usize > area.len() - 2 {
        return Err(Sqlca::error(-311, &[hv.to_string().as_bytes()]));
    }
    Ok(&area[2..2 + n as usize])
}

/// Store a fetched string into a VARCHAR host variable: the length and that many bytes of text are set, the rest
/// of the text area is left as it was. Returns true when the value had to be truncated (SQLWARN1).
pub fn varchar_out(area: &mut [u8], value: &[u8]) -> bool {
    let n = value.len().min(area.len() - 2);
    area[0..2].copy_from_slice(&(n as i16).to_be_bytes());
    area[2..2 + n].copy_from_slice(&value[..n]);
    n < value.len()
}

fn to_ebcdic(s: &[u8]) -> Vec<u8> {
    s.iter().map(|&c| LATIN1_TO_EBCDIC[c as usize]).collect()
}
fn from_ebcdic(s: &[u8]) -> Vec<u8> {
    s.iter().map(|&c| EBCDIC_TO_LATIN1[c as usize]).collect()
}

// ---- rows and the statements -----------------------------------------------------------------------------------

/// A row of `CARDDEMO.TRANSACTION_TYPE`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeRow {
    pub tr_type: [u8; 2],
    pub description: Vec<u8>,
}

/// A row of `CARDDEMO.TRANSACTION_TYPE_CATEGORY`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CategoryRow {
    pub type_code: [u8; 2],
    pub category: [u8; 4],
    pub data: Vec<u8>,
}

/// The host variables of COTRTLIC's filter predicate:
/// `((:type_flag = '1' AND TR_TYPE = :type_cd) OR :type_flag <> '1')
///  AND ((:desc_flag = '1' AND TR_DESCRIPTION LIKE TRIM(:desc_filter)) OR :desc_flag <> '1')`.
#[derive(Clone, Debug, Default)]
pub struct TypeFilter {
    pub type_flag: Vec<u8>,
    pub type_cd: Vec<u8>,
    pub desc_flag: Vec<u8>,
    pub desc_filter: Vec<u8>,
}

impl TypeFilter {
    fn matches(&self, r: &TypeRow) -> bool {
        let by_type = !equal(&self.type_flag, b"1") || equal(&r.tr_type, &self.type_cd);
        let by_desc = !equal(&self.desc_flag, b"1") || like(&r.description, trim(&self.desc_filter));
        by_type && by_desc
    }
}

/// Access to the DB2 tables on a data store. Creating it installs the tables (and loads the rows of the original
/// `CREADB21` job) when the store does not have them yet.
pub struct Db2<'a> {
    conn: &'a Connection,
}

impl<'a> Db2<'a> {
    pub fn new(store: &'a vsam::Vsam) -> Self {
        Db2 { conn: store.connection() }
    }

    fn ensure(&self) -> rusqlite::Result<()> {
        let have: i64 = self.conn.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [TYPE_TABLE],
            |r| r.get(0),
        )?;
        if have > 0 {
            return Ok(());
        }
        self.conn.execute_batch("SAVEPOINT db2_install")?;
        let r = self.create_and_load();
        if r.is_err() {
            let _ = self.conn.execute_batch("ROLLBACK TO db2_install");
        }
        self.conn.execute_batch("RELEASE db2_install")?;
        r
    }

    fn create_and_load(&self) -> rusqlite::Result<()> {
        self.conn.execute_batch(&format!(
            "CREATE TABLE {TYPE_TABLE} (TR_TYPE BLOB PRIMARY KEY, TR_DESCRIPTION BLOB NOT NULL) WITHOUT ROWID;
             CREATE TABLE {CATG_TABLE} (TRC_TYPE_CODE BLOB NOT NULL, TRC_TYPE_CATEGORY BLOB NOT NULL,
                 TRC_CAT_DATA BLOB NOT NULL, PRIMARY KEY (TRC_TYPE_CODE, TRC_TYPE_CATEGORY)) WITHOUT ROWID;"
        ))?;
        self.load()
    }

    fn load(&self) -> rusqlite::Result<()> {
        for r in seed::types() {
            self.conn.execute(
                &format!("INSERT INTO {TYPE_TABLE} VALUES (?1, ?2)"),
                params![to_ebcdic(&r.tr_type), r.description],
            )?;
        }
        for r in seed::categories() {
            self.conn.execute(
                &format!("INSERT INTO {CATG_TABLE} VALUES (?1, ?2, ?3)"),
                params![to_ebcdic(&r.type_code), to_ebcdic(&r.category), r.data],
            )?;
        }
        Ok(())
    }

    /// Back to the rows the original `CREADB21` job loads (the data reset of the demo).
    pub fn reload(&self) -> rusqlite::Result<()> {
        self.ensure()?;
        self.conn.execute_batch(&format!("DELETE FROM {CATG_TABLE}; DELETE FROM {TYPE_TABLE};"))?;
        self.load()
    }

    /// All transaction types in key order (EBCDIC), or in descending order.
    pub fn types(&self, descending: bool) -> rusqlite::Result<Vec<TypeRow>> {
        self.ensure()?;
        let order = if descending { "DESC" } else { "ASC" };
        let mut st = self.conn.prepare(&format!("SELECT TR_TYPE, TR_DESCRIPTION FROM {TYPE_TABLE} ORDER BY TR_TYPE {order}"))?;
        let rows = st.query_map([], |r| {
            let k: Vec<u8> = r.get(0)?;
            Ok(TypeRow { tr_type: from_ebcdic(&k).try_into().unwrap_or(*b"  "), description: r.get(1)? })
        })?;
        rows.collect()
    }

    /// All categories in key order.
    pub fn categories(&self) -> rusqlite::Result<Vec<CategoryRow>> {
        self.ensure()?;
        let mut st = self.conn.prepare(&format!(
            "SELECT TRC_TYPE_CODE, TRC_TYPE_CATEGORY, TRC_CAT_DATA FROM {CATG_TABLE} ORDER BY 1, 2"
        ))?;
        let rows = st.query_map([], |r| {
            let (t, c): (Vec<u8>, Vec<u8>) = (r.get(0)?, r.get(1)?);
            Ok(CategoryRow {
                type_code: from_ebcdic(&t).try_into().unwrap_or(*b"  "),
                category: from_ebcdic(&c).try_into().unwrap_or(*b"    "),
                data: r.get(2)?,
            })
        })?;
        rows.collect()
    }

    fn find(&self, key: &[u8]) -> rusqlite::Result<Option<TypeRow>> {
        self.ensure()?;
        self.conn
            .query_row(&format!("SELECT TR_DESCRIPTION FROM {TYPE_TABLE} WHERE TR_TYPE = ?1"), [to_ebcdic(key)], |r| {
                Ok(TypeRow { tr_type: key.try_into().unwrap(), description: r.get(0)? })
            })
            .optional()
    }

    /// The 2-byte key for `TR_TYPE = :hv`, or None when no row can match (the value is longer than 2 bytes and
    /// not just blanks beyond them).
    fn type_key(hv: &[u8]) -> Option<[u8; 2]> {
        if hv.len() > 2 && hv[2..].iter().any(|&c| c != b' ') {
            return None;
        }
        let mut k = *b"  ";
        k[..hv.len().min(2)].copy_from_slice(&hv[..hv.len().min(2)]);
        Some(k)
    }

    /// `SELECT 1 INTO :hv FROM SYSIBM.SYSDUMMY1 FETCH FIRST 1 ROW ONLY` (the priming query of CSDB2RPY).
    pub fn select_dummy(&self) -> (Sqlca, Option<i64>) {
        match self.ensure() {
            Ok(()) => (Sqlca::ok(), Some(1)),
            Err(e) => (Sqlca::store_error(e), None),
        }
    }

    /// `SELECT TR_TYPE, TR_DESCRIPTION INTO ... FROM CARDDEMO.TRANSACTION_TYPE WHERE TR_TYPE = :tr_type`.
    pub fn select_type(&self, tr_type: &[u8]) -> (Sqlca, Option<TypeRow>) {
        let Some(k) = Self::type_key(tr_type) else { return (Sqlca::not_found(), None) };
        match self.find(&k) {
            Ok(Some(r)) => (Sqlca::ok(), Some(r)),
            Ok(None) => (Sqlca::not_found(), None),
            Err(e) => (Sqlca::store_error(e), None),
        }
    }

    /// `INSERT INTO CARDDEMO.TRANSACTION_TYPE (TR_TYPE, TR_DESCRIPTION) VALUES (:tr_type, :description)`.
    pub fn insert_type(&self, tr_type: &[u8], description: &[u8]) -> Sqlca {
        let k = match assign(tr_type, 2, true, "TR_TYPE") {
            Ok(k) => k,
            Err(ca) => return ca,
        };
        let d = match assign(description, DESC_LEN, false, "TR_DESCRIPTION") {
            Ok(d) => d,
            Err(ca) => return ca,
        };
        match self.find(&k) {
            Ok(Some(_)) => return Sqlca::error(-803, &[b"XTRAN_TYPE"]),
            Ok(None) => {}
            Err(e) => return Sqlca::store_error(e),
        }
        match self.conn.execute(&format!("INSERT INTO {TYPE_TABLE} VALUES (?1, ?2)"), params![to_ebcdic(&k), d]) {
            Ok(n) => Sqlca::rows(n as i32),
            Err(e) => Sqlca::store_error(e),
        }
    }

    /// `UPDATE CARDDEMO.TRANSACTION_TYPE SET TR_DESCRIPTION = :description WHERE TR_TYPE = :tr_type`.
    pub fn update_type(&self, tr_type: &[u8], description: &[u8]) -> Sqlca {
        let d = match assign(description, DESC_LEN, false, "TR_DESCRIPTION") {
            Ok(d) => d,
            Err(ca) => return ca,
        };
        let Some(k) = Self::type_key(tr_type) else { return Sqlca::not_found() };
        if let Err(e) = self.ensure() {
            return Sqlca::store_error(e);
        }
        match self.conn.execute(
            &format!("UPDATE {TYPE_TABLE} SET TR_DESCRIPTION = ?2 WHERE TR_TYPE = ?1"),
            params![to_ebcdic(&k), d],
        ) {
            Ok(0) => Sqlca::not_found(),
            Ok(n) => Sqlca::rows(n as i32),
            Err(e) => Sqlca::store_error(e),
        }
    }

    /// `DELETE FROM CARDDEMO.TRANSACTION_TYPE WHERE TR_TYPE = :tr_type`; categories of the type restrict it (-532).
    pub fn delete_type(&self, tr_type: &[u8]) -> Sqlca {
        let Some(k) = Self::type_key(tr_type) else { return Sqlca::not_found() };
        let ek = to_ebcdic(&k);
        let r = self.ensure().and_then(|()| {
            let found = self.find(&k)?.is_some();
            let children: i64 = self.conn.query_row(
                &format!("SELECT count(*) FROM {CATG_TABLE} WHERE TRC_TYPE_CODE = ?1"),
                [&ek],
                |r| r.get(0),
            )?;
            Ok((found, children))
        });
        match r {
            Err(e) => Sqlca::store_error(e),
            Ok((false, _)) => Sqlca::not_found(),
            Ok((true, n)) if n > 0 => Sqlca::error(-532, &[b"TRC_TYPE_CODE"]),
            Ok((true, _)) => match self.conn.execute(&format!("DELETE FROM {TYPE_TABLE} WHERE TR_TYPE = ?1"), [&ek]) {
                Ok(n) => Sqlca::rows(n as i32),
                Err(e) => Sqlca::store_error(e),
            },
        }
    }

    /// `SELECT COUNT(1) INTO :hv FROM CARDDEMO.TRANSACTION_TYPE WHERE <filter>`.
    pub fn count_types(&self, f: &TypeFilter) -> (Sqlca, i64) {
        match self.types(false) {
            Ok(rows) => (Sqlca::ok(), rows.iter().filter(|r| f.matches(r)).count() as i64),
            Err(e) => (Sqlca::store_error(e), 0),
        }
    }
}

// ---- cursors ---------------------------------------------------------------------------------------------------

/// The two cursors of COTRTLIC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeCursorKind {
    /// `C-TR-TYPE-FORWARD`: `TR_TYPE >= :start_key AND <filter> ORDER BY TR_TYPE`
    Forward,
    /// `C-TR-TYPE-BACKWARD`: `TR_TYPE < :start_key AND <filter> ORDER BY TR_TYPE DESC`
    Backward,
}

/// A cursor over `CARDDEMO.TRANSACTION_TYPE`. The host variables are read at OPEN, as in Db2; the result is built
/// then (the programs change nothing while a cursor is open). Cursors do not survive the task.
#[derive(Debug)]
pub struct TypeCursor {
    pub kind: TypeCursorKind,
    rows: Option<VecDeque<TypeRow>>,
}

impl TypeCursorKind {
    /// The cursor of that name in COTRTLIC.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "C-TR-TYPE-FORWARD" => Some(Self::Forward),
            "C-TR-TYPE-BACKWARD" => Some(Self::Backward),
            _ => None,
        }
    }
}

impl TypeCursor {
    pub fn new(kind: TypeCursorKind) -> Self {
        TypeCursor { kind, rows: None }
    }

    pub fn name(&self) -> &'static str {
        match self.kind {
            TypeCursorKind::Forward => "C-TR-TYPE-FORWARD",
            TypeCursorKind::Backward => "C-TR-TYPE-BACKWARD",
        }
    }

    pub fn is_open(&self) -> bool {
        self.rows.is_some()
    }

    pub fn open(&mut self, db: &Db2, start_key: &[u8], f: &TypeFilter) -> Sqlca {
        if self.is_open() {
            return Sqlca::error(-502, &[self.name().as_bytes()]);
        }
        let backward = self.kind == TypeCursorKind::Backward;
        match db.types(backward) {
            Ok(all) => {
                let rows = all
                    .into_iter()
                    .filter(|r| {
                        let c = compare(&r.tr_type, start_key);
                        (if backward { c.is_lt() } else { c.is_ge() }) && f.matches(r)
                    })
                    .collect();
                self.rows = Some(rows);
                Sqlca::ok()
            }
            Err(e) => Sqlca::store_error(e),
        }
    }

    pub fn fetch(&mut self) -> (Sqlca, Option<TypeRow>) {
        let name = self.name();
        match &mut self.rows {
            None => (Sqlca::error(-501, &[name.as_bytes()]), None),
            Some(rows) => match rows.pop_front() {
                Some(r) => (Sqlca::ok(), Some(r)),
                None => (Sqlca::not_found(), None),
            },
        }
    }

    pub fn close(&mut self) -> Sqlca {
        if self.rows.take().is_none() {
            return Sqlca::error(-501, &[self.name().as_bytes()]);
        }
        Sqlca::ok()
    }
}

// ---- DSNTIAC ---------------------------------------------------------------------------------------------------

/// DSNTIAC (the CICS form of DSNTIAR): format the message for an SQLCA into `area` (a halfword length, then the
/// text, `lrecl` bytes per line). `lrecl` is a FULLWORD, as IBM documents it. Return codes as DSNTIAR's:
/// 0 done, 4 the message did not fit, 8 `lrecl` not in 72..=240, 12 the area is shorter than one line.
/// On 8 and 12 the text area is not changed.
pub fn dsntiac(sqlca: &Sqlca, area: &mut [u8], lrecl: i32) -> i32 {
    if !(72..=240).contains(&lrecl) {
        return 8;
    }
    let lrecl = lrecl as usize;
    let declared = i16::from_be_bytes([area[0], area[1]]).max(0) as usize;
    let room = declared.min(area.len() - 2);
    if room < lrecl {
        return 12;
    }
    let lines = message_lines(sqlca, lrecl);
    let fit = room / lrecl;
    for (i, chunk) in area[2..2 + fit * lrecl].chunks_mut(lrecl).enumerate() {
        chunk.fill(b' ');
        if let Some(l) = lines.get(i) {
            chunk[..l.len()].copy_from_slice(l);
        }
    }
    if lines.len() > fit {
        4
    } else {
        0
    }
}

/// The message lines DSNTIAC writes (our own wording, decision D2.1): the explanation of the SQLCODE with its
/// tokens, then `SQLCODE = n, SQLSTATE = s`.
pub fn message_lines(ca: &Sqlca, width: usize) -> Vec<Vec<u8>> {
    let tok: Vec<String> = ca.tokens.split(|&b| b == 0xFF).map(|t| String::from_utf8_lossy(t).into_owned()).collect();
    let t = |i: usize| tok.get(i).cloned().unwrap_or_default();
    let text = match ca.sqlcode {
        0 => "Successful execution.".to_string(),
        100 => "No row was found for the statement, or the end of the cursor was reached.".to_string(),
        -803 => format!("Duplicate key: the value is already in unique index {}.", t(0)),
        -532 => format!("Delete restricted: other rows refer to this row through {}.", t(0)),
        -404 => format!("The value is too long for column {}.", t(0)),
        -311 => format!("The length of input host variable {} is negative or too large.", t(0)),
        -501 => format!("Cursor {} is not open.", t(0)),
        -502 => format!("Cursor {} is already open.", t(0)),
        -904 => format!("Resource {} unavailable: {}.", t(0), t(1)),
        n => format!("SQL error {n}."),
    };
    let mut lines = wrap(&text, width);
    let state = String::from_utf8_lossy(&ca.sqlstate).into_owned();
    lines.push(format!("SQLCODE = {}, SQLSTATE = {state}", ca.sqlcode).into_bytes());
    lines
}

fn wrap(text: &str, width: usize) -> Vec<Vec<u8>> {
    let mut lines = vec![];
    let mut cur = String::new();
    for w in text.split(' ') {
        if !cur.is_empty() && cur.len() + 1 + w.len() > width {
            lines.push(std::mem::take(&mut cur).into_bytes());
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(&w[..w.len().min(width)]);
    }
    if !cur.is_empty() {
        lines.push(cur.into_bytes());
    }
    lines
}
