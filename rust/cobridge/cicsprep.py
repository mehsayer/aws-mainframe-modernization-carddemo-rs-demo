#!/usr/bin/env python3
"""CICS translator and build for running the ORIGINAL CardDemo online programs with GnuCOBOL.

Like IBM's CICS translator, it replaces every `EXEC CICS ... END-EXEC` with a CALL. The call goes through
a procedure pointer the bridge stores in the EIB (EIB-CDCICS), so the Rust runtime needs no exported
symbols. The original sources are not modified; the output goes to rust/cobridge/build/.

Call layout:  CALL EIB-CDCICS USING DFHEIBLK
                   BY CONTENT 'Dn' 'descriptor piece 1' ... 'descriptor piece n'
                   <argument 1> <argument 2> ...
The descriptor is the command and its options in source order, e.g. `READ DATASET=1 RIDFLD=2 INTO=3
LENGTH=4 KEYLENGTH=5 UPDATE RESP`; `NAME=k` means the option's value is argument k (1-based after the
descriptor). Data areas are passed BY REFERENCE, literals and LENGTH OF ... BY CONTENT.
After the call:  IF RETURN-CODE NOT = 0 GOBACK END-IF      (XCTL, RETURN, ABEND, abend conditions)
                 MOVE EIBRESP TO <RESP>  /  MOVE EIBRESP2 TO <RESP2>

  python3 rust/cobridge/cicsprep.py          # translate + compile everything into build/modules
"""
import os, re, shutil, subprocess, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
APP = ROOT / "cobol" / "app"
BUILD = HERE / "build"
SRC_OUT, CPY_OUT = BUILD / "src", BUILD / "cpy"


DEFAULT_MODULES = BUILD / "modules"


def modules_dir():
    """Where the compiled modules go and where the runtime loads them from. The one rule, also used by
    demo.py and online.py and mirrored by cobridge::modules_dir: a non-empty CARDDEMO_COBOL_MODULES (made
    absolute against the current directory, symlinks and '..' kept as the OS will resolve them, like Rust's
    std::path::absolute), else rust/cobridge/build/modules. (When running modules, cobridge::modules_dir also
    looks for cobol-modules next to the program first: the layout of the Linux release package.)"""
    v = os.environ.get("CARDDEMO_COBOL_MODULES", "")
    if not v:
        return DEFAULT_MODULES
    p = Path(v)
    return p if p.is_absolute() else Path.cwd() / p


def module_names():
    """The files this build writes into the module directory (and the only ones it ever removes)."""
    online, batch = db2_programs()
    return ([f"{p.stem}.so" for p in online_programs() + online + batch]
            + ["CSUTLDTC.so", "CEEDAYS.so", "CDSQL.so", "DSNTIAC.so"])


MOD_OUT = None  # set in build() (the online program list is needed first)
# CICSPREP_TRACE=1: modules with GnuCOBOL's paragraph trace (difftest/coverage.py; never for the release)
COBC = ["cobc", "-std=ibm", "-fsign=EBCDIC", "-I", str(CPY_OUT)] + (["-ftrace"] if os.environ.get("CICSPREP_TRACE") else [])

