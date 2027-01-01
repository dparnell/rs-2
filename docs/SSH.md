# SSH server

`C:\OS2\SSHD.EXE` (`userland-std/sshd`) lets an SSH client run commands on
rs2, open a shell, and copy files (`scp`, `sftp`).

**Who gets in has the whole machine**, as rs2 has no users. So there are no
passwords: only the keys in `C:\RS2\SSH\AUTH.KEY` are let in, and without that
file the server does not start. An ordinary image has no such file and does not
start the server.

## Setting it up

1. Put the public half of an `ssh-ed25519` key (a client's
   `~/.ssh/id_ed25519.pub`) into `C:\RS2\SSH\AUTH.KEY`, one key a line.
2. Start it: `DETACH SSHD`, or for every start `RUN=C:\OS2\SSHD.EXE` in
   `CONFIG.SYS`, before the line of the shell.

`SSHD [port] [directory]`: port 22 and `\RS2\SSH` without them. The server's own
key is made at the first start, as `HOST.KEY` in the same directory. Any user
name will do:

```
ssh me@192.168.1.20
ssh me@192.168.1.20 "dir c:\\os2"
scp DRIVER.KMD me@192.168.1.20:/C:/DRIVER.KMD
```

**Images for test machines**: `RS2_SSH_KEY=FILE.pub cargo xtask iso ...` puts
that key on the image and starts the server at boot. The image then also holds
the server's secret key, made once in `~/.config/rs2/ssh/host.key`, so such an
image is not to be given away.

## What it does

- SSH 2 with curve25519-sha256, ssh-ed25519 and aes256-gcm@openssh.com only;
  all of it from `crates/rs2crypto`. New keys when the client asks.
- Commands go to `CMD /C`; one with quotes or several lines runs as a batch
  file. Output, error output and the exit status come back.
- A shell is CMD on pipes, not a terminal: the server echoes and edits the line
  (Backspace, Ctrl+C drops it, Ctrl+D on an empty line ends), and full-screen
  programs do not work.
- SFTP version 3. `/C:/DIR` is `C:\DIR`.
- No port forwarding, no agent forwarding, no compression.

## Tests

Built for the Mac (`cargo build -p sshd --target aarch64-apple-darwin` in
`userland-std`), it was run against OpenSSH's own `ssh`, `scp` and `sftp`:
commands, error output, exit status, 20 MB each way, new keys every megabyte, a
wrong key and a password refused. On rs2 in QEMU over a USB Ethernet adapter:
commands, a shell, 5 MB each way.
