//! Transaction types (DB2 module, `cobol/app/app-transaction-type-db2`): COTRTUPC (CTTU, add / update / delete one
//! type) and COTRTLIC (CTLI, list with filters, paging, update and delete). Both use the DB2 table
//! CARDDEMO.TRANSACTION_TYPE through the `db2` crate. One function per COBOL paragraph; the working-storage flags keep
//! their COBOL byte values (INITIALIZE leaves them as spaces, which none of their 88-levels match), so the 88-level
//! tests behave as in the original.

use crate::cards::store_pfkey;
use crate::common::*;
use cics::{Aid, AttrByte, Color, Cr, Map, Task, Transfer};
use cobol::copybooks::CarddemoCommarea;
use cobol::{text, Dec};
use db2::{Db2, Sqlca};

pub const CA_TOTAL: usize = 2000;
const LOW: u8 = 0;

/// CARDDEMO-COMMAREA and the program's own area from DFHCOMMAREA. Bytes beyond EIBCALEN are taken as binary zeros,
/// as the CICS bridge hands them over (KD-16: on CICS they are whatever storage follows).
fn split(ca: &[u8], prog_len: usize) -> (CarddemoCommarea, Vec<u8>) {
    let mut full = vec![0u8; CarddemoCommarea::LEN + prog_len];
    let n = ca.len().min(full.len());
    full[..n].copy_from_slice(&ca[..n]);
    (cdemo(&full), full[CarddemoCommarea::LEN..].to_vec())
}

/// WS-COMMAREA PIC X(2000), INITIALIZEd (spaces), with CARDDEMO-COMMAREA and the program area moved in.
fn join(c: &CarddemoCommarea, prog: &[u8]) -> Vec<u8> {
    let mut v = vec![b' '; CA_TOTAL];
    v[..CarddemoCommarea::LEN].copy_from_slice(&c.buf);
    v[CarddemoCommarea::LEN..CarddemoCommarea::LEN + prog.len()].copy_from_slice(prog);
    v
}

/// `x EQUAL LOW-VALUES OR x EQUAL SPACES`
fn low_or_spaces(b: &[u8]) -> bool {
    text::is_blank(b)
}

/// A PIC X field set from a literal (SET of an 88-level, MOVE of a literal): padded with spaces.
fn lit<const N: usize>(s: &str) -> [u8; N] {
    let mut b = [b' '; N];
    text::mv(&mut b, s.as_bytes());
    b
}

/// The SQLERRM group of the SQLCA (SQLERRML halfword + SQLERRMC), as STRING ... SQLERRM OF SQLCA copies it.
fn sqlerrm(ca: &Sqlca) -> Vec<u8> {
    ca.to_bytes()[16..88].to_vec()
}

/// MOVE SQLCODE TO WS-DISP-SQLCODE (PIC ----9)
fn disp_sqlcode(code: i32) -> String {
    cobol::edit::edit(Dec::from(code), "----9")
}

/// ABEND-ROUTINE: SEND FROM(ABEND-DATA) ERASE, HANDLE ABEND CANCEL, ABEND ABCODE(ABEND-CODE).
fn abend_routine(t: &mut Task, pgm: &str, reason: &[u8], msg: &str) -> Transfer {
    let mut data = vec![b' '; 4 + 8 + 50 + 72];
    let msg = if msg.is_empty() { "UNEXPECTED ABEND OCCURRED." } else { msg };
    text::mv(&mut data[0..4], b"9999");
    text::mv(&mut data[4..12], pgm.as_bytes());
    text::mv(&mut data[12..62], reason);
    text::mv(&mut data[62..134], msg.as_bytes());
    t.send_text(&data);
    t.abend("9999")
}

// ================================================================================================ COTRTUPC

const UP_PGM: &str = "COTRTUPC";
const UP_TRAN: &str = "CTTU";
const UP_MAPSET: &str = "COTRTUP ";
const UP_MAP: &str = "CTRTUPA";
const ADMIN_PGM: &[u8] = b"COADM01C";
const ADMIN_TRAN: &str = "CA00";
const LIST_PGM: &[u8] = b"COTRTLIC";

/// WS-THIS-PROGCOMMAREA: TTUP-CHANGE-ACTION X(1), OLD type X(2) + desc X(50), NEW type X(2) + desc X(50).
const UP_PROG: usize = 1 + 52 + 52;
const OLD: usize = 1;
const NEW: usize = 53;

