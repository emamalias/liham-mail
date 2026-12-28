#!/usr/bin/env python3
"""Run Liham in an invisible desktop and drive it from a script.

    cargo build -p liham --features driver
    scripts/drive.py [--size 1360x860] [--scale 1] [--out DIR] [--bin PATH] < commands

The interface numbers in docs/BENCHMARKS.md, about 40 seconds:

    cargo build --release -p liham --features bench
    scripts/drive.py --bench --bin target/release/liham

It always opens the demo mailbox, so your own mail is never touched.
Needs sway (headless) and grim (screenshots).

One command per line:

    shot NAME            save DIR/NAME.png
    sleep SECONDS
    key j                press a key, for example ctrl-a or shift-tab
    type some text       type into the focused field
    click 100 200        click a point; add "right" for a right click
    click label:Send     click a control by its label, or id:NAME by its id
    find role:button     print matching controls

Everything but shot and sleep is passed to the gpui-kit driver as it is.
"""
import argparse, glob, os, pathlib, select, signal, statistics, subprocess, sys, tempfile, time

ROOT = pathlib.Path(__file__).resolve().parent.parent
RUNTIME = os.environ["XDG_RUNTIME_DIR"]


class Desktop:
    """A headless sway of its own, with Liham in it."""

    def __init__(self, binary, size, scale):
        self.dir = tempfile.TemporaryDirectory(prefix="liham-drive-")
        conf = pathlib.Path(self.dir.name, "sway.conf")
        conf.write_text(
            f"output HEADLESS-1 resolution {size} scale {scale} bg #808080 solid_color\n"
            "default_border none\ndefault_floating_border none\nfocus_follows_mouse no\nxwayland disable\n"
        )
        hidden = ("WAYLAND_DISPLAY", "DISPLAY", "SWAYSOCK", "HYPRLAND_INSTANCE_SIGNATURE")
        env = {k: v for k, v in os.environ.items() if k not in hidden}
        env.update(WLR_BACKENDS="headless", WLR_LIBINPUT_NO_DEVICES="1")
        before = set(glob.glob(RUNTIME + "/wayland-*"))
        self.sway = subprocess.Popen(["sway", "-c", conf], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        for _ in range(100):
            time.sleep(0.05)
            new = [p for p in set(glob.glob(RUNTIME + "/wayland-*")) - before if not p.endswith(".lock")]
            if new:
                break
        else:
            self.sway.terminate()
            sys.exit("sway did not start")
        time.sleep(0.3)
        self.env = dict(env, WAYLAND_DISPLAY=os.path.basename(new[0]), GPUI_KIT_DRIVER="stdin", GPUI_KIT_DRIVER_FOREGROUND="1")
        self.started = time.perf_counter()
        pipe = subprocess.PIPE
        self.app = subprocess.Popen([binary, "--demo"], env=self.env, stdin=pipe, stdout=pipe, stderr=subprocess.DEVNULL, text=True, bufsize=1)

    def send(self, line):
        self.app.stdin.write(line + "\n")
        self.app.stdin.flush()
        ready, _, _ = select.select([self.app.stdout], [], [], 10)
        answer = self.app.stdout.readline().strip() if ready else ""
        if not answer:
            sys.exit("No answer from Liham. Debug builds need --features driver, release builds --features bench.")
        return answer

    def shot(self, path):
        subprocess.run(["grim", path], env=self.env, check=True, timeout=10)

    def memory(self):
        """Resident and private (unshared) memory in MB."""
        rows = dict(l.split(":", 1) for l in open(f"/proc/{self.app.pid}/status") if ":" in l)
        return int(rows["VmRSS"].split()[0]) / 1024, int(rows["RssAnon"].split()[0]) / 1024

    def cpu(self):
        """Processor time used so far, in ms."""
        fields = open(f"/proc/{self.app.pid}/stat").read().rsplit(")", 1)[1].split()
        return sum(map(int, fields[11:13])) * 1000 / os.sysconf("SC_CLK_TCK")

    def close(self):
        self.app.kill()
        self.app.wait()
        self.sway.terminate()
        self.sway.wait()
        self.dir.cleanup()


def run(a):
    out = pathlib.Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    d = Desktop(a.bin, a.size, a.scale)
    try:
        time.sleep(1.2)
        for line in filter(None, map(str.strip, sys.stdin)):
            word, _, rest = line.partition(" ")
            if word == "shot":
                d.shot(out / f"{rest}.png")
            elif word == "sleep":
                time.sleep(float(rest))
            else:
                answer = d.send(line)
                if word in ("find", "windows") or '"ok":false' in answer:
                    print(line, "=>", answer)
    finally:
        d.close()


def until_drawn(d):
    """Milliseconds from launch until the blue New email button is on the screen."""
    while time.perf_counter() - d.started < 10:
        pixel = subprocess.run(["grim", "-g", "60,95 1x1", "-t", "ppm", "-"], env=d.env, capture_output=True).stdout[-3:]
        at = time.perf_counter()
        if len(pixel) == 3 and pixel[2] > pixel[0] + 60:
            return (at - d.started) * 1000
    sys.exit("The mailbox never appeared.")


def bench(a):
    # The driver waits a fixed few frames after every command, so its answers
    # can't be timed. Startup is read off the screen, work as processor time.
    first, memory = [], []
    for _ in range(9):
        d = Desktop(a.bin, a.size, "1")
        try:
            first.append(until_drawn(d))
            time.sleep(1)
            memory.append(d.memory())
        finally:
            d.close()
    print(f"launch to mailbox on screen    median {statistics.median(first):.0f} ms, worst {max(first):.0f} ms")
    rss, private = (statistics.median(x) for x in zip(*memory))
    print(f"memory, mailbox open           {rss:.0f} MB resident, {private:.0f} MB private")

    d = Desktop(a.bin, a.size, "1")
    try:
        time.sleep(1.5)

        def work(commands, n):
            before = d.cpu()
            for i in range(n):
                answer = d.send(commands[i % len(commands)])
                assert '"ok":true' in answer, answer
            return (d.cpu() - before) / n

        idle = work(["frame 1"], 60)
        switch = work(["key j"] * 6 + ["key k"] * 6, 240) - idle
        print(f"open next conversation         {switch:.1f} ms of processor time, all threads")
        time.sleep(1)
        before = d.cpu()
        time.sleep(10)
        print(f"processor use while idle       {(d.cpu() - before) / 100:.2f} % of one core")
        rss, private = d.memory()
        print(f"memory after 240 conversations {rss:.0f} MB resident, {private:.0f} MB private")
    finally:
        d.close()


signal.signal(signal.SIGTERM, lambda *_: sys.exit("stopped"))
p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
p.add_argument("--size", default="1360x860")
p.add_argument("--scale", default="1")
p.add_argument("--out", default="shots")
p.add_argument("--bin", default=str(ROOT / "target/debug/liham"))
p.add_argument("--bench", action="store_true")
a = p.parse_args()
bench(a) if a.bench else run(a)
