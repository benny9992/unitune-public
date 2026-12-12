#!/bin/bash
# Runs a command; if it fails, the last lines of its output become one
# error note on the run, so the reason shows without opening the log.
log="$(mktemp)"
"$@" 2>&1 | tee "$log"
status=${PIPESTATUS[0]}
if [ "$status" != 0 ]; then
    message="$(tail -n 40 "$log" | sed -e 's/%/%25/g' | awk 'BEGIN{ORS="%0A"} {print}')"
    echo "::error title=Failed ($status)::$message"
fi
rm -f "$log"
exit "$status"