/// WS-INFO-MSG values (88-levels).
const PROMPT_FOR_SEARCH_KEYS: &str = "Enter transaction type to be maintained";
const PROMPT_CREATE_NEW_RECORD: &str = "Press F05 to add. F12 to cancel";
const PROMPT_DELETE_CONFIRM: &str = "Delete this record ? Press F4 to confirm";
const CONFIRM_DELETE_SUCCESS: &str = "Delete successful.";
const PROMPT_FOR_CHANGES: &str = "Update transaction type details shown.";
const PROMPT_FOR_NEWDATA: &str = "Enter new transaction type details.";
const PROMPT_FOR_CONFIRMATION: &str = "Changes validated.Press F5 to save";
const CONFIRM_UPDATE_SUCCESS: &str = "Changes committed to database";
const INFORM_FAILURE: &str = "Changes unsuccessful";

/// WS-RETURN-MSG values (88-levels).
const WS_INVALID_KEY: &str = "Invalid Key pressed. ";
const WS_RECORD_NOT_FOUND: &str = "No record found for this key in database";
const NO_SEARCH_CRITERIA_RECEIVED: &str = "No input received";
const NO_CHANGES_DETECTED: &str = "No change detected with respect to values fetched.";
const COULD_NOT_LOCK_REC_FOR_UPDATE: &str = "Could not lock record for update";
const DATA_WAS_CHANGED_BEFORE_UPDATE: &str = "Record changed by some one else. Please review";
const WS_UPDATE_WAS_CANCELLED: &str = "Update was cancelled";
const TABLE_UPDATE_FAILED: &str = "Update of record failed";
const RECORD_DELETE_FAILED: &str = "Delete of record failed";
const WS_DELETE_WAS_CANCELLED: &str = "Delete was cancelled";
const WS_INVALID_KEY_PRESSED: &str = "Invalid key pressed";

/// The task's working storage (WS-MISC-STORAGE and friends).
struct Up<'a> {
    db: Db2<'a>,
    c: CarddemoCommarea,
    prog: Vec<u8>,
    aid: Aid,
    map: Map,
    /// TRTYPCDI / TRTYDSCI as received
    in_type: Vec<u8>,
    in_desc: Vec<u8>,
    // flags: COBOL bytes (LOW-VALUES, '0', '1', 'B'; ' ' after INITIALIZE)
    input_flag: u8,
    datachanged: u8,
    ttyp_flag: u8,
    desc_flag: u8,
    alnum_flag: u8,
    read_flag: u8,
    info_msg: [u8; 40],
    return_msg: [u8; 75],
    string_out: [u8; 40],
    disp_sqlcode: String,
    // DCLTRANSACTION-TYPE host variables
    dcl_type: [u8; 2],
    dcl_desc: Vec<u8>,
}

impl Up<'_> {
    fn action(&self) -> u8 {
        self.prog[0]
    }
    fn set_action(&mut self, a: u8) {
        self.prog[0] = a;
    }
    /// TTUP-DETAILS-NOT-FETCHED: LOW-VALUES or SPACES
    fn not_fetched(&self) -> bool {
        matches!(self.action(), LOW | b' ')
    }
    fn is(&self, actions: &[u8]) -> bool {
        actions.contains(&self.action())
    }
    fn old_type(&self) -> &[u8] {
        &self.prog[OLD..OLD + 2]
    }
    fn old_desc(&self) -> &[u8] {
        &self.prog[OLD + 2..OLD + 52]
    }
    fn new_type(&self) -> &[u8] {
        &self.prog[NEW..NEW + 2]
    }
    fn new_desc(&self) -> &[u8] {
        &self.prog[NEW + 2..NEW + 52]
    }
    fn init_old(&mut self) {
        self.prog[OLD..OLD + 52].fill(b' ');
    }
    fn init_new(&mut self) {
        self.prog[NEW..NEW + 52].fill(b' ');
    }
    fn enter(&self) -> bool {
        self.c.cdemo_pgm_context() == b"0"
    }
    fn reenter(&self) -> bool {
        reenter(&self.c)
    }
    fn msg_off(&self) -> bool {
        text::is_spaces(&self.return_msg)
    }
    fn msg_is(&self, s: &str) -> bool {
        self.return_msg == lit::<75>(s)
    }
    fn set_msg(&mut self, s: &str) {
        self.return_msg = lit(s);
    }
    fn string_msg(&mut self, parts: &[&[u8]]) {
        text::string_into(&mut self.return_msg, parts);
    }
    fn no_info(&self) -> bool {
        low_or_spaces(&self.info_msg)
    }
    /// INITIALIZE WS-MISC-STORAGE
    fn init_misc(&mut self) {
        self.input_flag = b' ';
        self.datachanged = b' ';
        self.ttyp_flag = b' ';
        self.desc_flag = b' ';
        self.alnum_flag = b' ';
        self.read_flag = b' ';
        self.info_msg = [b' '; 40];
        self.return_msg = [b' '; 75];
        self.string_out = [b' '; 40];
        self.disp_sqlcode = disp_sqlcode(0);
    }
    /// EXEC CICS XCTL PROGRAM(CDEMO-TO-PROGRAM) COMMAREA(CARDDEMO-COMMAREA)
    fn xctl_to_program(&self, t: &mut Task) -> Transfer {
        t.xctl(&text::s(self.c.cdemo_to_program()), Some(&self.c.buf))
    }
}

