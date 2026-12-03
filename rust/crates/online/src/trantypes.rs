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
    // The test reads CARDDEMO-COMMAREA in WORKING-STORAGE before DFHCOMMAREA is moved there: in a task's fresh
    // storage (binary zeros) neither program name matches, so only EIBCALEN = 0 takes this branch.
    let fresh = CarddemoCommarea::from_bytes(&[0u8; CarddemoCommarea::LEN]);
    if t.eibcalen == 0
        || (fresh.cdemo_from_program() == ADMIN_PGM && !reenter(&fresh))
        || (fresh.cdemo_from_program() == LIST_PGM && !reenter(&fresh))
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

// ================================================================================================ COTRTLIC

const LI_PGM: &str = "COTRTLIC";
const LI_TRAN: &str = "CTLI";
const LI_MAPSET: &str = "COTRTLI";
const LI_MAP: &str = "CTRTLIA";
const UPD_PGM: &str = "COTRTUPC";
const UPD_TRAN: &[u8] = b"CTTU";
const MAX_LINES: usize = 7;

/// WS-THIS-PROGCOMMAREA
const LI_PROG: usize = 427;
const CA_TYPE_CD: usize = 0;
const CA_TYPE_DESC: usize = 2;
const CA_ROWS: usize = 52;
const CA_ROW_SELECTED: usize = 416;
const CA_LAST_TR_CODE: usize = 418;
const CA_FIRST_TR_CODE: usize = 420;
const CA_SCREEN_NUM: usize = 422;
const CA_LAST_PAGE_DISPLAYED: usize = 423;
const CA_NEXT_PAGE_IND: usize = 424;
const CA_DELETE_FLAG: usize = 425;
const CA_UPDATE_FLAG: usize = 426;

/// INITIALIZE WS-THIS-PROGCOMMAREA (the rows under the FILLER group are initialised too, as GnuCOBOL does).
fn li_init_prog() -> Vec<u8> {
    let mut p = vec![b' '; LI_PROG];
    p[CA_ROW_SELECTED..CA_ROW_SELECTED + 2].fill(0);
    p[CA_SCREEN_NUM] = b'0';
    p[CA_LAST_PAGE_DISPLAYED] = b'0';
    p
}

const INFORM_REC_ACTIONS: &str = "Type U to update, D to delete any record";
const INFORM_DELETE: &str = "Delete HIGHLIGHTED row ? Press F10 to confirm";
const INFORM_UPDATE: &str = "Update HIGHLIGHTED row. Press F10 to save";
const INFORM_DELETE_SUCCESS: &str = "HIGHLIGHTED row deleted.Hit Enter to continue";
const INFORM_UPDATE_SUCCESS: &str = "HIGHLIGHTED row was updated";
const EXIT_MESSAGE: &str = "PF03 pressed. Exiting";
const MESG_NO_RECORDS_FOUND: &str = "No records found for this search condition.";
const MESG_NO_MORE_RECORDS: &str = "No more pages for these search conditions";
const MESG_MORE_THAN_1_ACTION: &str = "Please select only 1 action";
const MESG_INVALID_ACTION_CODE: &str = "Action code selected is invalid";
const MESG_NO_CHANGES_DETECTED: &str = "No change detected with respect to database values.";

struct Li<'a> {
    db: Db2<'a>,
    c: CarddemoCommarea,
    prog: Vec<u8>,
    aid: Aid,
    eibcalen: usize,
    map: Map,
    // WS-MISC-STORAGE (INITIALIZEd at the start of every task: alphanumeric items to spaces)
    input_flag: u8,
    type_flag: u8,
    desc_flag: u8,
    typefilter_changed: u8,
    descfilter_changed: u8,
    delete_status: u8,
    update_status: u8,
    row_selection_changed: u8,
    bad_selection: u8,
    array_desc_flags: u8,
    datachanged: u8,
    alnum_flag: u8,
    records_count: i64,
    in_rows: [([u8; 2], [u8; 50]); MAX_LINES],
    edit_select: [u8; MAX_LINES],
    select_errors: [u8; MAX_LINES],
    i_selected: usize,
    actions_requested: i64,
    deletes_requested: i64,
    updates_requested: i64,
    valid_actions: i64,
    protect_rows: u8,
    long_msg: Vec<u8>,
    info_msg: [u8; 45],
    return_msg: [u8; 75],
    string_out: [u8; 45],
    start_key: [u8; 2],
    type_cd_filter: [u8; 2],
    type_desc_filter: [u8; 52],
    in_type_cd: [u8; 2],
    in_type_desc: [u8; 50],
    row_number: usize,
    // CSDB2RWY
    disp_sqlcode: String,
    db2_error: bool,
    current_action: [u8; 72],
    dsntiac_err_msg: [u8; 10],
    dsntiac_err_cd: [u8; 2],
    dsntiac_fmtd: Vec<u8>,
    dsntiac_mesg_len: i16,
    // DCLTRANSACTION-TYPE
    dcl_type: [u8; 2],
    dcl_desc: [u8; 50],
    fwd: db2::TypeCursor,
    bwd: db2::TypeCursor,
}

