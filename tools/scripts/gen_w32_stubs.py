#!/usr/bin/env python3
"""Make W32STUB.DLL's table of polite stubs (docs/WIN32.md, "Polite stubs").

For every function of the Windows system DLLs listed below, W32STUB
exports a stub named "DLL.Function" (OLE32.CoInitialize): it pops the
function's arguments as stdcall does (their size is the @N of the
decorated name in MinGW-w64's import library; an undecorated name is
cdecl, nothing to pop), sets the last error to ERROR_CALL_NOT_IMPLEMENTED
and returns the value that means "failed" for the function's return type
(from MinGW-w64's headers; DllRegisterServer, DllUnregisterServer and
DllInstall succeed): E_NOTIMPL for an HRESULT, the error itself for
the registry's LSTATUS and NETAPI32's NET_API_STATUS, MMSYSERR_NOTSUPPORTED for a multimedia result,
SOCKET_ERROR for Winsock, else 0 (FALSE, NULL). The kernel's PE loader
binds an import that a system DLL lacks (or a system DLL rs2 has no DLL
for, mapped to W32STUB) to the stub, so a program that only checks for a
function loads and gets a failure.

Writes userland/w32stub/exports.def and userland/w32stub/src/table.rs.

    python3 -I tools/scripts/gen_w32_stubs.py [MINGW_I686_SYSROOT]

(the sysroot defaults to Homebrew's mingw-w64, the directory holding
lib/ and include/).
"""
import glob
import os
import re
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
sysroot = sys.argv[1] if len(sys.argv) > 1 else (
    sorted(glob.glob("/opt/homebrew/Cellar/mingw-w64/*/toolchain-i686/i686-w64-mingw32"))[-1])