/// COTRTUPC: maintain one transaction type (CTTU).
pub fn cotrtupc(t: &mut Task) -> Cr {
    let vsam = t.vsam;
    let mut s = Up {
        db: Db2::new(vsam),
        c: CarddemoCommarea::new(),
        prog: vec![b' '; UP_PROG],
        aid: Aid::Enter,
        map: t.map(UP_MAP),
        in_type: vec![],
        in_desc: vec![],
        input_flag: b' ',
        datachanged: b' ',
        ttyp_flag: b' ',
        desc_flag: b' ',
        alnum_flag: b' ',
        read_flag: b' ',
        info_msg: [b' '; 40],
        return_msg: [b' '; 75],
        string_out: [b' '; 40],
        disp_sqlcode: disp_sqlcode(0),
        dcl_type: [0; 2],
        dcl_desc: vec![0; 50],
    };
    up_0000_main(t, &mut s)
}

/// 0000-MAIN
fn up_0000_main(t: &mut Task, s: &mut Up) -> Cr {
    // INITIALIZE CC-WORK-AREA WS-MISC-STORAGE WS-COMMAREA; SET WS-RETURN-MSG-OFF
    s.init_misc();
    let (c0, p0) = split(&t.commarea, UP_PROG);
    if t.eibcalen == 0
        || (c0.cdemo_from_program() == ADMIN_PGM && !reenter(&c0))
        || (c0.cdemo_from_program() == LIST_PGM && !reenter(&c0))
    {
        s.c = CarddemoCommarea::new();
        s.prog = vec![b' '; UP_PROG];
        s.c.set_cdemo_pgm_context(b"0");
        s.set_action(LOW);
    } else {
        s.c = c0;
        s.prog = p0;
    }
    s.aid = store_pfkey(t.eibaid);
    up_0001_check_pfkeys(s);
    let aid = s.aid;
    if (aid == Aid::Pf(12) && s.is(b"SRX"))
        || s.is(b"C")
        || s.is(b"LF")
        || (s.is(b"B") && (text::is_low(&s.prog[OLD..OLD + 52]) || text::is_spaces(&s.prog[OLD..OLD + 52])))
        || s.is(b"76")
    {
        s.c.set_cdemo_pgm_context(b"0");
        s.set_action(LOW);
    }
    if aid == Aid::Pf(3) {
        let to_tran = if low_or_spaces(s.c.cdemo_from_tranid()) { ADMIN_TRAN.as_bytes().to_vec() } else { s.c.cdemo_from_tranid().to_vec() };
        s.c.set_cdemo_to_tranid(&to_tran);
        let to_pgm = if low_or_spaces(s.c.cdemo_from_program()) { ADMIN_PGM.to_vec() } else { s.c.cdemo_from_program().to_vec() };
        s.c.set_cdemo_to_program(&to_pgm);
        s.c.set_cdemo_from_tranid(UP_TRAN.as_bytes());
        s.c.set_cdemo_from_program(UP_PGM.as_bytes());
        s.c.set_cdemo_user_type(b"A");
        s.c.set_cdemo_pgm_context(b"0");
        s.c.set_cdemo_last_mapset(UP_MAPSET.as_bytes());
        s.c.set_cdemo_last_map(UP_MAP.as_bytes());
        t.syncpoint();
        return Err(s.xctl_to_program(t));
    }
    if (!s.reenter() && s.c.cdemo_from_program() == ADMIN_PGM)
        || (!s.reenter() && s.c.cdemo_from_program() == LIST_PGM)
        || (s.enter() && s.not_fetched())
    {
        s.prog = vec![b' '; UP_PROG];
        s.init_misc();
        s.c.set_cdemo_acct_id_n(Dec::ZERO);
        up_3000_send_map(t, s);
        s.c.set_cdemo_pgm_context(b"1");
        s.set_action(LOW);
    } else if aid == Aid::Pf(4) && s.is(b"9") {
        s.set_action(b'8');
        up_9800_delete_processing(t, s);
        up_3000_send_map(t, s);
    } else if aid == Aid::Pf(4) && s.is(b"S") {
        s.set_action(b'9');
        up_3000_send_map(t, s);
    } else if aid == Aid::Pf(5) && s.is(b"X") {
        s.set_action(b'R');
        up_3000_send_map(t, s);
    } else if aid == Aid::Pf(5) && s.is(b"N") {
        up_9600_write_processing(t, s);
        up_3000_send_map(t, s);
    } else if aid == Aid::Pf(12) && s.is(b"N9S") {
        s.read_flag = b'1';
        if let Some(tr) = up_2000_decide_action(t, s) {
            return Err(tr);
        }
        up_3000_send_map(t, s);
    } else if s.msg_is(WS_INVALID_KEY_PRESSED) {
        up_3000_send_map(t, s);
    } else {
        up_1000_process_inputs(t, s);
        if let Some(tr) = up_2000_decide_action(t, s) {
            return Err(tr);
        }
        up_3000_send_map(t, s);
    }
    up_common_return(t, s)
}

