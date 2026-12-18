#!/usr/bin/env python3
"""Linux end-to-end test of llampipe in two network namespaces.

This is NOT the release E2E of the specification (that one runs on the real
Windows PCs, see docs/E2E.md). It emulates that environment as closely as
Linux allows, so that the real executable can be tested end to end with a
real TCP simultaneous open:

* namespace ``lp-main``   = MAIN PC    10.34.47.48 (P2P port 52001)
* namespace ``lp-worker`` = Worker PC  10.34.47.55 (P2P port 51001)
* both connected by a veth pair, no router, no relay
* each namespace has a *stateful firewall that silently drops every
  unsolicited inbound TCP packet* (like Windows Defender Firewall with no
  inbound rule): only packets of connections this host started are let in.
  A normal client/server TCP connection between the two hosts is therefore
  impossible; only TCP simultaneous open can succeed.

Scenarios: staggered start in both orders, data integrity through a fake
RPC server, real llama.cpp (ggml-rpc-server + llama-completion) when
available, worker/server restart, short network blip, long outage with
keepalive detection, P2P port conflict, Ctrl+C, and repeated reconnect
trials with success rate and timings.

Requires root (network namespaces + iptables). Usage:

    cargo build --release
    sudo python3 scripts/e2e_netns.py [--bin target/release/llampipe]
        [--llama-bin DIR --model FILE] [--trials N] [--report FILE]
"""

import argparse
import hashlib
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import threading
import time

NS_MAIN, NS_WORKER = "lp-main", "lp-worker"
IP_MAIN, IP_WORKER = "10.34.47.48", "10.34.47.55"
P2P_MAIN, P2P_WORKER = 52001, 51001
FRONTEND, RPC = 50050, 50052

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def sh(*args, check=True, **kw):
    return subprocess.run(list(args), check=check, capture_output=True, text=True, **kw)


def ns(name, *args, check=True):
    return sh("ip", "netns", "exec", name, *args, check=check)


# --------------------------------------------------------------------------
# helpers executed inside a namespace (python3 e2e_netns.py --helper ...)
# --------------------------------------------------------------------------

def helper_echo(port):
    """Echo server standing in for ggml-rpc-server."""
    srv = socket.socket()
    srv.bind(("127.0.0.1", port))
    srv.listen(16)
    print("echo ready", flush=True)

    def serve(c):
        with c:
            while True:
                d = c.recv(65536)
                if not d:
                    break
                c.sendall(d)
            c.shutdown(socket.SHUT_WR)

    while True:
        c, _ = srv.accept()
        threading.Thread(target=serve, args=(c,), daemon=True).start()


def helper_client(port, size, seed):
    """Send `size` pseudo random bytes, half-close, verify the echo."""
    import random
    rnd = random.Random(seed)
    data = rnd.randbytes(size)
    c = socket.create_connection(("127.0.0.1", port), timeout=60)
    got = bytearray()

    def rx():
        while True:
            d = c.recv(1 << 20)
            if not d:
                break
            got.extend(d)

    t = threading.Thread(target=rx)
    t.start()
    t0 = time.time()
    c.sendall(data)
    c.shutdown(socket.SHUT_WR)
    t.join()
    dt = time.time() - t0
    ok = hashlib.sha256(got).digest() == hashlib.sha256(data).digest()
    print(f"{'OK' if ok else 'MISMATCH'} sent={len(data)} received={len(got)} "
          f"seconds={dt:.2f} MBps={2 * len(data) / dt / 1e6:.1f}", flush=True)
    sys.exit(0 if ok else 1)


def helper_hold(port):
    """Occupy a TCP port (bound, not listening) until killed."""
    s = socket.socket()
    s.bind((IP_MAIN, port))
    print("holding", flush=True)
    while True:
        time.sleep(1)


# --------------------------------------------------------------------------
# environment
# --------------------------------------------------------------------------

def teardown_netns():
    for n in (NS_MAIN, NS_WORKER):
        sh("ip", "netns", "del", n, check=False)


