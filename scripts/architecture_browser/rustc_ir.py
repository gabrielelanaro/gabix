#!/usr/bin/env python3
"""Cargo workspace wrapper for emitting unoptimized LLVM IR with source locations."""
import os
import sys

args = sys.argv[1:]
for i, arg in enumerate(args):
    if arg.startswith("--emit=") and "link" in arg.split("=", 1)[1].split(","):
        args[i] += ",llvm-ir"
        args.extend(["-Ccodegen-units=1", "-Cdebuginfo=2"])
        break
os.execvp(args[0], args)
