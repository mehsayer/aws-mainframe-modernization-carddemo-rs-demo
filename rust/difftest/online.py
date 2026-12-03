#!/usr/bin/env python3
"""Online differential test: the ORIGINAL COBOL screen programs (on the CICS bridge) against the Rust port.

The online test suites (the 40 scripted manual cases and the other terminal journeys) run twice, once on
the Rust programs and once on the original COBOL programs, with the same keystrokes and the same data.
Every screen the terminal shows is recorded (text, map, cursor, each field's contents, colour and
attributes) and the two recordings are compared screen by screen. The tests' own assertions (messages,
data written to the files) must pass in both runs.

  python3 rust/difftest/online.py              # needs GnuCOBOL; builds the COBOL modules first
  python3 rust/difftest/online.py --rust-only  # no GnuCOBOL: the same tests on the Rust programs only

Machine-readable results (per test, per run) are written to out-online/results.json; that directory is
cleared first, so results from an earlier run are never reported again.
"""
import json, os, re, shutil, subprocess, sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "cobridge"))
import cicsprep  # noqa: E402  (the module-directory rule)

HERE = Path(__file__).resolve().parent
RS = HERE.parent
OUT = HERE / "out-online"
# test targets that drive the terminal through tests/common::region() (the others build their own regions)
TARGETS = ["manual_suite", "signon", "users", "cards_accounts", "transactions", "review_fixes", "coverage_sessions",
           "trantypes"]
# --only TARGET: compare one test file (difftest/fuzz.py uses it for fuzz_sessions, which is not in the default list)
if "--only" in sys.argv:
    TARGETS = [sys.argv[sys.argv.index("--only") + 1]]


TESTS = {}  # target -> region -> test name -> {"result": "ok"|"FAILED", "note": first panic line}
# --coverage DIR (difftest/coverage.py): the COBOL modules are built with the paragraph trace into DIR/modules
# (not the normal module directory, which the release packages), and each COBOL test run writes DIR/online-<target>.trace
COVERAGE = Path(sys.argv[sys.argv.index("--coverage") + 1]).resolve() if "--coverage" in sys.argv else None
if COVERAGE:
    os.environ.update(CARDDEMO_COBOL_MODULES=str(COVERAGE / "modules"), CICSPREP_TRACE="1")
ENDED_EARLY = []  # report sections for test runs that ended without libtest's summary


def run(target, region, logdir):
    print(f"  {target}: {region} ...", file=sys.stderr, flush=True)
    # screen logs: one <test name>.log per test in logdir (the COBOL sysout goes next to it, not into it);
    # absolute module directory for the test binaries, which run in another working directory
    sysout = logdir.parent / f"{region}-sysout.log"
    env = dict(os.environ, CARDDEMO_SCREEN_LOG=str(logdir), CARDDEMO_COBOL_MODULES=str(cicsprep.modules_dir()),
               CARDDEMO_COBOL_SYSOUT=str(sysout))
    if region == "cobol":
        env["CARDDEMO_REGION"] = "cobol"
        if COVERAGE:
            env.update(COB_SET_TRACE="Y", COB_TRACE_FILE=str(COVERAGE / f"online-{target}.trace"))
    r = subprocess.run(["cargo", "test", "--release", "-p", "online", "--test", target, "--", "--test-threads=1"],
                       cwd=RS, env=env, capture_output=True, text=True)
    out = r.stdout + r.stderr
    # the COBOL programs' DISPLAY output goes to a sysout file (tests/common), so libtest's lines are clean
    tests = {m.group(1): {"result": m.group(2), "note": ""} for m in re.finditer(r"^test (\w+) \.\.\. (ok|FAILED)$", out, re.M)}
    for m in re.finditer(r"thread '(\w+)'.*?panicked at [^\n]*\n([^\n]*)", out, re.S):
        if m.group(1) in tests:
            tests[m.group(1)]["note"] = m.group(2).strip()[:120]
    TESTS.setdefault(target, {})[region] = tests
    m = re.search(r"test result: \w+\. (\d+) passed; (\d+) failed", out)
    if not m:
        # OUT is fresh for every online.py run, so the whole sysout file is this run's
        run_sysout = sysout.read_text(encoding="latin-1") if sysout.exists() else ""
        section = ended_early(f"{target} / {region}", out, r.returncode, run_sysout, sysout.relative_to(OUT))
        sys.stderr.write(out[-3000:] + "\n" + section + "\n")
        ENDED_EARLY.append(section)
    return (int(m.group(1)), int(m.group(2))) if m else (0, -1)