def setup_netns():
    teardown_netns()
    sh("ip", "netns", "add", NS_MAIN)
    sh("ip", "netns", "add", NS_WORKER)
    sh("ip", "link", "add", "lpm", "type", "veth", "peer", "name", "lpw")
    sh("ip", "link", "set", "lpm", "netns", NS_MAIN)
    sh("ip", "link", "set", "lpw", "netns", NS_WORKER)
    for n, dev, ip in ((NS_MAIN, "lpm", IP_MAIN), (NS_WORKER, "lpw", IP_WORKER)):
        ns(n, "ip", "link", "set", "lo", "up")
        ns(n, "ip", "addr", "add", f"{ip}/24", "dev", dev)
        ns(n, "ip", "link", "set", dev, "up")
        # Stateful "personal firewall": drop all unsolicited inbound TCP.
        ns(n, "iptables", "-A", "INPUT", "-i", "lo", "-j", "ACCEPT")
        ns(n, "iptables", "-A", "INPUT", "-m", "conntrack", "--ctstate",
           "ESTABLISHED,RELATED", "-j", "ACCEPT")
        ns(n, "iptables", "-A", "INPUT", "-p", "tcp", "-j", "DROP")


def blackhole(on):
    """Simulate a network outage: drop everything on MAIN's link."""
    for chain, flag in (("INPUT", "-i"), ("OUTPUT", "-o")):
        if on:
            ns(NS_MAIN, "iptables", "-I", chain, "1", flag, "lpm", "-j", "DROP")
        else:
            ns(NS_MAIN, "iptables", "-D", chain, flag, "lpm", "-j", "DROP")


class Proc:
    """A process inside a namespace whose output is captured to a file."""

    def __init__(self, name, nsname, argv, logdir, env=None):
        self.name = name
        self.path = os.path.join(logdir, f"{name}.log")
        self.log = open(self.path, "a")
        self.log.write(f"===== start {time.strftime('%H:%M:%S')} {' '.join(argv)}\n")
        self.log.flush()
        self.p = subprocess.Popen(["ip", "netns", "exec", nsname] + argv,
                                  stdout=self.log, stderr=subprocess.STDOUT,
                                  env=env, start_new_session=True)
        self.offset = os.path.getsize(self.path)

    def text(self):
        with open(self.path) as f:
            f.seek(self.offset)
            return f.read()

    def wait_for(self, pattern, timeout, count=1):
        deadline = time.time() + timeout
        while time.time() < deadline:
            if len(re.findall(pattern, self.text())) >= count:
                return True
            if self.p.poll() is not None:
                return len(re.findall(pattern, self.text())) >= count
            time.sleep(0.05)
        return False

    def mark(self):
        """Only look at output produced after this point."""
        self.log.flush()
        self.offset = os.path.getsize(self.path)

    def send(self, sig):
        if self.p.poll() is None:
            os.killpg(self.p.pid, sig)

    def stop(self, sig=signal.SIGKILL):
        self.send(sig)
        try:
            return self.p.wait(10)
        except subprocess.TimeoutExpired:
            os.killpg(self.p.pid, signal.SIGKILL)
            return self.p.wait()