# CICS response codes (DFHRESP)
RESP = {"NORMAL": 0, "ERROR": 1, "RDATT": 2, "WRBRK": 3, "EOF": 4, "EODS": 5, "EOC": 6, "INBFMH": 7,
        "ENDINPT": 8, "NONVAL": 9, "NOSTART": 10, "TERMIDERR": 11, "FILENOTFOUND": 12, "NOTFND": 13,
        "DUPREC": 14, "DUPKEY": 15, "INVREQ": 16, "IOERR": 17, "NOSPACE": 18, "NOTOPEN": 19,
        "ENDFILE": 20, "ILLOGIC": 21, "LENGERR": 22, "QZERO": 23, "SIGNAL": 24, "QBUSY": 25,
        "ITEMERR": 26, "PGMIDERR": 27, "TRANSIDERR": 28, "ENDDATA": 29, "INVTSREQ": 30, "EXPIRED": 31,
        "RETPAGE": 32, "RTEFAIL": 33, "RTESOME": 34, "TSIOERR": 35, "MAPFAIL": 36, "INVERRTERM": 37,
        "INVMPSZ": 38, "IGREQID": 39, "OVERFLOW": 40, "INVLDC": 41, "NOSTG": 42, "JIDERR": 43,
        "QIDERR": 44, "NOJBUFSP": 45, "DSSTAT": 46, "SELNERR": 47, "FUNCERR": 48, "UNEXPIN": 49,
        "NOPASSBKRD": 50, "NOPASSBKWR": 51, "SYSIDERR": 53, "ISCINVREQ": 54, "ENQBUSY": 55,
        "ENVDEFERR": 56, "IGREQCD": 57, "SESSIONERR": 58, "SYSBUSY": 59, "SESSBUSY": 60,
        "NOTALLOC": 61, "CBIDERR": 62, "INVEXITREQ": 63, "INVPARTNSET": 64, "INVPARTN": 65,
        "PARTNFAIL": 66, "USERIDERR": 69, "NOTAUTH": 70, "VOLIDERR": 71, "SUPPRESSED": 72,
        "RESIDERR": 75, "NOSPOOL": 80, "TERMERR": 81, "ROLLEDBACK": 82, "END": 83, "DISABLED": 84,
        "ALLOCERR": 85, "STRELERR": 86, "OPENERR": 87, "SPOLBUSY": 88, "SPOLERR": 89, "NODEIDERR": 90,
        "TASKIDERR": 91, "TCIDERR": 92, "DSNNOTFOUND": 93, "LOADING": 94, "MODELIDERR": 95,
        "OUTDESCRERR": 96, "PARTNERIDERR": 97, "PROFILEIDERR": 98, "NETNAMEIDERR": 99,
        "LOCKED": 100, "RECORDBUSY": 101, "UOWNOTFOUND": 102, "UOWLNOTFOUND": 103}

# options whose value is a paragraph name (not passed as an argument)
LABEL_OPTS = {"LABEL"} | set(RESP)


def card_lines(path):
    return path.read_text(encoding="latin-1").expandtabs(4).splitlines()


def is_comment(l):
    return len(l) > 6 and l[6] in "*/"


def tokenize(text):
    """Split the inside of EXEC CICS ... END-EXEC into words and NAME(arg) pairs (balanced parentheses)."""
    out, i, n = [], 0, len(text)
    while i < n:
        if text[i].isspace() or text[i] == ",":
            i += 1
            continue
        m = re.match(r"[A-Za-z0-9-]+", text[i:])
        if not m:
            raise ValueError(f"cannot parse EXEC CICS near: {text[i:i + 40]!r}")
        word = m.group(0).upper()
        i += len(word)
        while i < n and text[i] == " ":
            i += 1
        if i < n and text[i] == "(":
            depth, j, q = 0, i, None
            while j < n:
                c = text[j]
                if q:
                    if c == q:
                        q = None
                elif c in "'\"":
                    q = c
                elif c == "(":
                    depth += 1
                elif c == ")":
                    depth -= 1
                    if depth == 0:
                        break
                j += 1
            out.append((word, " ".join(text[i + 1:j].split())))
            i = j + 1
        else:
            out.append((word, None))
    return out


def arg_phrase(v):
    """How to pass an option value."""
    if re.fullmatch(r"'[^']*'|\"[^\"]*\"", v) or re.fullmatch(r"[+-]?\d+", v):
        return "BY CONTENT " + v
    if v.upper().startswith("LENGTH OF "):
        return "BY CONTENT " + v
    return "BY REFERENCE " + v