def ended_early(name, out, returncode, run_sysout, sysout_name):
    """Report section for a test run without libtest's summary. Built if cargo started the test binary
    ("Running tests/..."): then the process ended early, and if libcob ended it (runtime error), its message
    is a "libcob:" line in this run's COBOL sysout file, not in the test output. Otherwise the
    tests did not build, and the compiler's errors are shown."""
    lines = out.splitlines()
    if re.search(r"^\s*Running tests/", out, re.M):
        libcob = [l for l in run_sysout.splitlines() if l.startswith("libcob:")][-5:]
        body = lines[-10:] + ([f"--- libcob's messages in {sysout_name}:"] + libcob if libcob else [])
        what = "the test run ended early"
    else:
        # rustc indents "-->" by the width of the line number
        body = [l for l in lines if l.startswith("error") or l.lstrip().startswith("-->")][:20]
        what = "the tests did not build"
    return "\n".join([f"### {name}: {what} (exit code {returncode})", "```", *body, "```"])


# Accepted differences: invalid data moved into a numeric field, where the result depends on the compiler.
# (field-line regex for the Rust run, for the COBOL run, explanation)
ACCEPTED = [
    (r'^  (?:TAMT\d{3}|TRNAMT) "\+00000000\.00" ', r'^  (?:TAMT\d{3}|TRNAMT) "\+[ .0]{11}" ',
     "Transaction list and transaction add (F5, copy of the last transaction), amount of the all-X'00' initialisation record: MOVE of X'00' 'digits' to +99999999.99. "
     "IBM COBOL uses the low half of each byte (0), as the Rust port does; GnuCOBOL leaves the integer digits blank."),
    (r'^  OPTION "[^0-9 "][^"]*" ', r'^  OPTION "00" ',
     "Menu option typed as letters: MOVE of the alphanumeric WS-OPTION-X to the numeric WS-OPTION and back to the "
     "screen. GnuCOBOL converts it to 00; IBM COBOL copies the bytes and repairs only the last zone; the Rust port "
     "redisplays the text."),
    (r'^  OPTION "  " ', r'^  OPTION "00" ',
     "Menu option not typed at all, Enter: the field arrives as LOW-VALUES, and the same MOVE to the numeric "
     "WS-OPTION and back applies to X'00' bytes. GnuCOBOL converts them to 00; the Rust port redisplays the bytes, "
     "as it does for letters (accepted difference 2); typed spaces and zeros give 00 on both."),
]


def screens(path):
    """Screen states: MAP/CURSOR line, TEXT line and the named-field lines (the rendered 24x80 text is derived
    from these fields plus the BMS constants, which both runs take from the same map definitions)."""
    if not path.exists():
        return []
    out = []
    for scr in path.read_text(encoding="latin-1").split("----\n")[:-1]:
        out.append([l for l in scr.splitlines() if l.startswith(("MAP ", "TEXT ")) or re.match(r'^  [A-Z][A-Z0-9]* "', l)])
    return out


def accepted(a, c):
    """True when two differing field lines are a documented compiler difference; records which one."""
    for i, (ra, rc, _) in enumerate(ACCEPTED):
        if re.match(ra, a) and re.match(rc, c):
            USED.add(i)
            return True
    return False


USED = set()


def same_screen(x, y):
    if len(x) != len(y):
        return False
    return all(u == v or accepted(u, v) for u, v in zip(x, y))


