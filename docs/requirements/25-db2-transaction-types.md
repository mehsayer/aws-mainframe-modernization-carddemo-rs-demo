# DB2 Module — Transaction Type Maintenance

Source: `cobol/app/app-transaction-type-db2` (added to the scope on 2026-12-03, plan `docs/db2-plan.md`). Two online
programs reached from the admin menu, one batch program, and two jobs that create and unload the tables. All SQL is
static; the Rust port and the original programs (through the CICS/SQL bridge) run it on the same tables in the
embedded store (`db2` crate), so their screens and outputs are compared like the rest of the application.

## Data: the DB2 tables

| ID | Requirement |
|-----|------------------------------|
| FR-TT-DATA-01 | Table `CARDDEMO.TRANSACTION_TYPE`: `TR_TYPE CHAR(2)` (primary key), `TR_DESCRIPTION VARCHAR(50)`. Table `CARDDEMO.TRANSACTION_TYPE_CATEGORY`: `TRC_TYPE_CODE CHAR(2)`, `TRC_TYPE_CATEGORY CHAR(4)` (primary key together), `TRC_CAT_DATA VARCHAR(50)`; foreign key `TRC_TYPE_CODE` → `TR_TYPE` with `ON DELETE RESTRICT` (`ctl/DB2CREAT.ctl`). |
| FR-TT-DATA-02 | No database is shipped. The rows are those the job `CREADB21` loads with `ctl/DB2LTTYP.ctl` (7 types) and `ctl/DB2LTCAT.ctl` (18 categories); the Rust port reads these two files as they are. String constants are VARCHAR, so a loaded value keeps its own length (`PURCHASE` is 8 bytes); a value stored from a `PIC X(50)` host variable keeps its trailing blanks. |
| FR-TT-DATA-03 | Comparisons pad with blanks and follow the EBCDIC collating sequence (the tables are `CCSID EBCDIC`); `LIKE` is case-sensitive and does not pad. SQLCODEs: 0, +100 (no row), −803 (duplicate key), −532 (delete restricted), −404 (value too long), −311 (bad VARCHAR length), −501/−502 (cursor not open/already open), −904 (store failure). Checked once on IBM Db2 12.1 for Linux (`rust/tools/db2-check.sh`, 2026-12-03): value lengths, −803, −532, +100, trailing blanks, too-long values (−433 there, −404 on z/OS), `LIKE` and the cursor predicates all as stated; Db2 for Linux gives SQLSTATE 23001 for −532 with `ON DELETE RESTRICT`, the crate keeps z/OS's 23504 (not shown on any screen). |
| FR-TT-DATA-04 | The data reset (`carddemo reset`) and the job `CREADB21` put both tables back to the shipped rows. |

## FR-TTU — Transaction type maintenance (CTTU, COTRTUPC, map COTRTUP/CTRTUPA)

| ID | Requirement |
|-----|------------------------------|
| FR-TTU-01 | First entry (admin menu option 6, or F2 in the list): empty key, prompt `Enter transaction type to be maintained`, key field unprotected. |
| FR-TTU-02 | Key edit: blank → `Tran Type code must be supplied.`; not a NUMVAL number → `Tran Type code must be numeric.`; zero → `Tran Type code must not be zero.` The key is then edited to two digits (`2` → `02`). |
| FR-TTU-03 | Found → type and description shown, description unprotected, prompt `Enter transaction type to be maintained` (sic), F4=Delete and F12=Cancel shown. Not found → `No record found for this key in database`, prompt `Press F05 to add. F12 to cancel`, F5 shown. |
| FR-TTU-04 | Changed description: it must be supplied (`Transaction Desc must be supplied.`) and contain letters and digits only (`Transaction Desc can have numbers or alphabets only.`); valid → `Changes validated.Press F5 to save`. Unchanged (case-insensitive) → `No change detected with respect to values fetched.` |
| FR-TTU-05 | F5 saves: `UPDATE`; when no row was updated (+100), `INSERT`; then SYNCPOINT and `Changes committed to database`. F12 before saving → `Update was cancelled`. |
| FR-TTU-06 | Add: F5 on a not-found key → `Enter new transaction type details.`; the description is edited as in FR-TTU-04 and saved with F5. |
| FR-TTU-07 | Delete: F4 → `Delete this record ? Press F4 to confirm`; F4 again → `DELETE`, SYNCPOINT, `Delete successful.`; F12 → `Delete was cancelled`. A type that still has categories is refused (−532): `Please delete associated child records first:SQLCODE : -532:` followed by the SQLERRM area of the SQLCA. |
| FR-TTU-08 | Other keys → `Invalid key pressed`. F3 → the caller (admin menu or list), after a SYNCPOINT. |

## FR-TTL — Transaction type list (CTLI, COTRTLIC, map COTRTLI/CTRTLIA)

