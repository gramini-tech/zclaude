#!/usr/bin/env python3
"""A compiler and archiver for scripts/windows-check.sh: makes each file it is asked for, empty."""

import os
import sys

OUTPUT = ("-Fo", "/Fo", "-Fe", "/Fe", "-out:", "/out:", "-OUT:", "/OUT:")


def words(arguments):
    """The arguments, with those of a response file in its place."""
    for argument in arguments:
        if argument.startswith("@") and os.path.exists(argument[1:]):
            with open(argument[1:], encoding="utf-8", errors="ignore") as file:
                yield from file.read().replace('"', "").split()
        else:
            yield argument


def main():
    given = list(words(sys.argv[1:]))
    if any(word in ("--version", "-v", "-?") for word in given):
        print("clang version 21.0.0\nTarget: x86_64-pc-windows-msvc")
        return
    made = [word[len(mark) :] for word in given for mark in OUTPUT if word.startswith(mark)]
    made += [after for word, after in zip(given, given[1:]) if word == "-o"]
    for path in filter(None, made):
        os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
        open(path, "ab").close()


if __name__ == "__main__":
    main()
