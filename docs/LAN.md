# rs2 on a LAN: the requester and the server

rs2 reaches files and printers on network shares the way OS/2 Warp 4's
File and Print Client (the IBM LAN Server requester) does: network
drives and printer ports with NET USE, `\\SERVER\SHARE` names in every
file call, NET VIEW, the LAN Server API (NETAPI.DLL, NETAPI32.DLL), and
the Workplace Shell's Network folder. The servers are today's: SMB 2.0.2
to 3.1.1 with NTLMv2 logons, signing and encryption (Windows 10 and
later, Samba, macOS), and SMB1 (NT LM 0.12) for servers that speak
nothing newer.

rs2 is also a server, as IBM's Peer services made Warp 4 one: it shares
its directories and print queues with Windows, macOS, Linux and other rs2
computers ("The server" below).

```
 NET.EXE   OS/2 programs ── NETAPI32.DLL (32-bit)   PMWP: Network folder,
 LANTEST        │            NETAPI.DLL (16-bit)          shares, Drives
    └───────────┴──────────── lanreq (userland/lanreq) ─────┘
                                     │ RS2API 600-608 (api/lan.rs)
 Dos* file calls on X:\... and \\SERVER\SHARE\...
                │                    │
           fs: drives, path.rs ── fs::redir: uses, servers, sessions,
                                  RedirFs (one per share), names
                                     │
                       crates/smb: SMB2 / SMB1, NTLMv2, NetBIOS, RPC
                                     │ Transport
                       net::socket (kernel TCP and UDP sockets)
```

## crates/smb

A `no_std` + `alloc` crate with no kernel dependencies, tested on the
host (`cargo test -p smb`: unit tests with the MS-NLMP NTLMv2, RFC and
MS-SMB2 key vectors, live tests that start `tools/scripts/smbhost.py`, and
with `SAMBA=1` tests against real Samba servers). Messages go
through a `Transport` (a connected byte stream); time and random numbers
come from an `Env`.

| Module | What |
|--------|------|
| `crypto` | MD4, MD5, SHA-256, HMAC, RC4 |
| `ntlm` | NTLMSSP NEGOTIATE/CHALLENGE/AUTHENTICATE with NTLMv2 and LMv2 responses, key exchange (the exported session key), anonymous logons; SPNEGO NegTokenInit/NegTokenResp |
| `netbios` | RFC 1001/1002 names, the session service's SESSION REQUEST, NBNS name queries and node status, LMHOSTS (`#DOM:` tags) |
| `smb2` | SMB 2.0.2, 2.1, 3.0, 3.0.2 and 3.1.1: negotiation (with the preauthentication hash of 3.1.1 and the signed validation of 3.0), sessions, trees, files, directories, EAs, pipes; large reads and writes as several requests in flight at once, within the server's credits (up to 256 KB each from 2.1 on); a path's open, query and close in one compound message; read leases, lease breaks and byte-range locks |
| `secure` | signatures (HMAC-SHA256; AES-CMAC from 3.0), encryption (AES-128/256 in GCM or CCM mode), key derivation; used by the client and the server. A signed or encrypted request needs a signed or encrypted response |
| `discover`, `announce` | mDNS and WS-Discovery: asking for servers, and answering those who ask |
| `smb1` | NT LM 0.12: extended security (NTLMSSP) or NTLMv2 in the password fields, TREE_CONNECT_ANDX, NT_CREATE_ANDX, READ_ANDX/WRITE_ANDX, TRANS2 FIND_FIRST2/NEXT2, QUERY/SET_PATH/FILE_INFORMATION (EAs as OS/2 FEA lists), QUERY_FS_INFORMATION, DELETE, RENAME, (DELETE_)CREATE_DIRECTORY, TRANSACTION on `\PIPE\LANMAN`; MD5 signing |
| `rpc` | DCE/RPC (NDR) BIND and srvsvc NetrShareEnum level 1 for SMB2 servers; RAP NetShareEnum and NetServerEnum2 for SMB1 servers |
| `connect` | the NetBIOS session request (port 139), the SMB1 negotiate that offers SMB 2.002 and 2.???, then SMB2 or SMB1 and the logon |
| `status` | NTSTATUS and DOS error classes to OS/2 error codes |

Both dialects implement one `Session` trait (open, read, write, list,
stat, set attributes and times, mkdir, rmdir, delete, rename, EAs, free
space, share and server lists). Names are converted between OS/2's code
page 850 and Unicode.

## The redirector: `kernel/src/fs/redir.rs`

The kernel's "LAN" file system, the role of IBM's NETWKSTA.200.

