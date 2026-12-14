#!/usr/bin/env python3
"""Executable GNU-derived acceptance backlog; exits nonzero while any gap remains.
This is intentionally NOT a passing-support claim or a replacement for check_lang.
"""
import argparse
import json
import subprocess
from bench import DEBUG_BINARY, gnu, read_form

CASES = {
    "&optional": "(funcall (lambda (a &optional b) (if b (+ a b) a)) 4)",
    "&rest": "(funcall (lambda (a &rest xs) (+ a (length xs))) 4 5 6)",
    "apply": "(apply '+ 1 (cons 2 (cons 3 nil)))",
    "catch/throw": "(catch 'exit (funcall (lambda () (throw 'exit 42))) 0)",
    "condition-case/signal": "(condition-case e (signal 'error (cons 2 nil)) (error (car (cdr e))))",
    "vector/aref": "(aref [3 7] 1)",
    "vector/aset": "(let ((v (vector 1 2))) (aset v 0 9) (aref v 0))",
    "string/aref": '(aref "abc" 1)',
    "string/aset": '(let ((s (copy-sequence "abc"))) (aset s 1 90) (aref s 1))',
    "assq": "(cdr (assq 'a (cons (cons 'a 7) nil)))",
    "plist-get": "(plist-get (cons 'a (cons 9 nil)) 'a)",
    "generalized-setf": "(let ((x (cons 1 nil))) (setf (car x) 9) (car x))",
    "generalized-cl-incf": "(let ((x (cons 1 nil))) (cl-incf (car x) 9) (car x))",
    "quoted-list": "(car '(4 5))",
}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default=DEBUG_BINARY)
    args = parser.parse_args()
    version = subprocess.check_output([gnu(), "-Q", "--batch", "--eval", "(princ emacs-version)"], text=True)
    assert version == "32.0.50", version
    rows = []
    for category, source in CASES.items():
        data = read_form(source).decode()
        expected = subprocess.check_output([gnu(), "-Q", "--batch", "--eval", "(require 'cl-lib)",
            "--eval", "(setq lexical-binding t)",
            "--eval", f"(prin1 (eval (read {json.dumps(source)}) t))"], text=True).strip()
        result = subprocess.run([args.binary], input=data, text=True, capture_output=True)
        ir = subprocess.run([args.binary, "--dump-ir"], input=data, text=True, capture_output=True)
        rows.append(dict(category=category, source=source, transport=json.loads(data), expected=expected,
            actual=result.stdout.strip(), error=result.stderr.strip(), ir=ir.stdout, ir_ok=ir.returncode == 0,
            passed=result.returncode == 0 and result.stdout.strip() == expected and ir.returncode == 0))
    for row in rows:
        print(f"{row['category']}: {'PASS' if row['passed'] else 'UNIMPLEMENTED'} GNU={row['expected']} {row['error']}")
    raise SystemExit(any(not row["passed"] for row in rows))

if __name__ == "__main__":
    main()
