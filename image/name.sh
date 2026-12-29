#!/bin/sh
# The first part of the name of every image that is built from this tree: `dot1os`, or in a worktree
# `dot1os-` and the name of its folder. So two trees on one machine never use each other's kernel or router.
here=$(cd "$(dirname "$0")/.." && pwd)
case $(basename "$(dirname "$here")") in
.worktrees) echo "dot1os-$(basename "$here" | tr 'A-Z_' 'a-z-')" ;;
*) echo dot1os ;;
esac
