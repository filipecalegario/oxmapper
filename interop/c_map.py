"""Ask the network (as webmapper would) to map one signal to another, then wait.

Usage: uv run python c_map.py <src-signal> <dst-signal> [seconds] [expression] [--unmap-after=S]
Example: uv run python c_map.py cdev.1/out other.1/in 5 "y=x*10+1"
Use "" as expression to keep libmapper's default. With --unmap-after the map is
released S seconds after it was requested. With --modify=S:EXPR the expression
is changed to EXPR S seconds after the request (as webmapper does when editing).
"""
import sys, time
import libmapper as mpr

opts = [a for a in sys.argv[1:] if a.startswith("--")]
pos = [a for a in sys.argv[1:] if not a.startswith("--")]
src, dst = pos[0], pos[1]
secs = float(pos[2]) if len(pos) > 2 else 5
expr = pos[3] if len(pos) > 3 and pos[3] else None
modify = next((o.split("=", 1)[1].split(":", 1) for o in opts if o.startswith("--modify=")), None)
unmap_after = next((float(o.split("=")[1]) for o in opts if o.startswith("--unmap-after=")), None)

g = mpr.Graph()
g.subscribe(None, mpr.Type.DEVICE | mpr.Type.SIGNAL_IN | mpr.Type.SIGNAL_OUT | mpr.Type.MAP_IN | mpr.Type.MAP_OUT, -1)
t0 = time.time()


def find(path):
    dev_name, sig_name = path.split("/", 1)
    for d in g.devices():
        if d.get_property(mpr.Property.NAME) == dev_name:
            for s in d.signals():
                if s.get_property(mpr.Property.NAME) == sig_name:
                    return s
    return None


m = None
requested_at = None
while time.time() - t0 < secs:
    g.poll(50)
    if m is not None and modify is not None and time.time() - requested_at >= float(modify[0]):
        m.set_property(mpr.Property.EXPRESSION, modify[1])
        m.push()
        print(f"[{time.time()-t0:6.3f}] MODIFY expr={modify[1]}", flush=True)
        modify = None
    if m is not None and unmap_after is not None and time.time() - requested_at >= unmap_after:
        m.release()
        print(f"[{time.time()-t0:6.3f}] UNMAP requested", flush=True)
        unmap_after = None
    if m is None:
        s, d = find(src), find(dst)
        if s is not None and d is not None:
            m = mpr.Map(s, d)
            if expr:
                m.set_property(mpr.Property.EXPRESSION, expr)
            m.push()
            requested_at = time.time()
            print(f"[{time.time()-t0:6.3f}] MAP requested {src} -> {dst}", flush=True)
for mp in g.maps():
    props = {}
    for k in ("expr", "process_loc", "version", "muted"):
        try:
            props[k] = mp.get_property(k)
        except Exception as e:  # the binding cannot print some enum values
            props[k] = f"<{e.__class__.__name__}>"
    print("MAP", props)
