# Updating an installed rs2 from within

**Update rs2** in System Setup, or `RS2UPD` at a command prompt, updates a
running installation to the latest release: it downloads the release's live ISO,
checks it, and has it applied at the next start. Starting from the ISO is not
needed.

![The Update rs2 window during a download](images/rs2-update.png)

The window looks for a newer release when it is opened. *Download and prepare*
can be stopped, by closing the window too, and goes on from there the next time.
Once the update is prepared, *Restart now* closes all programs (they may ask
about unsaved work) and restarts; *Cancel the update* deletes it again. *Use an
ISO file* takes a live ISO that is already there. The command does the same:

    RS2UPD              look for a newer release, download and prepare it
    RS2UPD file.iso     prepare the update from a live ISO that is there
    RS2UPD /CHECK       only say whether there is a newer release
    RS2UPD /CANCEL      give up an update that is prepared, or its download

`/YES` does not ask, `/FORCE` also takes a release that is not newer,
`/FROM:address` reads the list of releases from another place.

What is kept is what the installer's update keeps: `CONFIG.SYS` (new `SET`
variables and path entries are merged in), the `.INI` files, `\MPTN\ETC`,
`\RS2\CMDLINE` and every file that is not part of rs2.

It needs room on C: for the ISO (about 550 MB) and for what the new version
has more than the old one. The ISO is deleted afterwards, unless it is a file
on C: that the user named.

A version can only be updated from within if it has RS2UPD and the kernel
that goes with it. Older ones are updated once more from the ISO (Programs >
Install rs2, or `INSTALL /DISK:1 /UPDATE`). An ISO from before this has no
APPLY.EXE and is refused.

## How it works

The files of a running system cannot be replaced, so the work is split.

**RS2UPD** (`userland-std/rs2upd`), while the system runs:

1. GitHub's list of releases gives the newest one, drafts and prereleases
   aside, that has an `rs2-live.iso` with a SHA-256 digest. It is compared
   with `\RS2\VERSION`: releases by number, builds in between by date.
2. The ISO is downloaded to `\RS2\UPDATE`. A broken download goes on where it
   stopped, also in another run. Its digest must be the release's.
3. `APPLY.EXE` is taken out of the ISO, so each version says itself how it is
   installed. `APPLY /CHECK` makes sure the ISO is whole and there is room.
4. `\RS2\UPDATE\READY` is written last: the path of the ISO, and a line
   `DELETE` if the ISO is RS2UPD's own copy. Before that nothing has changed.

**The window** (`OS2\PMUPD.EXE`, `userland/pmupd`) does none of this itself. Each
step is a run of RS2UPD on a pipe with `/WINDOW`, which adds lines for it:
`@HERE version`, `@LATEST newer|same|older tag date MB`, `@ISO version`,
`@STEP text`, `@GET MB of-MB`, `@READY version` and `@ERROR text`. What PMUPD is
started with is passed on (`PMUPD /FROM:address`). Its object is made once, at
the first start of an installed system that has the program; the live system
has Install rs2 instead.

**The kernel**, at the next start, checks the volumes as always, then runs
`APPLY /BOOT` before any other program if READY is there. `recovery` on the
kernel's command line (the R key) starts without it.

**APPLY** (`userland/apply`) copies from the ISO straight to where the files
belong, and restarts the computer:

- There is no list of what has been done. An update that was cut short is done
  again from the first file, and files that are right already are left alone.
- A file in use is renamed into `\RS2\UPDATE` and deleted later.
- `CONFIG.SYS` is always merged from `CONFIG.BAK`, the file as it was.
- While an update is pending, CHKDSK runs from a copy in `\RS2\UPDATE`.
- The boot partition comes last. The kernel is written as `KERNEL.NEW`, then
  `KERNEL` becomes `KERNEL.OLD` and `KERNEL.NEW` becomes `KERNEL`. Both boot
  loaders look for the three names in this order: `KERNEL`, `KERNEL.NEW`,
  `KERNEL.OLD` (`bootinfo::KERNEL_NAMES`).
- When everything is on the disk, READY gets a line `DONE`; then the ISO is
  deleted and READY last. A start that finds `DONE` only deletes.

`\RS2\UPDATE\UPDATE.LOG` says what the last update did. Which files are
installed, kept or merged is in `crates/livedisc`, shared with the installer.

**What is not covered.** `BOOTX64.EFI` is replaced by renaming as well, but the
firmware knows only the one name: without power between those two renames the
computer needs the ISO to start (the system on the disk is intact). The BIOS
loader has a similar moment while its sectors are written, and is only written
when it has changed.

## Releases

The release workflow builds the ISO with `RS2_RELEASE` set to the tag, which
puts it into `\RS2\VERSION` (`rs2 v0.0.8 COMMIT built DATE`). GitHub computes
the digest of the attached ISO itself. A release without an `rs2-live.iso` is
passed over.

## Testing

`tests/update/run.py` installs rs2 in QEMU, changes a few of the user's files,
updates it, and compares every file with the ISO:

    RS2_RELEASE=v0.9.1 cargo xtask iso --dist --release -o work/upd-a.iso
    (cd tests/update && cargo build --release)
    tests/update/target/release/updtool next work/upd-a.iso work/upd-b.iso v0.9.2
    python3 tests/update/run.py install work/upd-a.iso JFS
    python3 tests/update/run.py update work/upd-b.iso JFS --http
    python3 tests/update/run.py update work/upd-b.iso JFS --cuts 4 --span 3
    python3 tests/update/run.py update work/upd-b.iso JFS --cuts 3 --late --span 0.4

`--cuts` stops the machine at random moments of the update, `--late` while the
kernel is being replaced; `--halfway KERNEL.NEW` starts with the kernel under
that name only; `--bios` starts without UEFI.

`window.py` does the same with the window, by the keyboard, and takes pictures:

    python3 tests/update/window.py work/upd-b.iso JFS release

(`release`, `iso`, `cancel` or `error`; all four passed on 2027-01-01, `release`
and `error` on JFS, the others on FAT32.)

Passed on 2027-01-01, on FAT32, HPFS and JFS: updates from a file and over
HTTP, 4 cuts in a row early on, and cuts while the kernel was replaced. On one
or two of them: the kernel under either other name (with UEFI and with BIOS), a
damaged download, too little space, `/CANCEL`, and the installer's own update.
A whole release was downloaded from GitHub and its digest matched; it was
v0.0.7, which has no APPLY.EXE and was refused. (Its ISO stays in
`\RS2\UPDATE` until `/CANCEL`.)

Not tested: real hardware, and an update to a release from GitHub, as there is
none yet that can be applied.
Stopping QEMU loses nothing the disk was given, so a drive that loses or
reorders its last writes when the power goes is not tested either. HPFS volumes
are checked by CHKDSK at the start, not by the test.
