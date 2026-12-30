#!/bin/sh
# The kernel drops a setting that it cannot honour, and says nothing. This does.
bad=0
for file in "$@"; do
    while read -r line; do
        case "$line" in
            CONFIG_*=n|CPTCFG_*=n) grep -q "^${line%=n}=" .config && { echo "$file: ${line%=n} is still on"; bad=1; } ;;
            CONFIG_*|CPTCFG_*) grep -qxF "$line" .config || { echo "$file: not taken: $line"; bad=1; } ;;
        esac
    done < "$file"
done
exit $bad
