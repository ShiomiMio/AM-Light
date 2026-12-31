import ctypes, json, os, shutil, struct, subprocess, sys, time, wave, math
from ctypes import wintypes as W
import threading
import psutil
from PIL import ImageGrab, ImageStat
u = ctypes.WinDLL('user32', use_last_error=True); k = ctypes.WinDLL('kernel32', use_last_error=True)
ctypes.WinDLL('winmm').timeBeginPeriod(1)
u.SetProcessDPIAware()
u.FindWindowExW.restype = W.HWND; u.FindWindowExW.argtypes = [W.HWND, W.HWND, W.LPCWSTR, W.LPCWSTR]
u.PostMessageW.argtypes = [W.HWND, W.UINT, W.WPARAM, W.LPARAM]; u.IsWindowVisible.argtypes = [W.HWND]
u.IsIconic.argtypes = [W.HWND]; u.GetGuiResources.argtypes = [W.HANDLE, W.DWORD]
u.GetWindowThreadProcessId.argtypes = [W.HWND, ctypes.POINTER(W.DWORD)]
u.GetWindowRect.argtypes = [W.HWND, ctypes.POINTER(W.RECT)]
k.QueryProcessCycleTime.argtypes = [W.HANDLE, ctypes.POINTER(ctypes.c_ulonglong)]
runner, out = int(sys.argv[1]), sys.argv[2]
os.makedirs(out, exist_ok=True)
root = os.path.join(os.environ['RUNNER_TEMP'], 'am'); os.makedirs(root, exist_ok=True)
REV = ['base', 'new']; res = {'runner': runner, 'size': {}, 'short': [], 'paint': [], 'long': [], 'play': []}
for r in REV:
    d = os.path.join(root, r); os.makedirs(d, exist_ok=True)
    for s in ('roaming', 'local', 'log'): os.makedirs(os.path.join(d, s), exist_ok=True)
    shutil.copy(os.path.join('exe', r, 'AM-Light.exe'), os.path.join(d, 'AmMeasure%s.exe' % r))
    res['size'][r] = os.path.getsize(os.path.join(d, 'AmMeasure%s.exe' % r))
def save():
    json.dump(res, open(os.path.join(out, 'result.json'), 'w'), indent=1)
    for r in REV:
        p = os.path.join(root, r, 'log', 'amlight.log')
        if os.path.exists(p): shutil.copy(p, os.path.join(out, r + '.log'))
def launch(r, *args):
    d = os.path.join(root, r)
    env = dict(os.environ, APPDATA=os.path.join(d, 'roaming'), LOCALAPPDATA=os.path.join(d, 'local'), AM_LIGHT_TEST_LOG_DIR=os.path.join(d, 'log'))
    t = time.perf_counter()
    return subprocess.Popen([os.path.join(d, 'AmMeasure%s.exe' % r), '--no-auto-update', *args], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL), t
def window(pid):
    at = None
    while True:
        at = u.FindWindowExW(None, at, 'AMLightNativeWindowClass', None)
        if not at: return None
        p = W.DWORD(); u.GetWindowThreadProcessId(at, ctypes.byref(p))
        if p.value == pid and u.IsWindowVisible(at): return at
def shown(p, t):
    while True:
        h = window(p.pid)
        if h: return h, (time.perf_counter() - t) * 1000
        if p.poll() is not None or time.perf_counter() - t > 60: raise RuntimeError('no window, exit code %s' % p.poll())
        time.sleep(0.001)
def rect(h):
    r = W.RECT(); u.GetWindowRect(h, ctypes.byref(r)); return max(r.left, 0), max(r.top, 0), r.right, r.bottom
def shot(name): 
    try: ImageGrab.grab().save(os.path.join(out, name + '.png'))
    except Exception as e: print('shot', e)
def finish(p, h):
    t = time.perf_counter(); u.PostMessageW(h, 0x801D, 0, 0)
    try: p.wait(60)
    except subprocess.TimeoutExpired: p.kill(); return None
    ms = (time.perf_counter() - t) * 1000
    return ms if p.returncode == 0 else {'ms': ms, 'code': p.returncode}