# (Windows DLL, MinGW import library). The DLLs rs2 implements come first
# (IMPLEMENTED): their stubs stand in for the functions rs2's DLLs lack.
DLLS = [
    ("KERNEL32", "kernel32"), ("USER32", "user32"), ("GDI32", "gdi32"),
    ("ADVAPI32", "advapi32"), ("COMDLG32", "comdlg32"), ("MSIMG32", "msimg32"),
    ("OLE32", "ole32"), ("OLEAUT32", "oleaut32"), ("COMCTL32", "comctl32"), ("VERSION", "version"),
    # Not (yet) implemented: every import is a stub (the kernel's
    # WIN32_MODULES maps them to W32STUB), and W32KERN's LoadLibrary and
    # GetModuleHandle give them a handle whose GetProcAddress finds the
    # stubs (Rs2W32StubDll).
    ("OLEDLG", "oledlg"),
    ("SHELL32", "shell32"), ("SHLWAPI", "shlwapi"),
    ("WINMM", "winmm"), ("MSACM32", "msacm32"),
    ("WSOCK32", "wsock32"), ("WS2_32", "ws2_32"), ("MPR", "mpr"),
    ("WINSPOOL", "winspool"), ("IMM32", "imm32"), ("URLMON", "urlmon"),
    ("WININET", "wininet"), ("UXTHEME", "uxtheme"), ("RPCRT4", "rpcrt4"),
    ("NETAPI32", "netapi32"), ("PSAPI", "psapi"), ("USERENV", "userenv"),
    ("CRYPT32", "crypt32"), ("WINTRUST", "wintrust"), ("SECUR32", "secur32"),
    ("SETUPAPI", "setupapi"), ("IPHLPAPI", "iphlpapi"), ("DBGHELP", "dbghelp"),
    ("LZ32", "lz32"), ("MSVFW32", "msvfw32"), ("AVIFIL32", "avifil32"),
    ("HLINK", "hlink"), ("ODBC32", "odbc32"), ("MAPI32", "mapi32"),
    ("OPENGL32", "opengl32"), ("GLU32", "glu32"), ("DDRAW", "ddraw"),
    ("DSOUND", "dsound"), ("DINPUT", "dinput"),
    ("WINHTTP", "winhttp"), ("CLUSAPI", "clusapi"), ("WTSAPI32", "wtsapi32"), ("OLEACC", "oleacc"),
    ("POWRPROF", "powrprof"), ("WLDAP32", "wldap32"), ("CRYPTUI", "cryptui"),
    ("CREDUI", "credui"), ("NTDSAPI", "ntdsapi"), ("ACTIVEDS", "activeds"), ("NEWDEV", "newdev"), ("PDH", "pdh"),
    ("RESUTILS", "resutils"), ("HTTPAPI", "httpapi"), ("LOADPERF", "loadperf"),
    ("OLEPRO32", "olepro32"), ("IMAGEHLP", "imagehlp"),
    # Network DDE (Office 2000's SQLSTR.DLL refuses to load without it).
    ("NDDEAPI", "nddeapi"),
    ("BCRYPT", "bcrypt"), ("DWMAPI", "dwmapi"), ("PROPSYS", "propsys"),
    ("NCRYPT", "ncrypt"), ("WINSCARD", "winscard"), ("DBGENG", "dbgeng"),
    # What programs of today import (Rust's with egui and wgpu: docs/WIN64.md,
    # "ArtCraft"). COMBASE has the Windows Runtime's functions (the loader
    # takes api-ms-win-core-winrt-* for it); WINDOWS is what is left of
    # "windows.data.pdf.dll" as a module name.
    ("UIAUTOMATIONCORE", "uiautomationcore"), ("DXGI", "dxgi"), ("D3D11", "d3d11"),
    ("D2D1", "d2d1"), ("DWRITE", "dwrite"), ("PRNTVPT", "prntvpt"), ("SHCORE", "shcore"),
    ("COMBASE", "runtimeobject"), ("WINDOWS", "windows.data.pdf"),
    # Devices, sound devices and colour profiles.
    ("CFGMGR32", "cfgmgr32"), ("HID", "hid"), ("WINUSB", "winusb"),
    ("MMDEVAPI", "mmdevapi"), ("MSCMS", "mscms"),
    # What else every Windows 10 has, so that programs (Chromium) call it
    # without asking: media, events, DNS.
    ("DNSAPI", "dnsapi"), ("MF", "mf"), ("MFPLAT", "mfplat"), ("MFREADWRITE", "mfreadwrite"),
    ("NDFAPI", "ndfapi"), ("TBS", "tbs"), ("WEVTAPI", "wevtapi"), ("DHCPCSVC", "dhcpcsvc"),
    ("BTHPROPS", "bthprops"), ("ESENT", "esent"),
]

# Functions MinGW has no import library for: {DLL: {name: (argument bytes,
# value)}}. (IEFRAME's are W32IE's own now.)
EXTRA = {}

IMPLEMENTED = {"KERNEL32", "USER32", "GDI32", "ADVAPI32", "COMDLG32", "MSIMG32", "OLE32", "OLEAUT32", "COMCTL32", "VERSION"}

# Failure values.
E_NOTIMPL = 0x80004001
ERROR_CALL_NOT_IMPLEMENTED = 120
MMSYSERR_NOTSUPPORTED = 8
SOCKET_ERROR = 0xFFFFFFFF
WSASYSNOTREADY = 10091
ERROR_NO_NETWORK = 1222


def exports(lib):
    """{name: argument bytes or None (cdecl)} of an import library."""
    out = subprocess.run(["i686-w64-mingw32-nm", os.path.join(sysroot, "lib", f"lib{lib}.a")],
                         capture_output=True, text=True).stdout
    names = {}
    for line in out.splitlines():
        parts = line.split()
        if len(parts) != 3 or parts[1] != "T":
            continue
        sym = parts[2]
        if not sym.startswith("_"):
            continue
        sym = sym[1:]
        m = re.fullmatch(r"(\w+)@(\d+)", sym)
        if m:
            # (Data, such as RPCRT4's NdrTypeFlags, has its size as @N.)
            if int(m.group(2)) <= 252:
                names[m.group(1)] = int(m.group(2))
        elif re.fullmatch(r"\w+", sym) and sym not in names:
            names[sym] = None
    return names