/// COMMON-RETURN
fn up_common_return(t: &mut Task, s: &mut Up) -> Cr {
    Err(t.ret(Some(UP_TRAN), Some(&join(&s.c, &s.prog))))
}

/// 0001-CHECK-PFKEYS
fn up_0001_check_pfkeys(s: &mut Up) {
    let a = s.aid;
    let valid = a == Aid::Pf(3)
        || (a == Aid::Enter && !s.is(b"9"))
        || (a == Aid::Pf(4) && s.is(b"S9"))
        || (a == Aid::Pf(5) && (s.is(b"NX") || s.is(b"9876")))
        || (a == Aid::Pf(12) && s.is(b"NSX9R"));
    if !valid && s.msg_off() {
        s.set_msg(WS_INVALID_KEY_PRESSED);
    }
}

/// 1000-PROCESS-INPUTS
fn up_1000_process_inputs(t: &mut Task, s: &mut Up) {
    up_1100_receive_map(t, s);
    up_1150_store_map_in_new(s);
    up_1200_edit_map_inputs(s);
}

/// 1100-RECEIVE-MAP
fn up_1100_receive_map(t: &mut Task, s: &mut Up) {
    s.map = t.receive_map(UP_MAP);
    s.in_type = s.map.get("TRTYPCD").to_vec();
    s.in_desc = s.map.get("TRTYDSC").to_vec();
}

/// `FUNCTION TRIM(x) = y`: the shorter operand padded with spaces.
fn trim_eq(x: &[u8], y: &[u8]) -> bool {
    let a = text::trim(x);
    let n = a.len().max(y.len());
    (0..n).all(|i| a.get(i).copied().unwrap_or(b' ') == y.get(i).copied().unwrap_or(b' '))
}

/// `x = '*' OR x = SPACES`
fn star_or_spaces(x: &[u8]) -> bool {
    (x.first() == Some(&b'*') && text::is_spaces(&x[1..])) || text::is_spaces(x)
}

/// 1150-STORE-MAP-IN-NEW
fn up_1150_store_map_in_new(s: &mut Up) {
    if s.is(b"X") && s.aid != Aid::Pf(5) && trim_eq(&s.in_type, s.new_type()) {
        return;
    }
    s.init_new();
    if star_or_spaces(&s.in_type) {
        s.prog[NEW..NEW + 2].fill(LOW);
    } else {
        let v = text::trim(&s.in_type).to_vec();
        text::mv(&mut s.prog[NEW..NEW + 2], &v);
    }
    if star_or_spaces(&s.in_desc) {
        s.prog[NEW + 2..NEW + 52].fill(LOW);
    } else {
        let v = text::trim(&s.in_desc).to_vec();
        text::mv(&mut s.prog[NEW + 2..NEW + 52], &v);
    }
}

/// 1200-EDIT-MAP-INPUTS
fn up_1200_edit_map_inputs(s: &mut Up) {
    s.input_flag = b'0';
    if s.is(b"X") && trim_eq(&s.in_type, s.new_type()) {
        if s.aid != Aid::Pf(5) {
            s.set_action(LOW);
        }
        s.ttyp_flag = LOW;
        return;
    }
    if !s.is(b"RN") {
        up_1210_edit_trantype(s);
        if s.ttyp_flag == b'B' {
            if s.msg_off() {
                s.set_msg(NO_SEARCH_CRITERIA_RECEIVED);
            }
            s.set_action(LOW);
            return;
        }
        if s.ttyp_flag == b'0' {
            s.set_action(b'K');
            s.set_action(LOW);
            return;
        }
        if s.not_fetched() {
            return;
        }
    }
    s.ttyp_flag = LOW;
    up_1205_compare_old_new(s);
    if s.datachanged == b'0' || s.is(b"NC") {
        s.desc_flag = LOW;
        return;
    }
    s.set_action(b'E');
    let desc = s.new_desc().to_vec();
    up_1230_edit_alphanum_reqd(s, "Transaction Desc", &desc, 50);
    s.desc_flag = s.alnum_flag;
    if s.input_flag != b'1' {
        s.set_action(b'N');
    }
}

