#!/bin/sh
# Common Lisp on rs2 (docs/LISP.md; userland64/sbcl/build.sh first): the
# samples, a program made of one, the prompt, garbage collection with
# threads, stack overflow and a null pointer, ASDF without any settings.
set -e
root=$(cd "$(dirname "$0")/../.." && pwd)
. "$root/tests/lang64/vm.sh"
ver=$(sed -n 's/^ver=//p' "$root/userland64/sbcl/build.sh")
b=$root/work/lang64/lisp-src
rm -rf "$b"; mkdir -p "$b"
cp "$root"/userland64/devdisk/files/samples/lisp/* "$b/"
printf '(+ 40 2)\r\n(car 5)\r\n' > "$b/prompt.txt"
cat > "$b/more.lisp" <<'L'
(let ((ts (loop for k below 4 collect
            (let ((k k)) (sb-thread:make-thread (lambda () (let (l) (dotimes (i 200000) (push (list i k) l) (when (zerop (mod i 1000)) (setf l nil))) k)))))))
  (dotimes (i 3) (gc)) (format t "gc ~a~%" (mapcar #'sb-thread:join-thread ts)))
(defun deep (n) (if (< n 0) 0 (+ 1 (deep (1+ n)))))
(format t "stack ~a~%" (handler-case (deep 0) (storage-condition () :caught)))
(format t "null ~a~%" (handler-case (sb-sys:sap-ref-8 (sb-sys:int-sap 16) 0) (error () :caught)))
(dotimes (i 3) (gc)) (format t "gc after ~a~%" (handler-case (deep 0) (storage-condition () :caught)))
(gc) (require :asdf)
(format t "asdf ~a~%" (uiop:symbol-call :asdf :asdf-version))
(uiop:symbol-call :asdf :initialize-source-registry)
(format t "local ~a~%" (sb-ext:posix-getenv "LOCALAPPDATA"))
(dolist (m '(:sb-posix :sb-bsd-sockets :sb-introspect)) (require m))
(format t "modules ok~%")
(finish-output)
(exit :code 3 :abort t)
L
cat > "$b/t.cmd" <<'C'
@echo off
E:
set PATH=E:\sbcl;%PATH%
cd \src
echo begin
sbcl --version
sbcl --script hello.lisp a b
sbcl --script build.lisp
HELLO.EXE c
sbcl --script winhello.lisp /T
sbcl --noinform < prompt.txt
sbcl --noinform --disable-debugger --load more.lisp
if errorlevel 3 echo status 3
echo end
C
{ tree "$root/target/sbcl" sbcl; tree "$b" src; } > "$b.man"
vm lisp 300 "$b/t.cmd" < "$b.man"
cat "$t/out"
has "^SBCL $ver"
has "Hello from SBCL $ver: 5050 ([23] arguments)"
[ "$(grep -ac "Hello from SBCL $ver: 5050" "$t/out")" = 2 ]
has '1267650600228229401496703205376'
has 'four threads: (500500 2001000 4501500 8002000)'
has 'ver says: The Operating System/2'
has 'winhello: a window with a title of 15 characters'
has '42$'
has 'TYPE-ERROR'
has '^gc (0 1 2 3)'
has '^stack CAUGHT'
has '^null CAUGHT'
has '^gc after CAUGHT'
has '^asdf 3'
has '^local .*Application Data'
has '^modules ok'
has '^status 3'