impl Li<'_> {
    fn init_misc(&mut self) {
        self.input_flag = b' ';
        self.type_flag = b' ';
        self.desc_flag = b' ';
        self.typefilter_changed = b' ';
        self.descfilter_changed = b' ';
        self.delete_status = b' ';
        self.update_status = b' ';
        self.row_selection_changed = b' ';
        self.bad_selection = b' ';
        self.array_desc_flags = b' ';
        self.datachanged = b' ';
        self.alnum_flag = b' ';
        self.records_count = 0;
        self.in_rows = [([b' '; 2], [b' '; 50]); MAX_LINES];
        self.edit_select = [b' '; MAX_LINES];
        self.select_errors = [b' '; MAX_LINES];
        self.i_selected = 0;
        self.actions_requested = 0;
        self.deletes_requested = 0;
        self.updates_requested = 0;
        self.valid_actions = 0;
        self.protect_rows = b' ';
        self.long_msg = vec![b' '; 800];
        self.info_msg = [b' '; 45];
        self.return_msg = [b' '; 75];
        self.string_out = [b' '; 45];
        self.start_key = [b' '; 2];
        self.type_cd_filter = [b' '; 2];
        self.type_desc_filter = [b' '; 52];
        self.in_type_cd = [b' '; 2];
        self.in_type_desc = [b' '; 50];
        self.row_number = 0;
        self.disp_sqlcode = disp_sqlcode(0);
        self.db2_error = false;
        self.current_action = [b' '; 72];
        self.dsntiac_err_msg = [b' '; 10];
        self.dsntiac_err_cd = [b' '; 2];
        self.dsntiac_fmtd = vec![b' '; 720];
        self.dsntiac_mesg_len = 0;
    }
    fn reenter(&self) -> bool {
        reenter(&self.c)
    }
    fn enter_ctx(&self) -> bool {
        self.c.cdemo_pgm_context() == b"0"
    }
    fn came_from_this(&self) -> bool {
        self.c.cdemo_from_program() == LI_PGM.as_bytes()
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
    fn no_info(&self) -> bool {
        low_or_spaces(&self.info_msg)
    }
    fn input_ok(&self) -> bool {
        matches!(self.input_flag, b'0' | b' ' | LOW)
    }
    /// WS-CA-ROW-TR-CODE-OUT(i) / WS-CA-ROW-TR-DESC-OUT(i), i 1-based
    fn ca_row(&self, i: usize) -> &[u8] {
        &self.prog[CA_ROWS + (i - 1) * 52..CA_ROWS + i * 52]
    }
    fn ca_code(&self, i: usize) -> &[u8] {
        &self.ca_row(i)[..2]
    }
    fn ca_desc(&self, i: usize) -> &[u8] {
        &self.ca_row(i)[2..]
    }
    fn set_ca_row(&mut self, i: usize, code: &[u8], desc: &[u8]) {
        let o = CA_ROWS + (i - 1) * 52;
        text::mv(&mut self.prog[o..o + 2], code);
        text::mv(&mut self.prog[o + 2..o + 52], desc);
    }
    fn code_at(&self, off: usize) -> [u8; 2] {
        [self.prog[off], self.prog[off + 1]]
    }
    /// PIC 9(1) as a number (the digit's low half, as both compilers read it)
    fn digit(&self, off: usize) -> u8 {
        self.prog[off] & 0x0F
    }
    fn first_page(&self) -> bool {
        self.digit(CA_SCREEN_NUM) == 1
    }
    fn only_one_valid(&self) -> bool {
        self.valid_actions == 1
    }
    fn filter(&self) -> db2::TypeFilter {
        db2::TypeFilter {
            type_flag: vec![self.type_flag],
            type_cd: self.type_cd_filter.to_vec(),
            desc_flag: vec![self.desc_flag],
            desc_filter: self.type_desc_filter.to_vec(),
        }
    }
    /// INITIALIZE CARDDEMO-COMMAREA WS-THIS-PROGCOMMAREA WS-MISC-STORAGE
    fn init_all(&mut self) {
        self.c = CarddemoCommarea::new();
        self.prog = li_init_prog();
        self.init_misc();
    }
}

/// COTRTLIC: list, update and delete transaction types (CTLI).
pub fn cotrtlic(t: &mut Task) -> Cr {
    let vsam = t.vsam;
    let mut s = Li {
        db: Db2::new(vsam),
        c: CarddemoCommarea::new(),
        prog: li_init_prog(),
        aid: Aid::Enter,
        eibcalen: t.eibcalen,
        map: t.map(LI_MAP),
        input_flag: b' ',
        type_flag: b' ',
        desc_flag: b' ',
        typefilter_changed: b' ',
        descfilter_changed: b' ',
        delete_status: b' ',
        update_status: b' ',
        row_selection_changed: b' ',
        bad_selection: b' ',
        array_desc_flags: b' ',
        datachanged: b' ',
        alnum_flag: b' ',
        records_count: 0,
        in_rows: [([b' '; 2], [b' '; 50]); MAX_LINES],
        edit_select: [b' '; MAX_LINES],
        select_errors: [b' '; MAX_LINES],
        i_selected: 0,
        actions_requested: 0,
        deletes_requested: 0,
        updates_requested: 0,
        valid_actions: 0,
        protect_rows: b' ',
        long_msg: vec![],
        info_msg: [b' '; 45],
        return_msg: [b' '; 75],
        string_out: [b' '; 45],
        start_key: [b' '; 2],
        type_cd_filter: [b' '; 2],
        type_desc_filter: [b' '; 52],
        in_type_cd: [b' '; 2],
        in_type_desc: [b' '; 50],
        row_number: 0,
        disp_sqlcode: String::new(),
        db2_error: false,
        current_action: [b' '; 72],
        dsntiac_err_msg: [b' '; 10],
        dsntiac_err_cd: [b' '; 2],
        dsntiac_fmtd: vec![],
        dsntiac_mesg_len: 0,
        dcl_type: [b' '; 2],
        dcl_desc: [b' '; 50],
        fwd: db2::TypeCursor::new(db2::TypeCursorKind::Forward),
        bwd: db2::TypeCursor::new(db2::TypeCursorKind::Backward),
    };
    li_0000_main(t, &mut s)
}