/// 1205-COMPARE-OLD-NEW
fn up_1205_compare_old_new(s: &mut Up) {
    s.datachanged = b'0';
    let (nt, ot) = (text::upper(s.new_type()), text::upper(s.old_type()));
    let (nd, od) = (text::upper(text::trim(s.new_desc())), text::upper(text::trim(s.old_desc())));
    if nt == ot && trim_eq(&nd, &od) && nd.len() == od.len() {
        if s.msg_off() {
            s.set_msg(NO_CHANGES_DETECTED);
        }
    } else if s.msg_off() {
        s.datachanged = b'1';
    }
}

/// 1210-EDIT-TRANTYPE
fn up_1210_edit_trantype(s: &mut Up) {
    s.ttyp_flag = b'0';
    let v = s.new_type().to_vec();
    up_1245_edit_num_reqd(s, "Tran Type code", &v, 2);
    s.ttyp_flag = s.alnum_flag;
    if s.ttyp_flag == LOW {
        // COMPUTE WS-EDIT-NUMERIC-2 (PIC 99) = NUMVAL(...): the integer part, modulo 100, unsigned
        let n = text::numval(s.new_type()).trunc().abs();
        let n = cobol::numeric::to_i64(n) % 100;
        let edited = format!("{n:02}");
        text::mv(&mut s.prog[NEW..NEW + 2], edited.as_bytes());
    }
}

/// The value as WS-EDIT-ALPHANUM-ONLY(1:len) sees it (MOVE to the 256-byte field pads with spaces).
fn alnum_area(v: &[u8], len: usize) -> Vec<u8> {
    let mut a = vec![b' '; 256];
    text::mv(&mut a, v);
    a.truncate(len);
    a
}

/// 1230-EDIT-ALPHANUM-REQD
fn up_1230_edit_alphanum_reqd(s: &mut Up, name: &str, v: &[u8], len: usize) {
    s.alnum_flag = b'0';
    let mut a = alnum_area(v, len);
    if text::is_low(&a) || text::is_spaces(&a) || text::trim(&a).is_empty() {
        s.input_flag = b'1';
        s.alnum_flag = b'B';
        if s.msg_off() {
            s.string_msg(&[name.trim().as_bytes(), b" must be supplied."]);
        }
        return;
    }
    let from = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    text::inspect_converting(&mut a, from, &[b' '; 62]);
    if text::trim(&a).is_empty() {
        s.alnum_flag = LOW;
    } else {
        s.input_flag = b'1';
        s.alnum_flag = b'0';
        if s.msg_off() {
            s.string_msg(&[name.trim().as_bytes(), b" can have numbers or alphabets only."]);
        }
    }
}

/// 1245-EDIT-NUM-REQD
fn up_1245_edit_num_reqd(s: &mut Up, name: &str, v: &[u8], len: usize) {
    s.alnum_flag = b'0';
    let a = alnum_area(v, len);
    if text::is_low(&a) || text::is_spaces(&a) || text::trim(&a).is_empty() {
        s.input_flag = b'1';
        s.alnum_flag = b'B';
        if s.msg_off() {
            s.string_msg(&[name.trim().as_bytes(), b" must be supplied."]);
        }
        return;
    }
    if text::test_numval(&a) != 0 {
        s.input_flag = b'1';
        s.alnum_flag = b'0';
        if s.msg_off() {
            s.string_msg(&[name.trim().as_bytes(), b" must be numeric."]);
        }
        return;
    }
    if text::numval(&a).is_zero() {
        s.input_flag = b'1';
        s.alnum_flag = b'0';
        if s.msg_off() {
            s.string_msg(&[name.trim().as_bytes(), b" must not be zero."]);
        }
        return;
    }
    s.alnum_flag = LOW;
}

