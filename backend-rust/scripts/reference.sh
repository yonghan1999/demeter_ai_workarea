#!/bin/sh
# Keep Java output out of the original checkout. JDK 17 and the Maven wrapper are test-only.
set -eu
cd "$(dirname "$0")/.."
mkdir -p target
work=$(mktemp -d "$PWD/target/java.XXXXXXXX")
trap 'python3 -c "import shutil,sys; shutil.rmtree(sys.argv[1])" "$work"' EXIT
git -C .. archive --format=tar HEAD:backend pom.xml .mvn/wrapper mvnw src/main src/test/resources > "$work/source.tar"
tar xf "$work/source.tar" -C "$work"
(
    cd "$work"
    ./mvnw --batch-mode --no-transfer-progress -DskipTests package "$@"
)
JAVA_REFERENCE_DIR="$work" scripts/sandbox.sh diff
