use super::*;

fn store() -> vsam::Vsam {
    vsam::Vsam::open_in_memory().unwrap()
}

fn filter(type_cd: Option<&str>, desc: Option<&str>) -> TypeFilter {
    TypeFilter {
        type_flag: if type_cd.is_some() { b"1".to_vec() } else { b"0".to_vec() },
        type_cd: type_cd.unwrap_or("  ").as_bytes().to_vec(),
        desc_flag: if desc.is_some() { b"1".to_vec() } else { b"0".to_vec() },
        desc_filter: desc.unwrap_or("").as_bytes().to_vec(),
    }
}

#[test]
fn seed_is_the_creadb21_data() {
    let v = store();
    let db = Db2::new(&v);
    let t = db.types(false).unwrap();
    assert_eq!(t.len(), 7);
    assert_eq!(t[0], TypeRow { tr_type: *b"01", description: b"PURCHASE".to_vec() });
    assert_eq!(t[5].description, b"REVERAL"); // sic, as shipped
    let c = db.categories().unwrap();
    assert_eq!(c.len(), 18);
    assert_eq!(c[0], CategoryRow { type_code: *b"01", category: *b"0001", data: b"REGULAR SALES DRAFT".to_vec() });
    assert_eq!(c[17].data, b"SALES DRAFT CREDIT ADJUSTMENT");
    // installing twice does not load twice
    let db = Db2::new(&v);
    assert_eq!(db.types(false).unwrap().len(), 7);
}

#[test]
fn string_rules() {
    assert!(equal(b"1 ", b"1"));
    assert!(compare(b"A", b"1").is_lt()); // EBCDIC: letters before digits
    assert!(compare(b"a", b"A").is_lt());
    assert_eq!(trim(b"  %PAY%  "), b"%PAY%");
    assert_eq!(trim(b"    "), b"");
    assert!(like(b"PAYMENT", b"%PAY%"));
    assert!(like(b"PAYMENT", b"PAY%"));
    assert!(!like(b"PAYMENT", b"%pay%"));
    assert!(like(b"PAYMENT", b"P_YMENT"));
    assert!(!like(b"PAYMENT ", b"PAYMENT"));
    assert!(like(b"AABAB", b"%AB"));
    assert!(like(b"", b"%"));
    assert!(!like(b"", b"_"));
    assert!(like(b"MISSISSIPPI", b"%SS%PP%"));
}

#[test]
fn select_insert_update_delete() {
    let v = store();
    let db = Db2::new(&v);
    let (ca, r) = db.select_type(b"02");
    assert_eq!(ca.sqlcode, 0);
    assert_eq!(r.unwrap().description, b"PAYMENT");
    assert_eq!(db.select_type(b"99").0.sqlcode, 100);

    // a 50-byte host variable: trailing blanks are stored (VARCHAR keeps the value's length)
    let mut d = b"TEST TYPE".to_vec();
    d.resize(50, b' ');
    let ca = db.insert_type(b"99", &d);
    assert_eq!((ca.sqlcode, ca.rows), (0, 1));
    assert_eq!(db.select_type(b"99").1.unwrap().description.len(), 50);
    let ca = db.insert_type(b"99", b"AGAIN");
    assert_eq!((ca.sqlcode, &ca.sqlstate, ca.tokens.as_slice()), (-803, b"23505", &b"XTRAN_TYPE"[..]));

    assert_eq!(db.update_type(b"99", b"CHANGED").sqlcode, 0);
    assert_eq!(db.select_type(b"99").1.unwrap().description, b"CHANGED");
    assert_eq!(db.update_type(b"98", b"X").sqlcode, 100);

    let mut long = vec![b'X'; 51];
    assert_eq!(db.update_type(b"99", &long).sqlcode, -404);
    long[50] = b' ';
    assert_eq!(db.update_type(b"99", &long).sqlcode, 0);
    assert_eq!(db.select_type(b"99").1.unwrap().description.len(), 50);

    assert_eq!(db.delete_type(b"99").sqlcode, 0);
    assert_eq!(db.delete_type(b"99").sqlcode, 100);
    let ca = db.delete_type(b"01");
    assert_eq!((ca.sqlcode, &ca.sqlstate), (-532, b"23504"));
    assert_eq!(db.types(false).unwrap().len(), 7);
}