def translate_exec(text, labels):
    """COBOL statements for one EXEC CICS block (the text between EXEC CICS and END-EXEC).

    `labels` lists the program's HANDLE CONDITION / HANDLE ABEND targets: label k is reached when the
    bridge returns RETURN-CODE 1 + k (CICS branches there instead of returning to the statement)."""
    toks = tokenize(text)
    cmd = toks[0][0]
    # RECEIVE MAP without INTO / SEND MAP without FROM use the program's symbolic map (map name + I / O)
    opts = {k: v for k, v in toks[1:]}
    if cmd in ("RECEIVE", "SEND") and "MAP" in opts and not ({"INTO", "SET", "FROM", "MAPONLY"} & set(opts)):
        m = opts["MAP"]
        if not re.fullmatch(r"'[A-Z0-9#@$]+'", m):
            raise ValueError(f"MAP({m}) without INTO/FROM: map name must be a literal")
        toks.append(("INTO" if cmd == "RECEIVE" else "FROM", m.strip("'") + ("I" if cmd == "RECEIVE" else "O")))
    desc, args, after = [cmd], [], []
    for name, val in toks[1:]:
        if name in ("RESP", "RESP2"):
            desc.append(name)
            after.append(f"MOVE {'EIBRESP' if name == 'RESP' else 'EIBRESP2'} TO {val}")
        elif val is None:
            desc.append(name)
        elif name in LABEL_OPTS:
            desc.append(f"{name}:{1 + labels.index(val)}")
        else:
            args.append(arg_phrase(val))
            desc.append(f"{name}={len(args)}")
    d = " ".join(desc)
    pieces = [d[i:i + 40] for i in range(0, len(d), 40)]
    stmts = ["CALL EIB-CDCICS USING DFHEIBLK",
             f"BY CONTENT 'D{len(pieces)}'"] + [f"'{p}'" for p in pieces] + args + ["END-CALL"]
    stmts += [f"IF RETURN-CODE = {1 + k} GO TO {lab} END-IF" for k, lab in enumerate(labels)]
    stmts += ["IF RETURN-CODE NOT = 0 GOBACK END-IF"] + after
    return stmts


def emit(stmts, indent=12):
    """Lay statements out in area B (columns 12-72), breaking long phrases at blanks."""
    out = []
    for s in stmts:
        line = " " * indent + s
        while len(line) > 72:
            cut = line.rfind(" ", indent + 4, 72)
            if cut <= indent:
                raise ValueError(f"cannot fit: {s}")
            out.append(line[:cut])
            line = " " * (indent + 4) + line[cut + 1:]
        out.append(line)
    return out


# ---------------------------------------------------------------------------- EXEC SQL (DB2 module)
#
# Like the DB2 precompiler: `EXEC SQL INCLUDE` members are copied in (and translated in turn), DECLARE TABLE and
# DECLARE CURSOR generate no code, and every other statement becomes
#     CALL 'CDSQL' USING BY CONTENT 'Dn' 'descriptor piece 1' ... BY REFERENCE <host variables> SQLCA
# CDSQL.so (cdsql.c) passes the call to the bridge, which runs the statement on the db2 crate and fills the SQLCA.
# A CALL sets RETURN-CODE, as the precompiler's CALL 'DSNHLI' does. The descriptor is `SQL <op> [<cursor>] T=<types>`,
# one type letter per host variable in source order: C character, V VARCHAR (level-49 pair), N numeric.
# Only the module's own statements are known (SQL_OPS); anything else stops the build.

DB2_APP = APP / "app-transaction-type-db2"
SQL_INCLUDES = [(DB2_APP / "cpy", ".cpy"), (DB2_APP / "dcl", ".dcl")]


def sql_norm(text):
    """Upper case, single blanks, no blanks around , ( ) = < > (string literals in these statements have none)."""
    t = " ".join(text.upper().split())
    return re.sub(r"\s*([,()=<>])\s*", r"\1", t)


_FILTER = ("((?='1' AND TR_TYPE=?) OR (?<>'1')) AND ((?='1' AND TR_DESCRIPTION LIKE TRIM(?)) OR (?<>'1'))")
SQL_OPS = {sql_norm(k): v for k, v in {
    "SELECT 1 INTO ? FROM SYSIBM.SYSDUMMY1 FETCH FIRST 1 ROW ONLY": "DUMMY",
    "SELECT TR_TYPE, TR_DESCRIPTION INTO ?, ? FROM CARDDEMO.TRANSACTION_TYPE WHERE TR_TYPE = ?": "SELTYPE",
    "INSERT INTO CARDDEMO.TRANSACTION_TYPE (TR_TYPE, TR_DESCRIPTION) VALUES (?, ?)": "INSTYPE",
    "UPDATE CARDDEMO.TRANSACTION_TYPE SET TR_DESCRIPTION = ? WHERE TR_TYPE = ?": "UPDTYPE",
    "DELETE FROM CARDDEMO.TRANSACTION_TYPE WHERE TR_TYPE = ?": "DELTYPE",
    "SELECT COUNT(1) INTO ? FROM CARDDEMO.TRANSACTION_TYPE WHERE ((? = '1' AND TR_TYPE = ?) OR ? <> '1') "
    "AND ((? = '1' AND TR_DESCRIPTION LIKE TRIM(?)) OR ? <> '1')": "COUNT",
}.items()}
SQL_CURSORS = {sql_norm(k): v for k, v in {
    "SELECT TR_TYPE, TR_DESCRIPTION FROM CARDDEMO.TRANSACTION_TYPE WHERE TR_TYPE >= ? AND " + _FILTER
    + " ORDER BY TR_TYPE": "C-TR-TYPE-FORWARD",
    "SELECT TR_TYPE, TR_DESCRIPTION FROM CARDDEMO.TRANSACTION_TYPE WHERE TR_TYPE < ? AND " + _FILTER
    + " ORDER BY TR_TYPE DESC": "C-TR-TYPE-BACKWARD",
}.items()}


