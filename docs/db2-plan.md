# Plan: the DB2 module (Transaction Type maintenance)

Status: **done** 2026-12-03 (all five phases; the D3.1 check ran on IBM Db2 12.1 for Linux and confirmed the rules). **Approved** 2026-12-03 with decisions D1.1 (options 5 and 6 installed by default), D2.1 (our own DSNTIAC
wording) and D3.1 (one check against Db2 Community Edition in phase 1).

## 1. Scope

The optional module `cobol/app/app-transaction-type-db2/`, which the plan of 2026-11-05 left out. After this work, Admin menu
options 5 and 6 run on both the Rust translation and the original COBOL, compared screen by screen like the rest of the app.

| Part | Source | Lines | What it does |
|---|---|---|---|
| `COTRTLIC` (CTLI), map `COTRTLI` | `cbl/COTRTLIC.cbl` | 2,098 | Lists transaction types 7 at a time with filters on type and description (`LIKE`), pages forward and back with two cursors, and updates or deletes from the list (`D`/`U` per row, then F10 to confirm). |
| `COTRTUPC` (CTTU), map `COTRTUP` | `cbl/COTRTUPC.cbl` | 1,702 | Looks up one type, then adds it, changes its description or deletes it. |
| `COBTUPDT` (job `MNTTRDB2`) | `cbl/COBTUPDT.cbl` | 237 | Batch: reads `A`/`U`/`D`/`*` records (type in columns 2-3, description in 4-53) and applies them to the table. |
| `CREADB21` + `ctl/*.ctl` | DDL and `INSERT` scripts | | Creates the two tables and loads 7 types and 18 categories. |
| `TRANEXTR` | DSNTIAUL unloads | | Writes the tables out as the base app's 60-byte `TRANTYPE` and `TRANCATG` files (types followed by `'00000000'`, categories followed by `'0000'`). |
| Shared copybooks | `cpy/CSDB2RWY.cpy`, `cpy/CSDB2RPY.cpy`, `dcl/*.dcl`, `cpy-bms/*` | | DB2 working storage, the priming query (`SELECT 1 FROM SYSIBM.SYSDUMMY1`), and the error message built by **DSNTIAC**. |

The whole module uses about 15 static SQL statements: `SELECT INTO`, `INSERT`, `UPDATE`, `DELETE`, `COUNT(1)`, and two
cursors with `OPEN`, `FETCH` and `CLOSE`. There is no dynamic SQL. Commits are done with CICS `SYNCPOINT`, which the
runtime already supports.

Out of scope: `app-authorization-ims-db2-mq` and `app-vsam-mq`. Admin menu options 5 and 6 are the only changes to the
base app's screens.

## 2. Where the data comes from

No database or data file is shipped with the module. The "database" is the DDL plus two `INSERT` scripts:
`ctl/DB2CREAT.ctl` (tables, keys, and the foreign key `TRC_TYPE_CODE` → `TR_TYPE` with `ON DELETE RESTRICT`),
`ctl/DB2LTTYP.ctl` (7 rows) and `ctl/DB2LTCAT.ctl` (18 rows). Both the Rust store and the COBOL bridge are seeded from
these scripts, which are parsed as they are, so the data stays as it is in the original. Two things in that data differ
from the base app's VSAM files:

- The descriptions are in capitals (`PURCHASE`, `REGULAR SALES DRAFT`), while the VSAM files use mixed case
  (`Purchase`, `Regular Sales Draft`). A `TRANEXTR` run therefore changes how the type and category descriptions appear in the
  transaction report (CBTRN03C).
- Type 06 is `REVERAL` (sic) in DB2 and `Reversal` in the VSAM file. This becomes a new KD.

Real Db2 for z/OS cannot be run here. IBM's free **Db2 Community Edition** (Db2 for Linux, in a container) is not the
same product (different catalog, no DSNTIAC, ASCII instead of EBCDIC collation), so it is not used at run time. It can
be used once as a reference to confirm the SQLCODEs and `LIKE`/`TRIM` behaviour listed in section 4 (optional, phase 1).

## 3. Design

### 3.1 Store
- Two real SQLite tables in the same database as the VSAM emulation (`vsam` crate), so a `SYNCPOINT` or task end commits
  file and table changes together, as in CICS:
  `TRANSACTION_TYPE(TR_TYPE BLOB PRIMARY KEY, TR_DESCRIPTION BLOB)` and
  `TRANSACTION_TYPE_CATEGORY(TRC_TYPE_CODE, TRC_TYPE_CATEGORY, TRC_CAT_DATA, PRIMARY KEY(...), FOREIGN KEY ... ON DELETE RESTRICT)`.
- Keys are stored in EBCDIC, like the VSAM keys, so `ORDER BY` and `>=`/`<` follow mainframe collation.
- `carddemo init`/reset creates and seeds the tables from the `.ctl` scripts (a small parser for that `INSERT ... SELECT ... UNION ALL` form).

### 3.2 A small DB2 layer: new crate `db2`
- `Sqlca` (SQLCODE, SQLERRM, SQLSTATE) and one function per **statement**, not a general SQL engine. Each function takes
  the host variables and returns the SQLCODE DB2 would give: 0, +100 (not found or end of cursor), -803 (duplicate key),
  -532 (delete blocked by the foreign key), -911 (deadlock/timeout: reported, never produced).
- Cursors are kept in the task, opened with the host variable values at `OPEN` time, as in DB2.
- `dsntiac(sqlca) -> [72-byte lines]`: the message text. The exact IBM wording cannot be checked here, so the text is
  defined once, documented in the requirements as an assumption, and used by both the Rust programs and the COBOL bridge, so the comparisons
  test the programs, not the message catalogue.