* **The requester** is started (`Rs2LanStart`) with this machine's
  NetBIOS name, its workgroup and options (WINS server, LMHOSTS file,
  the SMB ports), normally by NET START REQUESTER, NETAPI's
  NetServiceInstall or the Network folder from IBMLAN.INI. LOGON sets the
  user name, password and domain sessions use (no user: guest/anonymous).
* **Servers**: one SMB session per server behind a sleeping lock
  (`sync::Mutex`): a request and its response go over the kernel's
  socket calls, which sleep on the network's wait queue, so other
  threads run meanwhile. Connecting tries port 445, then the NetBIOS
  session service on 139 (the called name is the server's, or
  `*SMBSERVER` for an address); a connect gives up after 6 s, a request
  after 45 s. A transport failure, or a session the server ended,
  reconnects once and retries; open files reopen their handles on the
  new session.
* **Names** resolve through a dotted address, LMHOSTS
  (`%ETC%\LMHOSTS`), NBNS (a unicast query to the WINS server, else a
  broadcast to port 137) and DNS. Right after boot it waits up to 30 s
  for DHCP.
* **RedirFs** is a share's `FileSystem`: stat, list, open (read/write,
  else read-only), create, delete, mkdir, rmdir, rename, set_info
  (attributes and times), volume (FSALLOCATE from the share's size,
  scaled to 32-bit counts; the share name as label), and EAs (SMB2 full
  EA lists, SMB1 FEA lists; replacing a list removes names no longer in
  it). FILETIMEs (UTC) become FDATE/FTIME in local time by the system's
  time zone (ARCHITECTURE.md "Time zone").
* **Cache** (`redircache.rs`): an open asks for a read lease. While the
  server lets it last, blocks of 64 KB read from the file are kept (48 per
  file, 16 MB in all). The server takes the lease back when another
  computer changes the file, which empties the cache. Writes go to the
  server at once. All opens of a file on this computer share one lease.
* **Read-ahead**: a leased file read from front to back is read ahead by a
  thread of the server's (`smbahead`, gone after 5 s without work) while the
  program works on what it has: 128 KB at first, then up to 1 MB at a time,
  less where a piece takes long, as other requests to that server wait
  meanwhile. A program that catches up waits for the piece on its way. It is
  kept only if no lease break, local write or lock came in between. The
  thread never connects or opens anything again, and an error stops it for
  that file until the next open: the program's own read gets the error.
* **Locks and sharing modes** are the server's: DosSetFileLocks and the
  deny modes of DosOpen hold against other computers too. After a
  reconnect an open file is opened and locked again.
* **This computer's own name** leads to its own server over loopback.
* **UNC paths**: `path::canonical` maps `\\SERVER\SHARE\...` to a
  pseudo-drive from 32 up (one per share named), whose `FullPath`
  displays as the UNC name again; `fs::drive` makes a RedirFs for it. A
  UNC path cannot be a current directory.
* **Uses**: `use_add(local, remote, password, user)` connects a drive
  (mounted as `X:`), LPT1-LPT9 or nothing (a deviceless connection) to a
  share, checking the share's type (a drive needs a disk share, a port a
  print queue); a password or user given applies to that server's
  session. `use_del` refuses a drive with open files unless forced
  (NERR_OpenFiles). The last use of a server ends its session.
* **Printing**: an open of a redirected LPTn (by a program, or by the
  spooler printing to that port) creates a print file on the share;
  closing it ends the job, which the server prints.
* DosQueryFSAttach reports a network drive as FSAT_REMOTEDRV, file
  system "LAN", with `\\SERVER\SHARE` as its data.

### The client in a process of its own (`kernel/src/fs/redirproc.rs`)

The kernel reads none of what servers send. `RS2\SMBHOST.EXE`
(`userland64/smbhost`) has the sessions, and a message that crashes the
client ends that process, not the system. This is the default since
2026-12-28; `process = no` in IBMLAN.INI (or `NET START REQUESTER
/PROCESS:no`) keeps the client in the kernel, which is faster (below).

* **Where it is cut**: at the `smb::Session` trait. The redirector keeps
  drives, uses, caches, locks and connecting again; `smb::remote::Client`
  is a session that packs each call into a request, `smb::remote::Host`
  does it in the process with the same code the kernel uses. Answers to
  name queries, mDNS and WS-Discovery go there too (`remote::asks`).
* **The process has no socket.** The kernel makes the connection, and the
  process asks for its bytes (RS2API 850-855, for the process the kernel
  started and no other). So the kernel can tell waiting for a server from
  hanging: no answer, no transfer under way and none for 20 s ends it.