| ID | Requirement |
|-----|------------------------------|
| FR-TTL-01 | Seven types per page in key order, read with the cursor `C-TR-TYPE-FORWARD` (`TR_TYPE >= start key`); an eighth row is fetched to know whether a next page exists. The page number is shown. A priming query (`SELECT 1 FROM SYSIBM.SYSDUMMY1`) runs first in every task. |
| FR-TTL-02 | F8 → next page; on the last page `No more pages for these search conditions` / `No more pages to display`. F7 → previous page with the cursor `C-TR-TYPE-BACKWARD` (`TR_TYPE < first key`, descending); on page 1 `No previous pages to display`. |
| FR-TTL-03 | Filters: type code (must be two digits: `TYPE CODE FILTER,IF SUPPLIED MUST BE A 2 DIGIT NUMBER`) and description (`LIKE '%' || TRIM(text) || '%'`, case-sensitive). No matching row → `No Records found for these filter conditions`, filter in red. A changed filter restarts paging. |
| FR-TTL-04 | Row action `D` or `U` (one at a time: `Please select only 1 action`; other codes: `Action code selected is invalid`). `D` + Enter → `Delete HIGHLIGHTED row ? Press F10 to confirm`; F10 → `DELETE`, SYNCPOINT, `HIGHLIGHTED row deleted.Hit Enter to continue`. `U` → the row's description becomes editable: `Update HIGHLIGHTED row. Press F10 to save`; F10 → `UPDATE`, SYNCPOINT, `HIGHLIGHTED row was updated`. |
| FR-TTL-05 | DB2 errors are shown as `<action> SQLCODE:<code> <DSNTIAC text>` (KD-17). |
| FR-TTL-06 | F2 → transaction type maintenance (COTRTUPC). F3 → admin menu. Other keys act as Enter. |

## FR-TTB — Batch (jobs MNTTRDB2, TRANEXTR, CREADB21)

| ID | Requirement |
|-----|------------------------------|
| FR-TTB-01 | MNTTRDB2 runs COBTUPDT on the data set `INPFILE` (53-byte records): column 1 `A` add, `U` update, `D` delete, `*` comment; columns 2–3 the type; 4–53 the description (stored with its trailing blanks). Each record is displayed (`PROCESSING   ...`) with the outcome (`RECORD INSERTED SUCCESSFULLY` etc.). Errors: `Error accessing: TRANSACTION_TYPE table. SQLCODE:<code>`, `No records found.`, `ERROR: TYPE NOT VALID`; each sets RETURN-CODE 4 and processing continues (KD-18). Without the data set the step is not run (allocation error). |
| FR-TTB-02 | TRANEXTR backs up `TRANTYPE.PS` and `TRANCATG.PS` to new generations of `TRANTYPE.BKUP` and `TRANCATG.PS.BKUP`, deletes them, and unloads the tables into them: `TR_TYPE || CAST(TR_DESCRIPTION AS CHAR(50)) || '00000000'` and `TRC_TYPE_CODE || TRC_TYPE_CATEGORY || CAST(TRC_CAT_DATA AS CHAR(50)) || '0000'`, 60-byte records in key order. The jobs TRANTYPE and TRANCATG then load these extracts into the VSAM files (the shipped files until there is an extract). |
| FR-TTB-03 | CREADB21 creates the tables and loads the shipped rows (FR-TT-DATA-02). |

## Known defects of the DB2 module (kept)

| ID | Description |
|-----|------------------------------|
| KD-17 | CSDB2RWY declares DSNTIAC's record length as a halfword (`WS-DSNTIAC-LRECL PIC S9(4) COMP`); DSNTIAC reads a fullword, as IBM documents its interface. It gets X'0048' plus the next two bytes of WORKING-STORAGE, a length outside 72–240, and returns 8, so COTRTLIC's DB2 messages end in `DSNTIAC CD08` instead of the explanation (e.g. `Please delete associated child records first: SQLCODE: -532 DSNTIAC CD08`). The DSNTIAC wording used when the length is valid is our own (decision D2.1), as is the order of DSNTIAC's checks. |
| KD-18 | COBTUPDT: WS-RETURN-MSG is never cleared, so a shorter message shows the end of the previous one (`No records found.TRANSACTION_TYPE table. SQLCODE: -803`). 9999-ABEND only sets RETURN-CODE 4; the next SQL statement (a CALL, like the precompiler's `CALL 'DSNHLI'`) sets it back to 0, so the step ends with 4 only if no statement followed the last error. If INPFILE cannot be opened the original reads the unopened file for ever; the Rust step ends with U0999 instead. |
| KD-19 | COTRTUPC: in the add state 1200-EDIT-MAP-INPUTS skips the key edit, so a type added after typing `8` is stored as `8 `, not `08`; a later search for `8` or `08` (both edited to `08`) does not find it. |
| KD-20 | COTRTUPC: a delete refused with −532 leaves the state at `8` (start delete), which 2000-DECIDE-ACTION does not handle: the next Enter ends the task with ABEND-ROUTINE (`UNEXPECTED DATA SCENARIO`, abend 9999). |
| KD-21 | COTRTUPC 9600-WRITE-PROCESSING: after a failed UPDATE or INSERT it sets `Update of record failed` and then STRINGs the SQL error over it; the 88-level test that follows compares the whole message, no longer matches, and the state becomes "committed". The INSERT error message shows the UPDATE's SQLCODE (WS-DISP-SQLCODE is not set again). Only reachable when the store fails. |
| KD-22 | COTRTLIC: after a deleted row (F10) the page is not read again, so the deleted row is still listed until the next Enter; F2 sets the user type to `U` (user) before going to COTRTUPC. On F7, fewer than seven rows before the first one shown (possible after deletes or with filters) end the backward fetch with +100, which the program reports as an error (`Error on fetch Cursor C-TR-TYPE-BACKWARD SQLCODE:  100 DSNTIAC CD08`). |
| KD-23 | The shipped DB2 rows differ from the shipped VSAM files: descriptions in capitals (`PURCHASE` / `Purchase`) and type 06 spelled `REVERAL`. TRANEXTR followed by TRANTYPE/TRANCATG therefore changes the descriptions in the transaction report. |
| KD-24 | The load members DB2LTTYP and DB2LTCAT do not end their INSERT with `;` before `COMMIT;`, so `COMMIT` is read as a correlation name of the last SELECT and the INSERT still runs (the job's normal end commits). Confirmed on IBM Db2 12.1 for Linux (`rust/tools/db2-check.sh`, 2026-12-03). |