#[test]
fn cursors_and_count() {
    let v = store();
    let db = Db2::new(&v);
    let mut fwd = TypeCursor::new(TypeCursorKind::Forward);
    assert_eq!(fwd.fetch().0.sqlcode, -501);
    assert_eq!(fwd.open(&db, b"03", &filter(None, None)).sqlcode, 0);
    assert_eq!(fwd.open(&db, b"03", &filter(None, None)).sqlcode, -502);
    let keys: Vec<_> = std::iter::from_fn(|| fwd.fetch().1.map(|r| r.tr_type)).collect();
    assert_eq!(keys, [*b"03", *b"04", *b"05", *b"06", *b"07"]);
    assert_eq!(fwd.fetch().0.sqlcode, 100);
    assert_eq!(fwd.fetch().0.sqlcode, 100);
    assert_eq!(fwd.close().sqlcode, 0);
    assert_eq!(fwd.close().sqlcode, -501);

    let mut back = TypeCursor::new(TypeCursorKind::Backward);
    back.open(&db, b"04", &filter(None, None));
    let keys: Vec<_> = std::iter::from_fn(|| back.fetch().1.map(|r| r.tr_type)).collect();
    assert_eq!(keys, [*b"03", *b"02", *b"01"]);

    let mut pat = b"%RE%".to_vec();
    pat.resize(52, b' ');
    let f = TypeFilter { desc_filter: pat, ..filter(None, Some("")) };
    assert_eq!(db.count_types(&f).1, 3); // CREDIT, REFUND, REVERAL
    assert_eq!(db.count_types(&filter(Some("05"), None)).1, 1);
    assert_eq!(db.count_types(&filter(Some("05"), Some("%PAY%"))).1, 0);
    assert_eq!(db.count_types(&filter(None, None)).1, 7);
}

#[test]
fn changes_follow_the_unit_of_work() {
    let v = store();
    let db = Db2::new(&v);
    db.types(false).unwrap(); // installed outside the unit of work
    v.begin().unwrap();
    assert_eq!(db.delete_type(b"07").sqlcode, -532);
    assert_eq!(db.update_type(b"07", b"X").sqlcode, 0);
    v.rollback().unwrap();
    assert_eq!(db.select_type(b"07").1.unwrap().description, b"ADJUSTMENT");
}

#[test]
fn sqlca_layout() {
    let ca = Sqlca::error(-532, &[b"TRC_TYPE_CODE", b"X"]);
    let b = ca.to_bytes();
    assert_eq!(&b[0..8], b"SQLCA   ");
    assert_eq!(&b[12..16], &(-532i32).to_be_bytes());
    assert_eq!(&b[16..18], &15i16.to_be_bytes());
    assert_eq!(&b[18..33], b"TRC_TYPE_CODE\xFFX");
    assert_eq!(b[33], b' ');
    assert_eq!(&b[131..136], b"23504");
    assert_eq!(Sqlca::from_bytes(&b), ca);
    let ok = Sqlca::rows(1);
    assert_eq!(Sqlca::from_bytes(&ok.to_bytes()), ok);
}

#[test]
fn varchar_host_variables() {
    let mut area = [b'Z'; 52];
    assert!(!varchar_out(&mut area, b"ABC"));
    assert_eq!(&area[..6], b"\x00\x03ABCZ");
    assert_eq!(varchar_in(&area, 1).unwrap(), b"ABC");
    area[0..2].copy_from_slice(&51i16.to_be_bytes());
    assert_eq!(varchar_in(&area, 2).unwrap_err().sqlcode, -311);
    area[0..2].copy_from_slice(&(-1i16).to_be_bytes());
    assert_eq!(varchar_in(&area, 2).unwrap_err().tokens, b"2");
}

#[test]
fn dsntiac_return_codes() {
    let ca = Sqlca::error(-532, &[b"TRC_TYPE_CODE"]);
    let mut area = vec![b'?'; 722];
    area[0..2].copy_from_slice(&720i16.to_be_bytes());
    assert_eq!(dsntiac(&ca, &mut area, 72), 0);
    let line1 = String::from_utf8_lossy(&area[2..74]).into_owned();
    assert!(line1.starts_with("Delete restricted: other rows refer to this row through TRC_TYPE_CODE."), "{line1}");
    assert!(String::from_utf8_lossy(&area[74..146]).starts_with("SQLCODE = -532, SQLSTATE = 23504"));
    assert!(area[146..].iter().all(|&c| c == b' '));

    // CSDB2RWY passes a halfword (X'0048') where DSNTIAC reads a fullword: with the 'DS' after it the length is out
    // of range, the text is left alone and the return code is 8
    let mut area2 = vec![b'?'; 722];
    area2[0..2].copy_from_slice(&720i16.to_be_bytes());
    let lrecl = i32::from_be_bytes([0x00, 0x48, b'D', b'S']);
    assert_eq!(dsntiac(&ca, &mut area2, lrecl), 8);
    assert!(area2[2..].iter().all(|&c| c == b'?'));

    let mut small = vec![b' '; 74];
    small[0..2].copy_from_slice(&72i16.to_be_bytes());
    assert_eq!(dsntiac(&ca, &mut small, 72), 4);
    small[0..2].copy_from_slice(&60i16.to_be_bytes());
    assert_eq!(dsntiac(&ca, &mut small, 72), 12);
}