/// 0000-MAIN
fn li_0000_main(t: &mut Task, s: &mut Li) -> Cr {
    s.init_misc();
    if t.eibcalen == 0 {
        s.c = CarddemoCommarea::new();
        s.prog = li_init_prog();
        s.c.set_cdemo_from_tranid(LI_TRAN.as_bytes());
        s.c.set_cdemo_from_program(LI_PGM.as_bytes());
        s.c.set_cdemo_user_type(b"A");
        s.c.set_cdemo_pgm_context(b"0");
        s.c.set_cdemo_last_map(LI_MAP.as_bytes());
        s.c.set_cdemo_last_mapset(LI_MAPSET.as_bytes());
        s.prog[CA_SCREEN_NUM] = b'1';
        s.prog[CA_LAST_PAGE_DISPLAYED] = b'9';
    } else {
        let (c, p) = split(&t.commarea, LI_PROG);
        s.c = c;
        s.prog = p;
    }
    s.aid = store_pfkey(t.eibaid);
    if (s.enter_ctx() && !s.came_from_this()) || (s.aid == Aid::Pf(3) && s.c.cdemo_from_tranid() == UPD_TRAN) {
        s.prog = li_init_prog();
        s.c.set_cdemo_pgm_context(b"0");
        s.aid = Aid::Enter;
        s.c.set_cdemo_last_map(LI_MAP.as_bytes());
        s.prog[CA_SCREEN_NUM] = b'1';
        s.prog[CA_LAST_PAGE_DISPLAYED] = b'9';
    }
    if t.eibcalen > 0 && s.came_from_this() {
        li_1000_receive_map(t, s);
    }
    let a = s.aid;
    let valid = a == Aid::Enter
        || a == Aid::Pf(2)
        || a == Aid::Pf(3)
        || a == Aid::Pf(7)
        || a == Aid::Pf(8)
        || (a == Aid::Pf(10) && s.prog[CA_DELETE_FLAG] == b'Y')
        || (a == Aid::Pf(10) && s.prog[CA_UPDATE_FLAG] == b'Y');
    if !valid {
        s.aid = Aid::Enter;
    }
    if s.aid == Aid::Pf(3) {
        let ft = s.c.cdemo_from_tranid().to_vec();
        let to_tran = if low_or_spaces(&ft) || ft == LI_TRAN.as_bytes() { ADMIN_TRAN.as_bytes().to_vec() } else { ft };
        s.c.set_cdemo_to_tranid(&to_tran);
        let fp = s.c.cdemo_from_program().to_vec();
        let to_pgm = if low_or_spaces(&fp) || fp == LI_PGM.as_bytes() { ADMIN_PGM.to_vec() } else { fp };
        s.c.set_cdemo_to_program(&to_pgm);
        s.c.set_cdemo_from_tranid(LI_TRAN.as_bytes());
        s.c.set_cdemo_from_program(LI_PGM.as_bytes());
        s.c.set_cdemo_user_type(b"A");
        s.c.set_cdemo_pgm_context(b"0");
        s.c.set_cdemo_last_mapset(LI_MAPSET.as_bytes());
        s.c.set_cdemo_last_map(LI_MAP.as_bytes());
        t.syncpoint();
        return Err(t.xctl(&text::s(s.c.cdemo_to_program()), Some(&s.c.buf)));
    }
    if s.aid == Aid::Pf(2) && s.came_from_this() {
        s.c.set_cdemo_from_tranid(LI_TRAN.as_bytes());
        s.c.set_cdemo_from_program(LI_PGM.as_bytes());
        s.c.set_cdemo_user_type(b"U");
        s.c.set_cdemo_pgm_context(b"0");
        s.c.set_cdemo_last_mapset(LI_MAPSET.as_bytes());
        s.c.set_cdemo_last_map(LI_MAP.as_bytes());
        s.c.set_cdemo_to_program(UPD_PGM.as_bytes());
        s.set_msg(EXIT_MESSAGE);
        return Err(t.xctl(UPD_PGM, Some(&s.c.buf)));
    }
    if s.aid != Aid::Pf(8) {
        s.prog[CA_LAST_PAGE_DISPLAYED] = b'9';
    }
    if s.aid == Aid::Pf(10)
        && !((s.prog[CA_DELETE_FLAG] == b'Y' || s.prog[CA_UPDATE_FLAG] == b'Y')
            && s.typefilter_changed == LOW
            && s.descfilter_changed == LOW
            && s.row_selection_changed == LOW)
    {
        s.aid = Aid::Enter;
    }
    li_9998_priming_query(s);
    if s.db2_error {
        // SEND-LONG-TEXT: SEND TEXT FROM(WS-LONG-MSG) ERASE, RETURN
        t.send_text(&s.long_msg);
        return Err(t.ret(None, None));
    }
    let aid = s.aid;
    if !s.input_ok() {
        s.c.set_cdemo_from_program(LI_PGM.as_bytes());
        s.c.set_cdemo_last_mapset(LI_MAPSET.as_bytes());
        s.c.set_cdemo_last_map(LI_MAP.as_bytes());
        s.start_key = s.code_at(CA_FIRST_TR_CODE);
        if s.type_flag != b'0' && s.desc_flag != b'0' {
            li_8000_read_forward(s);
        }
        li_2000_send_map(t, s);
    } else if aid == Aid::Pf(7) && s.first_page() {
        s.start_key = s.code_at(CA_FIRST_TR_CODE);
        li_8000_read_forward(s);
        li_2000_send_map(t, s);
    } else if aid == Aid::Pf(3) || (s.reenter() && !s.came_from_this()) {
        s.init_all();
        s.c.set_cdemo_from_tranid(LI_TRAN.as_bytes());
        s.c.set_cdemo_from_program(LI_PGM.as_bytes());
        s.c.set_cdemo_last_map(LI_MAP.as_bytes());
        s.c.set_cdemo_last_mapset(LI_MAPSET.as_bytes());
        s.c.set_cdemo_user_type(b"A");
        s.c.set_cdemo_pgm_context(b"0");
        s.prog[CA_SCREEN_NUM] = b'1';
        s.prog[CA_LAST_PAGE_DISPLAYED] = b'9';
        s.start_key = s.code_at(CA_FIRST_TR_CODE);
        li_8000_read_forward(s);
        li_2000_send_map(t, s);
    } else if aid == Aid::Pf(8) && s.prog[CA_NEXT_PAGE_IND] == b'Y' {
        s.start_key = s.code_at(CA_LAST_TR_CODE);
        s.prog[CA_SCREEN_NUM] = b'0' + (s.digit(CA_SCREEN_NUM) + 1) % 10;
        li_8000_read_forward(s);
        s.edit_select = [b' '; MAX_LINES];
        li_2000_send_map(t, s);
    } else if aid == Aid::Pf(7) && !s.first_page() {
        s.start_key = s.code_at(CA_FIRST_TR_CODE);
        // SUBTRACT 1 FROM a PIC 9(1): the sign is lost
        s.prog[CA_SCREEN_NUM] = b'0' + (s.digit(CA_SCREEN_NUM) as i16 - 1).unsigned_abs() as u8 % 10;
        li_8100_read_backwards(s);
        s.edit_select = [b' '; MAX_LINES];
        li_2000_send_map(t, s);
    } else if aid == Aid::Enter && s.deletes_requested > 0 && s.came_from_this() {
        s.start_key = s.code_at(CA_FIRST_TR_CODE);
        if s.type_flag != b'0' && s.desc_flag != b'0' {
            li_8000_read_forward(s);
        }
        li_2000_send_map(t, s);
    } else if aid == Aid::Pf(10) && s.deletes_requested > 0 && s.came_from_this() {
        li_9300_delete_record(t, s);
        s.delete_status = if s.prog[CA_DELETE_FLAG] == LOW { b'Y' } else { LOW };
        li_2000_send_map(t, s);
        if s.delete_status == b'Y' {
            s.init_all();
            s.c.set_cdemo_pgm_context(b"0");
            s.prog[CA_SCREEN_NUM] = b'1';
            s.prog[CA_LAST_PAGE_DISPLAYED] = b'9';
        }
    } else if aid == Aid::Enter && s.updates_requested > 0 && s.came_from_this() {
        s.start_key = s.code_at(CA_FIRST_TR_CODE);
        if s.type_flag != b'0' && s.desc_flag != b'0' {
            li_8000_read_forward(s);
        }
        li_2000_send_map(t, s);
    } else if aid == Aid::Pf(10) && s.updates_requested > 0 && s.came_from_this() {
        li_9200_update_record(t, s);
        if s.prog[CA_UPDATE_FLAG] == LOW {
            s.update_status = b'Y';
        }
        s.start_key = s.code_at(CA_FIRST_TR_CODE);
        li_8000_read_forward(s);
        li_2000_send_map(t, s);
        if !s.input_ok() {
            s.c.set_cdemo_from_program(LI_PGM.as_bytes());
            s.c.set_cdemo_last_mapset(LI_MAPSET.as_bytes());
            s.c.set_cdemo_last_map(LI_MAP.as_bytes());
        }
    } else {
        s.start_key = s.code_at(CA_FIRST_TR_CODE);
        li_8000_read_forward(s);
        li_2000_send_map(t, s);
    }
    li_common_return(t, s)
}

