#!/bin/bash
# The real launchd or systemd service, in the runner's own home folder: `init` turns it on, the
# service does a run by itself, `off` removes it. Only for CI machines, which are thrown away.
set -euo pipefail
[ "${GITHUB_ACTIONS:-}" = true ] || { echo "CI only: this installs a service in your home folder" >&2; exit 1; }

bin="$HOME/librarian-service-test"
mkdir -p "$bin"
cp target/debug/librarian "$bin/"
lib="$bin/librarian"
export CI= LIBRARIAN_NO_UPDATE_CHECK=1 XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
log="$HOME/.local/share/librarian/background.log"

"$lib" init
"$lib" background status
service=$("$lib" background status --json | sed -n 's/^  "service": "\(.*\)",*$/\1/p')
want=$([ "$(uname)" = Darwin ] && echo launchd || echo systemd)
[ "$service" = "$want" ] || { echo "service is '$service', expected $want" >&2; exit 1; }

for _ in $(seq 60); do
  grep -q "skills: ok" "$log" 2>/dev/null && break
  sleep 1
done
cat "$log"
grep -q "skills: ok" "$log"
"$lib" background status --check

"$lib" background off
if [ "$want" = launchd ]; then
  ! launchctl print "gui/$(id -u)/com.github.techguysservers.librarian" >/dev/null 2>&1
else
  ! systemctl --user is-active librarian-background.timer
fi
echo "The service started, ran and was removed."
