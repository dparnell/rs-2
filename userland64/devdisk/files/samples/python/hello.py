# python hello.py a b
import os2
import platform
import subprocess
import sys

print(f"Hello from Python {platform.python_version()} on OS/2: {sum(range(101))} ({len(sys.argv) - 1} arguments)")

# What a command prints, and OS/2's functions (module os2).
print("ver says:", subprocess.check_output("ver", shell=True, text=True).strip())
info = (os2.ULONG * 3)()
os2.DOSCALLS.DosQuerySysInfo(os2.QSV_VERSION_MAJOR, os2.QSV_VERSION_MAJOR + 1, info, 8)
drive = os2.ULONG()
os2.DOSCALLS.DosQuerySysInfo(os2.QSV_BOOT_DRIVE, os2.QSV_BOOT_DRIVE, drive, 4)
print(f"OS/2 {info[0]}.{info[1]}, boot drive {chr(64 + drive.value)}")
