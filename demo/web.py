#!/usr/bin/env python3
"""CardDemo live demo in the browser: the same steps as demo.py, on one page.

    python3 demo/web.py                 # http://127.0.0.1:8765/ (opens the browser)
    python3 demo/web.py --port 9000 --no-browser

Nightly batch: run the original COBOL programs and the Rust programs (demo.py cobol / rust / all), watch
their output, and compare every result file side by side, line by line; the customer statements also as
web pages. Online screens: the original COBOL screen programs and the Rust translation in two terminals
side by side (demo.py online-cobol / online, each in a pseudo-terminal of 80 x 26), and the scripted
comparison of every screen (demo.py online-compare).

Every action runs demo.py, so the page shows exactly what the terminal demo shows. The server listens on
127.0.0.1 only and runs only demo.py's fixed commands. Standard library only; the page needs no internet.
The online screens need a pseudo-terminal (Linux); the original COBOL programs need GnuCOBOL.
"""
import argparse, base64, difflib, json, os, shutil, signal, struct, subprocess, sys, threading, webbrowser
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlparse

try:
    import fcntl, pty, termios
except ImportError:  # Windows: the batch half works, the online screens need a pseudo-terminal
    pty = None

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
OUT = HERE / "out"
PAGE = HERE / "web" / "index.html"
DEMO = [sys.executable, "-u", str(HERE / "demo.py")]
FILES = ("posting-log.txt", "rejected.txt", "report.txt", "statements.txt", "statements.html")
BATCH = {"cobol", "rust", "compare", "all", "online-compare"}
SIDES = {"rust": "online", "cobol": "online-cobol"}  # terminal side -> demo.py command
ROWS, COLS = 26, 80  # the TUI's 24-line 3270 screen, a spare line and its help line
HISTORY = 8 << 20  # bytes of terminal output kept for a page that (re)connects
CHANGED = threading.Condition()  # notified on every new output line or chunk, new run or session, and end


# ------------------------------------------------------------------ batch commands (one at a time)

class Job:
    """One demo.py run; its output lines are kept so a page that connects later sees all of them."""
    lock = threading.Lock()
    current = None

    def __init__(self, cmd):
        self.id = (Job.current.id + 1) if Job.current else 1
        self.cmd, self.lines, self.rc = cmd, [], None
        self.proc = subprocess.Popen(DEMO + [cmd], cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                     stdin=subprocess.DEVNULL, env=dict(os.environ, CARGO_TERM_COLOR="never"))
        threading.Thread(target=self.pump, daemon=True).start()

    def pump(self):
        for raw in self.proc.stdout:
            with CHANGED:
                self.lines.append(raw.decode("utf-8", "replace").rstrip("\r\n"))
                CHANGED.notify_all()
        rc = self.proc.wait()
        with CHANGED:
            self.rc = rc
            CHANGED.notify_all()

    @classmethod
    def start(cls, cmd):
        with cls.lock:
            if cls.current and cls.current.rc is None:
                return None
            job = Job(cmd)
            with CHANGED:
                cls.current = job
                CHANGED.notify_all()
            return job

    def state(self):
        return {"id": self.id, "cmd": self.cmd, "rc": self.rc, "running": self.rc is None}


# ------------------------------------------------------------------ online screens (pseudo-terminals)

class Term:
    """demo.py online / online-cobol in a pseudo-terminal; the output is kept (up to HISTORY bytes) so that
    a page replays it from the start of the session. gen counts the sessions on one side."""
    sessions = {}
    lock = threading.Lock()

    def __init__(self, side, gen):
        self.side, self.gen = side, gen
        self.buf, self.base, self.rc = bytearray(), 0, None
        # demo.py builds what it needs, resets this side's data store and starts the TUI (its own session,
        # so stop() reaches cargo and the COBOL compiler too)
        self.fd, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))
        env = dict(os.environ, TERM="xterm-256color", COLUMNS=str(COLS), LINES=str(ROWS), CARGO_TERM_COLOR="never")
        self.proc = subprocess.Popen(DEMO + [SIDES[side]], cwd=ROOT, env=env, stdin=slave, stdout=slave, stderr=slave,
                                     start_new_session=True)
        os.close(slave)
        threading.Thread(target=self.pump, daemon=True).start()

    def pump(self):
        while True:
            try:
                data = os.read(self.fd, 65536)
            except OSError:  # EIO: the child has ended and the terminal is closed
                data = b""
            if not data:
                break
            with CHANGED:
                self.buf += data
                if len(self.buf) > HISTORY:
                    cut = len(self.buf) - HISTORY
                    del self.buf[:cut]
                    self.base += cut
                CHANGED.notify_all()
        rc = self.proc.wait()
        os.close(self.fd)
        with CHANGED:
            self.rc = rc
            CHANGED.notify_all()

    def write(self, data):
        if self.rc is None:
            try:
                os.write(self.fd, data)
            except OSError:
                pass

    def stop(self):
        if self.rc is None:
            try:
                os.killpg(self.proc.pid, signal.SIGHUP)  # as if the terminal window were closed
            except OSError:
                pass

    @classmethod
    def start(cls, side):
        with cls.lock:
            old = cls.sessions.get(side)
            if old and old.rc is None:
                return old
            t = Term(side, (old.gen + 1) if old else 1)
            with CHANGED:
                cls.sessions[side] = t
                CHANGED.notify_all()
            return t


