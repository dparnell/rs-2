// A JavaScript program for a text window:  JS64 FILES.JS [directory]
// Lists a directory with OS/2's own functions (DOSCALLS.DLL), and writes
// the list to FILES.TXT there with /W.

import { encode, ref } from "ffi";
import {
    DosClose, DosFindClose, DosFindFirst, DosFindNext, DosOpen, DosWrite, FILEFINDBUF3, FILE_DIRECTORY, FILE_NORMAL, FIL_STANDARD,
    OPEN_ACCESS_WRITEONLY, OPEN_ACTION_CREATE_IF_NEW, OPEN_ACTION_REPLACE_IF_EXISTS, OPEN_SHARE_DENYWRITE,
} from "os2";

const write = args.some(a => a.toUpperCase() === "/W");
const dir = args.find(a => !a.startsWith("/")) ?? ".";

function* files(pattern) {
    const find = ref("ULONG", 0xffffffff), count = ref("ULONG", 1), f = new FILEFINDBUF3();
    let rc = DosFindFirst(pattern, find, FILE_DIRECTORY, f, FILEFINDBUF3.size, count, FIL_STANDARD);
    while (rc === 0) {
        yield { name: f.achName, size: f.cbFile, directory: (f.attrFile & FILE_DIRECTORY) !== 0 };
        count.value = 1;
        rc = DosFindNext(find.value, f, FILEFINDBUF3.size, count);
    }
    DosFindClose(find.value);
    // 18: no more files. 2 and 3: no such file or directory.
    if (rc !== 18) throw new Error(`${pattern}: error ${rc}`);
}

const list = [...files(`${dir}\\*`)].filter(f => f.name !== "." && f.name !== "..");
list.sort((a, b) => b.directory - a.directory || a.name.localeCompare(b.name));
const lines = list.map(f => `${f.directory ? "<DIR>".padStart(12) : f.size.toLocaleString("en").padStart(12)}  ${f.name}`);
const total = list.reduce((sum, f) => sum + f.size, 0);
lines.push(`${list.length} files and directories, ${total.toLocaleString("en")} bytes`);

if (write) {
    const name = `${dir}\\FILES.TXT`, h = ref("ULONG"), action = ref("ULONG"), written = ref("ULONG");
    const rc = DosOpen(name, h, action, 0, FILE_NORMAL, OPEN_ACTION_CREATE_IF_NEW | OPEN_ACTION_REPLACE_IF_EXISTS,
        OPEN_ACCESS_WRITEONLY | OPEN_SHARE_DENYWRITE, null);
    if (rc) throw new Error(`${name}: error ${rc}`);
    const text = encode(lines.join("\r\n") + "\r\n");
    DosWrite(h.value, text, text.length, written);
    DosClose(h.value);
    print(`${name}: ${written.value} bytes`);
} else {
    print(lines.join("\n"));
}
