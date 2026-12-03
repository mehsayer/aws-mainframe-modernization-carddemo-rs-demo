//! DB2 module: transaction type maintenance (CTTU, COTRTUPC) and list (CTLI, COTRTLIC), admin menu options 6 and 5.
//! online.py runs these sessions on the Rust programs and on the original COBOL, and compares every screen.
mod common;
use cics::Aid;
use common::*;

fn admin(r: &cics::Region) -> Term<'_> {
    Term::signon(r, "ADMIN001", "PASSWORD")
}

#[test]
fn maintain_one_transaction_type() {
    let r = region();
    let mut t = admin(&r);
    t.typ("OPTION", "6").enter();
    assert_eq!(t.map(), "CTRTUPA");
    println!("{}", t.dump());
    // nothing typed: the numeric edit's message comes first (NO-SEARCH-CRITERIA-RECEIVED never shows)
    t.enter();
    assert_eq!(t.msg(), "Tran Type code must be supplied.");
    // not numeric, zero
    t.typ("TRTYPCD", "A1").enter();
    assert_eq!(t.msg(), "Tran Type code must be numeric.");
    t.typ("TRTYPCD", "00").enter();
    assert_eq!(t.msg(), "Tran Type code must not be zero.");
    // an existing type, typed with one digit
    t.typ("TRTYPCD", "2").enter();
    println!("{}", t.dump());
    assert_eq!(t.field("TRTYPCD"), "02");
    assert_eq!(t.field("TRTYDSC"), "PAYMENT");
    // Enter without a change
    t.enter();
    assert_eq!(t.msg(), "No change detected with respect to values fetched.");
    // a key that is not valid here
    t.key(Aid::Pf(7));
    println!("{}", t.dump());
    // change the description, cancel, change again and save
    t.typ("TRTYDSC", "PAYMENT RECEIVED").enter();
    println!("{}", t.dump());
    t.key(Aid::Pf(12));
    println!("{}", t.dump());
    t.typ("TRTYDSC", "PAYMENT RECEIVED").enter();
    t.typ("TRTYDSC", "Payment received").enter();
    println!("{}", t.dump());
    t.key(Aid::Pf(5));
    println!("{}", t.dump());
    t.enter();
    println!("{}", t.dump());
    // a description with a character that is not a letter or digit
    t.typ("TRTYPCD", "3").enter();
    t.typ("TRTYDSC", "CREDIT-NOTE").enter();
    println!("{}", t.dump());
    t.typ("TRTYDSC", "").enter();
    println!("{}", t.dump());
    t.key(Aid::Pf(12));
    t.key(Aid::Pf(12));
    println!("{}", t.dump());
    t.key(Aid::Pf(3));
    assert_eq!(t.map(), "COADM1A");
}

#[test]
fn add_and_delete_a_transaction_type() {
    let r = region();
    let mut t = admin(&r);
    t.typ("OPTION", "6").enter();
    t.typ("TRTYPCD", "8").enter();
    println!("{}", t.dump());
    assert_eq!(t.msg(), "No record found for this key in database");
    // Enter again with the same key: back to the search
    t.enter();
    println!("{}", t.dump());
    t.typ("TRTYPCD", "8").enter();
    t.key(Aid::Pf(5));
    println!("{}", t.dump());
    t.typ("TRTYDSC", "Chargeback").enter();
    println!("{}", t.dump());
    t.key(Aid::Pf(5));
    println!("{}", t.dump());
    // after a commit, Enter starts a new search. The new row's key is '8 ', not '08': in the create state
    // 1200-EDIT-MAP-INPUTS skips 1210-EDIT-TRANTYPE, so the typed value is stored as it is; a search for
    // 8 or 08 (both edited to 08) does not find it
    t.enter();
    t.typ("TRTYPCD", "08").enter();
    assert_eq!(t.msg(), "No record found for this key in database");
    // typed in full, the key is right
    t.typ("TRTYPCD", "09").enter();
    t.key(Aid::Pf(5));
    t.typ("TRTYDSC", "Chargeback").enter();
    t.key(Aid::Pf(5));
    t.enter();
    t.typ("TRTYPCD", "9").enter();
    assert_eq!(t.field("TRTYDSC"), "Chargeback");
    // delete it: F4 asks, F12 cancels, F4 twice deletes
    t.key(Aid::Pf(4));
    println!("{}", t.dump());
    t.key(Aid::Pf(12));
    println!("{}", t.dump());
    t.typ("TRTYPCD", "09").enter();
    t.key(Aid::Pf(4));
    t.key(Aid::Pf(4));
    println!("{}", t.dump());
    t.enter();
    t.typ("TRTYPCD", "9").enter();
    assert_eq!(t.msg(), "No record found for this key in database");
}

#[test]
fn delete_with_categories_is_refused() {
    let r = region();
    let mut t = admin(&r);
    t.typ("OPTION", "6").enter();
    t.typ("TRTYPCD", "7").enter();
    t.key(Aid::Pf(4));
    t.key(Aid::Pf(4));
    println!("{}", t.dump());
    // the type is still there
    t.key(Aid::Pf(3));
    t.typ("OPTION", "6").enter();
    t.typ("TRTYPCD", "7").enter();
    assert_eq!(t.field("TRTYDSC"), "ADJUSTMENT");
}