def cpu(p):
    c = psutil.Process(p.pid).cpu_times(); q = ctypes.c_ulonglong(); k.QueryProcessCycleTime(int(p._handle), ctypes.byref(q))
    return c.user + c.system, q.value
def sample(p):
    a = psutil.Process(p.pid); m = a.memory_full_info(); hd = int(p._handle)
    return dict(private=m.private / 2**20, working=m.rss / 2**20, uss=m.uss / 2**20, handles=a.num_handles(), threads=a.num_threads(),
        gdi=u.GetGuiResources(hd, 0), user=u.GetGuiResources(hd, 1), children=[c.name() for c in a.children(recursive=True)])
def over(p, sec):
    a = cpu(p); t = time.perf_counter(); time.sleep(sec); b = cpu(p); d = time.perf_counter() - t
    return dict(cpu_s=(b[0] - a[0]) * sec / d, gcycles=(b[1] - a[1]) / 1e9 * sec / d)
def short(r, paint=False):
    p, t = launch(r); h, ms = shown(p, t); o = dict(rev=r, shown=ms)
    if paint:
        first = last = None; prev = None; b = rect(h)
        while time.perf_counter() - t < 6:
            im = ImageGrab.grab(b).resize((64, 48)).convert('RGB'); now = (time.perf_counter() - t) * 1000
            inner = im.crop((3, 5, 61, 45))
            if first is None and max(ImageStat.Stat(inner).stddev) > 6 and abs(1): first = now
            if prev is not None:
                diff = sum(abs(x - y) for x, y in zip(inner.tobytes(), prev)) / len(prev)
                if diff > 1.0: last = now
            prev = inner.tobytes()
        o.update(drawn=first, settled=last)
    else: time.sleep(6)
    o['cpu_start'] = cpu(p)[0]; o['exit'] = finish(p, h); time.sleep(1.5); return o
def longrun(r):
    p, t = launch(r); h, ms = shown(p, t); o = dict(rev=r, shown=ms)
    def at(s): time.sleep(max(0, s - (time.perf_counter() - t)))
    at(15); o['s_start'] = sample(p); shot('long-%s-15s' % r)
    at(20); o['idle1'] = over(p, 60); o['s_80'] = sample(p)
    at(240); o['idle5'] = over(p, 60); o['s_5min'] = sample(p); shot('long-%s-5min' % r)
    u.PostMessageW(h, 0x112, 0xF020, 0); time.sleep(5); o['iconic'] = bool(u.IsIconic(h)); o['s_min5'] = sample(p)
    o['idlemin'] = over(p, 60); o['s_min65'] = sample(p); shot('long-%s-min' % r)
    u.PostMessageW(h, 0x112, 0xF120, 0); time.sleep(5); o['s_back'] = sample(p); shot('long-%s-back' % r)
    o['exit'] = finish(p, h); return o
def play(r, song):
    p, t = launch(r); h, ms = shown(p, t); time.sleep(10)
    q, _ = launch(r, song); q.wait(30); time.sleep(10); shot('play-%s' % r)
    o = dict(rev=r, visible=over(p, 40)); u.PostMessageW(h, 0x112, 0xF020, 0); time.sleep(5)
    o['min'] = over(p, 40); o['s'] = sample(p); o['exit'] = finish(p, h); return o
def order(i): return REV if (i + runner) % 2 == 0 else REV[::-1]
def go(kind, fn, *a):
    try: v = fn(*a)
    except Exception as e: v = dict(rev=a[0], error=repr(e))
    print(kind, json.dumps(v), flush=True); res[kind].append(v); save()