# ------------------------------------------------------------------ results

def read(side, name):
    p = OUT / side / name
    return p.read_text(encoding="latin-1") if p.exists() else None


def status():
    files = []
    for f in FILES:
        a, b = read("cobol", f), read("rust", f)
        same = None if a is None or b is None else a.replace("\x00", " ") == b.replace("\x00", " ")  # as demo.py compare
        files.append({"name": f, "cobol": None if a is None else len(a.splitlines()),
                      "rust": None if b is None else len(b.splitlines()), "same": same})
    job = Job.current
    return {"files": files, "job": job.state() if job else None, "cobc": bool(shutil.which("cobc")),
            "pty": pty is not None, "terms": {s: Term.sessions[s].rc is None for s in Term.sessions}}


def diff(name):
    """Rows for a side-by-side view: [kind, left line, right line]; kind is same, change, left or right."""
    a, b = read("cobol", name), read("rust", name)
    if a is None or b is None:
        return None
    x, y = a.replace("\x00", " ").splitlines(), b.replace("\x00", " ").splitlines()
    if x == y:
        return {"same": True, "rows": [["same", l, l] for l in x]}
    rows = []
    for op, i1, i2, j1, j2 in difflib.SequenceMatcher(None, x, y, autojunk=False).get_opcodes():
        if op == "equal":
            rows += [["same", x[i], y[j]] for i, j in zip(range(i1, i2), range(j1, j2))]
            continue
        l, r = x[i1:i2], y[j1:j2]
        for k in range(max(len(l), len(r))):
            rows.append(["change" if k < len(l) and k < len(r) else "left" if k < len(l) else "right",
                         l[k] if k < len(l) else None, r[k] if k < len(r) else None])
    return {"same": False, "rows": rows}


# ------------------------------------------------------------------ HTTP

