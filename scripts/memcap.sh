#!/bin/bash
# memcap.sh <limit-MB> <command> [args...]
#
# Run a command with a ceiling on the resident memory of its whole process tree.
# macOS does not enforce `ulimit -v`, and some of this project's tools (Kani's
# CBMC solver above all) can grow by 100+ MB a second until the machine locks
# up. This samples the tree's total RSS every 0.5 s and kills the tree if it
# passes the limit.
#
# Exit status: the command's own, or 137 if it was killed for memory. Prints
# one line to stderr: "memcap: peak N MB of LIMIT MB" (and "KILLED" if so).
limit=$1; shift
"$@" &
root=$!
tree() { echo "$1"; for c in $(pgrep -P "$1"); do tree "$c"; done; }
kill_tree() { for p in $(tree "$root"); do kill -9 "$p" 2>/dev/null; done; }
trap 'kill_tree; exit 130' INT TERM
peak=0; killed=0
while kill -0 "$root" 2>/dev/null; do
  pids=$(tree "$root" | paste -sd, -)
  rss=$(ps -o rss= -p "$pids" 2>/dev/null | awk '{s+=$1} END {print int(s/1024)}')
  rss=${rss:-0}
  [ "$rss" -gt "$peak" ] && peak=$rss
  if [ "$rss" -gt "$limit" ]; then killed=1; kill_tree; break; fi
  sleep 0.5
done
wait "$root" 2>/dev/null; st=$?
if [ $killed = 1 ]; then
  echo "memcap: KILLED at ${peak} MB, over the ${limit} MB limit: $*" >&2
  exit 137
fi
echo "memcap: peak ${peak} MB of ${limit} MB" >&2
exit $st