* **Its answers are not trusted**: their size is limited to what was asked
  for, and `remote::Client` checks the rest (`hostfuzz peer SECONDS SEED
  remote`). What it says about a server's files cannot be checked.
* **When it ends**, waiting calls get what a lost connection gives: the
  redirector starts it again, connects, logs on, opens the files that were
  open and takes their locks again. A copy under way goes on. After five
  ends within a minute network drives fail until the minute is over; the
  client never moves back into the kernel by itself. The requester starts
  it when a server is first asked, and ends it when it stops.

Speed (2026-12-28, QEMU without hardware virtualisation, KB/s, averages of
2 runs, which differ by up to 15 %):

| | Kernel | Process | |
|---|---|---|---|
| smbhost.py, not signed: 20 MB read by 5 MB | 68300 | 61400 | -10 % |
| smbhost.py, not signed: 5 MB read by 16 KB | 18600 | 13600 | -27 % |
| smbhost.py, not signed: 2 MB read by 512 bytes | 2400 | 1600 | -36 % |
| smbhost.py, not signed: 5 MB written at once | 52800 | 47700 | -10 % |
| Samba 3.1.1, not signed: 20 MB read by 5 MB | 59600 | 55500 | -7 % |
| Samba 3.1.1, not signed: 5 MB read by 16 KB | 19100 | 17400 | -9 % |
| Samba 3.1.1, not signed: 2 MB read by 512 bytes | 18700 | 17700 | -5 % |
| Samba 3.1.1, not signed: 5 MB written at once | 50800 | 48500 | -4 % |
| Samba 2.1, signed: 20 MB read by 5 MB | 34000 | 44700 | +31 % |
| Samba 2.1, signed: 5 MB read by 16 KB | 14300 | 25100 | +75 % |
| Samba 2.1, signed: 2 MB read by 512 bytes | 14300 | 15900 | +12 % |
| Samba 2.1, signed: 5 MB written at once | 31500 | 40300 | +28 % |
| Samba 3.1.1, encrypted: 20 MB read by 5 MB | 23100 | 46200 | +100 % |
| Samba 3.1.1, encrypted: 5 MB read by 16 KB | 12600 | 16900 | +34 % |
| Samba 3.1.1, encrypted: 2 MB read by 512 bytes | 11300 | 16400 | +46 % |
| Samba 3.1.1, encrypted: 5 MB written at once | 23700 | 38900 | +64 % |

What is large costs little more in the process since its data is not copied
more often than needed and large buffers are used again (each new one is
memory from the system, mapped page by page): a session keeps two for
messages, each of SMBHOST's threads one for requests and one for answers, and
an answer's data comes first in it, so that nothing has to be moved. Before
that, reads and writes at once were 26-36 % slower there.

Signed and encrypted the process is the faster one: it computes AES, GHASH and
SHA-256 with the processor's instructions if there are any (AES-NI,
PCLMULQDQ, SHA; `crates/rs2crypto/src/hard.rs`), which the kernel cannot, as
it is compiled without SSE. They made encrypted transfers there about twice
as fast, signed ones 30-50 %. Real processors gain more than QEMU shows: on
an Apple M4 through Rosetta AES-GCM went from 207 to 5092 MB/s, CMAC from 294
to 1315 (`cargo test --release -p rs2crypto speed -- --ignored --nocapture`).
HELLO64 compares the instructions' results with the software's. SMBSRV.EXE
still has the software: 32-bit OS/2 code does not keep the stack aligned as
spilled SSE registers need.

Small reads that each ask the server (smbhost.py grants no leases, so nothing
is cached or read ahead) are as slow as they were: a round trip costs about
0.1 ms more. Not measured on real hardware or a real network, whose own delay
hides part of it.

Read-ahead came after that table. Samba, client in the process, KB/s before
and after (averages of 2 runs; single runs of the small ones differ by up to
30 %):

| | Not signed | Signed | Encrypted |
|---|---|---|---|
| 20 MB read by 5 MB | 50300 → 105600 | 44900 → 90700 | 47200 → 91000 |
| 5 MB read by 64 KB | 25500 → 58500 | 21300 → 44900 | 23200 → 41100 |
| DosCopy of 5 MB to NUL | 25200 → 49800 | 21700 → 40500 | 21500 → 40800 |
| 15 MB read by 16 KB | 23200 → 47100 | 21700 → 33800 | 23300 → 34500 |
| 2 MB read by 512 bytes | 17100 → 24200 | 15500 → 20900 | 16100 → 21000 |

