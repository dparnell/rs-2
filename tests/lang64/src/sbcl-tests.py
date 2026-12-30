"""SBCL's tests for rs2 (../sbcl-tests.sh): pathnames there are as on Windows."""
import re
import sys

for name in ("filesys.pure.lisp", "pathnames.pure.lisp"):
    path = f"{sys.argv[1]}/{name}"
    s = open(path, encoding="utf-8").read()
    # Not these: files have an author, and there are no "\\?\" names.
    keep = re.search(r"\(with-test \(:name \(file-author stringp\)\).*?(?=\(with-test)", s, re.S)
    if keep:
        s = s.replace(keep[0], "@@KEEP@@")
    s = s.replace(":long-file-name :skipped-on (not :win32)", ":long-file-name :skipped-on (not :long-names)")
    s = re.sub(r"#([+-])win32\b", r"#\1(or win32 rs2)", s)
    s = re.sub(r"\(not :win32\)", "(not (or :win32 :rs2))", s)
    s = re.sub(r"(:fails-on|:skipped-on) :win32", r"\1 (or :win32 :rs2)", s)
    if keep:
        s = s.replace("@@KEEP@@", keep[0])
    # But "a//b" is "a/b", as on Unix.
    s = s.replace(
        "              (substitute #\\\\ #\\/ s)\n              #+unix\n",
        "              (let* ((s (substitute #\\\\ #\\/ s)) (p (search \"\\\\\\\\\" s :start2 (min 1 (length s)))))\n"
        "                (if p (canon (concatenate 'string (subseq s 0 p) (subseq s (1+ p)))) s))\n"
        "              #-(or win32 rs2)\n",
    )
    open(path, "w", encoding="utf-8").write(s)