def rewrite_exec(lines, kind, replace):
    """Replace every `EXEC <kind> ... END-EXEC` block: replace(text, indent) gives the new lines (None: keep the
    block's lines as they are). Text before EXEC and after END-EXEC on the same lines stays in place."""
    out, block, start, in_exec, indent = [], [], 0, False, 12
    for n, l in enumerate(lines):
        if not in_exec:
            if is_comment(l) or len(l) <= 6:
                out.append(l)
                continue
            code = l[7:72]
            m = re.search(rf"\bEXEC\s+{kind}\b", code, re.I)
            if not m:
                out.append(l)
                continue
            in_exec, start, indent = True, n, 7 + m.start()
            head = code[:m.start()]
            block = [code[m.end():]]
        else:
            if is_comment(l):
                continue
            block.append(l[7:72] if len(l) > 7 else "")
        joined = " ".join(block)
        e = re.search(r"\bEND-EXEC\b", joined, re.I)
        if e:
            in_exec = False
            new = replace(joined[:e.start()], max(12, indent))
            if new is None:
                out += lines[start:n + 1]
                continue
            if head.strip():
                out.append(lines[start][:7] + head.rstrip())
            out += new
            tail = joined[e.end():].strip()
            if tail and not (new == [] and tail == "."):  # no code (DECLARE): its period goes too
                out.append(" " * max(12, indent) + tail)
    if in_exec:
        raise ValueError(f"unterminated EXEC {kind}")
    return out


def sql_includes(lines):
    """Copy in the EXEC SQL INCLUDE members (recursively); SQLCA becomes COPY SQLCA (rust/cobridge/copy)."""
    def include(text, indent):
        m = re.fullmatch(r"\s*INCLUDE\s+([A-Z0-9#@$]+)\s*", text, re.I)
        if not m:
            return None
        name = m.group(1).upper()
        if name == "SQLCA":
            return ["       COPY SQLCA."]
        for d, ext in SQL_INCLUDES:
            if (d / f"{name}{ext}").exists():
                return sql_includes(card_lines(d / f"{name}{ext}"))
        raise ValueError(f"EXEC SQL INCLUDE {name}: member not found")
    return [l for l in rewrite_exec(lines, "SQL", include)]


def hv_types(lines):
    """Data name -> host variable type: N numeric, C character, V VARCHAR (a group of two level-49 items)."""
    entries = []
    for l in lines:
        if is_comment(l) or len(l) <= 7:
            continue
        code = l[7:72]
        m = re.match(r"\s*(\d\d)\s+([A-Z0-9-]+)\b(.*)", code, re.I)
        if m:
            entries.append([int(m.group(1)), m.group(2).upper(), m.group(3)])
        elif entries and not re.match(r"\s*(PROCEDURE|WORKING-STORAGE|LINKAGE|FILE|LOCAL-STORAGE)\b", code, re.I):
            entries[-1][2] += " " + code
    types = {}
    for i, (lvl, name, rest) in enumerate(entries):
        pic = re.search(r"\bPIC(?:TURE)?\s+(?:IS\s+)?(\S+)", rest, re.I)
        if pic:
            types[name] = "C" if re.search(r"[XA]", pic.group(1), re.I) else "N"
        else:
            types[name] = "V" if i + 1 < len(entries) and entries[i + 1][0] == 49 else "C"
    return types