Through a slow network (`SLOW="20 200" tools/scripts/lansamba.sh`: 20 ms a
round trip, 200 Mbit/s), one run, not signed: by 64 KB 2400 → 12000, DosCopy
2300 → 8600, by 16 KB 8500 → 9100 (those had read-ahead before, but waited for
it). The first line has reads of 5 MB one after the other: what is read ahead
of one is there for the next.

### RS2API 600-608 (`kernel/src/api/lan.rs`)

| Ord | Entry |
|-----|-------|
| 600 | Rs2LanStart(computer, workgroup, options) |
| 601 | Rs2LanStop(force) |
| 602 | Rs2LanQuery(buf, cb, pcb): `key=value` lines |
| 603 | Rs2LanLogon(user, password, domain) |
| 604 | Rs2LanUseAdd(local, remote, password, user) |
| 605 | Rs2LanUseDel(name, force) |
| 606 | Rs2LanUseEnum(buf, cb, pcb) |
| 607 | Rs2LanShareEnum(server, buf, cb, pcb) |
| 608 | Rs2LanServerEnum(domain, buf, cb, pcb) |

Lists are text, one entry per line, fields separated by tabs.

## Browsing

NetServerEnum2 (NET VIEW, the Network folder) lists the LMHOSTS
entries, the servers sessions were set up with, this computer when its
server runs, and what answers to these questions, asked side by side:

* **mDNS** (`_smb._tcp.local`): macOS, NAS boxes, Samba with Avahi, rs2.
* **WS-Discovery**: Windows 10 and later, Samba with wsdd, rs2. The
  computer's name and workgroup come from its metadata, asked over HTTP.
* **NetBIOS**: the workgroup's master browser (`WORKGROUP<1D>`) and the
  browse lists of SMB1 servers (RAP NetServerEnum2).

Answers are awaited for 1.3 s and believed for 10 minutes; a list younger
than 30 s is not asked for again. `discovery = no` turns mDNS and
WS-Discovery off. Each server's workgroup comes from LMHOSTS (`#DOM:`),
WS-Discovery or its NTLM challenge, else it is the requester's own. A name
found this way is also resolved this way.

## Configuration: IBMLAN.INI

`\IBMLAN\IBMLAN.INI` on the boot drive (rs2 ships a default):