#[test]
fn enter_after_a_refused_delete_abends() {
    let r = region();
    let mut t = admin(&r);
    t.typ("OPTION", "6").enter();
    t.typ("TRTYPCD", "1").enter();
    t.key(Aid::Pf(4));
    t.key(Aid::Pf(4));
    // state 8 (TTUP-START-DELETE) is not handled by 2000-DECIDE-ACTION
    t.enter();
    println!("{}", t.dump());
    assert!(t.s.screen.text.as_deref().unwrap_or("").contains("abend 9999"));
}

/// Types 08..12 without categories, so the list has two pages and rows that can be deleted.
fn more_types(r: &cics::Region) {
    let db = db2::Db2::new(&r.vsam);
    for (k, d) in [("08", "CHARGEBACK"), ("09", "FEE"), ("10", "CASH BACK"), ("11", "PAYMENT REVERSAL"), ("12", "WRITE OFF")] {
        let mut v = d.as_bytes().to_vec();
        v.resize(50, b' ');
        assert_eq!(db.insert_type(k.as_bytes(), &v).sqlcode, 0);
    }
}

#[test]
fn list_and_page_transaction_types() {
    let r = region();
    more_types(&r);
    let mut t = admin(&r);
    t.typ("OPTION", "5").enter();
    assert_eq!(t.map(), "CTRTLIA");
    println!("{}", t.dump());
    assert_eq!(t.field("TRTTYP1"), "01");
    t.key(Aid::Pf(7));
    println!("{}", t.dump());
    t.key(Aid::Pf(8));
    println!("{}", t.dump());
    assert_eq!(t.field("TRTTYP1"), "08");
    t.key(Aid::Pf(8));
    println!("{}", t.dump());
    t.key(Aid::Pf(8));
    println!("{}", t.dump());
    t.key(Aid::Pf(7));
    println!("{}", t.dump());
    assert_eq!(t.field("TRTTYP1"), "01");
    // a key that is not valid here acts as Enter
    t.key(Aid::Pf(5));
    println!("{}", t.dump());
    t.key(Aid::Pf(3));
    assert_eq!(t.map(), "COADM1A");
}

#[test]
fn filter_transaction_types() {
    let r = region();
    more_types(&r);
    let mut t = admin(&r);
    t.typ("OPTION", "5").enter();
    t.typ("TRTYPE", "03").enter();
    println!("{}", t.dump());
    t.typ("TRTYPE", "1").enter();
    println!("{}", t.dump());
    t.typ("TRTYPE", "99").enter();
    println!("{}", t.dump());
    t.typ("TRTYPE", "").typ("TRDESC", "PAY").enter();
    println!("{}", t.dump());
    t.typ("TRDESC", "pay").enter();
    println!("{}", t.dump());
    t.typ("TRDESC", "R%").enter();
    println!("{}", t.dump());
    t.typ("TRDESC", "").enter();
    println!("{}", t.dump());
}

#[test]
fn select_rows_in_the_list() {
    let r = region();
    more_types(&r);
    let mut t = admin(&r);
    t.typ("OPTION", "5").enter();
    // an invalid action code, then two actions
    t.typ("TRTSEL2", "X").enter();
    println!("{}", t.dump());
    t.typ("TRTSEL2", "U").typ("TRTSEL3", "D").enter();
    println!("{}", t.dump());
    t.typ("TRTSEL3", "").enter();
    println!("{}", t.dump());
    // update row 2 in place: F10 saves
    t.typ("TRTYPD2", "PAYMENT RECEIVED").enter();
    println!("{}", t.dump());
    t.key(Aid::Pf(10));
    println!("{}", t.dump());
    t.enter();
    println!("{}", t.dump());
    // delete a type with categories: refused (-532), the message ends with DSNTIAC's return code
    t.typ("TRTSEL7", "D").enter();
    println!("{}", t.dump());
    t.key(Aid::Pf(10));
    println!("{}", t.dump());
    // on page 2, delete one without categories
    t.typ("TRTSEL7", "").enter();
    t.key(Aid::Pf(8));
    t.typ("TRTSEL2", "D").enter();
    println!("{}", t.dump());
    t.key(Aid::Pf(10));
    println!("{}", t.dump());
    t.enter();
    println!("{}", t.dump());
    // an emptied description
    t.typ("TRTSEL1", "U").enter();
    t.typ("TRTYPD1", "").enter();
    println!("{}", t.dump());
    t.typ("TRTYPD1", "BAD-CHAR").enter();
    println!("{}", t.dump());
}

#[test]
fn list_to_maintenance_and_back() {
    let r = region();
    let mut t = admin(&r);
    t.typ("OPTION", "5").enter();
    t.key(Aid::Pf(2));
    println!("{}", t.dump());
    assert_eq!(t.map(), "CTRTUPA");
    t.typ("TRTYPCD", "3").enter();
    println!("{}", t.dump());
    t.key(Aid::Pf(3));
    println!("{}", t.dump());
    t.key(Aid::Pf(3));
    println!("{}", t.dump());
}
