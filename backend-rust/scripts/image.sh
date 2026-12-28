#!/bin/sh
# Linux only. Stage the locked release binary and its dynamic runtime from the
# same build host. Do not send the checkout or cargo cache to the Docker daemon.
set -eu
cd "$(dirname "$0")/.."
cargo build --locked --release
work=$(mktemp -d "$PWD/target/image.XXXXXXXX")
trap 'python3 -c "import shutil,sys; shutil.rmtree(sys.argv[1])" "$work"' EXIT
root="$work/rootfs"
mkdir -p "$root"
install -m 0555 target/release/demeter "$root/demeter"
ldd target/release/demeter > "$work/dependencies"
if grep -q 'not found' "$work/dependencies"; then echo "missing runtime library" >&2; exit 1; fi
awk '/=> \// {print $3} $1 ~ /^\// {print $1}' "$work/dependencies" |
while read -r path; do
    case "$path" in /lib/*|/lib64/*|/usr/lib/*) ;; *) exit 1 ;; esac
    install -D -m 0555 "$path" "$root$path"
done
cp Dockerfile "$work/"
if [ "${1:-}" = "--bundle" ]; then
    # A remote daemon only receives this allowlisted context, never the checkout.
    tar -C "$work" -czf "$2" Dockerfile rootfs
    exit 0
fi
docker build --network=none -t "${DEMETER_IMAGE:-demeter-rust:local}" "$work"