/// COMMON-RETURN
fn li_common_return(t: &mut Task, s: &mut Li) -> Cr {
    s.c.set_cdemo_from_tranid(LI_TRAN.as_bytes());
    s.c.set_cdemo_from_program(LI_PGM.as_bytes());
    s.c.set_cdemo_last_mapset(LI_MAPSET.as_bytes());
    s.c.set_cdemo_last_map(LI_MAP.as_bytes());
    Err(t.ret(Some(LI_TRAN), Some(&join(&s.c, &s.prog))))
}

/// 1000-RECEIVE-MAP
fn li_1000_receive_map(t: &mut Task, s: &mut Li) {
    li_1100_receive_screen(t, s);
    li_1200_edit_inputs(s);
}

/// 1100-RECEIVE-SCREEN
fn li_1100_receive_screen(t: &mut Task, s: &mut Li) {
    s.map = t.receive_map(LI_MAP);
    text::mv(&mut s.in_type_cd, s.map.get("TRTYPE"));
    text::mv(&mut s.in_type_desc, s.map.get("TRDESC"));
    for i in 1..=MAX_LINES {
        s.edit_select[i - 1] = s.map.get(&format!("TRTSEL{i}"))[0];
        text::mv(&mut s.in_rows[i - 1].0, s.map.get(&format!("TRTTYP{i}")));
        s.in_rows[i - 1].1 = [LOW; 50];
        let d = s.map.get(&format!("TRTYPD{i}")).to_vec();
        if !star_or_spaces(&d) {
            text::mv(&mut s.in_rows[i - 1].1, text::trim(&d));
        }
    }
}

/// 1200-EDIT-INPUTS
fn li_1200_edit_inputs(s: &mut Li) {
    s.input_flag = b'0';
    s.protect_rows = b'0';
    li_1210_edit_array(s);
    li_1230_edit_desc(s);
    li_1220_edit_typecd(s);
    li_1290_cross_edits(s);
}

/// 1210-EDIT-ARRAY
fn li_1210_edit_array(s: &mut Li) {
    s.actions_requested = 0;
    s.deletes_requested = 0;
    s.updates_requested = 0;
    s.valid_actions = 0;
    if s.typefilter_changed == b'Y' || s.descfilter_changed == b'Y' {
        s.edit_select = [b' '; MAX_LINES];
        return;
    }
    let no_actions = s.edit_select.iter().filter(|&&c| c == b' ' || c == LOW).count() as i64;
    s.deletes_requested = s.edit_select.iter().filter(|&&c| c == b'D').count() as i64;
    s.updates_requested = s.edit_select.iter().filter(|&&c| c == b'U').count() as i64;
    s.actions_requested = MAX_LINES as i64 - no_actions;
    s.valid_actions = s.deletes_requested + s.updates_requested;
    s.i_selected = 0;
    s.bad_selection = LOW;
    for i in (1..=MAX_LINES).rev() {
        let sel = s.edit_select[i - 1];
        if matches!(sel, b'D' | b'U') {
            s.i_selected = i;
            if (2..=7).contains(&s.actions_requested) {
                s.select_errors[i - 1] = b'1';
                s.bad_selection = b'Y';
            }
            if sel == b'U' {
                li_1211_edit_array_desc(s, i);
            }
        } else if matches!(sel, b' ' | LOW) {
        } else {
            s.input_flag = b'1';
            s.select_errors[i - 1] = b'1';
            s.bad_selection = b'Y';
            s.set_msg(MESG_INVALID_ACTION_CODE);
        }
    }
    let ca_sel = i16::from_be_bytes([s.prog[CA_ROW_SELECTED], s.prog[CA_ROW_SELECTED + 1]]);
    if s.i_selected as i16 == ca_sel {
        s.row_selection_changed = LOW;
    } else {
        s.row_selection_changed = b'Y';
        s.prog[CA_ROW_SELECTED..CA_ROW_SELECTED + 2].copy_from_slice(&(s.i_selected as i16).to_be_bytes());
    }
    if (2..=7).contains(&s.actions_requested) {
        s.input_flag = b'1';
        s.set_msg(MESG_MORE_THAN_1_ACTION);
    }
}

/// 1211-EDIT-ARRAY-DESC
fn li_1211_edit_array_desc(s: &mut Li, i: usize) {
    s.datachanged = b'0';
    let new = text::upper(text::trim(&s.in_rows[i - 1].1));
    let old = text::upper(text::trim(s.ca_desc(i)));
    if trim_eq(&new, &old) && new.len() == old.len() {
        s.set_msg(MESG_NO_CHANGES_DETECTED);
        return;
    }
    s.datachanged = b'1';
    s.array_desc_flags = b'0';
    let v = s.in_rows[i - 1].1;
    li_1240_edit_alphanum_reqd(s, "Transaction Desc", &v, 50);
    s.array_desc_flags = s.alnum_flag;
}

