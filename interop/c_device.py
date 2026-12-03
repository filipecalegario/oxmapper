"""Run a device from the official (C) libmapper with one output and one input signal.

Usage: uv run python c_device.py [seconds] [name] [--ramp]
With --ramp the output signal sends a value every 100 ms (0.0, 0.1, ... wrapping at 1.0).
Every value received on the input signal is printed.
"""
import sys, time
import libmapper as mpr

args = [a for a in sys.argv[1:] if not a.startswith("--")]
ramp = "--ramp" in sys.argv
secs = float(args[0]) if len(args) > 0 else 8
name = args[1] if len(args) > 1 else "cdev"
t0 = time.time()


def on_input(sig, event, inst, value, t):
    print(f"[{time.time()-t0:6.3f}] RECV {sig.get_property(mpr.Property.NAME)} = {value}", flush=True)


dev = mpr.Device(name)
out = dev.add_signal(mpr.Signal.Direction.OUTGOING, "out", 1, mpr.Type.FLOAT, None, 0, 1)
dev.add_signal(mpr.Signal.Direction.INCOMING, "in", 1, mpr.Type.FLOAT, None, 0, 1,
               callback=on_input, events=mpr.Signal.Event.REMOTE_UPDATE)
ready = False
step = 0
next_send = 0.0
while time.time() - t0 < secs:
    dev.poll(20)
    if not ready and dev.get_is_ready():
        ready = True
        print(f"[{time.time()-t0:6.3f}] READY as {dev.get_property(mpr.Property.NAME)}", flush=True)
    if ramp and ready and time.time() - t0 >= next_send:
        next_send = time.time() - t0 + 0.1
        out.set_value(round((step % 10) / 10, 1))
        step += 1
dev.free()