def header_types(wanted):
    """{function name: return type word} of the `wanted` functions, from
    the headers' declarations."""
    hmacros = {"HRESULT", "STDAPI", "STDMETHODIMP"}
    text_all = []
    defines = {}
    for f in glob.glob(os.path.join(sysroot, "include", "**", "*.h"), recursive=True):
        try:
            t = open(f, encoding="latin-1").read()
        except OSError:
            continue
        for m in re.finditer(r"#define[ \t]+(\w+)[ \t]+([^\n]*)", t):
            defines.setdefault(m.group(1), set()).update(re.findall(r"\w+", m.group(2)))
        t = re.sub(r"/\*.*?\*/", " ", t, flags=re.S)
        t = re.sub(r"//[^\n]*", " ", t)
        t = re.sub(r"^\s*#[^\n]*", ";", t, flags=re.M)
        text_all.append(t)
    # Macros that are HRESULT, directly or through others (SHSTDAPI STDAPI).
    grew = True
    while grew:
        grew = False
        for k, ws in defines.items():
            if k not in hmacros and ws & hmacros:
                hmacros.add(k)
                grew = True
    # A declaration: the words since the last ';', '{' or '}' before a
    # wanted name and its '('.
    types = {}
    call = re.compile(r"\b(\w+)\s*\(")
    for t in text_all:
        for m in call.finditer(t):
            name = m.group(1)
            if name not in wanted or name in types:
                continue
            start = max(t.rfind(c, max(0, m.start() - 400), m.start()) for c in ";{}") + 1
            prefix = t[start:m.start()]
            # Not a declaration: a call in an argument or an initialiser.
            if "=" in prefix or prefix.count("(") != prefix.count(")"):
                continue
            words = re.findall(r"\w+", prefix)
            api = re.search(r"\w+API_\(\s*([\w ]+?)\s*\*?\s*\)", prefix)
            if api:
                types[name] = api.group(1).split()[-1]
            elif any(w in hmacros for w in words):
                types[name] = "HRESULT"
            elif words:
                for w in ("CONFIGRET", "DNS_STATUS", "JET_ERR", "SECURITY_STATUS", "NTSTATUS", "LSTATUS", "NET_API_STATUS", "MMRESULT", "MCIERROR", "SOCKET", "BOOL", "LONG", "int", "DWORD"):
                    if w in words:
                        types[name] = w
                        break
    return types


def fail_value(dll, name, ty):
    # Registering a system DLL is done (S_OK): its classes are rs2's own,
    # registered already, and setups register the system DLLs they copy
    # (IE 5's IERNONCE stops at each failure with a message box).
    if name in ("DllRegisterServer", "DllUnregisterServer", "DllInstall"):
        return 0
    # No program is a packaged one: APPMODEL_ERROR_NO_PACKAGE (0 says it is).
    if re.fullmatch(r"GetCurrent(Package\w+|ApplicationUserModelId)", name):
        return 15700
    # REGDB_E_CLASSNOTREG, as Windows before 8 has none of the classes.
    if name in ("RoGetActivationFactory", "RoActivateInstance"):
        return 0x80040154
    if ty == "HRESULT":
        return E_NOTIMPL
    if ty == "NTSTATUS" and dll in ("POWRPROF", "HID"):
        return 0xC0000002  # STATUS_NOT_IMPLEMENTED
    if ty == "SECURITY_STATUS" and dll == "NCRYPT":
        return 0x80090029  # NTE_NOT_SUPPORTED
    if ty == "CONFIGRET":
        return 0x20  # CR_CALL_NOT_IMPLEMENTED
    if dll == "PDH":
        return 0xC0000BB8  # PDH_CSTATUS_NO_OBJECT: no counters
    if ty == "LSTATUS" or (dll == "ADVAPI32" and name.startswith("Reg") and ty == "LONG"):
        return ERROR_CALL_NOT_IMPLEMENTED
    if ty in ("MMRESULT", "MCIERROR"):
        return MMSYSERR_NOTSUPPORTED
    # NETAPI32's NET_API_STATUS: 0 is NERR_Success (Machine Debug
    # Manager's MDM.EXE reads what NetWkstaUserGetInfo returned).
    if ty == "NET_API_STATUS":
        return ERROR_CALL_NOT_IMPLEMENTED
    # Their 0 is success too: CR_FAILURE, JET_errInternalError.
    if ty == "CONFIGRET":
        return 0x13
    if ty == "JET_ERR" or dll == "ESENT":
        return 0xFFFFFF8E
    if ty == "DNS_STATUS" or (dll in ("DNSAPI", "DHCPCSVC", "BTHPROPS") and ty in ("DWORD", "LONG")):
        return ERROR_CALL_NOT_IMPLEMENTED
    if dll in ("WSOCK32", "WS2_32"):
        if name == "WSAStartup":
            return WSASYSNOTREADY
        if ty in ("int", "SOCKET"):
            return SOCKET_ERROR
    if dll == "MPR" and name.startswith("WNet") and ty == "DWORD":
        return ERROR_NO_NETWORK
    return 0


