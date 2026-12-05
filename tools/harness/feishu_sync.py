"""Feishu sync against the in-memory Feishu (`QUIET_FEISHU_FAKE`, docs/design/feishu-sync.md §7):
Settings › Sync's Feishu section unconnected, 连接飞书 (the code to scan, then connected), 添加同步…
with a folder and the made-up wiki picked, what will happen, 开始同步 (the wiki's pages come down
into the folder, the review document goes up, the losses listed once); then the same paragraph
changed here and on Feishu at once (a conflict, on the page's bar, from 飞书), and 断开飞书.

    python3 tools/harness/feishu_sync.py [work_dir]

Needs a build with `--features devtools`. Screenshots stay in work_dir (default a temporary folder).
"""
import os, subprocess, sys, tempfile, threading, time, glob, json

here = os.path.dirname(os.path.abspath(__file__))
work = os.path.abspath(sys.argv[1]) if len(sys.argv) > 1 else tempfile.mkdtemp(prefix='quiet-feishu-')
fake = os.path.join(work, 'fake'); cloud = os.path.join(work, 'cloud')
for d in (fake, cloud): os.makedirs(d, exist_ok=True)
lib = os.path.join(work, 'Notes')

SCRIPT = """wait 1500
row Settings
wait 300
row Sync
wait 500
wheel 700 500 3000
wait 300
shot 1-unconnected
anchor feishu-connect
wait 400
shot 2-connecting
wait 2500
shot 3-connected
anchor feishu-add
wait 1200
shot 4-add
anchor feishu-local:Notes
anchor feishu-node:Product wiki
wait 300
shot 5-picked
anchor feishu-add-next
wait 2500
shot 6-preview
anchor feishu-add-go
wait 6000
shot 7-synced
wait 12000
anchor settings-back
wait 500
row 会议纪要
wait 1500
shot 8-conflict
row Settings
wait 300
row Sync
wait 500
wheel 700 500 3000
wait 300
shot 9-list
anchor feishu-disconnect
wait 800
shot 10-disconnected
"""

def conflict_maker():
    """Once 会议纪要 is here, the same paragraph changed in its file and on Feishu at once."""
    deadline = time.time() + 90
    while time.time() < deadline:
        hits = [p for p in glob.glob(os.path.join(lib, '**', '会议纪要.*'), recursive=True) if '.quiet' not in p and p.endswith(('.xml', '.md'))]
        if hits and '周一例会' in open(hits[0], encoding='utf-8', errors='ignore').read():
            time.sleep(2.5)
            p = hits[0]
            t = open(p, encoding='utf-8').read().replace('周一例会：讨论发版节奏。', '周一例会：讨论发版节奏，本机补充。')
            open(p, 'w', encoding='utf-8').write(t)
            open(os.path.join(fake, 'cmd'), 'w').write('edit 会议纪要\t周一例会：讨论发版节奏。\t周一例会：改到周二，飞书上改的。\n')
            print('conflict made')
            return
        time.sleep(0.3)
    print('会议纪要 never came down')

threading.Thread(target=conflict_maker, daemon=True).start()
s = os.path.join(work, 'feishu.txt'); open(s, 'w').write(SCRIPT)
env = dict(os.environ, QUIET_FEISHU_FAKE=fake, QUIET_CLOUD_HOME=cloud, FDL_LIB_NAME='Notes')
r = subprocess.run([sys.executable, os.path.join(here, 'run.py'), s, os.path.join(here, 'lib_clean'), work], env=env)

# What should have happened on disk.
fails = []
names = {os.path.relpath(p, lib) for p in glob.glob(os.path.join(lib, '**', '*'), recursive=True) if '.quiet' not in p}
for want in ('产品规划', '会议纪要', '季度目标', '预算表'):
    if not any(want in n for n in names): fails.append(f'{want} did not come down: {sorted(names)}')
records = glob.glob(os.path.join(cloud, '**', 'conflicts', '**', '*.json'), recursive=True)
if not any(json.load(open(p)).get('theirs_device') == '飞书' for p in records): fails.append(f'no conflict from 飞书 recorded: {records}')
meta = ''.join(open(p, errors='ignore').read() for p in glob.glob(os.path.join(lib, '.quiet', 'meta', '**', '*'), recursive=True) if os.path.isfile(p))
if '"feishu"' not in meta: fails.append('no Feishu link in the folder metadata')
print('shots in', work)
if r.returncode: fails.append(f'run failed ({r.returncode}); see {work}/log')
if fails: print('\n'.join('FAIL: ' + f for f in fails)); sys.exit(1)
print('ok')