| `[requester]` | |
|---|---|
| `computername`, `domain`, `othdomains` | this computer's name, its workgroup, others to show |
| `wins` | rs2: address[:port] of a WINS server (NBNS) |
| `smbport`, `nbport` | rs2: the ports of servers (445, 139; for test servers) |
| `lmhosts` | rs2: default `%ETC%\LMHOSTS` |
| `encrypt` | rs2: `yes` uses only encrypted sessions (SMB 3) |
| `discovery` | rs2: `no` asks nobody with mDNS and WS-Discovery |
| `process` | rs2: `no` runs the SMB client in the kernel, not in a process of its own ([above](#the-client-in-a-process-of-its-own-kernelsrcfsredirprocrs)) |

| `[server]` | |
|---|---|
| `autostart` | `yes`: the desktop starts the server as it starts |
| `port` | 445 |
| `guest` | `yes` lets in users without an account, as \*GUESTS |
| `signing` | `required` accepts only signed messages |
| `encrypt` | `yes` accepts only encrypted ones (SMB 3) |
| `announce` | `no`: others do not find this computer by themselves |
| `leases` | `no`: clients may keep nothing of files they read (see Leases) |
| `srvcomment` | what is told about it |

NET START REQUESTER switches (`/COMPUTERNAME:x`, `/DOMAIN:x`,
`/OTHDOMAINS:a,b`) take precedence; the computer name defaults to
%HOSTNAME%. NETAPI's NetConfigGet(2)/GetAll(2) read the file and
Net32ConfigSet writes it.

## The server

`OS2\SMBSRV.EXE` (`userland/lanreq/src/bin/smbsrv.rs`), started by NET
START SERVER, NetServiceInstall, the notebook or the desktop. The protocol
is `crates/smbsrv`: SMB 2.0.2 to 3.1.1 without an operating system (frames
in, frames out, files behind a `Host` trait), so the same code runs under
`cargo test`. It has NTLMv2 logons, signing, encryption, sharing modes,
byte-range locks, EAs, print shares (a file written there becomes a job of
the queue), the share list (srvsvc) and leases to read.

Each client has a thread, at most 64. Files are used with the server's own
rights; what a client may do is decided by the access control profiles:

* An **account** has a name, a password and perhaps the type
  administrator. Administrators may use everything that is shared.
* An **access control profile** gives users and groups letters for a
  resource: R read, W write, C create, X run, D delete, A attributes, P
  permissions, N nothing, Y print. The nearest profile above a file
  counts. Without one only administrators get in.
* What the letters amount to for a share is read only or read and write,
  as SMB clients are told.

| File | What |
|------|------|
| `\IBMLAN\LSSHARE.INI` | the shares (those "shared whenever the server starts") |
| `\IBMLAN\LSUSE.INI` | the saved connections |
| `\IBMLAN\ACCOUNTS\ACCOUNTS.INI` | users, groups, access control profiles |

The names are IBM's, the contents text. ACCOUNTS.INI holds the NT hashes of
the passwords, which NTLM needs and which are as good as the passwords: the
server never shares that directory, whatever the permissions say. Keep it
off backups others can read.

The server answers mDNS, WS-Discovery and NetBIOS name queries, so Windows'
Network folder, macOS's Finder and NET VIEW show the computer.

NET.EXE, NETAPI and the desktop talk to it through a named pipe
(`userland/lanreq/src/server.rs` describes the commands). NET STOP SERVER
ends it.

### Leases

From SMB 2.1 on a client that asks for a lease gets one to read: it may keep
what it reads of the file until the server says that it changed. (Leases to
write or to keep files open, and oplocks, are not granted.)

* **Who changes files**: other clients, but also programs on this computer.
  So the kernel watches (`kernel/src/api/filelock.rs`): SMBSRV puts a number
  on the open file, one for each lease (RS2API 860, Rs2FileWatch), and every
  DosWrite, new size, lock, replacement or DosCopy through anything without
  that number ends the watch; RS2API 861 (Rs2FileWatchWait) says which ended.
  The change is told after it was made, so a lease given in between ends too.
* **The break** is sent by the client's own thread, after the answers it is
  at; a datagram wakes it. A client that does not read its messages delays
  nobody else. A lease to read needs no answer to its break, so a write does
  not wait: for a moment (in tests a millisecond or so) the other client may
  still see what was there.
* A lease is that of every file the client has open with its key, also of
  those open since before it was given again after a break; it ends with the
  last of them. (The client for its part counts only the opens it was given
  to, as another server may see it differently.)
* None is given while others have locks in the file, and none on drives whose
  files change elsewhere (network drives, the host's directories in a virtual
  machine). Renaming ends the client's own lease, as the file is opened again.
* Not noticed: writing sectors directly (DASD), and a file on FAT used by its
  short name (which counts as another file for sharing modes and locks as
  well).
* `leases = no` in `[server]` of IBMLAN.INI turns them off.

rs2 to rs2 (QEMU, two machines, KB/s, averages of 2 runs):

| | `leases = no` | With leases |
|---|---|---|
| 20 MB read by 5 MB | 23100 | 51200 |
| 5 MB read by 64 KB | 22500 | 24300 |
| 5 MB read by 16 KB | 9600 | 16600 |
| 15 MB read by 16 KB | 9700 | 22600 |
| 2 MB read by 512 bytes | 970 | 12200 |
| 5 MB written at once | 35000 | 35300 |

### To share a directory

```
NET USER DANIEL * /ADD
NET SHARE DATA=C:\DATA
NET ACCESS C:\DATA /ADD DANIEL:RWCXDA
NET START SERVER
```

or Start sharing... in the directory's menu. From elsewhere:
`\\RS2\DATA` (Windows, OS/2), `smb://rs2.local/DATA` (macOS).

## NET.EXE

rs2's own (`userland/lanreq/src/bin/net.rs`), with IBM's command forms
and message numbers in rs2's own words (`userland/msg/NET.TXT`, built as
`OS2\SYSTEM\NET.MSG`). As IBM's: a NERR_ code prints the NET.MSG message
of that number, an OS/2 error message 3502 and then its OSO001.MSG text;
USE and VIEW start the requester when it is not running.

* `NET USE` lists the connections (Status, Local name, Remote name);
  `NET USE d:` shows one; `NET USE d: \\server\share [password|*]
  [/USER:name]`, `NET USE LPTn: \\server\queue`, `NET USE \\server\share`
  (deviceless); `NET USE d: /DELETE` (asks before closing open files;
  `/YES`, `/NO`).
* `NET USE d: \\server\share /PERSISTENT:YES` saves a connection; NET
  LOGON makes the saved ones again.
* `NET VIEW` (servers and remarks), `NET VIEW \\server` (shares, types,
  the local names they are used as), `/DOMAIN[:name]`.
* `NET START [REQUESTER [/switches]]`, `NET STOP REQUESTER` (lists the
  connections it cancels and asks).
* `NET LOGON [user [password|*]] [/DOMAIN:name]`, `NET LOGOFF` (IBM's
  are LOGON.EXE and LOGOFF.EXE of UPM; rs2 has them in NET).
* `NET CONFIG [REQUESTER]`.
* The server: `NET START SERVER`, `NET STOP SERVER`, `NET SHARE
  [name[=directory | =queue]] [/REMARK:text] [/USERS:n | /UNLIMITED]
  [/PERMISSIONS:letters] [/PERSISTENT:NO] [/DELETE]`, `NET USER`, `NET GROUP`, `NET ACCESS`, `NET
  SESSION`, `NET FILE`, `NET STATISTICS`. `NET HELP` lists them.

## NETAPI.DLL and NETAPI32.DLL

The LAN Server API with the names and ordinals of IBM's DLLs from the
LAN Server 5.0 requester (studied with Ghidra and the netapi/netapi32
symbol files): NETAPI.DLL's 279 exports (16-bit `_pascal far`, through
`thunk16`; `netapi.tsv` holds each one's argument size), NETAPI32.DLL's
145 `Net32*` and mailslot exports (32-bit `_System`). Both are thin
layers over `lanreq::netapi`, which builds the Toolkit's packed
structures (16:16 pointers and USHORT counts for 16-bit callers), with
the records at the start of the buffer, their strings at its end, and
ERROR_MORE_DATA or NERR_BufTooSmall as LAN Server gives them.

| Call | Levels / what |
|------|---------------|
| NetUseAdd, NetUseDel, NetUseEnum, NetUseGetInfo | use_info_0/1 |
| NetShareEnum, NetShareGetInfo | share_info_0/1 of a server; 0/1/2 of this computer |
| NetShareAdd, NetShareDel | this computer's shares, until the server stops (share_info_2) |
| NetServerEnum2, NetServerGetInfo | server_info_0/1; SV_TYPE_DOMAIN_ENUM lists the workgroups |
| NetWkstaGetInfo | wksta_info_10 (computer, user, workgroup, logon domain, other domains) |
| NetWkstaSetUID2 | logon and logoff (what UPM's LAN logon calls) |
| NetUserValidate2 | accepted (the server checks the password at connection time) |
| NetServiceInstall, NetServiceControl, NetServiceEnum, NetServiceGetInfo | the REQUESTER and SERVER services (start, interrogate, stop) |
| NetConfigGet, NetConfigGetAll, NetConfigGet2, NetConfigGetAll2, Net32ConfigSet | IBMLAN.INI |
| NetAccessGetUserPerms | full rights on a resource that can be reached (the server checks each operation) |
| NetGetDCName | NERR_DCNotFound (workgroups have no domain controller) |

Everything else (administration of other servers, users and groups on a domain
controller, auditing, messaging and aliases, mailslots, remote IPL,
DASD limits) returns ERROR_NOT_SUPPORTED.

## The Workplace Shell

`userland/pmwp/src/connections.rs`: the Network folder (WPNetwork)
starts the requester and holds a network group (WPNetgrp, real name
`\\GROUP`) per workgroup; a group holds its servers (WPServer,
`\\SERVER`), a server its disk shares and print queues (WPSharedDir,
`\\SERVER\SHARE`: a folder on the UNC name, so opening a disk share its files and subfolders). A share's menu has Assign drive (a dialog:
the letter, and whether to connect again at logon; the drive appears in
the Drives folder, which is refreshed) or, for a print queue, Assign port
(LPT3, LPT2 or LPT1: a printer object on that port prints to the server's
queue through rs2's spooler), and Unassign. A server that refuses the user
asks for a logon. The Network page shows the requester's
state.

Print queues show in a server's folder as **network printers**
(WPRPrinter, `userland/pmwp/src/rprinter.rs`): dragged out they become
printers kept on the desktop or in the Printers folder, printing through
a local alias queue whose printer's port is `\\SERVER\QUEUE`
([PRINTING.md](PRINTING.md) "Network printers"); their menu has Assign
port (NET USE LPTn) and Unassign port, Logon, Logoff and Access another
network printer; the Printers folder has a "Network printer" template.
The network objects have IBM's pages (`netpages.rs`): a group's Network
page, a server's Server page, a shared directory's Resource page and a
network printer's Network page (the network, server, resource, its
remark, the status and the assigned drive or port); Logon and Logoff
(a group's: the requester's NET LOGON; a server's or resource's: a
connection to the server's IPC$ with that user and password, which its
other connections use), Access another server / network directory, and a
shared directory's Access control (what the user may do there, tried on
the server). Groups, servers, shares and network printers have rs2's own
icons.

