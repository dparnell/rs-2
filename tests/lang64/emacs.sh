#!/bin/sh
# Emacs on rs2 (docs/EMACS.md; userland64/emacs/build.sh first): the first
# start makes the start-up image (which is then put into target/emacs64),
# tests/lang64/src/emcheck.el, the server with emacsclient, etags, and a
# window. The windows' contents are looked at by hand: docs/EMACS.md.
set -e
root=$(cd "$(dirname "$0")/../.." && pwd)
. "$root/tests/lang64/vm.sh"
b=$root/work/lang64/emacs-src
share=$root/work/lang64/emacs-share
rm -rf "$b" "$share"; mkdir -p "$b" "$share"
rm -f "$root/target/emacs64/bin/emacs.pdmp"
cp "$root/tests/lang64/src/emcheck.el" "$b/"
printf 'int first(void) { return 1; }\nint second(void) { return 2; }\n' > "$b/two.c"
cat > "$b/window.el" <<'L'
;;; -*- lexical-binding: t -*-
(run-at-time 3 nil (lambda ()
  (with-temp-file "e:/tmp/window.txt"
    (insert (format "window %s, tool bar %s, font %s\n" window-system (> (tool-bar-height nil t) 0)
                    (face-attribute 'default :family))))
  (kill-emacs)))
L
cat > "$b/t.cmd" <<'C'
E:
md E:\tmp
md E:\home
set TMP=E:\tmp
set HOME=E:\home
set PATH=E:\emacs\bin;%PATH%
cd \src
echo begin
emacs --batch -Q --eval "(message (emacs-version))"
if exist E:\emacs\bin\emacs.pdmp echo start-up image made
copy E:\emacs\bin\emacs.pdmp G:\emacs.pdmp
emacs --batch -Q -l emcheck.el
etags two.c
type TAGS
detach emacs -Q --fg-daemon
emacs --batch -Q --eval "(sleep-for 8)"
emacsclient --eval "(* 6 7)"
emacsclient --eval "(kill-emacs)"
emacsclient -a "" --eval "(+ 40 3)"
emacsclient --eval "(kill-emacs)"
emacsw -Q -l window.el
type E:\tmp\window.txt
echo end
C
{ tree "$root/target/emacs64" emacs; tree "$b" src; } > "$b.man"
RUN_ARGS="--virtio-net --virtfs $share ${RUN_ARGS:-}"
vm emacs 400 "$b/t.cmd" < "$b.man"
cat "$t/out"
has '^GNU Emacs 31.1'
has '^start-up image made'
has ' 0 failed'
has '^int second('
has '^42'
has '^43'
has '^window pm, tool bar t, font Liberation Mono'
cp "$share/emacs.pdmp" "$root/target/emacs64/bin/"
echo "Emacs: all passed"
