# JavaScript

rs2 ships SpiderMonkey, Firefox's JavaScript engine, as a 64-bit system DLL:
JSENGINE.DLL. It has the JIT compiler, WebAssembly and `Intl`. Three kinds of
programs use it:

- **scripts**: JS64 (text window) and PMJS64 (Presentation Manager) run
  programs written in JavaScript, which can call any function of any DLL;
- **programs in C, C++ or Rust** that want scripts, through a small C
  interface, `#include <jsengine.h>`;
- **the web browser** WEB64 ([SERVO.md](SERVO.md)), which has no engine of its
  own. Web pages cannot load DLLs.

## Running scripts

```text
JS64 file.js [arguments]      a program in a text window
JS64                          a prompt; quit() or Ctrl-Z ends it
JS64 -e code                  run the code and print its value
PMJS64 file.js [arguments]    a program with windows; errors in a message box
JS64 --debug [--pm] file.js   run it in the debugger ("Debugging", below)
```

After `-e` and at the prompt the modules below are there as `os2` and `ffi`.
CMD.EXE takes `>`, `<`, `|` and `&` for itself: put code with them in double
quotes or in a file.

A file is a module: `import`, `export` and `await` work at its top, and it
can import other files (`./other.js`) and JSON. `import.meta` has `url`,
`filename`, `dirname`, and `main`, true in the file that was started.

Besides the language there are:

| | |
| --- | --- |
| `args` | the arguments, an array of strings |
| `print(...)`, `console.log(...)` | text; values as a person reads them |
| `readLine(prompt)` | a line from the keyboard |
| `readFile(name)`, `readBytes(name)` | a file as text (UTF-8) or bytes |
| `writeFile(name, data)`, `appendFile(name, data)` | text or bytes |
| `setTimeout`, `setInterval`, `clearTimeout`, `clearInterval` | timers |
| `load(name)` | run another script in the global scope |
| `env(name)`, `now()`, `sleep(ms)`, `gc()`, `quit(code)` | |

## OS/2's functions: the module os2

`os2` has the functions, constants and structures of `<os2.h>` for 64-bit
programs, made from the same description (`userland64/api`):

```js
import { DosBeep, DosQuerySysInfo, POINTL } from "os2";
import { ref } from "ffi";

DosBeep(440, 100);
const memory = ref("ULONG");
DosQuerySysInfo(17, 17, memory, 4);
print(memory.value);
const p = new POINTL({ x: 10, y: 20 });     // pass p where a PPOINTL is wanted
```

- Numbers are numbers; 64-bit ones too big for that are BigInts.
- A string goes where a `PSZ` is wanted. It is turned into the process's code
  page, and freed after the call: if the DLL keeps the address, use
  `cstring()`.
- A structure or `ref` goes where a pointer to it is wanted; `null` is 0.
- A JavaScript function goes where a window or thread procedure of a known
  type (`PFNWP`...) is wanted. Its address stays valid until `release(f)`.
- Wrong numbers of arguments, and values that do not fit, throw a TypeError.

The macros of os2.h that scripts need are there too (`SHORT1FROMMP`,
`MPFROM2SHORT`, `WinCheckMenuItem`...), and **`messageLoop(hab)`**: use it
instead of a loop of WinGetMsg and WinDispatchMsg, and timers and promises go
on while the program waits for messages.

Examples: [CLOCK.JS](../userland64/js/CLOCK.JS), a PM program with a window
procedure (`/SELFTEST` tries it out), and
[FILES.JS](../userland64/js/FILES.JS), which lists a directory and with `/W`
writes the list to a file, all through DOSCALLS.

## Any DLL: the module ffi

```js
import { load, struct, callback, ref } from "ffi";

const lib = load("MYLIB");                  // 64-bit, or else 32-bit
const add = lib.func("Add", "LONG", "LONG a, LONG b");
const Size = struct("SIZE", "LONG w; LONG h; CHAR name[16]");
const s = new Size({ w: 3, name: "three" });
lib.func("Measure", "APIRET", "SIZE *s, ULONG *total")(s, ref("ULONG"));
```

| | |
| --- | --- |
| `load(name)`, `load32(name)` | a DLL: the 64-bit one, else the 32-bit one; always the 32-bit one |
| `lib.func(name or ordinal, result, parameters)` | a function of it |
| `lib.find(name)`, `func(address, result, parameters)` | its address; a function by its address |
| `struct(name, fields)` | a class: `new`, `.at(address)`, `.array(n)`, `.size`, `.offset(field)` |
| `ref(type, value)` | one variable: `.value`, `.address` |
| `alloc(size)`, `view(address, size)`, `addressOf(x)` | memory below 4 GB that does not move; memory that is there |
| `string(address)`, `encode(text)`, `cstring(text)` | text in the code page |
| `callbackType(name, result, parameters)`, `callback(type, f)`, `release(f)` | functions that DLLs call |
| `types("HFOO=ULONG")` | more names for types |