### Sharing (`userland/pmwp/src/sharing.rs`)

IBM's Peer services added two objects and menu items to the desktop. rs2
has them too, modelled on IBM's (LSPRWPS.DLL's dialogs, menus and help,
studied, not copied):

* **Shared Resources and Network Connections** (`<PEER_WKST>`, in the
  Connections folder): a notebook with the pages Identity, Connections,
  Shares, Permissions, Users, Groups and Configuration, and Statistics,
  Open files, Active sessions and Start or Stop server in its menu.
* **Network User Account** (`<PEER_USER>`): who is logged on, and the
  password of their account on this computer.
* Directories, drives and printers have **Start sharing...** in their
  menus, or Stop sharing, Update share... and Manage access....

When the desktop starts, it starts the server if `autostart` says so, and
asks for a logon if connections are saved; the logon makes them again.

Different from IBM's: a directory's settings have no "Shares" page (its
menu does the same), there are no Applications and Assignments pages (they
need a domain controller), and the Configuration page has rs2's few options
instead of the sizes of IBM's tables.

## Testing

```
cargo test -p smb                       # host: unit tests and live sessions with smbhost.py
tools/scripts/lantest.sh [seconds]      # QEMU: LANTEST.EXE and LANTEST.CMD against smbhost.py
tools/scripts/lanwps.sh                 # QEMU desktop: the Network folder down to a share, Drives
tools/scripts/lanprint.sh               # QEMU desktop: a network printer, a job on the server's queue
cargo test -p smbsrv                    # host: the server, with crates/smb as its client
tools/scripts/lanserver.sh              # QEMU: SMBSRV and the NET commands; clients: crates/smb, smbclient, a second rs2 (LEASES=no: without leases)
tools/samba/matrix.sh up                # real Samba servers in containers (Apple's `container`)
SAMBA=1 cargo test -p smb --test samba  # host: the client against them
tools/scripts/lansamba.sh               # QEMU: LANTEST.EXE against them, one machine per configuration (LANOPT=/PROCESS:no: client in the kernel; CRASH=1: its process crashing; SLOW="20 200": a slow network, slowlink.py)
tools/scripts/lanproc.sh                # QEMU: LANTEST.EXE with the client in the kernel, in a process, and with that crashing
```

