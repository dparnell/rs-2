# Go

Go 1.27.5 knows rs2 as a system of its own: `GOOS=rs2 GOARCH=amd64`. It
makes 64-bit programs ([API64.md](API64.md)) that call the kernel's own API
(DOSCALLS, the TCP/IP calls, RS2API), without a C library, and it runs on
rs2 itself: `go build`, `go run`, `go test`, `go vet`, `gofmt`. It is on the
developer disk ([DEVDISK.md](DEVDISK.md)).

```text
userland64/go/build.sh
```

takes about a minute on a fast computer. It needs a Go to start with (1.24 or newer),
downloads Go's sources, applies `userland64/go/rs2.patch` and leaves

- `work/go/go`: the toolchain for this computer, which cross-compiles:
  `GOOS=rs2 GOARCH=amd64 work/go/go/bin/go build -o hello.exe .`
- `target/go64/go`: the one that runs on rs2 (190 MB, for HPFS or JFS:
  long names). Copy it anywhere; `bin\go.exe` finds its files from where it
  is. PATH needs `go\bin`.

## Programs

- Text programs by default; `-ldflags=-H=rs2pm` makes a Presentation Manager
  program, which starts without a text window.
- Paths are as on Windows: drive letters, `\` and `/`. File names are bytes;
  they are not converted from UTF-8. No symbolic links; a file that is
  removed while open goes away when it is closed; permissions are the
  read-only bit.
- Processes: `.exe`, `.com` and `.cmd` are found along PATH, `.cmd` runs in
  `%COMSPEC%`. Ctrl+C is `os.Interrupt`, a kill from outside `SIGTERM`.
- Network: IPv4 (TCP, UDP, multicast); no Unix sockets. Names: HOSTS and
  RESOLV2 in `%ETC%`. The root certificates are the first `cacert.pem` found
  in `%ETC%`, beside the program, or in `..\lib` from there (Go's own is in
  `go\lib`); `SSL_CERT_FILE` names another.
- The home directory is `HOME`, else `\HOME\DEFAULT` on the boot drive; the
  build cache (`.cache\go-build`) and `GOPATH` (`go`) are in it unless
  `GOCACHE` and `GOPATH` say otherwise. They need long file names: the
  developer disk's installer sets them (and `GOENV`) to its directory.
- The time zone comes from `TZ` in OS/2's form.
- No cgo, plugins, race detector or shared-library build modes. There are no other
  toolchains for rs2 to download, so `GOTOOLCHAIN` is `local`.

Build tags: `rs2`, and files `*_rs2.go`. rs2 is not `unix`: packages that
have code for Unix and for Windows only need a line for it, as they do for
Plan 9.

## The OS/2 API

As on Windows, through package syscall:

```go
var pmwin = syscall.NewLazyDLL("PMWIN")          // or "DOSCALLS", "RS2API"
var winAlarm = pmwin.NewProc("WinAlarm")         // a name, or "#ordinal"
r, _ := winAlarm.Call(1, 0)                      // the second result: XMM0
proc := syscall.NewCallback(func(hwnd, msg, mp1, mp2 uintptr) uintptr { ... })
```

- PM and GPI calls are all in `PMWIN` (its 64-bit library); DOSCALLS goes
  by ordinals.
- Most calls want what a pointer points to below 4 GB, and Go's memory is
  above: allocate that with `DosAllocMem` (#299). DosRead, DosWrite, DosAllocMem's result and
  RS2API 720 to 726 take any address.
- Results narrower than 64 bits (handles, BOOL, error codes) have rubbish in
  the upper half: `uint32(r)`.
- A message queue belongs to a thread: `runtime.LockOSThread()` first.

`userland64/devdisk/files/samples/go/pmhello` is a small complete program.

## How it works

`runtime/os_rs2.go` and `sys_rs2_amd64.s` have the system layer: threads
from DosCreateThread, the scheduler's waiting on event semaphores, memory
reserved above 4 GB, exceptions as Go signals on a stack of their own. A
goroutine that does not come by a check is interrupted wherever it is with
Rs2InterruptThread (RS2API 726), which the profiler uses too. The network poller
waits in Rs2Poll (RS2API 720). Libraries are imported by `cgo_import_dynamic`
lines (`libc_DosRead DOSCALLS.281`), which the linker turns into the ELF
imports rs2's loader resolves; `-H rs2pm` is a flag in the ELF header
(e_flags 3 instead of 2).

`rs2.patch` is a diff of Go's tree without generated files. To
change something: edit `work/go/go`, make the diff against the original
tar file, and run build.sh.

## Tests

`tests/go64/run.sh` installs nothing: it runs the Go on rs2 from an HPFS
disk (version, build, run, test, vet, gofmt, the samples) and then
the standard library's own tests for the packages with rs2 code, cross-built.
What fails there is known and is about Unix (log/syslog's sockets).

## Ombrine

[Ombrine](https://github.com/ombrine/ombrine), a web browser written in Go,
runs on rs2 with a Presentation Manager backend: branch `rs2` of
[dparnell/ombrine](https://github.com/dparnell/ombrine/tree/rs2), "rs2
(OS/2)" in its docs/building.md.

It is on the live ISO, with an object on the desktop beside the Web Browser
(WEB64, which stays the one that opens URLs):

```text
userland64/ombrine/build.sh     builds target/ombrine (OMBRINE_SRC=DIR: from DIR)
```

builds the commit named in the script, with Go for rs2 (which it builds first
if it is not there). xtask puts OMBRINE.EXE (81 MB), CACERT.PEM and
OMBRINE.TXT (the licences) in the root of the disc, as it does WEB64
([SERVO.md](SERVO.md) "Shipping"), and the installer copies them into
`OS2\APPS` on machines with 1 GB or more. `cargo xtask iso --complete` fails
without it. For a newer Ombrine change the commit in the script.

The profile (bookmarks, history, cookies) is in `Ombrine` in the home
directory and needs long file names. On a live system, or one installed on
FAT, there are none: Ombrine then opens a private window and saves nothing.
Downloads with long names need an HPFS, JFS, NTFS or exFAT drive too.

To web sites it says it runs on Windows (about:settings has other choices):
rs2 runs Windows programs, so download pages offer one that works here.
