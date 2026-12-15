#!/usr/bin/env python3
"""Compare crates/timezone/src/zones.rs with the host's time zone database.

Every hour of two years is converted with the zone's TZ value (the C
library's reading of it) and with the database (zoneinfo). Prints the
zones whose offsets differ; governments change the rules, so run it when
the list is touched, or now and then.

    python3 tools/scripts/check_zones.py [first year]
"""
import datetime
import os
import re
import sys
import time
import zoneinfo

src = os.path.join(os.path.dirname(__file__), "../../crates/timezone/src/zones.rs")
year = int(sys.argv[1]) if len(sys.argv) > 1 else datetime.date.today().year
utc = datetime.timezone.utc
first = int(datetime.datetime(year, 1, 1, tzinfo=utc).timestamp())
last = int(datetime.datetime(year + 2, 1, 1, tzinfo=utc).timestamp())
bad = n = 0
for zid, _, tz in re.findall(r'^    z\("([^"]+)", "([^"]+)", "([^"]+)"\)', open(src).read(), re.M):
    if "/-" in tz:
        # macOS's C library does not take negative times of change
        # (crates/timezone's tests check this one).
        print(f"{zid}: {tz}: not checked")
        continue
    n += 1
    zi = zoneinfo.ZoneInfo(zid)
    os.environ["TZ"] = tz
    time.tzset()
    for t in range(first, last, 3600):
        want = int(datetime.datetime.fromtimestamp(t, zi).utcoffset().total_seconds())
        have = time.localtime(t).tm_gmtoff
        if want != have:
            print(f"{zid}: {tz}: {have} instead of {want} at {datetime.datetime.fromtimestamp(t, utc)}")
            bad += 1
            break
print(f"{n} zones, {bad} differ")
sys.exit(bad != 0)
