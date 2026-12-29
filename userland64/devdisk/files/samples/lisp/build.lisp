;;; sbcl --script build.lisp      makes HELLO.EXE of hello.lisp: a program
;;; with the whole of SBCL in it (about 40 MB) that needs no other file.
(push :building *features*)
(load (compile-file "hello.lisp"))
(sb-ext:save-lisp-and-die "HELLO.EXE" :executable t :save-runtime-options t
                          :toplevel (lambda () (main) (finish-output) (sb-ext:exit)))
