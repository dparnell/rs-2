;;; sbcl --script winhello.lisp      a window. SBCL here is a Windows
;;; program: it calls USER32 (which rs2 has), not Presentation Manager.
;;; With /T it only makes the window, asks for its title and ends.
(load-shared-object "user32.dll")

(define-alien-type handle unsigned-long-long)
(define-alien-type wide (c-string :external-format :utf-16le))

(define-alien-routine ("MessageBoxW" message-box) int (owner handle) (text wide) (title wide) (style unsigned-int))
(define-alien-routine ("CreateWindowExW" create-window) handle
  (ex-style unsigned-int) (class wide) (title wide) (style unsigned-int)
  (x int) (y int) (width int) (height int)
  (parent handle) (menu handle) (instance handle) (data handle))
(define-alien-routine ("GetWindowTextLengthW" window-text-length) int (window handle))
(define-alien-routine ("DestroyWindow" destroy-window) int (window handle))

(if (member "/T" sb-ext:*posix-argv* :test #'string-equal)
    (let ((w (create-window 0 "STATIC" "Hello from Lisp" 0 10 10 300 100 0 0 0 0)))
      (format t "winhello: a window with a title of ~d characters~%" (window-text-length w))
      (destroy-window w))
    (message-box 0 (format nil "Hello from ~a ~a" (lisp-implementation-type) (lisp-implementation-version)) "Lisp" 64))
