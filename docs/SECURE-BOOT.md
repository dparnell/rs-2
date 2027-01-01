# Starting rs2 with Secure Boot on

Status: works in QEMU with Microsoft's keys (2027-01-01), for the live ISO on
a USB stick, and on an ASUS Zenbook UX8402VU, where the loader and the kernel
start (what comes after: [NVIDIA.md](NVIDIA.md#directly-on-a-pc)). An *installed* rs2 still needs Secure Boot
off: the installer and the updater do not know about any of this.

Secure Boot lets a PC start only what was signed with a key it knows, and
those are Microsoft's. So the stick starts in steps, each checking the next:

| Step | File on the stick | Signed by |
|---|---|---|
| Ubuntu's shim | `\EFI\BOOT\BOOTX64.EFI` | Microsoft (UEFI CA 2011) |
| rs2's loader (`boot/`) | `\EFI\BOOT\GRUBX64.EFI`, the name shim looks for | your own key, which each PC is told once to trust |
| kernel, command line, modules, `C.IMG` | as on any live ISO | a list of their SHA-256 sums, `\RS2\SECURE.LST`, signed with the key of the kernel modules |

Going through a running Linux instead (`kexec`) was looked at and dropped:
with Secure Boot on Linux only takes a signed kernel there too, and the
firmware's services, which the loader needs, are gone by then.

## Making the stick

Shim and its key manager come from Ubuntu's desktop ISO (26.04.1 was used):

```
mkdir -p work/secureboot
tar -xf ubuntu-26.04.1-desktop-amd64.iso -C work/secureboot --strip-components 2 EFI/boot/bootx64.efi EFI/boot/mmx64.efi
cargo xtask iso --dist --release --secure-boot work/secureboot -o work/rs2-secure.iso
```

The first time this makes the key, in `~/.config/rs2/secure-boot`
(`RS2_SECUREBOOT_KEYS` names another directory): `rs2-secure-boot.key` is the
secret, `rs2-secure-boot.cer` the certificate. **Whoever has the secret, or
`work/keys/module-signing.key`, can make something that starts on the PCs that
trust it.** Neither belongs in the repository. A new key has to be enrolled on
each PC again.

The same stick starts with Secure Boot off as well, and then checks nothing.

## On the PC

1. Have the BitLocker recovery key at hand if Windows is on it: a changed
   Secure Boot setting can make Windows ask for it.
2. The firmware has to accept Microsoft's key for others' programs. On a
   Surface that is "Microsoft & 3rd party CA" under Secure Boot; other PCs
   may have a like setting. A PC that only knows Microsoft's 2023 keys does not start
   this shim.
3. Start from the stick. The first time shim says *Verification failed:
   Security Violation*. That is as it should be: press Enter.
4. Press any key within ten seconds at *Press any key to perform MOK management*.
5. *Enroll key from disk*, then *RS2BOOT*, then *rs2key.cer*.
6. *Continue*, *Yes*, *Reboot*. (*View key 0* shows the certificate, "rs2
   Secure Boot (own key)".)

From then on the stick starts by itself, also with later ISOs signed with the
same key. To take the key back, use `mokutil --delete` on a Linux on that PC, or
reset the firmware's variables.

## What the loader checks

`boot/src/secure.rs`. If the firmware says that Secure Boot is on:

- `SECURE.LST` has to be there, with a good signature by the key built into
  the loader (`RS2_MODULE_KEY`, as in the kernel).
- Each file is hashed in memory after it was read, before it is used. One that
  is not on the list, one that differs, or one of the list that is missing stops the
  start, with the file's name on the screen.
- Nothing can be edited on the stick, `\RS2\CMDLINE` included. T and R at
  the start still work. `BOOT.LOG` and the like may be written: nobody
  loads them.

Shim halts a PC whose loader leaves the firmware without having asked shim
to check anything. The loader therefore asks it about its own file.

What it is not: once rs2 runs, it runs unsigned programs as ever. And an older
stick signed with the same key still starts.

## Tested

In QEMU (OVMF from Ubuntu's `ovmf`, `OVMF_CODE_4M.secboot.fd` and
`OVMF_VARS_4M.ms.fd`, q35 with `smm=on`), the ISO as a USB disk:

- Without the key shim refuses the loader; after enrolling it as above the
  desktop comes up, 24 files checked.
- With the key enrolled, one byte changed in the loader, the kernel, `C.IMG`,
  `CMDLINE`, a driver or the list, `CMDLINE` missing, or a driver under another
  name: each is refused.
- On firmware without Secure Boot the same ISO starts as before.