### 3.3 Rust programs
- `crates/online/src/trantypes.rs`: `COTRTLIC` and `COTRTUPC`, one function per paragraph, as in the rest of `online`.
  BMS maps `COTRTLI` and `COTRTUP` are generated like the others.
- `crates/batch`: `COBTUPDT` (job `MNTTRDB2`) and `TRANEXTR` (unload to `TRANTYPE`/`TRANCATG`, with the GDG backup steps
  as in the other jobs).
- Menu: `COADM01C` already lists options 5 and 6 (`common.rs`); they currently fail with PGMIDERR (KD-14).

### 3.4 Running the original programs: `EXEC SQL` in the bridge
- `rust/cobridge/sqlprep.py` (or an extension of `cicsprep.py`): like the DB2 precompiler, it replaces each
  `EXEC SQL ... END-EXEC` with a `CALL` through a pointer in the EIB (the same mechanism as `EXEC CICS`): statement number
  + host variables BY REFERENCE + `SQLCA`. `INCLUDE SQLCA` becomes a generated SQLCA copybook; `INCLUDE DCLTRTYP` etc.
  become `COPY`. `DECLARE CURSOR` and `DECLARE TABLE` generate no code.
- The bridge maps each statement number to the same `db2` crate function the Rust programs use. `CALL 'DSNTIAC'` is
  served by `db2::dsntiac`.
- Batch `COBTUPDT` runs under GnuCOBOL through `difftest/run.py` with the same bridge (it uses no CICS).

## 4. Points that need care

- **Host VARCHARs**: level-49 length + text. On `FETCH`, DB2 sets the length and leaves the text after it unchanged; on
  `INSERT`/`UPDATE`, it uses the length field as set by the program (the programs may move a description without setting the length;
  whatever they store must be reproduced byte for byte).
- **`LIKE TRIM(:filter)`**: DB2's `LIKE` is case-sensitive and does not pad. SQLite's `LIKE` is case-insensitive for
  ASCII, so the comparison is done in Rust, not by SQLite.
- **CHAR comparisons** pad with blanks (`'1 ' = '1'`).
- **Filter flags in SQL** (`:WS-EDIT-TYPE-FLAG = '1'`): evaluated with the value at `OPEN` time.
- **Pseudo-conversational cursors**: each task opens, fetches and closes them again; nothing stays open between tasks (fresh
  WORKING-STORAGE, as for the CICS programs).
- **Admin menu and KD-14**: once options 5 and 6 are installed, KD-14 no longer occurs for them, and TC cases and online
  sessions that rely on "This option is not installed ..." change. See decision D1.

## 5. Tests and gates

- New online sessions in `crates/online/tests/trantypes.rs` (list, filters, paging both ways, update, delete with and
  without categories, add, duplicate add, back to the menu). `online.py` runs them on Rust and on COBOL: all screens
  identical.
- `difftest/run.py`: `COBTUPDT` with an input file covering `A`/`U`/`D`/`*`/invalid type, then `TRANEXTR`. Both compare the
  table contents (dumped as text) and the output files.
- `fuzz.py online`: add the CTLI/CTTU keys to the random sessions. `coverage.py`: the new paragraphs.
- Manual suite: new TC-DB2-* cases (about 6). Gate: all existing ones keep passing, as do the new ones.
- Existing gates unchanged: clippy clean, `cargo test --workspace`, Windows build (the `db2` crate is plain Rust;
  the bridge part runs on Linux only, like the rest of `cobridge`).

## 6. Phases

| Phase | Work | Done when |
|---|---|---|
| 1 | `db2` crate: tables, seed from the `.ctl` scripts, statement functions, SQLCODEs, DSNTIAC text; optional check against Db2 Community Edition | unit tests green |
| 2 | `sqlprep` + bridge: compile the three original programs with GnuCOBOL; run `COBTUPDT` in `run.py` | COBOL runs on the shared store |
| 3 | Rust `COBTUPDT` + `TRANEXTR` | `run.py` all outputs identical |
| 4 | Rust `COTRTUPC`, then `COTRTLIC`; admin menu options 5 and 6 | `online.py` all screens identical, fuzz clean |
| 5 | Requirements (FR-TT-*, new KDs), architecture docs, manual suite, demo, README; rebuild the PDFs | all gates green |

Estimate: one to two sessions, roughly the size of the online COBOL bridge work.

## 7. Decisions for the user

Chosen: **D1.1, D2.1, D3.1** (2026-12-03).

**D1. Admin menu options 5 and 6**
1. *(recommended)* Installed by default, as the module's README describes. KD-14 is rewritten to the cases where it still
   applies; the tests and manual cases that expect "This option is not installed ..." for options 5 and 6 change.
2. Switched on only by a `--db2` option. Every existing test and the demo stay as they are, but there is a second mode to
   keep working and to test.

**D2. Text of the DB2 error messages (DSNTIAC)**
1. *(recommended)* Our own wording, written down in the requirements and used by both the Rust programs and the COBOL
   bridge.
2. IBM's layout (`DSNT408I SQLCODE = ..., ERROR: ...`), reconstructed from IBM's documentation; it cannot be checked
   against a real Db2 for z/OS here.

**D3. Check against IBM Db2 Community Edition in phase 1**
1. Yes: run it once in a container (Docker or Podman, a few GB of disk) to confirm the SQLCODEs and the `LIKE`/`TRIM`
   behaviour.
2. *(recommended unless you want the extra certainty)* No: rely on IBM's SQLCODE documentation.
