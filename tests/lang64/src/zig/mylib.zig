export fn triple(x: c_int) c_int { return 3 * x; }
threadlocal var calls: c_int = 0;
export fn count() c_int { calls += 1; return calls; }
