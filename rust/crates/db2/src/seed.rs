//! The rows the original `CREADB21` job loads, read from its control members as shipped:
//! `ctl/DB2LTTYP.ctl` (`INSERT INTO CARDDEMO.TRANSACTION_TYPE ... SELECT '01','PURCHASE' FROM ... UNION ALL ...`)
//! and `ctl/DB2LTCAT.ctl` (the same form for the categories). String constants are VARCHAR in Db2, so each
//! value keeps its own length.

use crate::{CategoryRow, TypeRow};

const TYPES: &str = include_str!("../../../../cobol/app/app-transaction-type-db2/ctl/DB2LTTYP.ctl");
const CATEGORIES: &str = include_str!("../../../../cobol/app/app-transaction-type-db2/ctl/DB2LTCAT.ctl");

/// The string constants of every `SELECT '...', '...' FROM` line, in order (`''` is a quote inside a constant).
pub(crate) fn tuples(script: &str) -> Vec<Vec<Vec<u8>>> {
    let mut out = vec![];
    for line in script.lines() {
        let t = line.trim_start();
        if t.starts_with("/*") || !t.starts_with("SELECT") {
            continue;
        }
        let head = t.split(" FROM ").next().unwrap_or("");
        let b = head.as_bytes();
        let mut vals = vec![];
        let mut i = 0;
        while i < b.len() {
            if b[i] != b'\'' {
                i += 1;
                continue;
            }
            let mut v = vec![];
            i += 1;
            while i < b.len() {
                if b[i] == b'\'' {
                    if b.get(i + 1) == Some(&b'\'') {
                        v.push(b'\'');
                        i += 2;
                        continue;
                    }
                    break;
                }
                v.push(b[i]);
                i += 1;
            }
            i += 1;
            vals.push(v);
        }
        if !vals.is_empty() {
            out.push(vals);
        }
    }
    out
}

fn fixed<const N: usize>(v: &[u8]) -> [u8; N] {
    let mut k = [b' '; N];
    k[..v.len().min(N)].copy_from_slice(&v[..v.len().min(N)]);
    k
}

pub(crate) fn types() -> Vec<TypeRow> {
    tuples(TYPES).into_iter().map(|t| TypeRow { tr_type: fixed(&t[0]), description: t[1].clone() }).collect()
}

pub(crate) fn categories() -> Vec<CategoryRow> {
    tuples(CATEGORIES)
        .into_iter()
        .map(|t| CategoryRow { type_code: fixed(&t[0]), category: fixed(&t[1]), data: t[2].clone() })
        .collect()
}
