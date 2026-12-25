# vm NAME SIZE_MB CMDFILE < MANIFEST: boots rs2 with an HPFS disk (E:) that has
# the manifest's files ("HOST PATH -> DISK\PATH") and CMDFILE as t.cmd, runs
# t.cmd until it prints "end", and leaves what it printed from "begin" on in
# work/lang64/NAME/out. Sourced by the tests here. Each NAME has a disk and a
# run directory of its own; only making the disk (work/disk.txt) is serial.
#
# RS2_BUILT: a run directory whose built system to start (`xtask run --built`),
# instead of building this checkout's. The C library is this checkout's anyway.
#
# RUN_ARGS: more for `cargo xtask run`; TIMEOUT: seconds (300).
vm() {
    t=$root/work/lang64/$1
    rm -rf "$t"
    mkdir -p "$t/run"
    { printf '@echo off\r\ncopy E:\\LIBC64.DLL C:\\RS2\\DLL64\\LIBC64.DLL\r\n'; sed 's/\r$//; s/$/\r/' "$3"; } > "$t/t.cmd"
    until mkdir "$root/work/lang64/lock" 2> /dev/null; do sleep 1; done
    [ ! -f "$root/work/disk.txt" ] || cp "$root/work/disk.txt" "$t/disk.save"
    { cat; echo "$t/t.cmd -> t.cmd"; echo "$root/target/libc64/LIBC64.DLL -> LIBC64.DLL"; } > "$root/work/disk.txt"
    ok=0
    (cd "$root" && cargo xtask disk --hpfs --size "$2" -o "$t/d.img" > "$t/disk.log" 2>&1) || ok=1
    if [ -f "$t/disk.save" ]; then mv "$t/disk.save" "$root/work/disk.txt"; else rm -f "$root/work/disk.txt"; fi
    rmdir "$root/work/lang64/lock"
    [ $ok = 0 ] || { cat "$t/disk.log" >&2; return 1; }
    # (xtask waits for the whole timeout: this machine, and only this, is
    # stopped when the script has ended.)
    (
        n=0
        while [ $n -lt "${TIMEOUT:-300}" ] && [ ! -f "$t/ended" ]; do
            if grep -aq '^end' "$t/run/serial.log" 2> /dev/null; then
                sleep 1
                p=$(pgrep -f "^qemu-system-x86_64 .*$t/d.img") && kill $p
                break
            fi
            sleep 1
            n=$((n + 1))
        done
    ) &
    (cd "$root" && RS2_RUN_DIR=$t/run cargo xtask run --release --headless --timeout "${TIMEOUT:-300}" --mem 4G --smp 4 --hdd "$t/d.img" \
        ${RS2_BUILT:+--built} ${RUN_ARGS:-} --init 'OS2\CMD.EXE /C E:\t.cmd' > "$t/log" 2>&1) || true
    touch "$t/ended"
    wait
    tr -d '\r' < "$t/log" | sed -n '/^begin/,/^end/p' > "$t/out"
    grep -aq '^end' "$t/out" || { echo "$1: did not come to its end; the log's last lines:" >&2; tail -30 "$t/log" >&2; return 1; }
}
# has TEXT: the last vm's output has a line with it (a basic regular expression).
has() { grep -aq -e "$1" "$t/out" || { echo "missing: $1" >&2; cat "$t/out" >&2; exit 1; }; }
# tree DIR DEST: manifest lines for a directory.
tree() { (cd "$1" && find . -type f | sed 's|^\./||') | while read -r f; do printf '%s -> %s\n' "$1/$f" "$(echo "$2/$f" | tr / '\\')"; done; }