class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):  # quiet: the page is the interface
        pass

    def local(self):
        """Only pages served by this server: the Host must be this machine (no DNS rebinding), and a POST must
        carry X-Demo, which a page from another site cannot send without the server's consent (CORS)."""
        host = (self.headers.get("Host") or "").rsplit(":", 1)[0]
        if host not in ("127.0.0.1", "localhost", "[::1]"):
            self.send_error(403)
            return False
        if self.command == "POST" and self.headers.get("X-Demo") != "1":
            self.send_error(403)
            return False
        return True

    def reply(self, body, ctype="application/json", code=200):
        if not isinstance(body, bytes):
            body = json.dumps(body).encode()
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def events(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Connection", "close")
        self.end_headers()
        self.close_connection = True

    def send_event(self, event, data, eid=None):
        msg = (f"id: {eid}\n" if eid is not None else "") + f"event: {event}\ndata: {json.dumps(data)}\n\n"
        self.wfile.write(msg.encode())
        self.wfile.flush()

    def do_GET(self):
        if not self.local():
            return
        u = urlparse(self.path)
        q = {k: v[0] for k, v in parse_qs(u.query).items()}
        try:
            if u.path == "/":
                self.reply(PAGE.read_bytes(), "text/html; charset=utf-8")
            elif u.path == "/api/status":
                self.reply(status())
            elif u.path == "/api/diff":
                d = diff(q.get("file")) if q.get("file") in FILES else None
                self.reply(d if d else {"error": "run both sides first"}, code=200 if d else 404)
            elif u.path.startswith("/out/") and u.path.split("/")[2:] in (["cobol", "statements.html"], ["rust", "statements.html"]):
                body = read(u.path.split("/")[2], "statements.html")
                self.reply(body.encode("latin-1") if body is not None else b"not run yet", "text/html; charset=iso-8859-1",
                           200 if body is not None else 404)
            elif u.path == "/api/job/events":
                j, _, n = self.headers.get("Last-Event-ID", "").partition(":")  # a reconnect goes on where it was
                self.job_events(int(j) if j.isdigit() else 0, int(n) if n.isdigit() else 0)
            elif u.path == "/api/term/events" and q.get("side") in SIDES:
                self.term_events(q["side"])
            else:
                self.send_error(404)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def keep_alive(self):
        self.wfile.write(b": keep-alive\n\n")
        self.wfile.flush()

    def job_events(self, jid, sent):
        """Output of the current demo.py run from line `sent` on; 'start' when another run has begun,
        'end' when it has ended (then the stream waits for the next run)."""
        self.events()
        ended = False
        while True:
            with CHANGED:
                job = Job.current
                if not CHANGED.wait_for(lambda: Job.current is not job or (job and (len(job.lines) > sent or
                                        (job.rc is not None and not ended)) or (job and job.id != jid)), 15):
                    job = None
                else:
                    job = Job.current
                    if job.id != jid:
                        jid, sent, ended = job.id, 0, False
                        start = job.state()
                    else:
                        start = None
                    lines, rc = job.lines[sent:], job.rc
            if job is None:
                self.keep_alive()
                continue
            if start:
                self.send_event("start", start, f"{jid}:0")
            if lines:
                sent += len(lines)
                self.send_event("lines", {"job": jid, "lines": lines}, f"{jid}:{sent}")
            if rc is not None and not ended:
                ended = True
                self.send_event("end", job.state(), f"{jid}:{sent}")

    def term_events(self, side):
        """A side's terminal output from the start of its session (or from Last-Event-ID 'gen:offset');
        'session' starts a new screen, 'exit' says the program has ended."""
        gen, off, ended = 0, 0, False
        g, _, o = self.headers.get("Last-Event-ID", "").partition(":")
        if g.isdigit() and o.isdigit():
            gen, off = int(g), int(o)
        self.events()
        while True:
            with CHANGED:
                def news():
                    t = Term.sessions.get(side)
                    return t is not None and (t.gen != gen or off - t.base < len(t.buf) or (t.rc is not None and not ended))
                if not CHANGED.wait_for(news, 15):
                    t = None
                else:
                    t = Term.sessions[side]
                    new = t.gen != gen
                    if new:
                        gen, off, ended = t.gen, t.base, False
                    off = max(off, t.base)  # older output was dropped (HISTORY)
                    chunk, rc = bytes(t.buf[off - t.base:]), t.rc
            if t is None:
                self.keep_alive()
                continue
            if new:
                self.send_event("session", {"gen": gen}, f"{gen}:{off}")
            if chunk:
                off += len(chunk)
                self.send_event("data", base64.b64encode(chunk).decode(), f"{gen}:{off}")
            if rc is not None and not ended:
                ended = True
                self.send_event("exit", {"rc": rc}, f"{gen}:{off}")

    def do_POST(self):
        if not self.local():
            return
        n = int(self.headers.get("Content-Length") or 0)
        try:
            body = json.loads(self.rfile.read(n) or b"{}")
        except ValueError:
            return self.reply({"error": "bad request"}, code=400)
        u = urlparse(self.path).path
        if u == "/api/run" and body.get("cmd") in BATCH:
            job = Job.start(body["cmd"])
            self.reply(job.state() if job else {"error": "another run is still going"}, code=200 if job else 409)
        elif u.startswith("/api/term/") and body.get("side") in SIDES:
            if pty is None:
                return self.reply({"error": "the online screens need a pseudo-terminal (Linux)"}, code=501)
            side, what = body["side"], u.rsplit("/", 1)[1]
            t = Term.sessions.get(side)
            if what == "start":
                self.reply({"gen": Term.start(side).gen})
            elif what == "input" and t:
                t.write(body.get("data", "").encode("utf-8"))
                self.reply({})
            elif what == "stop" and t:
                t.stop()
                self.reply({})
            else:
                self.reply({"error": "no session"}, code=404)
        else:
            self.reply({"error": "unknown request"}, code=404)


def main():
    ap = argparse.ArgumentParser(description="CardDemo live demo in the browser")
    ap.add_argument("--port", type=int, default=8765)
    ap.add_argument("--no-browser", action="store_true", help="do not open the page")
    a = ap.parse_args()
    srv = ThreadingHTTPServer(("127.0.0.1", a.port), Handler)
    srv.daemon_threads = True
    url = f"http://127.0.0.1:{a.port}/"
    print(f"CardDemo demo page: {url}   (Ctrl+C to stop)", flush=True)
    if not a.no_browser:
        threading.Timer(0.5, webbrowser.open, (url,)).start()
    try:
        srv.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        for t in list(Term.sessions.values()):
            t.stop()
        if Job.current and Job.current.rc is None:
            Job.current.proc.terminate()


if __name__ == "__main__":
    main()
