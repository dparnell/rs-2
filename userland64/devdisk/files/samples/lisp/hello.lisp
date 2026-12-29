;;; sbcl --script hello.lisp one two
(defun sum (n) (loop for i from 1 to n sum i))

(defun main ()
  (format t "Hello from ~a ~a: ~d (~d arguments)~%"
          (lisp-implementation-type) (lisp-implementation-version)
          (sum 100) (length (rest sb-ext:*posix-argv*)))
  ;; Whole numbers have no limit.
  (format t "2^100 = ~d~%" (expt 2 100))
  ;; Threads.
  (let ((threads (loop for k from 1 to 4
                       collect (let ((k k)) (sb-thread:make-thread (lambda () (sum (* k 1000))))))))
    (format t "four threads: ~a~%" (mapcar #'sb-thread:join-thread threads)))
  ;; What an OS/2 command prints.
  (format t "ver says: ~a~%"
          (string-trim '(#\Return #\Newline #\Space)
                       (with-output-to-string (s)
                         (sb-ext:run-program (sb-ext:posix-getenv "COMSPEC") '("/C" "ver") :output s)))))

;; (build.lisp makes a program of this file and starts MAIN itself.)
(unless (find :building *features*) (main))