class E2E:
    def __init__(self, args):
        self.args = args
        self.logdir = args.logdir
        os.makedirs(self.logdir, exist_ok=True)
        self.results = []
        self.procs = []
        self.server = self.worker = None

    # -- process management -------------------------------------------------
    def start(self, name, nsname, argv, env=None):
        p = Proc(name, nsname, argv, self.logdir, env)
        self.procs.append(p)
        return p

    def start_server(self, extra=()):
        self.server = self.start("server", NS_MAIN, [
            self.args.bin, "server", "--bind", f"{IP_MAIN}:{P2P_MAIN}",
            "--peer", f"{IP_WORKER}:{P2P_WORKER}", "--listen", f"127.0.0.1:{FRONTEND}",
            *extra])
        return self.server

    def start_worker(self, extra=()):
        self.worker = self.start("worker", NS_WORKER, [
            self.args.bin, "worker", "--bind", f"{IP_WORKER}:{P2P_WORKER}",
            "--peer", f"{IP_MAIN}:{P2P_MAIN}", "--target", f"127.0.0.1:{RPC}", *extra])
        return self.worker

    def helper(self, name, nsname, *hargs):
        return self.start(name, nsname, [sys.executable, os.path.abspath(__file__),
                                         "--helper", *map(str, hargs)])

    def client(self, size, seed=1):
        r = ns(NS_MAIN, sys.executable, os.path.abspath(__file__), "--helper",
               "client", str(FRONTEND), str(size), str(seed), check=False)
        return r.returncode == 0, (r.stdout + r.stderr).strip()

    def stop_all(self):
        for p in self.procs:
            p.stop()
        self.procs.clear()

    # -- reporting ----------------------------------------------------------
    def record(self, name, ok, detail=""):
        self.results.append((name, ok, detail))
        print(f"[{'PASS' if ok else 'FAIL'}] {name}" + (f" - {detail}" if detail else ""),
              flush=True)

    def both_ready(self, timeout, count=1):
        t0 = time.time()
        ok = (self.server.wait_for(r"\[READY\]", timeout, count)
              and self.worker.wait_for(r"\[READY\]", max(1, timeout - (time.time() - t0)), count))
        return ok, time.time() - t0

    # -- scenarios ----------------------------------------------------------
    def scenario_firewall_blocks_plain_tcp(self):
        """Sanity check of the emulation: a normal listen/connect is blocked."""
        listener = self.start("plain-listener", NS_WORKER, [sys.executable, "-c",
            f"import socket,time;s=socket.socket();s.bind(('{IP_WORKER}',51999));"
            "s.listen();time.sleep(30)"])
        time.sleep(0.5)
        r = ns(NS_MAIN, sys.executable, "-c",
               f"import socket\ntry:\n socket.create_connection(('{IP_WORKER}',51999),timeout=3)"
               "\n print('connected')\nexcept Exception as e:\n print('blocked:',type(e).__name__)",
               check=False)
        listener.stop()
        self.procs.remove(listener)
        out = r.stdout.strip()
        self.record("emulation: inbound TCP to a listening port is blocked by the firewall",
                    out.startswith("blocked"), out)

    def scenario_start(self, first, delay):
        self.stop_all()
        if first == "worker":
            self.start_worker()
            time.sleep(delay)
            self.start_server()
        else:
            self.start_server()
            time.sleep(delay)
            self.start_worker()
        ok, dt = self.both_ready(60)
        self.record(f"startup: {first} first, other side {delay}s later -> both [READY]", ok,
                    f"{dt:.1f}s after second start")
        return ok

    def scenario_data(self):
        echo = self.helper("echo-rpc", NS_WORKER, "echo", RPC)
        echo.wait_for("echo ready", 5)
        sizes = [1, 1000, 1 << 20, 64 << 20]
        for i, size in enumerate(sizes):
            ok, out = self.client(size, seed=i)
            self.record(f"data: {size} bytes echoed through the tunnel, sha256 verified", ok, out)
        # sessions must have reused the single P2P connection
        n = len(re.findall("P2P connected", self.server.text()))
        self.record("data: all sessions used the same P2P connection", n == 1,
                    f"P2P connects in this run: {n}")
        echo.stop()
        self.procs.remove(echo)

    def scenario_llama(self):
        bindir, model = self.args.llama_bin, self.args.model
        if not (bindir and model and os.path.exists(os.path.join(bindir, "ggml-rpc-server"))
                and os.path.exists(model)):
            self.record("llama.cpp: skipped (no --llama-bin/--model)", True)
            return
        env = dict(os.environ, LD_LIBRARY_PATH=bindir)
        rpc = self.start("ggml-rpc-server", NS_WORKER,
                         [os.path.join(bindir, "ggml-rpc-server"), "-H", "127.0.0.1",
                          "-p", str(RPC)], env=env)
        rpc.wait_for("endpoint", 10)
        r = subprocess.run(
            ["ip", "netns", "exec", NS_MAIN, os.path.join(bindir, "llama-completion"),
             "--rpc", f"127.0.0.1:{FRONTEND}", "--list-devices"],
            capture_output=True, text=True, env=env, timeout=120)
        dev = next((l.strip() for l in (r.stdout + r.stderr).splitlines()
                    if l.strip().startswith("RPC0:")), "")
        self.record("llama.cpp: --list-devices shows the worker's device through the tunnel",
                    f"127.0.0.1:{FRONTEND}" in dev, dev or "no RPC device listed")
        # Count only the RPC connections of the two generation runs below.
        time.sleep(0.5)
        rpc.mark()
        model_size = os.path.getsize(model)
        total_sessions = 0
        for run in (1, 2):
            self.server.mark()
            t0 = time.time()
            r = subprocess.run(
                ["ip", "netns", "exec", NS_MAIN, os.path.join(bindir, "llama-completion"),
                 "-m", model, "--rpc", f"127.0.0.1:{FRONTEND}", "-ngl", "99", "-n", "32",
                 "-p", "Once upon a time", "-no-cnv", "-s", "1", "--temp", "0"],
                capture_output=True, text=True, env=env, timeout=300)
            dt = time.time() - t0
            with open(os.path.join(self.logdir, f"llama-completion-{run}.log"), "w") as f:
                f.write(r.stdout + "\n---- stderr ----\n" + r.stderr)
            text = r.stdout.strip().replace("\n", " ")
            log = self.server.text()
            sent = sum(int(x) for x in re.findall(r"session closed \((\d+) bytes sent", log))
            sessions = len(re.findall("session closed", log))
            total_sessions += sessions
            # The weights are uploaded to the RPC server through the tunnel,
            # so at least the model size must have been relayed.
            self.record(f"llama.cpp run {run}: model load + generation via --rpc 127.0.0.1:{FRONTEND}",
                        r.returncode == 0 and len(text) > len("Once upon a time")
                        and sent >= model_size,
                        f"exit={r.returncode} {dt:.1f}s, {sessions} RPC sessions, {sent} bytes "
                        f"MAIN->worker (model {model_size} bytes), output={text[:80]!r}")
        reconnects = len(re.findall("P2P connected", self.server.text()))
        accepted = len(re.findall("Accepted client connection", rpc.text()))
        self.record("llama.cpp: every RPC connection went through the same P2P connection",
                    total_sessions == accepted and reconnects == 0,
                    f"{total_sessions} tunnel sessions, {accepted} connections accepted by "
                    f"ggml-rpc-server, {reconnects} P2P reconnects")
        rpc.stop()
        self.procs.remove(rpc)

    def scenario_restart(self, who):
        echo = self.helper("echo-rpc", NS_WORKER, "echo", RPC)
        echo.wait_for("echo ready", 5)
        victim = self.worker if who == "worker" else self.server
        other = self.server if who == "worker" else self.worker
        other.mark()
        victim.stop(signal.SIGKILL)
        self.procs.remove(victim)
        time.sleep(1)
        newp = self.start_worker() if who == "worker" else self.start_server()
        t0 = time.time()
        ok = newp.wait_for(r"\[READY\]", 60) and other.wait_for(r"\[READY\]", 60)
        dt = time.time() - t0
        ok2, out = self.client(1 << 20, seed=7) if ok else (False, "not ready")
        self.record(f"restart: {who} killed and restarted -> reconnect and data OK", ok and ok2,
                    f"{dt:.1f}s to READY; {out}")
        echo.stop()
        self.procs.remove(echo)
        return dt if ok and ok2 else None

    def scenario_blip(self, seconds):
        echo = self.helper("echo-rpc", NS_WORKER, "echo", RPC)
        echo.wait_for("echo ready", 5)
        self.server.mark()
        self.worker.mark()
        blackhole(True)
        time.sleep(seconds)
        blackhole(False)
        ok, out = self.client(1 << 20, seed=3)
        lost = "P2P connection lost" in self.server.text() + self.worker.text()
        self.record(f"network blip: link dropped for {seconds}s while idle -> same P2P connection keeps working",
                    ok and not lost, out + ("; connection was lost" if lost else ""))
        echo.stop()
        self.procs.remove(echo)

    def scenario_outage(self, seconds):
        echo = self.helper("echo-rpc", NS_WORKER, "echo", RPC)
        echo.wait_for("echo ready", 5)
        self.server.mark()
        self.worker.mark()
        blackhole(True)
        detected = self.server.wait_for("P2P connection lost", seconds) \
            and self.worker.wait_for("P2P connection lost", 5)
        time.sleep(max(0, seconds - 1))
        blackhole(False)
        t0 = time.time()
        ok, dt = self.both_ready(90)
        ok2, out = self.client(1 << 20, seed=4) if ok else (False, "not ready")
        self.record(f"network outage: link dropped for ~{seconds}s -> keepalive detects loss, reconnect after restore",
                    detected and ok and ok2,
                    f"loss detected={detected}; READY {time.time() - t0:.1f}s after restore; {out}")
        echo.stop()
        self.procs.remove(echo)

    def scenario_port_conflict(self):
        self.stop_all()
        hold = self.helper("port-holder", NS_MAIN, "hold", P2P_MAIN)
        hold.wait_for("holding", 5)
        self.start_worker()
        self.start_server()
        conflict = self.server.wait_for("address already in use", 10)
        still_retrying = not self.server.wait_for(r"\[READY\]", 3)
        hold.stop()
        self.procs.remove(hold)
        ok, dt = self.both_ready(60)
        self.record("port conflict: P2P port held by another socket -> 'address already in use', "
                    "no socket reuse, connects once released",
                    conflict and still_retrying and ok, f"READY {dt:.1f}s after release")

    def scenario_ctrl_c(self):
        codes = []
        for p in (self.server, self.worker):
            p.send(signal.SIGINT)
        for p in (self.server, self.worker):
            try:
                codes.append(p.p.wait(10))
            except subprocess.TimeoutExpired:
                codes.append(None)
        ok = codes == [0, 0] and "Ctrl+C received" in self.server.text()
        self.record("Ctrl+C: both processes exit with code 0", ok, f"exit codes {codes}")
        self.procs = [p for p in self.procs if p not in (self.server, self.worker)]

    def scenario_trials(self, n):
        """Repeated cold starts and restarts: success rate and timing."""
        times = []
        failures = 0
        for i in range(n):
            self.stop_all()
            time.sleep(0.3)
            first_worker = i % 2 == 0
            if first_worker:
                self.start_worker()
                time.sleep(1 + (i % 3))
                self.start_server()
            else:
                self.start_server()
                time.sleep(1 + (i % 3))
                self.start_worker()
            ok, dt = self.both_ready(60)
            if ok:
                times.append(dt)
            else:
                failures += 1
        self.stop_all()
        detail = (f"{n - failures}/{n} succeeded; time to READY after second start: "
                  f"min {min(times):.1f}s / avg {sum(times) / len(times):.1f}s / max {max(times):.1f}s"
                  if times else f"0/{n} succeeded")
        self.record(f"trials: {n} cold starts in alternating order", failures == 0, detail)

    def run(self):
        setup_netns()
        try:
            self.scenario_firewall_blocks_plain_tcp()
            if self.scenario_start("worker", 5):
                self.scenario_data()
                self.scenario_llama()
                self.scenario_restart("worker")
                self.scenario_restart("server")
                self.scenario_blip(5)
                if not self.args.skip_outage:
                    self.scenario_outage(40)
                self.scenario_ctrl_c()
            self.stop_all()
            self.scenario_start("server", 5)
            self.scenario_port_conflict()
            self.scenario_trials(self.args.trials)
        finally:
            self.stop_all()
            teardown_netns()
        passed = sum(1 for _, ok, _ in self.results if ok)
        print(f"\n{passed}/{len(self.results)} checks passed; logs in {self.logdir}")
        if self.args.report:
            with open(self.args.report, "w") as f:
                f.write("| Result | Check | Detail |\n|---|---|---|\n")
                for name, ok, detail in self.results:
                    f.write(f"| {'PASS' if ok else 'FAIL'} | {name} | {detail.replace('|', '/')} |\n")
        return passed == len(self.results)


