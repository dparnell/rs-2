;;; sbcl --script pmhello.lisp      a Presentation Manager window in Lisp
;;; (/T: it closes after a second.)
;;; OS/2's functions are there by their names: DosBeep, WinDrawText...

(defmacro defpm (name result &rest args)
  "NAME of PMWIN, as a Lisp function of the same name."
  `(define-alien-routine (,name ,(intern (string-upcase name))) ,result
     ,@(loop for (arg type) in args collect (list arg type))))
(defmacro defconstants (&rest pairs)
  `(progn ,@(loop for (name value) on pairs by #'cddr collect `(defconstant ,name ,value))))

(define-alien-type ulong (unsigned 32))
(define-alien-type handle (unsigned 32))
(define-alien-type mparam (unsigned 64))
(define-alien-type nil (struct rectl (left (signed 32)) (bottom (signed 32)) (right (signed 32)) (top (signed 32))))
(define-alien-type nil (struct qmsg (hwnd handle) (msg ulong) (mp1 mparam) (mp2 mparam)
                                    (time ulong) (x (signed 32)) (y (signed 32)) (reserved ulong)))

(defpm "WinInitialize" handle (options ulong))
(defpm "WinCreateMsgQueue" handle (hab handle) (size (signed 32)))
(defpm "WinRegisterClass" ulong (hab handle) (name c-string) (proc system-area-pointer) (style ulong) (extra ulong))
(defpm "WinCreateStdWindow" handle (parent handle) (style ulong) (flags (* ulong)) (class c-string) (title c-string)
  (client-style ulong) (module handle) (id ulong) (client (* handle)))
(defpm "WinStartTimer" ulong (hab handle) (hwnd handle) (id ulong) (ms ulong))
(defpm "WinGetMsg" ulong (hab handle) (msg (* (struct qmsg))) (hwnd handle) (first ulong) (last ulong))
(defpm "WinDispatchMsg" mparam (hab handle) (msg (* (struct qmsg))))
(defpm "WinPostMsg" ulong (hwnd handle) (msg ulong) (mp1 mparam) (mp2 mparam))
(defpm "WinDefWindowProc" mparam (hwnd handle) (msg ulong) (mp1 mparam) (mp2 mparam))
(defpm "WinBeginPaint" handle (hwnd handle) (hps handle) (rect (* (struct rectl))))
(defpm "WinEndPaint" ulong (hps handle))
(defpm "WinQueryWindowRect" ulong (hwnd handle) (rect (* (struct rectl))))
(defpm "WinFillRect" ulong (hps handle) (rect (* (struct rectl))) (color (signed 32)))
(defpm "WinDrawText" (signed 32) (hps handle) (length (signed 32)) (text c-string) (rect (* (struct rectl)))
  (foreground (signed 32)) (background (signed 32)) (flags ulong))
(defpm "WinDestroyWindow" ulong (hwnd handle))
(defpm "WinDestroyMsgQueue" ulong (hmq handle))
(defpm "WinTerminate" ulong (hab handle))

(defconstants
  hwnd-desktop 1  ws-visible #x80000000  cs-sizeredraw 4
  wm-paint #x23  wm-timer #x24  wm-close #x29
  clr-white -2  clr-darkblue 9  dt-center #x100  dt-vcenter #x400
  ;; title bar, system menu, sizing border, minimize and maximize, a
  ;; position from the shell, an entry in the window list
  fcf-window (logior 1 2 8 #x30 #x400 #x800))

;; The window procedure: PM calls it, as if it were written in C.
(define-alien-callable client mparam ((hwnd handle) (msg ulong) (mp1 mparam) (mp2 mparam))
  (cond ((= msg wm-paint)
         (with-alien ((rect (struct rectl)))
           (let ((hps (winbeginpaint hwnd 0 nil)))
             (winquerywindowrect hwnd (addr rect))
             (winfillrect hps (addr rect) clr-white)
             (windrawtext hps -1 "Hello from Lisp!" (addr rect) clr-darkblue clr-white (logior dt-center dt-vcenter))
             (winendpaint hps)))
         0)
        ((= msg wm-timer) (winpostmsg hwnd wm-close 0 0) 0)
        (t (windefwindowproc hwnd msg mp1 mp2))))

(defun main ()
  (let* ((hab (wininitialize 0))
         (hmq (wincreatemsgqueue hab 0)))
    (when (zerop hmq) (error "No Presentation Manager here"))
    (winregisterclass hab "LispHello" (alien-sap (alien-callable-function 'client)) cs-sizeredraw 0)
    (with-alien ((flags ulong fcf-window) (client handle) (msg (struct qmsg)))
      (let ((frame (wincreatestdwindow hwnd-desktop ws-visible (addr flags) "LispHello" "Lisp" 0 0 0 (addr client))))
        (when (member "/T" sb-ext:*posix-argv* :test #'string-equal)
          (winstarttimer hab client 1 1000))
        (loop until (zerop (wingetmsg hab (addr msg) 0 0 0))
              do (windispatchmsg hab (addr msg)))
        (format t "pmhello: ~:[no window~;the window was open~]~%" (plusp frame))
        (windestroywindow frame)))
    (windestroymsgqueue hmq)
    (winterminate hab)))

(main)