`tools/scripts/smbhost.py` is a standard-library SMB server for the
tests: SMB 2.0.2/2.1 (or `--smb1`), NTLMv2 with `--user name:password`
accounts (`--guest`), signing (`--require-signing`), disk shares on host
directories (EAs and DOS attributes in a hidden sidecar file), print
queues whose jobs land in a directory, srvsvc and RAP share lists, the
NetBIOS session service, and NBNS name queries and node status. It was
checked against impacket's client (all three dialects, signing, 5 MB
transfers byte for byte).
`--delay MS` makes it wait before each answer, as a slow network does:
the Workplace Shell's folders (WPS.md, `reader.rs`) were tested with 15
and 60 ms, the Explorer view with 60 and 400 ms, and with the server
killed and stopped (SIGSTOP) meanwhile.

`lantest.sh` starts it with a `DATA` share and an `LPT` queue on
`work/lantest`, runs QEMU with `--init "OS2\CMD.EXE /C
C:\RS2\LANTEST.CMD"` and then compares what the guest left on the share
(`tools/scripts/lantest_check.py`). QEMU's user network reaches the
host's loopback as 10.0.2.2, so the guest uses the server's own ports:
`tools/lantest/IBMLAN.INI` sets `wins = 10.0.2.2:4137`, `smbport = 4445`
and `nbport = 4139`; `tools/lantest/LMHOSTS` names it LMHSRV as well
(SMBHOST itself is found through NBNS). work/modules.txt needs:

```
tools/lantest/IBMLAN.INI -> IBMLAN\IBMLAN.INI
tools/lantest/LMHOSTS -> MPTN\ETC\LMHOSTS
tools/lantest/LANTEST.CMD -> RS2\LANTEST.CMD
```

`RS2\LANTEST.EXE` (`/LOCAL`: the NETAPI calls about this computer's
server; else the checks of a server): starting the requester, logon, the server
and share lists, NET USE X: (twice: ERROR_ALREADY_ASSIGNED; a missing
share: ERROR_BAD_NET_NAME), NETAPI32's NetWkstaGetInfo, NetUseEnum
(and ERROR_MORE_DATA with a small buffer), NetUseGetInfo, NetShareEnum,
NetServerEnum2 (servers and domains) and NetConfigGet2, DosQueryFSAttach,
reading a host file by drive and by UNC name, 5 MB read and written and
read back, mkdir, wildcards (`*.TXT`, `?.*`, by UNC name, directories),
rename, delete, rmdir (and of a directory that is not empty),
attributes and dates, extended attributes, DosCopy both ways (one of
them by UNC name), free space, NET USE /D with an open file
(NERR_OpenFiles), printing to a redirected LPT2, deviceless uses.
`LANTEST.CMD` then runs NET START, LOGON, VIEW, VIEW \\server, USE (a
drive and LPT3), DIR, MD, COPY in and out, COMP, XCOPY both ways, REN,
ATTRIB, DEL of a read-only file (refused) and after ATTRIB -R, RD, COPY
to LPT3, USE /D, CONFIG REQUESTER and LOGOFF; the host checks the 5 MB
files byte for byte and the two print jobs.

