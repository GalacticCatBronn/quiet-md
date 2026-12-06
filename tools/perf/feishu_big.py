#!/usr/bin/env python3
"""Feishu sync with a big wiki (docs/design/feishu-sync.md, 验收 · 大库与频控): about 10,000
documents in the test wiki space, synced into a temporary library through the CLI.

    python3 tools/perf/feishu_big.py seed [N] STATE.json   # make them on Feishu (resumes; the vault's folders)
    python3 tools/perf/feishu_big.py sync STATE.json       # first sync (stopped once and resumed), then a second one
    python3 tools/perf/feishu_big.py clean STATE.json      # delete everything seeded (resumes)

`seed` lays out `gen_library.py --vault N`'s folders and notes as wiki nodes under one node
titled 「L9 大库压测（可删）」 (folders as pages, notes as documents with their text), four at a
time, and keeps what it made in STATE.json so it can stop and go on. `sync` runs `quiet feishu
link` into a temporary library (QUIET_MD_HOME) with QUIET_FEISHU_TRACE on, stops it partway (SIGTERM)
and runs `quiet feishu sync` to finish, then syncs again with nothing changed, and reports times,
requests by kind, 429s and their waits. Needs a release `quiet` and `~/.local/bin/feishu-test-token`.
"""
import json, os, re, signal, subprocess, sys, tempfile, threading, time
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from xml.sax.saxutils import escape

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools/harness"))
import feishu_live as L  # noqa: E402

QUIET = L.QUIET


def load(p): return json.loads(Path(p).read_text()) if Path(p).exists() else {}
def save(p, st):
    tmp = Path(str(p) + ".tmp"); tmp.write_text(json.dumps(st, ensure_ascii=False)); tmp.replace(p)


def md_to_xml(title, md):
    body = []
    for line in md.splitlines():
        line = line.strip()
        if not line or line.startswith(("---", "![", "tags:", "created:", "aliases:")): continue
        if line.startswith("#"): body.append(f"<h2>{escape(line.lstrip('# '))}</h2>")
        elif line.startswith(("- ", "* ")): body.append(f"<ul><li>{escape(line[2:])}</li></ul>")
        else: body.append(f"<p>{escape(line)}</p>")
    return f"<title>{escape(title)}</title>" + "".join(body[:40])


def seed(n, state):
    st = load(state)
    lock = threading.Lock()
    L.TOKEN = L.token()
    if not st.get("vault"):
        vault = tempfile.mkdtemp(prefix="feishu-big-vault-")
        subprocess.run([sys.executable, str(ROOT / "tools/perf/gen_library.py"), "--vault", str(n), vault], check=True, capture_output=True)
        st.update(vault=vault, made={}, root=None); save(state, st)
    vault = Path(st["vault"])
    if not st.get("root"):
        st["root"] = L.wiki_create("", f"L9 大库压测（可删）{time.strftime('%m%d-%H%M')}")["node_token"]; save(state, st)
    made = st["made"]
    folders = sorted({str(p.relative_to(vault)) for p in vault.rglob("*") if p.is_dir() and ".obsidian" not in p.parts and p.name != "attachments"}, key=lambda s: s.count("/"))
    for f in folders:
        if f in made: continue
        parent = made.get(os.path.dirname(f), {}).get("node", st["root"]) if os.path.dirname(f) else st["root"]
        made[f] = {"node": L.wiki_create(parent, os.path.basename(f))["node_token"], "folder": True}
        save(state, st)
    notes = sorted(str(p.relative_to(vault)) for p in vault.rglob("*.md") if ".obsidian" not in p.parts)
    todo = [x for x in notes if x not in made]
    print(f"{len(folders)} folders, {len(notes)} notes, {len(todo)} to make", flush=True)
    t0, done = time.time(), [0]

    def one(rel):
        parent = made[os.path.dirname(rel)]["node"] if os.path.dirname(rel) else st["root"]
        xml = md_to_xml(Path(rel).stem, (vault / rel).read_text(errors="replace"))
        # A wiki node (100 a minute) and its text: docs_ai's own create allows only 20 a minute.
        r = L.call("POST", f"/wiki/v2/spaces/{L.SPACE}/nodes", {"obj_type": "docx", "node_type": "origin", "parent_node_token": parent, "title": Path(rel).stem})
        if r.get("code") != 0: print("gave up", rel, json.dumps(r, ensure_ascii=False)[:200], flush=True); return
        doc = r["data"]["node"]["obj_token"]
        body = xml.split("</title>", 1)[1]
        if body:
            w = L.call("PUT", f"/docs_ai/v1/documents/{doc}", {"format": "xml", "command": "block_insert_after", "block_id": "-1", "content": body})
            if w.get("code") != 0: print("no text", rel, json.dumps(w, ensure_ascii=False)[:200], flush=True)
        with lock:
            made[rel] = {"doc": doc}
            done[0] += 1
            if done[0] % 50 == 0:
                save(state, st)
                el = time.time() - t0
                print(f"{done[0]}/{len(todo)}  {done[0] / el:.2f}/s  eta {(len(todo) - done[0]) / max(done[0] / el, 0.01) / 60:.0f} min", flush=True)
            if done[0] % 1500 == 0: L.TOKEN = L.token()

    with ThreadPoolExecutor(3) as ex: list(ex.map(one, todo))
    save(state, st)
    print(f"seeded {len(made)} in {time.time() - t0:.0f} s; {len(L.RATE_WAITS)} rate-limit waits", flush=True)