/// 1220-EDIT-TYPECD (and the statements of 1220-EDIT-TYPECD-EXIT)
fn li_1220_edit_typecd(s: &mut Li) {
    s.type_flag = b' ';
    let v = s.in_type_cd;
    if text::is_low(&v) || text::is_spaces(&v) || v == *b"00" {
        s.type_flag = b' ';
        s.type_cd_filter = *b"00";
    } else if !v.iter().all(u8::is_ascii_digit) {
        s.input_flag = b'1';
        s.type_flag = b'0';
        s.protect_rows = b'1';
        s.set_msg("TYPE CODE FILTER,IF SUPPLIED MUST BE A 2 DIGIT NUMBER");
    } else {
        s.type_cd_filter = v;
        s.type_flag = b'1';
    }
    // 1220-EDIT-TYPECD-EXIT
    let ca = s.code_at(CA_TYPE_CD);
    if v == ca || (s.type_flag == b' ' && (ca == *b"00" || text::is_low(&ca) || text::is_spaces(&ca))) {
        s.typefilter_changed = LOW;
    } else {
        li_init_paging(s);
        s.prog[CA_TYPE_CD..CA_TYPE_CD + 2].copy_from_slice(&v);
        s.typefilter_changed = b'Y';
    }
}

/// INITIALIZE WS-CA-PAGING-VARIABLES
fn li_init_paging(s: &mut Li) {
    s.prog[CA_LAST_TR_CODE..CA_FIRST_TR_CODE + 2].fill(b' ');
    s.prog[CA_SCREEN_NUM] = b'0';
    s.prog[CA_LAST_PAGE_DISPLAYED] = b'0';
    s.prog[CA_NEXT_PAGE_IND] = b' ';
}

/// 1230-EDIT-DESC (and the statements of 1230-EDIT-DESC-EXIT)
fn li_1230_edit_desc(s: &mut Li) {
    s.desc_flag = b' ';
    let v = s.in_type_desc;
    if text::is_low(&v) || text::is_spaces(&v) {
        s.desc_flag = b' ';
    } else {
        s.desc_flag = b'1';
        text::string_into(&mut s.type_desc_filter, &[b"%", text::trim(&v), b"%"]);
    }
    // 1230-EDIT-DESC-EXIT
    let ca = s.prog[CA_TYPE_DESC..CA_TYPE_DESC + 50].to_vec();
    if v[..] == ca[..] || (s.desc_flag == b' ' && (text::is_low(&ca) || text::is_spaces(&ca))) {
        s.descfilter_changed = LOW;
    } else {
        li_init_paging(s);
        s.prog[CA_TYPE_DESC..CA_TYPE_DESC + 50].copy_from_slice(&v);
        s.descfilter_changed = b'Y';
    }
}

/// 1240-EDIT-ALPHANUM-REQD
fn li_1240_edit_alphanum_reqd(s: &mut Li, name: &str, v: &[u8], len: usize) {
    s.alnum_flag = b'0';
    let mut a = alnum_area(v, len);
    if text::is_low(&a) || text::is_spaces(&a) || text::trim(&a).is_empty() {
        s.input_flag = b'1';
        s.alnum_flag = b'B';
        if s.msg_off() {
            text::string_into(&mut s.return_msg, &[name.as_bytes(), b" must be supplied."]);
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
            text::string_into(&mut s.return_msg, &[name.as_bytes(), b" can have numbers or alphabets only."]);
        }
    }
}

/// 1290-CROSS-EDITS
fn li_1290_cross_edits(s: &mut Li) {
    if !(s.type_flag == b'1' || s.desc_flag == b'1') {
        return;
    }
    li_9100_check_filters(s);
    if s.records_count == 0 {
        s.input_flag = b'1';
        if s.type_flag == b'1' {
            s.type_flag = b'0';
        }
        if s.desc_flag == b'1' {
            s.desc_flag = b'0';
        }
        s.protect_rows = b'1';
        s.set_msg("No Records found for these filter conditions");
    }
}

/// 2000-SEND-MAP
fn li_2000_send_map(t: &mut Task, s: &mut Li) {
    li_2100_screen_init(t, s);
    li_2200_setup_array_attribs(s);
    li_2300_screen_array_init(s);
    li_2400_setup_screen_attrs(s);
    li_2500_setup_message(s);
    // 2600-SEND-SCREEN
    t.send_map(&s.map, true);
}

/// 2100-SCREEN-INIT
fn li_2100_screen_init(t: &mut Task, s: &mut Li) {
    s.map = t.map(LI_MAP);
    s.map.clear();
    header(&mut s.map, LI_TRAN, LI_PGM);
    // MOVE WS-CA-SCREEN-NUM (PIC 9) TO PAGENOO (X(3))
    let n = s.prog[CA_SCREEN_NUM];
    s.map.set("PAGENO", &[n]);
    s.info_msg = [b' '; 45];
    let info = s.info_msg;
    s.map.set("INFOMSG", &info);
    // MOVE DFHBMDAR TO INFOMSGC: not a colour, so the map's default colour shows
}

/// 2200-SETUP-ARRAY-ATTRIBS
fn li_2200_setup_array_attribs(s: &mut Li) {
    for i in (1..=MAX_LINES).rev() {
        let (sel, typ, dsc) = (format!("TRTSEL{i}"), format!("TRTTYP{i}"), format!("TRTYPD{i}"));
        s.map.attr(&dsc, AttrByte::ProtFset);
        if text::is_low(s.ca_row(i)) || s.protect_rows == b'1' {
            s.map.attr(&sel, AttrByte::Prot);
            continue;
        }
        if s.select_errors[i - 1] == b'1' {
            s.map.color(&sel, Color::Red);
            s.map.cursor(&sel);
        }
        let one = s.only_one_valid() && s.bad_selection == LOW;
        if s.edit_select[i - 1] == b'D' && one {
            s.map.color(&typ, Color::Neutral);
            s.map.color(&dsc, Color::Neutral);
            s.map.cursor(&sel);
        }
        if s.edit_select[i - 1] == b'U' && one {
            s.map.color(&typ, Color::Neutral);
            if s.update_status == b'Y' {
                s.map.cursor(&sel);
                s.map.color(&dsc, Color::Neutral);
            } else {
                s.map.cursor(&dsc);
                s.map.attr(&dsc, AttrByte::UnprotFset);
                if !matches!(s.array_desc_flags, LOW | b' ') {
                    s.map.color(&dsc, Color::Red);
                }
            }
        }
        s.map.attr(&sel, AttrByte::UnprotFset);
    }
}