def rust_only():
    """No GnuCOBOL: run the same tests on the Rust programs and write results.json (no comparison)."""
    ok = True
    for target in TARGETS:
        d = OUT / target / "rust"
        d.mkdir(parents=True)
        p, f = run(target, "rust", d)
        ok &= f == 0
    (OUT / "results.json").write_text(json.dumps({"ok": ok, "rust_only": True, "tests": TESTS}, indent=1))
    print(f"Rust only: {'all tests pass' if ok else 'failures'} (no comparison with the original)")
    sys.exit(0 if ok else 1)


def main():
    if OUT.exists():
        shutil.rmtree(OUT)  # never leave an earlier run's results behind (fails loudly if it cannot)
    OUT.mkdir(parents=True)
    if "--rust-only" in sys.argv:
        rust_only()
    print("  building the original COBOL screen programs ...", file=sys.stderr, flush=True)
    b = subprocess.run([sys.executable, str(RS / "cobridge" / "cicsprep.py")], capture_output=True, text=True)
    if b.returncode:
        sys.exit(b.stdout + b.stderr)
    rows, details, total_screens, same_screens, ok = [], [], 0, 0, True
    for target in TARGETS:
        res = {}
        for region in ("rust", "cobol"):
            d = OUT / target / region
            d.mkdir(parents=True)
            res[region] = run(target, region, d)
        tests = sorted({p.name for p in (OUT / target / "rust").glob("*.log")} | {p.name for p in (OUT / target / "cobol").glob("*.log")})
        t_same = 0
        for name in tests:
            a, c = screens(OUT / target / "rust" / name), screens(OUT / target / "cobol" / name)
            total_screens += max(len(a), len(c))
            same = sum(1 for x, y in zip(a, c) if same_screen(x, y))
            same_screens += same
            if len(a) == len(c) and same == len(a):
                t_same += 1
                continue
            ok = False
            i = next((k for k, (x, y) in enumerate(zip(a, c)) if not same_screen(x, y)), min(len(a), len(c)))
            lines = [f"### {target} / {name[:-4]}: screen {i + 1} of {len(a)} (Rust) / {len(c)} (COBOL)", "```"]
            xa = a[i] if i < len(a) else ["<no screen>"]
            xc = c[i] if i < len(c) else ["<no screen>"]
            for u, v in zip(xa + [""] * (len(xc) - len(xa)), xc + [""] * (len(xa) - len(xc))):
                if u != v:
                    lines += [f"Rust : {u.rstrip()}", f"COBOL: {v.rstrip()}"]
            details.append("\n".join(lines[:40] + ["```"]))
        rp, rf = res["rust"]
        cp, cf = res["cobol"]
        ok &= rf == 0 and cf == 0
        rows.append(f"| {target} | {len(tests)} | {rp}/{rp + rf} | {cp}/{cp + cf} | {t_same}/{len(tests)} |")
    md = ["# Online differential test: original COBOL (CICS bridge) vs Rust", "",
          "Same keystrokes, same data; every screen compared (text, map, cursor, field contents, colours, attributes).", "",
          "| Test file | Tests | Pass (Rust) | Pass (COBOL) | Identical screen sequences |", "|---|--:|--:|--:|--:|"] + rows
    notes = [f"Accepted difference {k + 1}: {ACCEPTED[k][2]}" for k in sorted(USED)]
    md += ["", f"Screens compared: {total_screens}; identical: {same_screens}" +
           (f" (including {len(notes)} accepted compiler difference(s), below)." if notes else "."), ""] + notes + ["",
           f"**Overall: {'all screens identical, all tests pass on both' if ok else 'differences found'}**", ""] + ENDED_EARLY + details
    (OUT / "report.md").write_text("\n".join(md) + "\n")
    (OUT / "results.json").write_text(json.dumps({"ok": ok, "screens": total_screens, "identical": same_screens,
                                                  "tests": TESTS}, indent=1))
    print("\n".join(md))
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
