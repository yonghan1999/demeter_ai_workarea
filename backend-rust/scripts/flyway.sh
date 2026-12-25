#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
case "${1:-}" in
  migrate|validate) ;;
  *) echo 'usage: scripts/flyway.sh migrate|validate' >&2; exit 2 ;;
esac
: "${FLYWAY_USER:?provide a dedicated migrator}" "${FLYWAY_URL:?provide a jdbc:postgresql: URL}"
case "$FLYWAY_URL" in jdbc:postgresql:*) ;; *) exit 2 ;; esac
exec flyway -locations="filesystem:$PWD/db/migration" -schemas=demeter -defaultSchema=demeter \
  -createSchemas=false -validateOnMigrate=true -validateMigrationNaming=true -cleanDisabled=true \
  -baselineOnMigrate=false -outOfOrder=false -connectRetries=2 "$1"