/// 2000-DECIDE-ACTION. Returns the abend of ABEND-ROUTINE for an unexpected state.
fn up_2000_decide_action(t: &mut Task, s: &mut Up) -> Option<Transfer> {
    let aid = s.aid;
    if s.not_fetched() || aid == Aid::Pf(12) {
        if s.ttyp_flag == LOW {
            s.return_msg = [b' '; 75];
            up_9000_read_trantype(s);
            if s.read_flag == b'1' {
                s.set_action(b'S');
            } else {
                s.set_action(b'X');
            }
        } else if s.is(b"9") {
            s.set_msg(WS_DELETE_WAS_CANCELLED);
            s.set_action(LOW);
        } else if s.is(b"N") {
            s.set_msg(WS_UPDATE_WAS_CANCELLED);
            s.set_action(b'B');
        } else {
            s.set_action(LOW);
        }
    } else if s.is(b"9") && aid == Aid::Pf(12) {
        s.set_action(b'9');
    } else if s.is(b"S") {
        if !(s.input_flag == b'1' || s.msg_is(NO_CHANGES_DETECTED) || s.msg_is(WS_INVALID_KEY)) {
            s.set_action(b'N');
        }
    } else if s.is(b"E") {
    } else if s.is(b"B") {
        s.set_action(b'E');
    } else if s.is(b"K") {
    } else if aid == Aid::Pf(5) && s.is(b"X") {
        s.set_action(b'R');
    } else if s.is(b"N") {
    } else if s.is(b"C") {
        s.set_action(b'S');
        if low_or_spaces(s.c.cdemo_from_tranid()) {
            s.c.set_cdemo_acct_id_n(Dec::ZERO);
            s.c.set_cdemo_card_num_n(Dec::ZERO);
            s.c.set_cdemo_acct_status(&[LOW]);
        }
    } else {
        return Some(abend_routine(t, UP_PGM, b"", "UNEXPECTED DATA SCENARIO"));
    }
    None
}

/// 3000-SEND-MAP
fn up_3000_send_map(t: &mut Task, s: &mut Up) {
    up_3100_screen_init(t, s);
    up_3200_setup_screen_vars(s);
    up_3250_setup_infomsg(s);
    up_3300_setup_screen_attrs(s);
    up_3390_setup_infomsg_attrs(s);
    up_3391_setup_pfkey_attrs(s);
    t.send_map(&s.map, true);
}

/// 3100-SCREEN-INIT
fn up_3100_screen_init(t: &mut Task, s: &mut Up) {
    s.map = t.map(UP_MAP);
    s.map.clear();
    header(&mut s.map, UP_TRAN, UP_PGM);
}

/// 3200-SETUP-SCREEN-VARS
fn up_3200_setup_screen_vars(s: &mut Up) {
    if s.enter() {
        return;
    }
    if s.not_fetched() {
        // 3201-SHOW-INITIAL-VALUES
        s.map.set_low("TRTYPCD");
    } else if s.is(b"S976B") {
        s.init_new();
        up_3202_show_original_values(s);
    } else if s.is(b"ENLFXKRC") {
        // 3203-SHOW-UPDATED-VALUES
        let (ty, de) = (s.new_type().to_vec(), s.new_desc().to_vec());
        s.map.set("TRTYPCD", &ty);
        s.map.set("TRTYDSC", &de);
    } else {
        s.init_new();
        up_3202_show_original_values(s);
    }
}

/// 3202-SHOW-ORIGINAL-VALUES
fn up_3202_show_original_values(s: &mut Up) {
    s.desc_flag = LOW;
    let (ty, de) = (s.old_type().to_vec(), s.old_desc().to_vec());
    s.map.set("TRTYPCD", &ty);
    s.map.set("TRTYDSC", &de);
}

/// 3250-SETUP-INFOMSG
fn up_3250_setup_infomsg(s: &mut Up) {
    let old_blank = text::is_low(s.old_type()) || text::is_spaces(s.old_type());
    let info = if s.enter() || s.not_fetched() || s.is(b"K") {
        Some(PROMPT_FOR_SEARCH_KEYS)
    } else if s.is(b"X") {
        Some(PROMPT_CREATE_NEW_RECORD)
    } else if s.is(b"S") || (s.is(b"B") && old_blank) {
        Some(PROMPT_FOR_SEARCH_KEYS)
    } else if s.is(b"BE") {
        Some(PROMPT_FOR_CHANGES)
    } else if s.is(b"9") {
        Some(PROMPT_DELETE_CONFIRM)
    } else if s.is(b"6") {
        Some(INFORM_FAILURE)
    } else if s.is(b"7") {
        Some(CONFIRM_DELETE_SUCCESS)
    } else if s.is(b"R") {
        Some(PROMPT_FOR_NEWDATA)
    } else if s.is(b"N") {
        Some(PROMPT_FOR_CONFIRMATION)
    } else if s.is(b"C") {
        Some(CONFIRM_UPDATE_SUCCESS)
    } else if s.is(b"LF") {
        Some(INFORM_FAILURE)
    } else if s.no_info() {
        Some(PROMPT_FOR_SEARCH_KEYS)
    } else {
        None
    };
    if let Some(i) = info {
        s.info_msg = lit(i);
    }
    // center the message: WS-STRING-MID = (40 - length)/2 + 1
    let len = text::trim(&s.info_msg).len();
    let mid = (40 - len) / 2 + 1;
    let src = s.info_msg[..len].to_vec();
    s.string_out[mid - 1..mid - 1 + len].copy_from_slice(&src);
    let out = s.string_out;
    s.map.set("INFOMSG", &out);
    let msg = s.return_msg;
    s.map.set("ERRMSG", &msg);
}

