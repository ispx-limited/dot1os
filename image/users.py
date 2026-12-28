#!/usr/bin/env python3
"""Writes the users of an image, one for each manager that is not root.

users.py <folder with managers>...   as /etc/passwd has them, on standard output

A manager in a later folder takes the place of one with the same name before it. Two managers
with the same user could read each other's files, so that is refused.

Python's standard library only.
"""

import json
import sys
from pathlib import Path


def users(folders):
    found = {}
    for file in (file for folder in folders for file in sorted(Path(folder).glob("*.json"))):
        try:
            about = json.loads(file.read_text())
            name, user = about["name"], about.get("user")
        except (ValueError, KeyError, AttributeError, TypeError):
            continue  # The core leaves it out too, and says why.
        found[name] = user
    found = {name: user for name, user in found.items() if user}
    for name, user in found.items():
        same = [other for other in found if found[other] == user]
        if len(same) > 1:
            sys.exit(f"{' and '.join(same)} have the same user, {user}. Each needs its own")
    return found


if __name__ == "__main__":
    print("root:x:0:0:root:/root:/bin/sh")
    for name, user in users(sys.argv[1:]).items():
        print(f"{name}:x:{user}:{user}::/:")