/// 2300-SCREEN-ARRAY-INIT
fn li_2300_screen_array_init(s: &mut Li) {
    for i in 1..=MAX_LINES {
        if text::is_low(s.ca_row(i)) {
            continue;
        }
        let one = s.only_one_valid() && s.bad_selection == LOW;
        if s.edit_select[i - 1] == b'D' && one {
            if s.delete_status == b'Y' {
                s.edit_select[i - 1] = b' ';
            } else {
                s.prog[CA_DELETE_FLAG] = b'Y';
            }
        }
        let code = s.ca_code(i).to_vec();
        s.map.set(&format!("TRTTYP{i}"), &code);
        let dsc = format!("TRTYPD{i}");
        if s.edit_select[i - 1] == b'U' && one {
            if s.update_status == b'Y' {
                s.edit_select[i - 1] = b' ';
            } else {
                s.prog[CA_UPDATE_FLAG] = b'Y';
            }
            if s.datachanged == b'1' {
                if s.array_desc_flags == b'B' {
                    s.map.set_str(&dsc, "*");
                } else {
                    let v = s.in_rows[i - 1].1;
                    s.map.set(&dsc, &v);
                }
            } else {
                let v = s.ca_desc(i).to_vec();
                s.map.set(&dsc, &v);
            }
        } else {
            let v = s.ca_desc(i).to_vec();
            s.map.set(&dsc, &v);
        }
        let sel = [s.edit_select[i - 1]];
        s.map.set(&format!("TRTSEL{i}"), &sel);
    }
}

/// 2400-SETUP-SCREEN-ATTRS
fn li_2400_setup_screen_attrs(s: &mut Li) {
    if !(s.eibcalen == 0 || (s.enter_ctx() && s.c.cdemo_from_program() == ADMIN_PGM)) {
        let (cd, de) = (s.in_type_cd, s.in_type_desc);
        if s.actions_requested > 0 {
            s.map.set("TRTYPE", &cd);
            s.map.attr("TRTYPE", AttrByte::Askip);
            s.map.color("TRTYPE", Color::Blue);
        } else if matches!(s.type_flag, b'1' | b'0') {
            s.map.set("TRTYPE", &cd);
            s.map.attr("TRTYPE", AttrByte::UnprotFset);
        } else if cd == *b"0 " {
            // WS-IN-TYPE-CD = 0: compared as the alphanumeric literal "0"
            s.map.set_low("TRTYPE");
        } else {
            s.map.set_low("TRTYPE");
            s.map.attr("TRTYPE", AttrByte::UnprotFset);
        }
        if s.actions_requested > 0 {
            s.map.set("TRDESC", &de);
            s.map.attr("TRDESC", AttrByte::Askip);
            s.map.color("TRDESC", Color::Blue);
        } else if matches!(s.desc_flag, b'1' | b'0') {
            s.map.set("TRDESC", &de);
            s.map.attr("TRDESC", AttrByte::UnprotFset);
        } else {
            s.map.attr("TRDESC", AttrByte::UnprotFset);
        }
    }
    if s.type_flag == b'0' {
        s.map.color("TRTYPE", Color::Red);
        s.map.cursor("TRTYPE");
    }
    if s.desc_flag == b'0' {
        s.map.color("TRDESC", Color::Red);
        s.map.cursor("TRDESC");
    }
    if s.input_ok() && !(s.actions_requested > 0 && s.aid != Aid::Pf(7) && s.aid != Aid::Pf(8)) {
        s.map.cursor("TRTYPE");
    }
}

/// 2500-SETUP-MESSAGE
fn li_2500_setup_message(s: &mut Li) {
    let aid = s.aid;
    let next_not_exists = s.prog[CA_NEXT_PAGE_IND] == LOW;
    if s.delete_status == b'Y' {
        s.info_msg = lit(INFORM_DELETE_SUCCESS);
    } else if s.update_status == b'Y' {
        s.info_msg = lit(INFORM_UPDATE_SUCCESS);
    } else if s.type_flag == b'0' || s.desc_flag == b'0' {
    } else if aid == Aid::Enter && s.deletes_requested > 0 && s.actions_requested == 1 && s.only_one_valid() {
        if s.no_info() && s.typefilter_changed == LOW && s.descfilter_changed == LOW {
            s.info_msg = lit(INFORM_DELETE);
        }
    } else if aid == Aid::Enter && s.updates_requested > 0 && s.actions_requested == 1 && s.only_one_valid() {
        if s.no_info() && s.typefilter_changed == LOW && s.descfilter_changed == LOW {
            s.info_msg = lit(INFORM_UPDATE);
        }
    } else if aid == Aid::Pf(7) && s.first_page() {
        s.set_msg("No previous pages to display");
    } else if aid == Aid::Pf(8) && next_not_exists && s.digit(CA_LAST_PAGE_DISPLAYED) == 0 {
        s.set_msg("No more pages to display");
    } else if aid == Aid::Pf(8) && next_not_exists {
        if s.no_info() {
            s.info_msg = lit(INFORM_REC_ACTIONS);
        }
        if s.digit(CA_LAST_PAGE_DISPLAYED) == 9 && next_not_exists {
            s.prog[CA_LAST_PAGE_DISPLAYED] = b'0';
        }
    } else if s.no_info() || s.prog[CA_NEXT_PAGE_IND] == b'Y' {
        s.info_msg = lit(INFORM_REC_ACTIONS);
    } else {
        s.info_msg = [b' '; 45];
    }
    let msg = s.return_msg;
    s.map.set("ERRMSG", &msg);
    let len = text::trim(&s.info_msg).len();
    if len > 0 {
        let mid = (45 - len) / 2 + 1;
        let src = s.info_msg[..len].to_vec();
        s.string_out[mid - 1..mid - 1 + len].copy_from_slice(&src);
    }
    if !s.no_info() && !s.msg_is(MESG_NO_RECORDS_FOUND) {
        let out = s.string_out;
        s.map.set("INFOMSG", &out);
        s.map.color("INFOMSG", Color::Neutral);
    }
}

