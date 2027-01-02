#!/bin/sh
# Build the Win32 test programs with Open Watcom v2 (wcl386 -bt=nt).
# WATCOM defaults to ~/opt/watcom (the GitHub snapshot); the programs go
# to bin/, which xtask puts on the image as C:\RS2\*.EXE when it exists
# (docs/WIN32.md).
set -e
dir=$(cd "$(dirname "$0")" && pwd)
: "${WATCOM:=$HOME/opt/watcom}"
[ -d "$WATCOM" ] || { echo "win32test: Open Watcom not found (set WATCOM)"; exit 0; }
case "$(uname -s)-$(uname -m)" in
Darwin-arm64) host=armo64 ;;
Darwin-*) host=bino64 ;;
Linux-aarch64) host=arml64 ;;
*) host=binl64 ;;
esac
export WATCOM PATH="$WATCOM/$host:$PATH" INCLUDE="$WATCOM/h:$WATCOM/h/nt"
mkdir -p "$dir/bin" "$dir/obj"
cd "$dir/obj"
# W32DLL.DLL first: W32TEST imports it (its import library from the DLL).
wcl386 -q -bt=nt -bd -l=nt_dll -fe=W32DLL.DLL "$dir/w32dll.c"
wlib -q -n w32dll.lib +W32DLL.DLL
mv W32DLL.DLL "$dir/bin/"
for src in "$dir"/*.c; do
    case "$(basename "$src")" in pty32.c | ntf32.c | mtest.c | gui32.c | adv32.c | regimp.c | regq.c | regbench.c | regsvr32.c | rundll32.c | control.c | tip32.c | frame32.c | gl32.c | msiexec.c | msi32.c | gdithr32.c | caps32.c | shlw32.c | lib32.c | fdlg32.c | kern32.c | rust32.c | bigexe.c | mklnk.c | showwin.c | clip32.c | var32.c | gdip64.c | odbc32.c | odbcad32.c | odbcdrv.c | pool32.c | sig32.c | wasapi32.c | schan32.c | ie32.c | cap32.c | mm32.c | hello64s.c | avx.c | dbg64.c | keylog32.c | tlsdll.c) continue ;; esac
    name=$(basename "$src" .c | tr a-z A-Z)
    imp=
    sys=nt
    case "$name" in
    W32DLL) continue ;;
    W32TEST) imp=w32dll.lib ;;
    # The DDE pair: DDESRV32 a GUI program (WinMain), DDECLI32 a console
    # one with a window; DDECLI32 starts DDESRV32 (docs/WIN32.md).
    DDESRV32) sys=nt_win ;;
    esac
    wcl386 -q -bt=nt -l=$sys -fe="$name.EXE" "$src" $imp
    mv "$name.EXE" "$dir/bin/"
done

# The MinGW-w64 programs (i686-w64-mingw32-gcc): their C runtime is
# W32CRT, as MSVCRT.DLL (MTESTM) and as the UCRT's DLLs (MTEST, MCPP).
if command -v i686-w64-mingw32-gcc >/dev/null 2>&1; then
    i686-w64-mingw32-gcc -O1 -static -o "$dir/bin/MTEST.EXE" "$dir/mtest.c"
    i686-w64-mingw32-gcc -O1 -static -nodefaultlibs -o "$dir/bin/MTESTM.EXE" "$dir/mtest.c" \
        -lmingw32 -lgcc -lgcc_eh -lmingwex -lmsvcrt-os -lkernel32 -luser32 -ladvapi32 \
        -lmingw32 -lgcc -lmingwex -lmsvcrt-os -lkernel32
    i686-w64-mingw32-g++ -O1 -static -o "$dir/bin/MCPP.EXE" "$dir/mcpp.cpp"
    # GUI32: a GUI program (USER32, GDI32) with resources.
    (cd "$dir" && i686-w64-mingw32-windres gui32.rc -o obj/gui32res.o)
    i686-w64-mingw32-gcc -O1 -mwindows -o "$dir/bin/GUI32.EXE" "$dir/gui32.c" "$dir/obj/gui32res.o" -lcomdlg32 -lwinspool -lcomctl32
    # MM32: WINMM (tools/scripts/mmcheck.py checks what it plays).
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/MM32.EXE" "$dir/mm32.c" -lwinmm -lgdi32
    # ADV32: ADVAPI32, OLE32 and OLEAUT32, the polite stubs (VERSION,
    # WS2_32), some of COMCTL32's controls and the rich edit control.
    # Its type libraries (com/adv32com.idl: MSFT, and SLTG for resource
    # 2) by widl; stdole2.tlb only for widl's importlib.
    (cd "$dir/com" && i686-w64-mingw32-widl -I. -t -o "$dir/obj/stdole2.tlb" stdole2.idl \
        && i686-w64-mingw32-widl -I. -L"$dir/obj" -t -o "$dir/obj/adv32com.tlb" adv32com.idl \
        && i686-w64-mingw32-widl -I. -DOLDTLB --oldtlb -t -o "$dir/obj/adv32old.tlb" adv32com.idl)
    (cd "$dir/obj" && printf '1 TYPELIB "adv32com.tlb"\n2 TYPELIB "adv32old.tlb"\n' > adv32com.rc \
        && i686-w64-mingw32-windres adv32com.rc -o adv32res.o)
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/ADV32.EXE" "$dir/adv32.c" "$dir/obj/adv32res.o" -ladvapi32 -lole32 -loleaut32 -luuid -lversion -lws2_32 -lcomctl32 -lshell32 -lgdi32 -lurlmon -lrpcrt4
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/CLIP32.EXE" "$dir/clip32.c" -lole32 -luuid -lshlwapi -lgdi32
    i686-w64-mingw32-gcc -O1 -msse2 -static -o "$dir/bin/AVX32.EXE" "$dir/avx.c"
    i686-w64-mingw32-gcc -O1 -msse2 -static -o "$dir/bin/DBG32.EXE" "$dir/dbg64.c"
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/VAR32.EXE" "$dir/var32.c" -lole32 -loleaut32 -luuid
    # GDIP32: GDIPLUS and WINDOWSCODECS (W32GDIP, W32WIC).
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/GDIP32.EXE" "$dir/gdip64.c" -lgdiplus -lwindowscodecs -lole32 -luuid -lgdi32
    # TIP32: tooltips to look at (a button, a rectangle, a toolbar's).
    i686-w64-mingw32-gcc -O1 -mwindows -o "$dir/bin/TIP32.EXE" "$dir/tip32.c" -lcomctl32
    # FRAME32: windows that draw their own title bar.
    i686-w64-mingw32-gcc -O1 -mwindows -o "$dir/bin/FRAME32.EXE" "$dir/frame32.c"
    # GL32: OPENGL32, GLU32 and GDI32's pixel formats (W32GL, OGL64).
    i686-w64-mingw32-gcc -O1 -mwindows -o "$dir/bin/GL32.EXE" "$dir/gl32.c" -lopengl32 -lglu32 -lwinspool
    # KEYLOG32: logs the keyboard messages it gets (lost keys, shortcuts).
    i686-w64-mingw32-gcc -O1 -mwindows -o "$dir/bin/KEYLOG32.EXE" "$dir/keylog32.c"
    # REGIMP: merges a .reg file (regedit /s).
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/REGIMP.EXE" "$dir/regimp.c" -ladvapi32
    # REGQ: prints a registry key ("reg query KEY /s").
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/REGQ.EXE" "$dir/regq.c" -ladvapi32
    # REGBENCH: the registry under an installer's load, and shared by
    # processes writing at once.
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/REGBENCH.EXE" "$dir/regbench.c" -ladvapi32
    # REGSVR32: calls a COM server's DllRegisterServer.
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/REGSVR32.EXE" "$dir/regsvr32.c" -lole32
    # RUNDLL32 (a DLL's entry point) and CONTROL (a .cpl's applet).
    i686-w64-mingw32-gcc -O1 -mwindows -o "$dir/bin/RUNDLL32.EXE" "$dir/rundll32.c"
    i686-w64-mingw32-gcc -O1 -mwindows -o "$dir/bin/CONTROL.EXE" "$dir/control.c"
    # MSIEXEC (Windows Installer's command line) and MSI32 (MSI.DLL's tests).
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/MSIEXEC.EXE" "$dir/msiexec.c" -lmsi
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/MSI32.EXE" "$dir/msi32.c" -lmsi
    # GDITHR32: GDI on a window from its own thread and another (Java2D).
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/GDITHR32.EXE" "$dir/gdithr32.c" -lgdi32
    # CAPS32: the display's DCs, caps and pixel format (as Java's AWT asks).
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/CAPS32.EXE" "$dir/caps32.c" -lgdi32
    # SHLW32: SHLWAPI's path and string calls (W32SHLW).
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/SHLW32.EXE" "$dir/shlw32.c" -lshlwapi
    # LIB32: Winsock, SHELL32, SHLWAPI and COMCTL32 where Win64 differs.
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/FDLG32.EXE" "$dir/fdlg32.c" -lole32 -lshell32 -luuid
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/LIB32.EXE" "$dir/lib32.c" -lws2_32 -liphlpapi -lcomctl32 -lshell32 -lshlwapi -lole32 -luuid -lmswsock -luserenv
    # KERN32: the Vista and later calls, overlapped pipes, inherited handles.
    i686-w64-mingw32-gcc -O1 -shared -o "$dir/bin/TLS32.DLL" "$dir/tlsdll.c"
    # BIG32: a program with sections of more than 4 MB.
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/BIG32.EXE" "$dir/bigexe.c"
    i686-w64-mingw32-gcc -O1 -s -o "$dir/bin/KERN32.EXE" "$dir/kern32.c" -lws2_32 -ladvapi32 -lcrypt32 -lcomctl32 -luser32 -lgdi32
    # PTY32: pseudo consoles, as a terminal program uses them.
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/PTY32.EXE" "$dir/pty32.c"
    # NTF32: NTDLL's calls for Zig programs, C99's float functions.
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/NTF32.EXE" "$dir/ntf32.c"
    # RUST32: what Rust's window programs ask for (DWRITE, internal paints).
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/RUST32.EXE" "$dir/rust32.c" -ldwrite -lcrypt32 -lws2_32 -luuid -lgdi32
    # POOL32: the thread pool, completion ports, fibers, thread contexts.
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/POOL32.EXE" "$dir/pool32.c"
    # SIG32: CRYPT32 and WINTRUST; with files, their signatures.
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/WASAPI32.EXE" "$dir/wasapi32.c" -lole32
    # SCHAN32: SChannel; it speaks with tlsserver.py on the host.
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/SCHAN32.EXE" "$dir/schan32.c" -lsecur32 -lcrypt32 -lws2_32
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/SIG32.EXE" "$dir/sig32.c" -lcrypt32 -lwintrust
    # MKLNK: makes a .lnk through ShellLink (the desktop's shortcuts).
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/MKLNK.EXE" "$dir/mklnk.c" -lole32 -luuid
    # IE32: a container of the WebBrowser control (W32IE), and its test.
    (cd "$dir" && i686-w64-mingw32-windres ie32.rc -o obj/ie32res.o)
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/IE32.EXE" "$dir/ie32.c" "$dir/obj/ie32res.o" -lole32 -loleaut32 -luuid
    # CAP32: webcams, AVICAP32 and DirectShow (W32CAP).
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/CAP32.EXE" "$dir/cap32.c" -lavicap32 -lole32 -loleaut32 -lstrmiids -luuid -lgdi32
    # SHOWWIN: a window shown as started (a shortcut's "Run" setting).
    i686-w64-mingw32-gcc -O1 -mwindows -o "$dir/bin/SHOWWIN.EXE" "$dir/showwin.c"
    # ODBC32 (the driver manager's tests), its drivers: ODBC 3 with UTF-16
    # strings, ODBC 3 with ANSI ones, ODBC 2; and ODBCAD32.
    for d in "3 -DWIDE" "A" "2 -DV2"; do
        set -- $d
        i686-w64-mingw32-gcc -O1 -shared -Wl,--kill-at -o "$dir/bin/ODBCDRV$1.DLL" $2 "$dir/odbcdrv.c" -lodbccp32
    done
    i686-w64-mingw32-gcc -O1 -o "$dir/bin/ODBC32.EXE" "$dir/odbc32.c" -lodbc32 -lodbccp32
    i686-w64-mingw32-gcc -O1 -mwindows -o "$dir/bin/ODBCAD32.EXE" "$dir/odbcad32.c" -lodbccp32
else
    echo "win32test: MinGW-w64 (i686-w64-mingw32-gcc) not found: no MinGW programs"
fi

# HELLO64W: a 64-bit program (docs/WIN64.md); its __try functions need clang.
if command -v x86_64-w64-mingw32-g++ >/dev/null 2>&1 && command -v clang >/dev/null 2>&1; then
    clang --target=x86_64-w64-windows-gnu -O1 -ffreestanding -fms-extensions -c "$dir/hello64s.c" -o "$dir/obj/hello64s.o"
    x86_64-w64-mingw32-g++ -O1 -static -s -o "$dir/bin/HELLO64W.EXE" "$dir/hello64w.cpp" "$dir/obj/hello64s.o"
else
    echo "win32test: x86_64-w64-mingw32-g++ or clang not found: no HELLO64W"
fi

# The x64 builds of W32TEST, MTEST, MTESTM, MCPP, SHLW32, LIB32 and
# GUI32: W32TST64, MTEST64, MTESTM64, MCPP64, SHLW64, LIB64, GUI64;
# ADV64, CLIP64, VAR64 and HLINK64: ADV32, CLIP32, VAR32 and HLINK32.
# ADV64, CLIP64, VAR64 and MM64: ADV32, CLIP32, VAR32 and MM32.
# ADV64, CLIP64 and VAR64: ADV32, CLIP32 and VAR32; ODBC64, its drivers
# ODBDR64*.DLL and ODBCAD64: ODBC32, ODBCDRV*.DLL and ODBCAD32; IE64: IE32;
# CAP64: CAP32.
if command -v x86_64-w64-mingw32-g++ >/dev/null 2>&1; then
    x86_64-w64-mingw32-gcc -O1 -shared -o "$dir/bin/W32DLL64.DLL" "$dir/w32dll.c" -Wl,--out-implib,"$dir/obj/w32dll64.a"
    # (W32TEST has __try, which GCC does not know.)
    if command -v clang >/dev/null 2>&1; then
        inc=$(echo '#include <windows.h>' | x86_64-w64-mingw32-gcc -M -xc - | tr ' ' '\n' | grep '/windows\.h$')
        clang --target=x86_64-w64-windows-gnu -O1 -fms-extensions -Wno-everything -isystem "$(dirname "$inc")" -c "$dir/w32test.c" -o "$dir/obj/w32tst64.o"
        x86_64-w64-mingw32-gcc -static -o "$dir/bin/W32TST64.EXE" "$dir/obj/w32tst64.o" "$dir/obj/w32dll64.a"
    fi
    x86_64-w64-mingw32-gcc -O1 -static -o "$dir/bin/MTEST64.EXE" "$dir/mtest.c"
    x86_64-w64-mingw32-gcc -O1 -static -nodefaultlibs -o "$dir/bin/MTESTM64.EXE" "$dir/mtest.c" \
        -lmingw32 -lgcc -lgcc_eh -lmingwex -lmsvcrt-os -lkernel32 -luser32 -ladvapi32 \
        -lmingw32 -lgcc -lmingwex -lmsvcrt-os -lkernel32
    x86_64-w64-mingw32-g++ -O1 -static -o "$dir/bin/MCPP64.EXE" "$dir/mcpp.cpp"
    x86_64-w64-mingw32-gcc -O1 -o "$dir/bin/SHLW64.EXE" "$dir/shlw32.c" -lshlwapi
    x86_64-w64-mingw32-gcc -O1 -o "$dir/bin/FDLG64.EXE" "$dir/fdlg32.c" -lole32 -lshell32 -luuid
    x86_64-w64-mingw32-gcc -O1 -o "$dir/bin/LIB64.EXE" "$dir/lib32.c" -lws2_32 -liphlpapi -lcomctl32 -lshell32 -lshlwapi -lole32 -luuid -lmswsock -luserenv
    x86_64-w64-mingw32-gcc -O1 -shared -o "$dir/bin/TLS64.DLL" "$dir/tlsdll.c"
    x86_64-w64-mingw32-gcc -O1 -o "$dir/bin/BIG64.EXE" "$dir/bigexe.c"
    x86_64-w64-mingw32-gcc -O1 -o "$dir/bin/PTY64.EXE" "$dir/pty32.c"
    x86_64-w64-mingw32-gcc -O1 -o "$dir/bin/NTF64.EXE" "$dir/ntf32.c"
    x86_64-w64-mingw32-gcc -O1 -o "$dir/bin/KERN64.EXE" "$dir/kern32.c" -lws2_32 -ladvapi32 -lcrypt32 -lcomctl32 -luser32 -lgdi32
    x86_64-w64-mingw32-gcc -O1 -o "$dir/bin/RUST64.EXE" "$dir/rust32.c" -ldwrite -lcrypt32 -lws2_32 -luuid -lgdi32
    # ADV64: ADV32. Its type library is a win64 one;
    # the SLTG one is ADV32's (widl writes them for 32 bits only).
    (cd "$dir/com" && mkdir -p "$dir/obj/x64" && i686-w64-mingw32-widl -I. --win64 -t -o "$dir/obj/x64/stdole2.tlb" stdole2.idl \
        && i686-w64-mingw32-widl -I. -L"$dir/obj/x64" --win64 -t -o "$dir/obj/x64/adv32com.tlb" adv32com.idl)
    (cd "$dir/obj/x64" && printf '1 TYPELIB "adv32com.tlb"\n2 TYPELIB "../adv32old.tlb"\n' > adv32com.rc \
        && x86_64-w64-mingw32-windres adv32com.rc -o adv32res.o)
    x86_64-w64-mingw32-gcc -O1 -o "$dir/bin/ADV64.EXE" "$dir/adv32.c" "$dir/obj/x64/adv32res.o" -ladvapi32 -lole32 -loleaut32 -luuid -lversion -lws2_32 -lcomctl32 -lshell32 -lgdi32 -lurlmon -lrpcrt4
    x86_64-w64-mingw32-gcc -O1 -o "$dir/bin/CLIP64.EXE" "$dir/clip32.c" -lole32 -luuid -lshlwapi -lgdi32
    x86_64-w64-mingw32-gcc -O1 -static -o "$dir/bin/AVX64.EXE" "$dir/avx.c"
    x86_64-w64-mingw32-gcc -O1 -static -o "$dir/bin/DBG64.EXE" "$dir/dbg64.c"
    x86_64-w64-mingw32-gcc -O1 -mwindows -o "$dir/bin/GL64.EXE" "$dir/gl32.c" -lopengl32 -lglu32 -lwinspool
    x86_64-w64-mingw32-gcc -O1 -o "$dir/bin/VAR64.EXE" "$dir/var32.c" -lole32 -loleaut32 -luuid
    # HLINK64: HLINK32 for x64.
    x86_64-w64-mingw32-gcc -O1 -o "$dir/bin/HLINK64.EXE" "$dir/hlink32.c" -lole32 -luuid
    # GDIP64: GDIP32 for x64.
    x86_64-w64-mingw32-gcc -O1 -o "$dir/bin/GDIP64.EXE" "$dir/gdip64.c" -lgdiplus -lwindowscodecs -lole32 -luuid -lgdi32
    # SIG64: SIG32 (CRYPT32, WINTRUST).
    x86_64-w64-mingw32-gcc -O1 -o "$dir/bin/WASAPI64.EXE" "$dir/wasapi32.c" -lole32
    x86_64-w64-mingw32-gcc -O1 -o "$dir/bin/SCHAN64.EXE" "$dir/schan32.c" -lsecur32 -lcrypt32 -lws2_32
    x86_64-w64-mingw32-gcc -O1 -o "$dir/bin/SIG64.EXE" "$dir/sig32.c" -lcrypt32 -lwintrust
    # MSI64: MSI32; MSIEX64: MSIEXEC for x64 packages.
    x86_64-w64-mingw32-gcc -O1 -o "$dir/bin/MSI64.EXE" "$dir/msi32.c" -lmsi
    x86_64-w64-mingw32-gcc -O1 -o "$dir/bin/MSIEX64.EXE" "$dir/msiexec.c" -lmsi
    x86_64-w64-mingw32-gcc -O1 -o "$dir/bin/MM64.EXE" "$dir/mm32.c" -lwinmm -lgdi32
    x86_64-w64-mingw32-gcc -O1 -mwindows -o "$dir/bin/FRAME64.EXE" "$dir/frame32.c"
    # GUI64: GUI32 for x64.
    (cd "$dir" && x86_64-w64-mingw32-windres gui32.rc -o obj/gui64res.o)
    x86_64-w64-mingw32-gcc -O1 -mwindows -o "$dir/bin/GUI64.EXE" "$dir/gui32.c" "$dir/obj/gui64res.o" -lcomdlg32 -lwinspool -lcomctl32
    for d in "3 -DWIDE" "A" "2 -DV2"; do
        set -- $d
        x86_64-w64-mingw32-gcc -O1 -shared -o "$dir/bin/ODBDR64$1.DLL" $2 "$dir/odbcdrv.c" -lodbccp32
    done
    x86_64-w64-mingw32-gcc -O1 -o "$dir/bin/ODBC64.EXE" "$dir/odbc32.c" -lodbc32 -lodbccp32
    x86_64-w64-mingw32-gcc -O1 -mwindows -o "$dir/bin/ODBCAD64.EXE" "$dir/odbcad32.c" -lodbccp32
    (cd "$dir" && x86_64-w64-mingw32-windres ie32.rc -o obj/ie64res.o)
    x86_64-w64-mingw32-gcc -O1 -o "$dir/bin/IE64.EXE" "$dir/ie32.c" "$dir/obj/ie64res.o" -lole32 -loleaut32 -luuid
    # CAP64: CAP32 for x64.
    x86_64-w64-mingw32-gcc -O1 -o "$dir/bin/CAP64.EXE" "$dir/cap32.c" -lavicap32 -lole32 -loleaut32 -lstrmiids -luuid -lgdi32
fi

# MSCXX64: Visual C++'s exceptions for x64 (clang's MSVC target).
lld=$(ls "$(rustc --print sysroot 2>/dev/null)"/lib/rustlib/*/bin/rust-lld 2>/dev/null | head -1)
if [ -n "$lld" ] && command -v clang >/dev/null 2>&1 && command -v x86_64-w64-mingw32-gcc >/dev/null 2>&1; then
    clang --target=x86_64-pc-windows-msvc -O1 -std=c++17 -fexceptions -fcxx-exceptions -fms-extensions -mno-stack-arg-probe -c "$dir/mscxx64.cpp" -o "$dir/obj/mscxx64.obj"
    lib() { x86_64-w64-mingw32-gcc -print-file-name="$1"; }
    "$lld" -flavor link /nologo /entry:start /subsystem:console /dynamicbase /out:"$dir/bin/MSCXX64.EXE" "$dir/obj/mscxx64.obj" "$(lib libmsvcrt-os.a)" "$(lib libkernel32.a)"
fi
