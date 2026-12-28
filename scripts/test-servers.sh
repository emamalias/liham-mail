#!/bin/sh
# Throwaway mail servers on this computer for the engine's live tests:
#   scripts/test-servers.sh up
#   LIHAM_TEST_SERVERS=1 cargo test -p liham-engine --test live
#   scripts/test-servers.sh down
set -eu
case "${1:-}" in
up)
	conf="${XDG_RUNTIME_DIR:-/tmp}/liham-test-dovecot.conf"
	cat >"$conf" <<'C'
auth_allow_cleartext = yes
namespace inbox {
  mailbox Entwürfe {
    auto = create
  }
}
C
	podman run -d --replace --name liham-test-imap -e USER_PASSWORD='{plain}secret' \
		-p 127.0.0.1:31143:31143 -p 127.0.0.1:31993:31993 \
		-v "$conf:/etc/dovecot/conf.d/liham.conf:ro,Z" docker.io/dovecot/dovecot:latest >/dev/null
	podman run -d --replace --name liham-test-smtp -e MP_SMTP_AUTH_ACCEPT_ANY=1 -e MP_SMTP_AUTH_ALLOW_INSECURE=1 \
		-p 127.0.0.1:31025:1025 -p 127.0.0.1:31080:8025 docker.io/axllent/mailpit:latest >/dev/null
	;;
down) podman rm -f liham-test-imap liham-test-smtp >/dev/null ;;
*) echo "usage: $0 up|down" >&2; exit 2 ;;
esac