/// 8000-READ-FORWARD
fn li_8000_read_forward(s: &mut Li) {
    s.prog[CA_ROWS..CA_ROWS + 364].fill(LOW);
    li_9400_open_forward_cursor(s);
    if s.db2_error {
        return;
    }
    s.row_number = 0;
    s.prog[CA_NEXT_PAGE_IND] = b'Y';
    loop {
        // INITIALIZE DCLTRANSACTION-TYPE
        s.dcl_type = [b' '; 2];
        s.dcl_desc = [b' '; 50];
        let (ca, row) = s.fwd.fetch();
        s.disp_sqlcode = disp_sqlcode(ca.sqlcode);
        if ca.sqlcode == 0 {
            li_take_row(s, row);
            s.row_number += 1;
            let (ty, de) = (s.dcl_type, s.dcl_desc);
            s.set_ca_row(s.row_number, &ty, &de);
            if s.row_number == 1 {
                s.prog[CA_FIRST_TR_CODE..CA_FIRST_TR_CODE + 2].copy_from_slice(&ty);
                if s.digit(CA_SCREEN_NUM) == 0 {
                    s.prog[CA_SCREEN_NUM] = b'0' + (s.digit(CA_SCREEN_NUM) + 1) % 10;
                }
            }
            if s.row_number == MAX_LINES {
                s.prog[CA_LAST_TR_CODE..CA_LAST_TR_CODE + 2].copy_from_slice(&ty);
                let (ca2, row2) = s.fwd.fetch();
                s.disp_sqlcode = disp_sqlcode(ca2.sqlcode);
                if ca2.sqlcode == 0 {
                    li_take_row(s, row2);
                    s.prog[CA_NEXT_PAGE_IND] = b'Y';
                    let ty2 = s.dcl_type;
                    s.prog[CA_LAST_TR_CODE..CA_LAST_TR_CODE + 2].copy_from_slice(&ty2);
                } else if ca2.sqlcode == 100 {
                    s.prog[CA_NEXT_PAGE_IND] = LOW;
                    if s.msg_off() && s.aid == Aid::Pf(8) {
                        s.set_msg(MESG_NO_MORE_RECORDS);
                    }
                } else if s.msg_off() {
                    li_9999_format_db2_message(s, "C-TR-TYPE-FORWARD fetch", &ca2);
                }
                break;
            }
        } else if ca.sqlcode == 100 {
            s.prog[CA_NEXT_PAGE_IND] = LOW;
            let ty = s.dcl_type;
            s.prog[CA_LAST_TR_CODE..CA_LAST_TR_CODE + 2].copy_from_slice(&ty);
            if s.msg_off() && s.aid == Aid::Pf(8) {
                s.set_msg(MESG_NO_MORE_RECORDS);
            }
            if s.digit(CA_SCREEN_NUM) == 1 && s.row_number == 0 {
                s.set_msg(MESG_NO_RECORDS_FOUND);
            }
            break;
        } else {
            s.db2_error = true;
            if s.msg_off() {
                li_9999_format_db2_message(s, "C-TR-TYPE-FORWARD close", &ca);
            }
            break;
        }
    }
    li_9450_close_forward_cursor(s);
}

/// FETCH ... INTO :DCL-TR-TYPE, :DCL-TR-DESCRIPTION (the VARCHAR's text area keeps its spaces after the value)
fn li_take_row(s: &mut Li, row: Option<db2::TypeRow>) {
    if let Some(r) = row {
        s.dcl_type = r.tr_type;
        let n = r.description.len().min(50);
        s.dcl_desc[..n].copy_from_slice(&r.description[..n]);
    }
}

/// 8100-READ-BACKWARDS (the close is in 8100-READ-BACKWARDS-EXIT, so it runs on every way out)
fn li_8100_read_backwards(s: &mut Li) {
    s.prog[CA_ROWS..CA_ROWS + 364].fill(LOW);
    let first = s.code_at(CA_FIRST_TR_CODE);
    s.prog[CA_LAST_TR_CODE..CA_LAST_TR_CODE + 2].copy_from_slice(&first);
    s.row_number = MAX_LINES;
    s.prog[CA_NEXT_PAGE_IND] = b'Y';
    li_9500_open_backward_cursor(s);
    loop {
        s.dcl_type = [b' '; 2];
        s.dcl_desc = [b' '; 50];
        let (ca, row) = s.bwd.fetch();
        s.disp_sqlcode = disp_sqlcode(ca.sqlcode);
        if ca.sqlcode == 0 {
            li_take_row(s, row);
            let (ty, de) = (s.dcl_type, s.dcl_desc);
            s.set_ca_row(s.row_number, &ty, &de);
            s.row_number -= 1;
            if s.row_number == 0 {
                s.prog[CA_FIRST_TR_CODE..CA_FIRST_TR_CODE + 2].copy_from_slice(&ty);
                break;
            }
        } else {
            // +100 too: fewer than 7 rows before the first one shown
            s.db2_error = true;
            if s.msg_off() {
                li_9999_format_db2_message(s, "Error on fetch Cursor C-TR-TYPE-BACKWARD", &ca);
            }
            break;
        }
    }
    li_9550_close_back_cursor(s);
}

/// 9100-CHECK-FILTERS
fn li_9100_check_filters(s: &mut Li) {
    let (ca, n) = s.db.count_types(&s.filter());
    s.disp_sqlcode = disp_sqlcode(ca.sqlcode);
    if ca.sqlcode == 0 {
        s.records_count = n;
    } else {
        s.input_flag = b'1';
        if s.msg_off() {
            li_9999_format_db2_message(s, "Error reading TRANSACTION_TYPE table ", &ca);
        }
    }
}