/// 3300-SETUP-SCREEN-ATTRS
fn up_3300_setup_screen_attrs(s: &mut Up) {
    // 3310-PROTECT-ALL-ATTRS
    for f in ["TRTYPCD", "TRTYDSC", "INFOMSG"] {
        s.map.attr(f, AttrByte::ProtFset);
    }
    let old_blank = text::is_low(s.old_type()) || text::is_spaces(s.old_type());
    if s.not_fetched() || s.is(b"KX") || (s.is(b"B") && old_blank) {
        s.map.attr("TRTYPCD", AttrByte::UnprotFset);
    } else if s.is(b"SERB") {
        // 3320-UNPROTECT-FEW-ATTRS
        s.map.attr("TRTYDSC", AttrByte::UnprotFset);
        s.map.attr("INFOMSG", AttrByte::ProtFset);
    } else if s.is(b"NC9876") {
    } else {
        s.map.attr("TRTYPCD", AttrByte::UnprotFset);
    }
    if s.not_fetched() || s.is(b"XK") || s.ttyp_flag == b'0' || s.ttyp_flag == b'B' || s.is(b"C") || (s.is(b"B") && old_blank) {
        s.map.cursor("TRTYPCD");
    } else if s.is(b"R")
        || s.msg_is(NO_CHANGES_DETECTED)
        || s.desc_flag == b'0'
        || s.desc_flag == b'B'
        || s.is(b"ENLF")
        || s.is(b"B")
        || s.is(b"S")
    {
        s.map.cursor("TRTYDSC");
    } else {
        s.map.cursor("TRTYPCD");
    }
    if s.ttyp_flag == b'0' || s.is(b"6") {
        s.map.color("TRTYPCD", Color::Red);
    }
    if s.ttyp_flag == b'B' && s.reenter() {
        s.map.set_str("TRTYPCD", "*");
        s.map.color("TRTYPCD", Color::Red);
    }
    if s.not_fetched() || s.is(b"XK") || s.ttyp_flag == b'B' || s.ttyp_flag == b'0' {
        return;
    }
    // CSSETATY for DESCRIPTION / TRTYDSC
    if (s.desc_flag == b'0' || s.desc_flag == b'B') && s.reenter() {
        s.map.color("TRTYDSC", Color::Red);
        if s.desc_flag == b'B' {
            s.map.set_str("TRTYDSC", "*");
        }
    }
}

/// 3390-SETUP-INFOMSG-ATTRS
fn up_3390_setup_infomsg_attrs(s: &mut Up) {
    let a = if s.no_info() { AttrByte::Dark } else { AttrByte::AskipBright };
    s.map.attr("INFOMSG", a);
}

/// 3391-SETUP-PFKEY-ATTRS
fn up_3391_setup_pfkey_attrs(s: &mut Up) {
    s.map.attr("FKEYS", if s.is(b"9") { AttrByte::Dark } else { AttrByte::AskipBright });
    if s.is(b"S9") {
        s.map.attr("FKEY04", AttrByte::AskipBright);
    }
    if s.is(b"NX") {
        s.map.attr("FKEY05", AttrByte::AskipBright);
    }
    if s.is(b"NSX9R") {
        s.map.attr("FKEY12", AttrByte::AskipBright);
    }
}

/// 9000-READ-TRANTYPE
fn up_9000_read_trantype(s: &mut Up) {
    s.init_old();
    s.info_msg = [b' '; 40];
    up_9100_get_transaction_type(s);
    if s.ttyp_flag == b'0' {
        return;
    }
    up_9500_store_fetched_data(s);
}

