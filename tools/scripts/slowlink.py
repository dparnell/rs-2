#!/usr/bin/env python3
"""A slow network in front of a TCP server on this machine:
slowlink.py PORT TARGET RTT_MS [MBIT]. What arrives at PORT goes to TARGET
half a round trip later, and at most that many megabits a second each way."""
import asyncio, sys, time

port, target, rtt = int(sys.argv[1]), int(sys.argv[2]), float(sys.argv[3]) / 1000
rate = float(sys.argv[4]) * 125000 if len(sys.argv) > 4 else None

async def one_way(r, w):
    q = asyncio.Queue(maxsize=256)
    async def deliver():
        while (x := await q.get()):
            at, d = x
            await asyncio.sleep(max(0, at - time.monotonic()))
            w.write(d)
            await w.drain()
        w.close()
    out = asyncio.create_task(deliver())
    free = 0.0
    try:
        while d := await r.read(16384):
            now = time.monotonic()
            free = max(free, now) + (len(d) / rate if rate else 0)
            await q.put((free + rtt / 2, d))
    except ConnectionError:
        pass
    await q.put(None)
    try:
        await out
    except ConnectionError:
        pass

async def client(r, w):
    try:
        r2, w2 = await asyncio.open_connection('127.0.0.1', target)
    except OSError:
        return w.close()
    await asyncio.gather(one_way(r, w2), one_way(r2, w))

async def main():
    async with await asyncio.start_server(client, '0.0.0.0' if '--all' in sys.argv else '127.0.0.1', port) as s:
        await s.serve_forever()

asyncio.run(main())
