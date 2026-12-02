"""Run an observer (mpr.Graph), as webmapper does, and print everything it discovers."""
import sys, time
import libmapper as mpr

secs = float(sys.argv[1]) if len(sys.argv) > 1 else 6
g = mpr.Graph()
g.subscribe(None, mpr.Type.DEVICE | mpr.Type.SIGNAL_IN | mpr.Type.SIGNAL_OUT, -1)
t0 = time.time()
while time.time() - t0 < secs:
    g.poll(100)
for d in g.devices():
    print("DEVICE", d.get_property(mpr.Property.NAME), dict(d.properties))
    for s in d.signals():
        print("   SIGNAL", dict(s.properties))
