#!/bin/sh
# The password comes from the environment (test/ssh-server/.env, not in the repo).
set -eu
if [ -z "${TEST_SSH_PASSWORD:-}" ]; then
  echo "TEST_SSH_PASSWORD is missing" >&2
  exit 1
fi
echo "tester:${TEST_SSH_PASSWORD}" | chpasswd >/dev/null
exec /usr/sbin/sshd -D -e
