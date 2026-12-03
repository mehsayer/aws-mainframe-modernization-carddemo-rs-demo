#!/bin/sh
# One-time check of the Db2 rules the db2 crate follows, on IBM Db2 Community Edition (Db2 for Linux) in a
# container: decision D3.1 of docs/db2-plan.md. Db2 for Linux is not Db2 for z/OS (ASCII collation, SQLCODE -433
# where z/OS gives -404, no DSNTIAC), so only the rules the two share are checked here.
#
#   ENGINE="sudo podman" sh rust/tools/db2-check.sh   # about 4 GB and 5-15 minutes (or ENGINE="sudo docker")
#   KEEP=1 ENGINE="sudo podman" sh rust/tools/db2-check.sh   # leave the container running afterwards
# Db2 needs a rootful container: its startup remounts /database with setuid allowed, which rootless Podman
# refuses ("mount: /database: permission denied", then SQL1042C, "Db2 did not start").
# Output: rust/target/db2-check.log (the CLP transcript; each statement is followed by its result).
set -eu
ENGINE=${ENGINE:-sudo podman}
IMAGE=${IMAGE:-icr.io/db2_community/db2}
NAME=carddemo-db2check
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
CTL=$ROOT/cobol/app/app-transaction-type-db2/ctl
OUT=$ROOT/rust/target/db2-check.log
SQL=$(mktemp)
trap 'rm -f "$SQL"; [ -n "${KEEP:-}" ] || $ENGINE rm -f $NAME >/dev/null 2>&1 || true' EXIT

# the tables as CREADB21 defines them (DB2CREAT.ctl without the z/OS storage clauses)
cat >"$SQL" <<'EOF'
CONNECT TO CARDDEMO;
CREATE TABLE CARDDEMO.TRANSACTION_TYPE (TR_TYPE CHAR(2) NOT NULL, TR_DESCRIPTION VARCHAR(50) NOT NULL, PRIMARY KEY(TR_TYPE));
CREATE TABLE CARDDEMO.TRANSACTION_TYPE_CATEGORY (TRC_TYPE_CODE CHAR(2) NOT NULL, TRC_TYPE_CATEGORY CHAR(4) NOT NULL,
  TRC_CAT_DATA VARCHAR(50) NOT NULL, PRIMARY KEY(TRC_TYPE_CODE, TRC_TYPE_CATEGORY));
ALTER TABLE CARDDEMO.TRANSACTION_TYPE_CATEGORY FOREIGN KEY (TRC_TYPE_CODE)
  REFERENCES CARDDEMO.TRANSACTION_TYPE (TR_TYPE) ON DELETE RESTRICT;