def main():
    found = [(dll, exports(lib) if lib else {n: a for n, (a, _) in EXTRA[dll].items()}) for dll, lib in DLLS]
    types = header_types({n for _, names in found for n in names})
    entries = []
    for dll, names in found:
        for name, args in sorted(names.items()):
            value = EXTRA[dll][name][1] if dll in EXTRA else fail_value(dll, name, types.get(name))
            entries.append((dll, name, args or 0, value))
    stub = os.path.join(ROOT, "userland", "w32stub")
    with open(os.path.join(stub, "exports.def"), "w") as f:
        f.write("; Generated by tools/scripts/gen_w32_stubs.py\n")
        f.write("Rs2W32StubDll\nRs2W32StubDllName\n")
        for i, (dll, name, _, _) in enumerate(entries):
            f.write(f"{dll}.{name}=__s{i} @{i + 3}\n")
    rets = sorted({r for *_, r in entries})
    with open(os.path.join(stub, "src", "table.rs"), "w") as f:
        f.write("//! Generated by tools/scripts/gen_w32_stubs.py: the stubs, their names,\n")
        f.write("//! argument sizes and failure values.\n\n")
        f.write(f"pub const COUNT: usize = {len(entries)};\n\n")
        f.write("/// The system DLLs rs2 has no DLL of its own for (only these stubs).\n")
        f.write("pub static STUB_DLLS: &[&str] = &[%s];\n\n" % ", ".join(f'"{d}"' for d, _ in DLLS if d not in IMPLEMENTED))
        f.write("/// The failure values the stubs return (indexed by RET).\n")
        f.write("pub static VALUES: [u32; %d] = [%s];\n\n" % (len(rets), ", ".join(f"0x{r:x}" for r in rets)))
        f.write("/// Per stub: its argument bytes / 4.\n")
        f.write("pub static ARGS: [u8; COUNT] = [\n")
        for i in range(0, len(entries), 32):
            f.write("    " + ", ".join(str(a // 4) for _, _, a, _ in entries[i:i + 32]) + ",\n")
        f.write("];\n\n/// Per stub: the index in VALUES of what it returns.\npub static RET: [u8; COUNT] = [\n")
        for i in range(0, len(entries), 32):
            f.write("    " + ", ".join(str(rets.index(r)) for *_, r in entries[i:i + 32]) + ",\n")
        f.write("];\n\n/// \"DLL.Name\" of each stub, NUL-separated.\n")
        f.write("pub static NAMES: &str = concat!(\n")
        for dll, name, _, _ in entries:
            f.write(f"    \"{dll}.{name}\\0\",\n")
        f.write(");\n\n")
        f.write("// The entry points: each loads its number and goes to the common stub.\n")
        f.write("core::arch::global_asm!(\n    \".section .text.stubs,\\\"ax\\\"\",\n")
        for i in range(len(entries)):
            f.write(f"    \".globl __s{i}\", \"__s{i}: mov eax, {i}\", \"jmp {{c}}\",\n")
        f.write("    c = sym crate::common,\n);\n")
    print(f"{len(entries)} stubs, {len(types)} header types")


main()