def main():
    if len(sys.argv) > 2 and sys.argv[1] == "--helper":
        kind, rest = sys.argv[2], sys.argv[3:]
        if kind == "echo":
            helper_echo(int(rest[0]))
        elif kind == "client":
            helper_client(int(rest[0]), int(rest[1]), int(rest[2]))
        elif kind == "hold":
            helper_hold(int(rest[0]))
        return
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--bin", default=os.path.join(ROOT, "target", "release", "llampipe"))
    ap.add_argument("--llama-bin", help="directory with ggml-rpc-server and llama-completion")
    ap.add_argument("--model", help="small GGUF model for the llama.cpp scenario")
    ap.add_argument("--trials", type=int, default=10)
    ap.add_argument("--skip-outage", action="store_true", help="skip the 40 s outage scenario")
    ap.add_argument("--logdir", default=os.path.join(ROOT, "target", "e2e-netns"))
    ap.add_argument("--report", help="write a markdown table of the results")
    args = ap.parse_args()
    args.bin = os.path.abspath(args.bin)
    if os.geteuid() != 0:
        sys.exit("must run as root (network namespaces, iptables)")
    for tool in ("ip", "iptables"):
        if not shutil.which(tool):
            sys.exit(f"missing tool: {tool}")
    if os.path.isdir(args.logdir):
        shutil.rmtree(args.logdir)
    sys.exit(0 if E2E(args).run() else 1)


if __name__ == "__main__":
    main()