/// 9200-UPDATE-RECORD
fn li_9200_update_record(t: &mut Task, s: &mut Li) {
    let i = s.i_selected;
    s.dcl_type = s.in_rows[i - 1].0;
    let mut d = [b' '; 50];
    text::mv(&mut d, text::trim(&s.in_rows[i - 1].1));
    s.dcl_desc = d;
    let ca = s.db.update_type(&s.dcl_type, &s.dcl_desc);
    s.disp_sqlcode = disp_sqlcode(ca.sqlcode);
    if ca.sqlcode == 0 {
        t.syncpoint();
        s.prog[CA_UPDATE_FLAG] = LOW;
        if s.no_info() {
            s.info_msg = lit(INFORM_UPDATE_SUCCESS);
        }
    } else if ca.sqlcode == 100 {
        s.prog[CA_UPDATE_FLAG] = b'Y';
        if s.msg_off() {
            li_9999_format_db2_message(s, "Record not found. Deleted by others ? ", &ca);
        }
    } else if ca.sqlcode == -911 {
        s.prog[CA_UPDATE_FLAG] = b'Y';
        s.input_flag = b'1';
        if s.msg_off() {
            li_9999_format_db2_message(s, "Deadlock. Someone else updating ?", &ca);
        }
    } else if ca.sqlcode < 0 {
        s.prog[CA_UPDATE_FLAG] = b'Y';
        if s.msg_off() {
            li_9999_format_db2_message(s, "Update failed with", &ca);
        }
    }
}

/// 9300-DELETE-RECORD
fn li_9300_delete_record(t: &mut Task, s: &mut Li) {
    let i = s.i_selected;
    s.dcl_type = s.in_rows[i - 1].0;
    let ca = s.db.delete_type(&s.dcl_type);
    s.disp_sqlcode = disp_sqlcode(ca.sqlcode);
    if ca.sqlcode == 0 {
        t.syncpoint();
        s.prog[CA_DELETE_FLAG] = LOW;
        if s.no_info() {
            s.info_msg = lit(INFORM_DELETE_SUCCESS);
        }
    } else if ca.sqlcode == -532 {
        s.prog[CA_DELETE_FLAG] = b'Y';
        if s.msg_off() {
            li_9999_format_db2_message(s, "Please delete associated child records first:", &ca);
        }
    } else if s.msg_off() {
        li_9999_format_db2_message(s, "Delete failed with message:", &ca);
    }
}

/// 9400-OPEN-FORWARD-CURSOR
fn li_9400_open_forward_cursor(s: &mut Li) {
    let f = s.filter();
    let ca = s.fwd.open(&s.db, &s.start_key, &f);
    s.disp_sqlcode = disp_sqlcode(ca.sqlcode);
    if ca.sqlcode != 0 {
        s.db2_error = true;
        if s.msg_off() {
            li_9999_format_db2_message(s, "C-TR-TYPE-FORWARD Open", &ca);
        }
    }
}

/// 9450-CLOSE-FORWARD-CURSOR
fn li_9450_close_forward_cursor(s: &mut Li) {
    let ca = s.fwd.close();
    s.disp_sqlcode = disp_sqlcode(ca.sqlcode);
    if ca.sqlcode != 0 {
        s.db2_error = true;
        if s.msg_off() {
            li_9999_format_db2_message(s, "C-TR-TYPE-FORWARD close", &ca);
        }
    }
}

/// 9500-OPEN-BACKWARD-CURSOR
fn li_9500_open_backward_cursor(s: &mut Li) {
    let f = s.filter();
    let ca = s.bwd.open(&s.db, &s.start_key, &f);
    s.disp_sqlcode = disp_sqlcode(ca.sqlcode);
    if ca.sqlcode != 0 {
        s.db2_error = true;
        if s.msg_off() {
            li_9999_format_db2_message(s, "C-TR-TYPE-BACKWARD Open", &ca);
        }
    }
}

/// 9550-CLOSE-BACK-CURSOR
fn li_9550_close_back_cursor(s: &mut Li) {
    let ca = s.bwd.close();
    s.disp_sqlcode = disp_sqlcode(ca.sqlcode);
    if ca.sqlcode != 0 {
        s.db2_error = true;
        if s.msg_off() {
            li_9999_format_db2_message(s, "C-TR-TYPE-BACKWARD close", &ca);
        }
    }
}

/// 9998-PRIMING-QUERY (CSDB2RPY)
fn li_9998_priming_query(s: &mut Li) {
    let (ca, _) = s.db.select_dummy();
    s.disp_sqlcode = disp_sqlcode(ca.sqlcode);
    if ca.sqlcode != 0 {
        s.db2_error = true;
        li_9999_format_db2_message(s, "Db2 access failure. ", &ca);
    }
}

/// 9999-FORMAT-DB2-MESSAGE (CSDB2RPY): DSNTIAC, then WS-LONG-MSG and WS-RETURN-MSG. WS-DSNTIAC-LRECL is a
/// halfword that DSNTIAC reads as a fullword: X'0048' and the first two bytes of WS-DSNTIAC-ERROR.
fn li_9999_format_db2_message(s: &mut Li, action: &str, ca: &Sqlca) {
    s.current_action = lit(action);
    let lrecl = i32::from_be_bytes([0x00, 0x48, s.dsntiac_err_msg[0], s.dsntiac_err_msg[1]]);
    let mut area = vec![b' '; 2 + 720];
    area[..2].copy_from_slice(&s.dsntiac_mesg_len.to_be_bytes());
    area[2..].copy_from_slice(&s.dsntiac_fmtd);
    let rc = db2::dsntiac(ca, &mut area, lrecl);
    s.dsntiac_fmtd.copy_from_slice(&area[2..]);
    // COMPUTE WS-DSNTIAC-ERR-CD (PIC 9(2)) = RETURN-CODE
    s.dsntiac_err_cd = format!("{:02}", rc.unsigned_abs() % 100).as_bytes().try_into().unwrap();
    if rc != 0 {
        s.dsntiac_err_msg = lit("DSNTIAC CD: ");
        // MOVE WS-DSNTIAC-ERROR (12 bytes) TO WS-DSNTIAC-FMTD-TEXT (720)
        let err: Vec<u8> = [&s.dsntiac_err_msg[..], &s.dsntiac_err_cd[..]].concat();
        text::mv(&mut s.dsntiac_fmtd, &err);
    }
    let disp = s.disp_sqlcode.clone();
    let act = text::trim(&s.current_action).to_vec();
    let fmtd = s.dsntiac_fmtd.clone();
    text::string_into(&mut s.long_msg, &[&act, b" SQLCODE:", disp.as_bytes(), b" ", &fmtd]);
    text::mv(&mut s.return_msg, &s.long_msg[..75]);
}