def mouse(f, d=0): u.mouse_event(f, 0, 0, ctypes.c_long(d).value & 0xffffffff, 0)
def click(x, y): u.SetCursorPos(x, y); time.sleep(0.05); mouse(2); time.sleep(0.03); mouse(4)
u.SendMessageTimeoutW.argtypes = [W.HWND, W.UINT, W.WPARAM, W.LPARAM, W.UINT, W.UINT, ctypes.c_void_p]
def during(p, h, act):
    lat = []; stop = threading.Event()
    def ping():
        q = ctypes.c_size_t()
        while not stop.is_set():
            t = time.perf_counter(); u.SendMessageTimeoutW(h, 0, 0, 0, 0, 5000, ctypes.byref(q)); lat.append((time.perf_counter() - t) * 1000); time.sleep(0.005)
    th = threading.Thread(target=ping); a = cpu(p); t = time.perf_counter(); th.start(); act(); d = time.perf_counter() - t; b = cpu(p); stop.set(); th.join()
    lat.sort(); n = len(lat)
    return dict(cpu_s=b[0] - a[0], gcycles=(b[1] - a[1]) / 1e9, sec=d, p50=lat[n // 2], p95=lat[int(n * .95)], p99=lat[int(n * .99)], max=lat[-1], over50=sum(x > 50 for x in lat), n=n)
def active(r, i):
    p, t = launch(r); h, ms = shown(p, t); o = dict(rev=r); time.sleep(6); u.SetForegroundWindow(h); b = rect(h); X = lambda x, y: (b[0] + x, b[1] + y)
    def scroll():
        u.SetCursorPos(*X(600, 350))
        for j in range(150): mouse(0x800, 120 if (j // 25) % 2 else -120); time.sleep(0.1)
    def pages():
        for j in range(9): click(*X(72, (147, 184, 110)[j % 3])); time.sleep(2)
    def pic(n):
        if i == 0: shot('active-%s-%s' % (r, n))
    u.SetCursorPos(*X(600, 350)); [ (mouse(0x800, -120), time.sleep(0.1)) for _ in range(25) ]; time.sleep(1); pic('scrolled'); [ (mouse(0x800, 120), time.sleep(0.1)) for _ in range(30) ]; time.sleep(1)
    o['scroll'] = during(p, h, scroll); o['pages'] = during(p, h, pages); pic('pages')
    click(*X(72, 147)); time.sleep(2); pic('new'); click(*X(72, 221)); time.sleep(3)
    o['viz'] = during(p, h, lambda: time.sleep(15)); pic('viz'); click(*X(72, 110)); time.sleep(3); o['s'] = sample(p)
    o['exit'] = finish(p, h); u.SetCursorPos(0, 0); time.sleep(1); return o
def fresh(r):
    for s in ('roaming', 'local'): shutil.rmtree(os.path.join(root, r, s), ignore_errors=True); os.makedirs(os.path.join(root, r, s), exist_ok=True)
    return short(r)
u.SetCursorPos(0, 0)
res['cpu'] = os.environ.get('PROCESSOR_IDENTIFIER'); res['screen'] = [u.GetSystemMetrics(0), u.GetSystemMetrics(1)]
phase = sys.argv[3]
if phase == 'active':
    res['fresh'] = []; res['active'] = []
    for r in order(0): go('fresh', fresh, r)
    res['fresh'].clear()
    for i in range(6):
        for r in order(i): go('fresh', fresh, r)
    for i in range(3):
        for r in order(i): go('active', active, r, i)
elif phase == 'short':
    res['first'] = []
    for r in order(0): go('first', short, r)
    for i in range(9):
        for r in order(i): go('short', short, r)
    for i in range(4):
        for r in order(i): go('paint', short, r, True)
else:
    for r in order(0): go('long', longrun, r)
    song = os.path.join(root, 'song.wav')
    with wave.open(song, 'wb') as w:
        w.setnchannels(2); w.setsampwidth(2); w.setframerate(44100)
        one = b''.join(struct.pack('<hh', *(2 * [int(6000 * math.sin(2 * math.pi * 220 * i / 44100))])) for i in range(44100)); [w.writeframes(one) for _ in range(240)]
    for r in order(1): go('play', play, r, song)
save()
