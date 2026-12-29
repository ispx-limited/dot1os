# The time. Read by scripts/lab.sh. A container has the clock of this machine, which is not ours to set.
until_so isp 'chronyc -n clients | grep -q "^203.0.113.9 "' "the router asks the provider's server what time it is"
never isp 'chronyc -n clients | grep -q "^172.31"' "and only from the address that the provider gave it"
until_so cpe 'grep -q "^CapEff:.*0000000000000000$" /proc/$(ps | grep "[/]dot1os time" | sed "s/^ *//; s/ .*//")/status' "and has no right to set the clock"