/// 9100-GET-TRANSACTION-TYPE
fn up_9100_get_transaction_type(s: &mut Up) {
    s.dcl_type.copy_from_slice(&s.prog[NEW..NEW + 2]);
    let (ca, row) = s.db.select_type(&s.dcl_type);
    s.disp_sqlcode = disp_sqlcode(ca.sqlcode);
    if ca.sqlcode == 0 {
        if let Some(r) = row {
            s.dcl_type = r.tr_type;
            s.dcl_desc = r.description;
        }
        s.read_flag = b'1';
    } else if ca.sqlcode == 100 {
        s.input_flag = b'1';
        s.ttyp_flag = b'0';
        if s.msg_off() {
            s.set_msg(WS_RECORD_NOT_FOUND);
        }
    } else if ca.sqlcode < 0 {
        s.input_flag = b'1';
        s.ttyp_flag = b'0';
        if s.msg_off() {
            let d = s.disp_sqlcode.clone();
            s.string_msg(&[b"Error accessing:", b" TRANSACTION_TYPE table. SQLCODE:", d.as_bytes(), b":", &sqlerrm(&ca)]);
        }
    }
}

/// 9500-STORE-FETCHED-DATA
fn up_9500_store_fetched_data(s: &mut Up) {
    s.init_old();
    s.prog[OLD..OLD + 2].copy_from_slice(&s.dcl_type);
    let d = s.dcl_desc.clone();
    text::mv(&mut s.prog[OLD + 2..OLD + 52], &d);
}

/// 9600-WRITE-PROCESSING
fn up_9600_write_processing(t: &mut Task, s: &mut Up) {
    s.dcl_type.copy_from_slice(&s.prog[NEW..NEW + 2]);
    // MOVE FUNCTION TRIM(desc) TO DCL-TR-DESCRIPTION-TEXT; DCL-TR-DESCRIPTION-LEN = LENGTH OF the 50-byte field
    let mut text50 = vec![b' '; 50];
    text::mv(&mut text50, text::trim(s.new_desc()));
    s.dcl_desc = text50;
    let ca = s.db.update_type(&s.dcl_type, &s.dcl_desc);
    s.disp_sqlcode = disp_sqlcode(ca.sqlcode);
    if ca.sqlcode == 0 {
        t.syncpoint();
    } else if ca.sqlcode == 100 {
        up_9700_insert_record(t, s);
    } else if ca.sqlcode == -911 {
        s.input_flag = b'1';
        if s.msg_off() {
            s.set_msg(COULD_NOT_LOCK_REC_FOR_UPDATE);
        }
    } else if ca.sqlcode < 0 {
        s.set_msg(TABLE_UPDATE_FAILED);
        let d = s.disp_sqlcode.clone();
        s.string_msg(&[b"Error updating:", b" TRANSACTION_TYPE Table. SQLCODE:", d.as_bytes(), b":", &sqlerrm(&ca)]);
    }
    // the 88-levels compare the whole message: after a STRING over TABLE-UPDATE-FAILED it no longer matches
    if s.msg_is(COULD_NOT_LOCK_REC_FOR_UPDATE) {
        s.set_action(b'L');
    } else if s.msg_is(TABLE_UPDATE_FAILED) {
        s.set_action(b'F');
    } else if s.msg_is(DATA_WAS_CHANGED_BEFORE_UPDATE) {
        s.set_action(b'S');
    } else {
        s.set_action(b'C');
    }
}

/// 9700-INSERT-RECORD (WS-DISP-SQLCODE still holds the UPDATE's SQLCODE)
fn up_9700_insert_record(t: &mut Task, s: &mut Up) {
    let ca = s.db.insert_type(&s.dcl_type, &s.dcl_desc);
    if ca.sqlcode == 0 {
        t.syncpoint();
    } else {
        s.set_msg(TABLE_UPDATE_FAILED);
        let d = s.disp_sqlcode.clone();
        s.string_msg(&[b"Error inserting record into:", b" TRANSACTION_TYPE Table. SQLCODE:", d.as_bytes(), b":", &sqlerrm(&ca)]);
    }
}

/// 9800-DELETE-PROCESSING
fn up_9800_delete_processing(t: &mut Task, s: &mut Up) {
    s.dcl_type.copy_from_slice(&s.prog[OLD..OLD + 2]);
    let ca = s.db.delete_type(&s.dcl_type);
    s.disp_sqlcode = disp_sqlcode(ca.sqlcode);
    let d = s.disp_sqlcode.clone();
    if ca.sqlcode == 0 {
        s.set_action(b'7');
        t.syncpoint();
    } else if ca.sqlcode == -532 {
        s.set_msg(RECORD_DELETE_FAILED);
        let e = sqlerrm(&ca);
        s.string_msg(&[b"Please delete associated child records first:", b"SQLCODE :", d.as_bytes(), b":", &e, &e]);
    } else {
        s.set_msg(RECORD_DELETE_FAILED);
        s.set_action(b'6');
        s.string_msg(&[b"Delete failed with message:", b"SQLCODE :", d.as_bytes(), b":", &sqlerrm(&ca)]);
    }
}