Types: `i8` to `i64`, `u8` to `u64`, `f32`, `f64`, `pointer`, `string`,
`void`, and OS/2's names for them. A 32-bit DLL has 4-byte pointers in its
structures: `struct(name, fields, { bits32: true })`; callbacks for it take
`{ bits32: true }` as well.

Calls run on the script's thread, and a callback must come on it too. **A
wrong type or address ends the program**, as it would one in C: nothing can
check them.

## Programs with scripts of their own

[jsembed.c](../userland64/c/samples/jsembed.c) is a whole example.

```c
HJS js;
JsCreate(0, &js);                   /* JSF_HOST, JSF_DLLS: see below */
JsEval(js, source, strlen(source), "name", 0, &value);
```

The flags say what scripts get. With **0** they can compute and call the
functions the program gives them (`JsFunction`), nothing else: for scripts
that are not trusted. `JSF_HOST` adds the table of "Running scripts", files
included. `JSF_DLLS` adds `ffi` and `os2`: only for scripts trusted as
programs are. An engine belongs to the thread that made it, one for each
thread; `JsInterrupt` stops a script from another thread. Text is UTF-8.
[jsengine.api](../userland64/api/jsengine.api) describes every function;
`userland-std/js64/src/lib.rs` loads the DLL from Rust.

## Debugging

```text
JS64 --debug file.js [arguments]        a program in a text window
JS64 --debug --pm file.js [arguments]   a program with windows
```

The program stops at its first statement and the debugger asks what to do:

| | |
| --- | --- |
| `continue`, `step`, `next`, `finish`, `until LINE` | go on: freely, into functions, over them, to the function's end, to a line |
| `break LINE`, `break FILE:LINE`, `break NAME` | a breakpoint, `if CONDITION` after it; alone it lists them; one in a file that is not loaded yet waits for it |
| `delete N`, `delete all` | remove breakpoints |
| `catch uncaught`, `catch all`, `catch off` | stop on exceptions |
| `where`, `up`, `down`, `frame N` | the functions that run |
| `locals`, `print EXPRESSION` | variables and values; `$` is the last one |
| `list [LINE]`, `files`, `help`, `quit` | |

The first letter is enough for most. An empty line does the last step again,
and anything else is evaluated where the program stands, so `x = 3` changes a
variable. `next` goes over an `await`. Ctrl+C in the debugger's window stops
the program while it runs or waits.

With `--pm` JS64 starts PMJS64 and talks to it through a named pipe,
`\PIPE\JSDEBUG\<process>`. The program's windows do not answer while it is
stopped, and PM says so in their titles; the other programs' do. If one of
its windows was active, the debugger's becomes the active one.

The debugger is a script in the DLL
(`userland-std/servo/jsengine/js/debugger.js`) on SpiderMonkey's `Debugger`
interface, in a global object of its own that the program cannot see. For a
program with an engine of its own there are `JsDebug`, called before the first
script, with a function that shows text (`JSD_TEXT`) and reads a command
(`JSD_ASK`), and `JsBreak`, which any thread may call to stop the program.
Web pages have the browser's developer tools instead ([SERVO.md](SERVO.md)).

## The DLL

`userland-std/servo/jsengine`, a Rust `dylib` of 45 MB. It holds the engine,
and Rust's std, which WEB64 shares.

```text
userland-std/servo/web64.sh        JSENGINE.DLL and WEB64.EXE in target/web64
userland-std/servo/dyn.sh PACKAGE  one package on the DLL, in servo/target/dyn
```

- **Two interfaces.** The C one stays as it is. For Servo the DLL also
  exports SpiderMonkey's own C++ functions (`userland-std/exports/
  JSENGINE.txt`) and Rust symbols, whose names change with every build's
  versions: WEB64.EXE and its JSENGINE.DLL belong together. Run
  `servo/jsengine/exports.py` after building when mozjs changes, and
  build again.
- **Which DLL.** A 64-bit DLL beside the file that imports it comes first,
  also when another of its name is loaded. So the browser on the CD uses the
  CD's engine on a system with an older one installed.
- **Where it is.** On the live CD in the root, as WEB64.EXE: C: is in memory
  there. JS64 looks in the roots of the drives after the LIBPATH. The
  installer puts it in `\RS2\DLL64` if the machine has 256 MB of memory.
- `userland-std/servo/jsengine/js/os2.js` is generated with the headers
  (`tools/scripts/gen_api64.py`).

## Checked

In QEMU: `JS64 --test`, 118 checks (language, WebAssembly, 64- and 32-bit
DLLs, callbacks, structures, files, timers, the C interface, engines in
several threads, the debugger, and that without `JSF_DLLS` there is no `ffi` or `os2`); the
sizes of os2's 35 structures against a C compiler's; a web page that tries to
import `ffi` and `os2` and is refused; CLOCK.JS, also in the
debugger, and jsembed.c. `--test engine`, `interface`, `debugger` or `many`
runs one part.

Not done: callbacks from other threads, structures passed by value, and
functions with a variable number of arguments. The debugger knows the threads'
engines only one at a time, and has no window of its own.