def sql_statements(lines):
    """Translate the EXEC SQL statements (INCLUDEs already copied in)."""
    types = hv_types(lines)
    cursors = {}

    def call(op, hvs, indent):
        t = "".join(types[h] for h in hvs)
        d = f"SQL {op} T={t}" if t else f"SQL {op}"
        pieces = [d[i:i + 40] for i in range(0, len(d), 40)]
        stmts = ["CALL 'CDSQL' USING", f"BY CONTENT 'D{len(pieces)}'"] + [f"'{p}'" for p in pieces]
        stmts += ["BY REFERENCE"] + hvs + ["SQLCA", "END-CALL"]
        return emit(stmts, indent)

    def stmt(text, indent):
        norm = sql_norm(text)
        if re.match(r"DECLARE \S+ TABLE\b", norm):
            return []
        m = re.match(r"DECLARE (\S+) CURSOR FOR (.*)", norm)
        if m:
            sel = m.group(2)
            key = re.sub(r":[A-Z0-9-]+", "?", sel)
            if SQL_CURSORS.get(key) != m.group(1):
                raise ValueError(f"unknown cursor: {norm}")
            cursors[m.group(1)] = re.findall(r":([A-Z0-9-]+)", sel)
            return []
        m = re.fullmatch(r"(OPEN|CLOSE) (\S+)", norm)
        if m:
            return call(f"{m.group(1)} {m.group(2)}", cursors[m.group(2)] if m.group(1) == "OPEN" else [], indent)
        m = re.fullmatch(r"FETCH (\S+) INTO (.*)", norm)
        if m:
            return call(f"FETCH {m.group(1)}", re.findall(r":([A-Z0-9-]+)", m.group(2)), indent)
        key = re.sub(r":[A-Z0-9-]+", "?", norm)
        if key not in SQL_OPS:
            raise ValueError(f"unknown SQL statement: {norm}")
        return call(SQL_OPS[key], re.findall(r":([A-Z0-9-]+)", norm), indent)

    return rewrite_exec(lines, "SQL", stmt)


def translate_sql(lines):
    return sql_statements(sql_includes(lines))


def db2_programs():
    """The DB2 module's programs: online (CICS + SQL) and batch (SQL only)."""
    return sorted((DB2_APP / "cbl").glob("COTRT*C.cbl")), [DB2_APP / "cbl" / "COBTUPDT.cbl"]


def translate(src: Path, sql=False) -> str:
    lines = card_lines(src)
    if sql:
        lines = translate_sql(lines)
    out, block, block_indent, in_exec = [], [], 12, False
    labels = []
    for m in re.finditer(r"HANDLE\s+(?:CONDITION|ABEND)\b(.*?)END-EXEC", " ".join(l[7:72] for l in lines if not is_comment(l)), re.S):
        for name, val in tokenize(m.group(1)):
            if name in LABEL_OPTS and val and val not in labels:
                labels.append(val)
    has_commarea = any(re.search(r"\b01\s+DFHCOMMAREA\b", l[7:72]) for l in lines if not is_comment(l))
    for l in lines:
        if is_comment(l) or len(l) <= 6:
            out.append(l)
            continue
        code = l[7:72] if len(l) > 7 else ""
        if not in_exec:
            m = re.search(r"\bEXEC\s+CICS\b", code, re.I)
            if m:
                in_exec = True
                block_indent = 7 + m.start()
                head = code[:m.start()]
                if head.strip():
                    out.append(l[:7] + head.rstrip())
                block = [code[m.end():]]
                code = ""
            else:
                code = re.sub(r"DFHRESP\s*\(\s*([A-Z0-9]+)\s*\)", lambda m: str(RESP[m.group(1)]), code)
                if re.search(r"^\s*PROCEDURE\s+DIVISION\b", code) and "USING" not in code:
                    code = code.replace("PROCEDURE DIVISION", "PROCEDURE DIVISION USING DFHEIBLK DFHCOMMAREA", 1)
                elif re.search(r"^\s*PROCEDURE\s+DIVISION\s+USING\s+DFHCOMMAREA", code):
                    code = code.replace("USING DFHCOMMAREA", "USING DFHEIBLK DFHCOMMAREA", 1)
                if re.match(r"^\s*LINKAGE\s+SECTION\.", code):
                    out.append(l[:7] + code.rstrip())
                    out.append("       COPY DFHEIBLK.")
                    if not has_commarea:
                        out.append("       01  DFHCOMMAREA PIC X.")
                    continue
                if re.match(r"^\s*PROCEDURE\s+DIVISION", code) and not any("COPY DFHEIBLK" in o for o in out):
                    out.append("       LINKAGE SECTION.")
                    out.append("       COPY DFHEIBLK.")
                    if not has_commarea:
                        out.append("       01  DFHCOMMAREA PIC X.")
                out.append((l[:7] + code).rstrip())
                continue
        else:
            block.append(code)
        joined = " ".join(block)
        e = re.search(r"\bEND-EXEC\b", joined, re.I)
        if in_exec and e:
            in_exec = False
            tail = joined[e.end():].strip()
            out += emit(translate_exec(joined[:e.start()], labels), max(12, block_indent))
            if tail:
                out.append(" " * max(12, block_indent) + tail)
    if in_exec:
        raise ValueError(f"{src.name}: unterminated EXEC CICS")
    return "\n".join(out) + "\n"


