"""Run a device from the official (C) libmapper with one output and one input signal."""
import sys, time
import libmapper as mpr

secs = float(sys.argv[1]) if len(sys.argv) > 1 else 8
name = sys.argv[2] if len(sys.argv) > 2 else "cdev"
dev = mpr.Device(name)
dev.add_signal(mpr.Signal.Direction.OUTGOING, "out", 1, mpr.Type.FLOAT, None, 0, 1)
dev.add_signal(mpr.Signal.Direction.INCOMING, "in", 1, mpr.Type.FLOAT, None, 0, 1)
t0 = time.time()
ready = False
while time.time() - t0 < secs:
    dev.poll(50)
    if not ready and dev.get_is_ready():
        ready = True
        print(f"[{time.time()-t0:6.3f}] READY as {dev.get_property(mpr.Property.NAME)}", flush=True)
dev.free()