def run_sync(dev, args, trace, stop_after=None):
    """Runs `quiet ARGS` with the trace on: (seconds, return code, trace lines, progress lines, stopped)."""
    t0 = time.time()
    # The helper hands the token out and renews it: an access token lasts two hours, a first sync longer.
    env = {k: v for k, v in dev.env.items() if k != "QUIET_FEISHU_TOKEN"}
    p = subprocess.Popen([QUIET, *args], env={**env, "QUIET_FEISHU_TOKEN_CMD": str(Path.home() / ".local/bin/feishu-test-token"), "QUIET_FEISHU_TRACE": "1"}, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    lines, progress, stopped = [], [], False
    def watch():
        for l in p.stderr:
            (lines if l.startswith("feishu-trace") else progress).append((time.time() - t0, l.rstrip()))
    th = threading.Thread(target=watch); th.start()
    while p.poll() is None:
        time.sleep(0.5)
        if stop_after and len([1 for _, l in progress if re.search(r"\d+/\d+", l)]) and time.time() - t0 > stop_after and not stopped:
            p.send_signal(signal.SIGTERM); stopped = True
    out = p.stdout.read(); th.join()
    Path(trace).write_text("\n".join(f"{t:.2f} {l}" for t, l in lines + progress))
    return time.time() - t0, p.returncode, lines, progress, stopped, out


def stats(lines):
    kinds = Counter()
    s429, wait = 0, 0
    for _, l in lines:
        parts = l.split()
        method, path, status = parts[1], parts[2], parts[3]
        k = re.sub(r"/[A-Za-z0-9_]{20,}", "/:id", path)
        k = re.sub(r"/\d{10,}", "/:space", k)
        kinds[f"{method} {k}"] += 1
        if status == "429" or (len(parts) > 4 and parts[4] == "99991400"): s429 += 1
    return kinds, s429


def sync(state):
    st = load(state)
    L.TOKEN = L.token()
    base = Path(tempfile.mkdtemp(prefix="feishu-big-sync-"))
    dev = L.Device("big", base)
    report = {"docs": sum(1 for v in st["made"].values() if "doc" in v), "folders": sum(1 for v in st["made"].values() if v.get("folder"))}
    print(f"library {dev.lib}; {report}", flush=True)
    # 1. First sync, stopped partway (as 暂停 or quitting would), then resumed.
    secs, rc, tr, prog, stopped, _ = run_sync(dev, ["feishu", "link", str(dev.lib), f"node:{st['root']}"], base / "trace-1.txt", stop_after=float(os.environ.get("STOP_AFTER", "300")))
    files_1 = sum(1 for p in dev.lib.rglob("*.xml") if ".quiet" not in p.parts)
    k1, r1 = stats(tr)
    report["first"] = {"seconds": round(secs), "stopped": stopped, "rc": rc, "files": files_1, "requests": len(tr), "429": r1, "kinds": k1.most_common(12), "progress_lines": len(prog), "last_progress": prog[-1][1] if prog else ""}
    print("first:", json.dumps(report["first"], ensure_ascii=False), flush=True)
    secs, rc, tr, prog, _, out = run_sync(dev, ["feishu", "sync"], base / "trace-2.txt")
    files_2 = sum(1 for p in dev.lib.rglob("*.xml") if ".quiet" not in p.parts)
    k2, r2 = stats(tr)
    fetches_2 = sum(v for k, v in k2.items() if k.endswith("/fetch"))
    report["resumed"] = {"seconds": round(secs), "rc": rc, "files": files_2, "requests": len(tr), "fetches": fetches_2, "429": r2, "kinds": k2.most_common(12), "out": out.strip()[-400:]}
    print("resumed:", json.dumps(report["resumed"], ensure_ascii=False), flush=True)
    # 2. Nothing changed: no document's content is asked for.
    secs, rc, tr, prog, _, out = run_sync(dev, ["feishu", "sync"], base / "trace-3.txt")
    k3, r3 = stats(tr)
    report["second"] = {"seconds": round(secs), "rc": rc, "requests": len(tr), "fetches": sum(v for k, v in k3.items() if k.endswith("/fetch")), "429": r3, "kinds": k3.most_common(12), "out": out.strip()[-300:]}
    print("second:", json.dumps(report["second"], ensure_ascii=False), flush=True)
    report["library"] = str(dev.lib)
    Path(str(state) + ".report.json").write_text(json.dumps(report, ensure_ascii=False, indent=1))


def clean(state):
    st = load(state)
    L.TOKEN = L.token()
    made = st.get("made", {})
    docs = [k for k, v in made.items() if "doc" in v]
    lock, done, t0 = threading.Lock(), [0], time.time()
    def one(k):
        # Only what Feishu took off (a node under a parent past 2,000 children can't be deleted: 1061001).
        gone = L.delete_obj(made[k]["doc"])
        with lock:
            if gone: made.pop(k, None)
            done[0] += 1
            if done[0] % 200 == 0:
                save(state, st); print(f"deleted {done[0]}/{len(docs)}  {done[0] / (time.time() - t0):.1f}/s", flush=True)
            if done[0] % 1500 == 0: L.TOKEN = L.token()
    with ThreadPoolExecutor(4) as ex: list(ex.map(one, docs))
    save(state, st)
    if st.get("root"): L.wiki_delete_tree(st["root"])
    left = L.wiki_all(st["root"]) if st.get("root") and L.call("GET", "/wiki/v2/spaces/get_node", query={"token": st["root"]}).get("code") == 0 else []
    print(f"cleaned; {len(left)} left", flush=True)
    if not left: st["made"], st["root"] = {}, None; save(state, st)


if __name__ == "__main__":
    a = sys.argv[1:]
    if a[0] == "seed": seed(int(a[1]) if len(a) > 2 else 10000, a[-1])
    elif a[0] == "sync": sync(a[1])
    elif a[0] == "clean": clean(a[1])