def online_programs():
    return sorted(p for p in (APP / "cbl").glob("CO*.cbl") if p.stem.endswith("C") and p.stem != "COBSWAIT")


def build():
    global MOD_OUT
    MOD_OUT = modules_dir()
    for d in (SRC_OUT, CPY_OUT):  # our own scratch directories
        shutil.rmtree(d, ignore_errors=True)
        d.mkdir(parents=True)
    # The module directory may be a user-chosen directory (CARDDEMO_COBOL_MODULES): never clear it, only
    # replace the files this build produces.
    MOD_OUT.mkdir(parents=True, exist_ok=True)
    for n in module_names():
        (MOD_OUT / n).unlink(missing_ok=True)
    for d in (APP / "cpy", APP / "cpy-bms", DB2_APP / "cpy-bms"):
        for f in d.iterdir():
            (CPY_OUT / f.name).write_text(f.read_text(encoding="latin-1").expandtabs(4), encoding="latin-1")
    for f in (HERE / "copy").iterdir():
        shutil.copy(f, CPY_OUT / f.name)
    errors = 0
    for p in online_programs():
        out = SRC_OUT / f"{p.stem}.cbl"
        out.write_text(translate(p), encoding="latin-1")
        r = subprocess.run(COBC + ["-m", str(out), "-o", str(MOD_OUT / f"{p.stem}.so")], capture_output=True, text=True)
        if r.returncode:
            errors += 1
            sys.stderr.write(f"--- {p.stem}\n{r.stderr}")
    # CSUTLDTC (date check, no CICS) from the original source; CEEDAYS (Language Environment) in C
    r = subprocess.run(COBC + ["-m", str(APP / "cbl" / "CSUTLDTC.cbl"), "-o", str(MOD_OUT / "CSUTLDTC.so")],
                       capture_output=True, text=True)
    errors += bool(r.returncode)
    sys.stderr.write(r.stderr)
    # the DB2 module: online programs (EXEC SQL, then EXEC CICS), the batch program (EXEC SQL only)
    db2_online, db2_batch = db2_programs()
    for p, sql_only in [(p, False) for p in db2_online] + [(p, True) for p in db2_batch]:
        out = SRC_OUT / f"{p.stem}.cbl"
        try:
            text = "\n".join(translate_sql(card_lines(p))) + "\n" if sql_only else translate(p, sql=True)
        except ValueError as e:
            errors += 1
            sys.stderr.write(f"--- {p.stem}\n{e}\n")
            continue
        out.write_text(text, encoding="latin-1")
        r = subprocess.run(COBC + ["-m", str(out), "-o", str(MOD_OUT / f"{p.stem}.so")], capture_output=True, text=True)
        if r.returncode:
            errors += 1
            sys.stderr.write(f"--- {p.stem}\n{r.stderr}")
    for c, mod in (("ceedays.c", "CEEDAYS"), ("cdsql.c", "CDSQL"), ("dsntiac.c", "DSNTIAC")):
        r = subprocess.run(["cobc", "-m", str(HERE / c), "-o", str(MOD_OUT / f"{mod}.so")], capture_output=True, text=True)
        errors += bool(r.returncode)
        sys.stderr.write(r.stderr)
    n = sum((MOD_OUT / m).exists() for m in module_names())
    shown = os.path.relpath(MOD_OUT, ROOT) if MOD_OUT.is_relative_to(ROOT) else str(MOD_OUT)
    print(f"{n} modules in {shown}" + (f", {errors} failed" if errors else ""))
    return errors == 0


if __name__ == "__main__":
    sys.exit(0 if build() else 1)