EOF
# the load scripts as shipped (only their comment header removed); note that neither ends its INSERT with ';',
# so the INSERT ends at 'COMMIT;' (COMMIT is then a correlation name)
for f in DB2LTTYP DB2LTCAT; do grep -v '^/\*' "$CTL/$f.ctl" >>"$SQL"; echo >>"$SQL"; done
cat >>"$SQL" <<'EOF'
-- 1. seeded values keep their own length (string constants are VARCHAR): expect 8, 7, 6, ...
SELECT TR_TYPE, LENGTH(TR_DESCRIPTION) AS LEN, '<' || TR_DESCRIPTION || '>' AS VAL FROM CARDDEMO.TRANSACTION_TYPE ORDER BY TR_TYPE;
SELECT COUNT(*) AS CATEGORIES, MIN(LENGTH(TRC_CAT_DATA)) AS MINLEN, MAX(LENGTH(TRC_CAT_DATA)) AS MAXLEN FROM CARDDEMO.TRANSACTION_TYPE_CATEGORY;
-- 2. duplicate key: expect SQL0803N SQLSTATE=23505
INSERT INTO CARDDEMO.TRANSACTION_TYPE VALUES ('01', 'DUP');
-- 3. delete restricted by the categories: expect SQL0532N SQLSTATE=23504
DELETE FROM CARDDEMO.TRANSACTION_TYPE WHERE TR_TYPE = '01';
-- 4. no row: expect SQL0100W SQLSTATE=02000 for both
UPDATE CARDDEMO.TRANSACTION_TYPE SET TR_DESCRIPTION = 'X' WHERE TR_TYPE = '98';
DELETE FROM CARDDEMO.TRANSACTION_TYPE WHERE TR_TYPE = '98';
-- 5. a fixed-length (CHAR(50)) value keeps its trailing blanks in a VARCHAR column: expect 50
INSERT INTO CARDDEMO.TRANSACTION_TYPE VALUES ('99', CAST('TEST TYPE' AS CHAR(50)));
SELECT LENGTH(TR_DESCRIPTION) AS LEN FROM CARDDEMO.TRANSACTION_TYPE WHERE TR_TYPE = '99';
-- 6. too long: expect an error (z/OS: -404; Linux: -433), SQLSTATE=22001; blanks beyond 50 are cut: expect 50
UPDATE CARDDEMO.TRANSACTION_TYPE SET TR_DESCRIPTION = REPEAT('X', 51) WHERE TR_TYPE = '99';
UPDATE CARDDEMO.TRANSACTION_TYPE SET TR_DESCRIPTION = REPEAT('X', 50) || '   ' WHERE TR_TYPE = '99';
SELECT LENGTH(TR_DESCRIPTION) AS LEN FROM CARDDEMO.TRANSACTION_TYPE WHERE TR_TYPE = '99';
DELETE FROM CARDDEMO.TRANSACTION_TYPE WHERE TR_TYPE = '99';
-- 7. LIKE is case-sensitive and does not pad: expect 1, 0, 3, 0, 1
SELECT COUNT(*) AS PAY_UPPER FROM CARDDEMO.TRANSACTION_TYPE WHERE TR_DESCRIPTION LIKE '%PAY%';
SELECT COUNT(*) AS PAY_LOWER FROM CARDDEMO.TRANSACTION_TYPE WHERE TR_DESCRIPTION LIKE '%pay%';
SELECT COUNT(*) AS RE_TRIMMED FROM CARDDEMO.TRANSACTION_TYPE WHERE TR_DESCRIPTION LIKE TRIM(CAST('%RE%' AS CHAR(52)));
SELECT COUNT(*) AS LIKE_BLANK FROM CARDDEMO.TRANSACTION_TYPE WHERE TR_DESCRIPTION LIKE 'PAYMENT ';
SELECT COUNT(*) AS UNDERSCORE FROM CARDDEMO.TRANSACTION_TYPE WHERE TR_DESCRIPTION LIKE 'P_YMENT';
-- 8. comparisons pad with blanks: expect 1, 5
SELECT COUNT(*) AS EQ_PADDED FROM CARDDEMO.TRANSACTION_TYPE WHERE TR_DESCRIPTION = 'PAYMENT   ';
SELECT COUNT(*) AS GE_03 FROM CARDDEMO.TRANSACTION_TYPE WHERE TR_TYPE >= '03';
-- 9. the cursor predicates of COTRTLIC with host-variable-like values: expect 03 04 05 06 07, then 03 02 01
SELECT TR_TYPE FROM CARDDEMO.TRANSACTION_TYPE WHERE TR_TYPE >= '03' AND (('0' = '1' AND TR_TYPE = '  ') OR ('0' <> '1')) ORDER BY TR_TYPE;
SELECT TR_TYPE FROM CARDDEMO.TRANSACTION_TYPE WHERE TR_TYPE < '04' ORDER BY TR_TYPE DESC;
EOF

command -v "${ENGINE##* }" >/dev/null || { echo "${ENGINE##* } not found (set ENGINE=\"sudo docker\" to use Docker)"; exit 1; }
$ENGINE rm -f $NAME >/dev/null 2>&1 || true
echo "Starting $IMAGE (the first run downloads about 3 GB) ..."
$ENGINE run -d --name $NAME --privileged -e LICENSE=accept -e DB2INSTANCE=db2inst1 -e DB2INST1_PASSWORD=carddemo \
  -e DBNAME=CARDDEMO -e SAMPLEDB=false -e ARCHIVE_LOGS=false -e AUTOCONFIG=false "$IMAGE" >/dev/null
echo "Waiting for Db2 to finish its setup (5-15 minutes) ..."
i=0
until $ENGINE logs $NAME 2>&1 | grep -q 'Setup has completed'; do
  i=$((i + 1)); [ $i -lt 180 ] || { echo "Db2 did not start in 30 minutes; see: $ENGINE logs $NAME"; exit 1; }
  if [ "$($ENGINE inspect -f '{{.State.Running}}' $NAME 2>/dev/null)" != true ]; then
    $ENGINE logs $NAME 2>&1 | tail -15; echo "The Db2 container stopped (see above)."; exit 1
  fi
  sleep 10
done
$ENGINE cp "$SQL" $NAME:/tmp/check.sql
$ENGINE exec $NAME chmod 644 /tmp/check.sql
mkdir -p "$(dirname "$OUT")"
$ENGINE exec $NAME su - db2inst1 -c "db2 -tvf /tmp/check.sql" >"$OUT" 2>&1 || true
echo "Done: $OUT"
