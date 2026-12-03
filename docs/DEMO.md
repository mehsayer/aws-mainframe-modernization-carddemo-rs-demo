# CardDemo Live Demo Guide

*Presenter: Illia Burov*

This guide is for presenters and for audiences with only basic technical knowledge.
Every step says what to type, what you will see, and what it means.

## What the demo shows, in one minute

*CardDemo* is a sample credit-card system written for an IBM mainframe in **COBOL**, a programming
language from the 1960s that still runs many banks and insurers. It has two parts:

- **Batch jobs** run at night without anyone watching. They post the day's card transactions,
  calculate interest, print a transaction report and produce customer statements.
- **Online screens** are what staff use during the day: signing on, looking up accounts and cards,
  paying bills.

An AI (Claude Code) translated the whole system into **Rust**, a modern programming language.
In the demo we run **the original COBOL programs and the new Rust programs on the same data**, then
let the computer check that they produced exactly the same results.

| Folder | What is in it |
|---|---|
| `cobol/` | The original system, unchanged (from AWS's public CardDemo sample) |
| `rust/` | The translation produced with Claude Code |
| `demo/` | The demo commands used below |
| `docs/` | Requirements, test suite, this guide, the presentation (PDF) |

## Words you will hear

| Word | Plain meaning |
|---|---|
| Terminal | A window where you type commands instead of clicking |
| Command | One line you type in the terminal, then press **Enter** |
| Program | A piece of software that does one job, e.g. "post today's transactions" |
| Batch job | A program that runs on its own, usually at night, and writes files |
| Report / statement | Output files a person reads: a list of transactions, a customer's monthly statement |
| Compile | Turn source code into a program the computer can run |

## Demo 0: the download, no installation (for anyone, any time)

The project's GitHub page has ready-made downloads under **Releases**
(<https://github.com/mehsayer/aws-mainframe-modernization-carddemo-rs-demo/releases>): the Rust translation as
one program with the sample data, for **Windows** (a zip: unpack it, double-click `carddemo.exe`) and
**Linux** (a tar.gz: unpack it, run `./carddemo`). A menu offers the online screens, the nightly batch, the
transaction report and a viewer for the output files; on Linux with the GnuCOBOL runtime also the original
COBOL screens. Step by step: `docs/demo-quickstart.pdf` (also inside every download). No GnuCOBOL, Rust or
Python is needed for it. The demos below show more: the original COBOL programs and the automatic
comparison, from the project folder.

## Before the audience arrives (presenter, once)

You need three free tools installed: **GnuCOBOL** (runs COBOL outside a mainframe), **Rust** 1.88 or
newer and **Python 3**. On this machine they are already installed. On another Linux machine, for example:

```sh
sudo xbps-install -S gnucobol gmp-devel python3 rustup      # Void Linux
sudo apt install gnucobol python3 curl                       # Debian / Ubuntu, then Rust via rustup:
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

(The `cargo` package of Debian and Ubuntu is older than Rust 1.88 and cannot build the project.)

Open a terminal, go to the project folder and build everything once (takes a minute or two):

```sh
cd ~/src/aws-mainframe-modernization-carddemo-rs-demo
python3 demo/demo.py all
```

If the last line says **"The Rust programs produced exactly the same results as the original COBOL
programs."**, you are ready. Make the terminal font large (Ctrl and + in most terminals).

## In the browser: every demo on one page

```sh
python3 demo/web.py
```

This opens <http://127.0.0.1:8765/> in the browser (only this computer can reach it). The page does what the
commands below do, without typing them:

- **Nightly batch**: buttons for *Run COBOL*, *Run Rust*, *Compare results* and *Run all*, the programs' messages
  as they come, and a table of the five output files marked IDENTICAL or DIFFERENT. *Side by side* shows a
  file from both runs next to each other, scrolling together, with any differing line highlighted
  (*differences only* hides the identical lines). *As web pages* shows the customer statements from both runs.
- **Online screens**: the original COBOL screens on the left and the Rust screens on the right, each started
  with its own button and its own copy of the data. Click a screen to type into it; the buttons under it send
  Enter, F3, F7, F8 and the other keys (some browsers keep F1, F3 or F5 for themselves). *Compare every screen*
  runs the screen comparison of Demo 3.

Each button runs the same `demo.py` command as the steps below, so the results are the same files in
`demo/out/`. `Ctrl+C` in the terminal stops the page; `--port 9000` picks another port, `--no-browser` does not open
one. The online screens need Linux.

## Demo 1: one after the other (5 minutes)

Use a single terminal. Run the old system first, then the new one, then compare.

### Step 1: run the original COBOL system

```sh
python3 demo/demo.py cobol
```

What you will see (shortened):

```text
==> COBOL: loading the sample data (the same files the mainframe version ships with)
==> COBOL: daily posting (program CBTRN02C)
    TRANSACTIONS PROCESSED :000000300
    TRANSACTIONS REJECTED  :000000038
    return code 4
==> COBOL: interest calculation (program CBACT04C)
    50 interest transactions written, return code 0
==> COBOL: transaction report (program CBTRN03C)
==> COBOL: customer statements (programs CBSTM03A + CBSTM03B)
COBOL run finished in 0.1 s. Results in demo/out/cobol/:
    posting-log.txt       54 lines
    report.txt           519 lines
    statements.txt      1262 lines
    statements.html     6632 lines
```

**What to say:** "These are the original 1990s-style mainframe programs, unchanged, running on a laptop.
They processed 300 card transactions, refused 38 that went over the credit limit, added interest
for 50 accounts, and printed a report and 50 customer statements."

### Step 2: run the new Rust system

```sh
python3 demo/demo.py rust
```

You will see the same steps and the same counts (300 processed, 38 rejected), with the results
in `demo/out/rust/`.

**What to say:** "Same input, same jobs, but now every program is the Rust translation.
Nothing from the COBOL side is used."

### Step 3: let the computer compare

```sh
python3 demo/demo.py compare
```

```text
==> Comparing the results of the COBOL run and the Rust run, file by file
    posting-log.txt       54 lines   IDENTICAL
    rejected.txt          38 lines   IDENTICAL
    report.txt           519 lines   IDENTICAL
    statements.txt      1262 lines   IDENTICAL
    statements.html     6632 lines   IDENTICAL
The Rust programs produced exactly the same results as the original COBOL programs.
```

**What to say:** "Over 8,500 lines of output, character for character the same, including the
amounts, rounding, and even three mistakes the original programmers made, which we kept on purpose
so the new system behaves exactly like the old one until the business decides to fix them."

Shortcut: `python3 demo/demo.py all` runs steps 1 to 3 in one go.

## Demo 2: side by side (5 minutes)

This version is more visual. Open **two terminal windows** and place them next to each other
(left half and right half of the screen). In both, go to the project folder first:

```sh
cd ~/src/aws-mainframe-modernization-carddemo-rs-demo
```

| Left window: the old system | Right window: the new system |
|---|---|
| `python3 demo/demo.py cobol` | `python3 demo/demo.py rust` |

Press Enter in the left window, then in the right one. The audience sees both systems doing
the same work, step by step, with the same numbers.

### Look at the results side by side

**The transaction report**, old on the left, new on the right, in one window
(press the space bar to scroll and `q` to quit):

```sh
sdiff -w 270 demo/out/cobol/report.txt demo/out/rust/report.txt | less -S
```

Lines that are the same have nothing between the two halves. A difference would be marked with `|`.

**The customer statements as web pages**, one browser tab each:

```sh
xdg-open demo/out/cobol/statements.html
xdg-open demo/out/rust/statements.html
```

Switch between the two tabs: the statements are the same.

**One customer's statement**, the text version, first 40 lines of each:

```sh
head -40 demo/out/cobol/statements.txt
head -40 demo/out/rust/statements.txt
```

### Look at the code side by side (optional, for a technical audience)

The Rust code keeps the names of the original COBOL paragraphs, so you can follow one in the other.
For example, the step that creates a missing balance record:

| Left window | Right window |
|---|---|
| `less +/2700-A-CREATE cobol/app/cbl/CBTRN02C.cbl` | `less +/2700-A-CREATE rust/crates/batch/src/cbtrn02c.rs` |

## Demo 3: the online screens, old and new side by side (5–10 minutes)

The original screens were written for **IBM CICS**, the mainframe's transaction system, which does not run
on a laptop. To show them anyway, the project contains a small **stand-in for CICS**: the original COBOL
screen programs are compiled unchanged with the free COBOL compiler and use the same screen and file layer
as the Rust version. So both run in the same terminal window style, on their own copy of the same data.

Open **two terminal windows** side by side, both in the project folder:

| Left window: the original COBOL | Right window: the Rust translation |
|---|---|
| `python3 demo/demo.py online-cobol` | `python3 demo/demo.py online` |

The first `online-cobol` run compiles the COBOL screen programs (about half a minute). Each window shows
in its header which program is running (`Prog : COSGN00C` etc.); the program names are the same on both
sides, because the Rust modules keep the original names.

Keys: **Enter** sends the screen, **F3** goes back, **F7/F8** page up/down, **F5** saves, **Tab** moves to
the next field, **Esc** clears the screen, **Ctrl+Q** quits.

Do the same steps in both windows, one after the other:

1. User `USER0001`, password `PASSWORD`, Enter. You see the **Main Menu**.
2. Type `1` and Enter: **Account View**. Type account `00000000001` and Enter: balance, limits,
   the customer's name and address.
3. F3 back to the menu. Type `3`: the **Card List**. F8 shows the next page. Type `S` next to a card and
   press Enter to see its details.
4. F3 twice, then `10`: **Bill Payment**. Account `00000000001`, Enter shows the balance, type `Y` and
   Enter to pay. The screen shows the new transaction number, the same on both sides.
5. F3 to the menu, F3 again to sign off.

**What to say:** "On the left, the original 1990s mainframe programs; on the right, the AI's translation.
Same screens, same messages, same results, down to the transaction number."

### Let the computer compare the screens (2 minutes)

```sh
python3 demo/demo.py online-compare
```

This replays the scripted terminal sessions of the test suite (sign-on, menus, users, accounts, cards,
transactions, payments, reports) on both systems and compares every screen: every field, colour,
attribute and the cursor position. It ends with:

```text
    Screens compared: 564; identical: 564 (including 2 accepted compiler difference(s), below).
    Overall: all screens identical, all tests pass on both
```

The two accepted differences are cases where the original moves invalid data into a number field;
the result there depends on which COBOL compiler is used (explained in `docs/difftest/online-report.md`).

## Demo 4: the full proof (2 minutes, optional)

```sh
python3 rust/difftest/run.py --no-build
```

This is the batch check the engineers use. It compares 14 programs and 43 outputs: files, reports, return
codes and console messages. It ends with **"Overall: all outputs identical"**. The full table is in
`rust/difftest/out/report.md`; the online counterpart is `python3 rust/difftest/online.py`
(report in `docs/difftest/online-report.md`).

## Talking points

- **Speed.** The translation of about 27,000 lines of COBOL, its documents and both proofs took about
  three hours of the AI's working time, spread over several sessions, plus a person reviewing the plan and
  the results.
- **Both halves proven.** Batch: 43 outputs identical. Online: 564 screens identical.
- **Proof, not promises.** The new system is checked against the old one by running both, not by reading
  code. The checks are repeatable: anyone can run the commands above.
- **The AI found problems in the original.** Twenty-three defects are documented in the requirements
  (`docs/requirements.pdf`, "Known defects"). Two programs in the original do not even compile.
- **People stay in control.** The AI wrote a plan and waited for approval. It writes down everything it
  decides, and it is told what to review and what never to change. Those instructions live in
  `CLAUDE.md`.

## If something goes wrong

| Problem | What to do |
|---|---|
| `command not found: python3` | Install Python 3, or type `python` instead of `python3` |
| `cobc: not found` while building | GnuCOBOL is not installed; see "Before the audience arrives" |
| `DIFFERENT` in the comparison | Run `python3 demo/demo.py all` again; if it stays, show `diff demo/out/cobol/report.txt demo/out/rust/report.txt` |
| The online screen looks garbled | Make the terminal window bigger (at least 80 columns × 24 lines) and start again |
| You want a clean start | `rm -rf demo/out` and run the commands again |