`lanprint.sh` (2026-11-12): a network printer made with
NETID=WORKGROUP\\SMBHOST\LASER gets its local alias (LASER, with a
printer on `\\SMBHOST\LASER`), a raw job on it arrives in smbhost.py's
LASER spool directory byte for byte (80 bytes, one job), and its
settings show the Network page. (A WPSTEST SHELL run that seemed to
stall after a creation with a server's folder open was its command list
cut short: the boot loader kept only 255 bytes of the kernel command
line, so WPSTEST ran out of commands and waited for PMSHELL. It keeps
1023 bytes now, and `xtask run` refuses a longer `--init`.)

`lanproc.sh crash` gives the kernel `rs2smbtest`: SMBHOST then panics,
writes to the kernel's memory, hangs or ends a moment later when a file
SMBPANIC.TST, SMBWILD.TST, SMBHANG.TST or SMBSOON.TST is asked for (and 5 s
stand for the 20 s and the minute above). `LANTEST /CRASH:yes` asks for
them, during a 5 MB read and write too, with a file open and locked.

Results (2026-12-28), client in a process: LANTEST 64 of 64 against
smbhost.py, 83 of 83 with the crashes, 85 of 85 against each of the three
Samba configurations, 104 of 104 there with the crashes (`CRASH=1
lansamba.sh`); `cargo test -p smb` runs its live tests through `smb::remote`
too. With `process = no`: 64 of 64 and 85 of 85 as well. For read-ahead there
are writes just ahead of the reader (by the same handle, another, another
client), locks, a file that shrinks, closing, renaming and ending threads
while something is on its way.

Leases (2026-12-28): LANTEST from one rs2 to another's server 84 of 84, with
and without them; `LANTEST /SAME X: E:\DATA` on the server itself (a drive of
its own server and the directory behind it, so a program changes files that a
client keeps some of) 23 of 23; `cargo test -p smbsrv` has them for every
dialect. `LANTEST /HAMMER X: E:\DATA SECONDS SEED` has eight threads change
and read three files, through the server and on its disk; twice or so a second
all stop and every open file must show what is on the disk. Not tried: Windows, macOS or Linux clients that keep files.

Results (2026-12-20): `cargo test -p smb` 18 unit tests and 8 against
Samba (2.1, 3.0, 3.1.1, signed, encrypted); `cargo test -p smbsrv` 11;
LANTEST 57 of 57 against smbhost.py with the host checks (7), 73 of 73
against each of three Samba configurations, 72 of 72 from one rs2 to
another's server; Samba's smbclient against rs2 with every dialect. macOS
logs on to rs2 and mounts a share; its file access was not checked. Not
tried: a Windows client or server, and being found by another real
computer.

Results (2026-11-04): `lanwps.sh` shows WORKGROUP in the Network
folder, SMBHOST in it, the DATA, PUBLIC and LASER (printer) shares, DATA's
files, and drive Y: in the Drives folder. APITEST and NETTEST (its
loopback, DHCP, ping and DNS checks) still pass with the requester in.

## Gaps

* Logons are NTLMv2 only: no Kerberos, so no Active Directory members that
  refuse NTLM. No DFS referrals.
* SMB3's multichannel, persistent handles and compression are not used.
* The server grants only leases to read, no oplocks or durable handles, sends no change
  notifications (clients refresh by themselves), and tells read only from
  read and write, not each letter. It has no SMB1.
* LAN Manager dialects older than NT LM 0.12 (LANMAN2.1 and before) are
  not spoken.
* NETAPI: administration of other servers and domains is not there; users,
  groups, access profiles, sessions and files of this computer are only in
  NET.EXE and the notebook. IBM's NET.EXE (16-bit) needs NETAPI internals
  (NetIMakeLMFileName, NetISort, I_NetPathType) rs2 does not provide.
* Without a time zone (`SET TZ=` in CONFIG.SYS) servers' times are shown
  in UTC.
