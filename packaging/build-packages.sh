#!/usr/bin/env bash
# Builds real deb, rpm and Arch packages from the release binary.
# Runs without root. The 0.1.0 package is the headless reference core; it is
# not a Wayland session replacement (see KNOWN_LIMITATIONS.md).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
if [[ -x "$ROOT/.toolchain/cargo/bin/cargo" ]]; then
  export CARGO_HOME="$ROOT/.toolchain/cargo"
  export RUSTUP_HOME="$ROOT/.toolchain/rustup"
  export PATH="$CARGO_HOME/bin:$PATH"
fi

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
if [[ -z "$VERSION" ]]; then echo "cannot read workspace version" >&2; exit 1; fi
DIST="$ROOT/dist"
STAGE="$DIST/stage"
rm -rf "$DIST"
mkdir -p "$DIST" "$STAGE"

echo "==> building release binary"
cargo build --release --locked -p tridim-cli -p tridim-nested

echo "==> staging $STAGE"
install -Dm755 target/release/tridim "$STAGE/usr/bin/tridim"
install -Dm755 target/release/tridim-nested "$STAGE/usr/bin/tridim-nested"
install -Dm644 contrib/tridim.kdl "$STAGE/usr/share/tridim/tridim.kdl"
for f in video-pin arc-wall camera-inertia; do
  install -Dm644 "contrib/scripts/$f.rhai" "$STAGE/usr/share/tridim/scripts/$f.rhai"
done
install -Dm644 contrib/shaders/sky.wgsl "$STAGE/usr/share/tridim/shaders/sky.wgsl"
install -Dm644 packaging/tridim-headless.service \
  "$STAGE/usr/lib/systemd/user/tridim-headless.service"
install -Dm644 README.md "$STAGE/usr/share/doc/tridim/README.md"
install -Dm644 KNOWN_LIMITATIONS.md "$STAGE/usr/share/doc/tridim/KNOWN_LIMITATIONS.md"
install -Dm644 docs/HANDOVER.md "$STAGE/usr/share/doc/tridim/HANDOVER.md"
install -Dm644 CHANGELOG.md "$STAGE/usr/share/doc/tridim/CHANGELOG.md"
install -Dm644 SECURITY.md "$STAGE/usr/share/doc/tridim/SECURITY.md"
install -Dm644 LICENSE-MIT "$STAGE/usr/share/doc/tridim/LICENSE-MIT"
install -Dm644 LICENSE-APACHE "$STAGE/usr/share/doc/tridim/LICENSE-APACHE"
install -Dm644 contrib/preview.png "$STAGE/usr/share/doc/tridim/preview.png"
install -Dm644 contrib/wayland-preview.png "$STAGE/usr/share/doc/tridim/wayland-preview.png"
install -Dm644 contrib/nested-vm-preview.png "$STAGE/usr/share/doc/tridim/nested-vm-preview.png"
install -Dm644 contrib/drm-demo-vm.png "$STAGE/usr/share/doc/tridim/drm-demo-vm.png"
install -Dm644 contrib/kms-foot.png "$STAGE/usr/share/doc/tridim/kms-foot.png"
# Documentation: keep the normative set with the package.
install -d "$STAGE/usr/share/doc/tridim/docs"
cp docs/*.md "$STAGE/usr/share/doc/tridim/docs/"
install -Dm644 packaging/tridim.1 "$STAGE/usr/share/man/man1/tridim.1"
install -Dm644 packaging/tridim-nested.1 "$STAGE/usr/share/man/man1/tridim-nested.1"
gzip -9n "$STAGE/usr/share/man/man1/tridim.1" "$STAGE/usr/share/man/man1/tridim-nested.1"

DEB_ARCH="$(dpkg --print-architecture 2>/dev/null || echo amd64)"
RPM_ARCH="x86_64"
ARCH_ARCH="x86_64"
SIZE_KB="$(du -sk "$STAGE" | cut -f1)"

echo "==> building deb"
DEBROOT="$DIST/deb"
mkdir -p "$DEBROOT/DEBIAN"
sed -e "s|@VERSION@|$VERSION|g" -e "s|@ARCH@|$DEB_ARCH|g" \
  -e "s|@SIZE@|$SIZE_KB|g" packaging/deb-control.template > "$DEBROOT/DEBIAN/control"
( cd "$STAGE" && find . -type f -printf '%P\n' | sort | while read -r f; do
    printf '%s  %s\n' "$(md5sum "$f" | cut -d' ' -f1)" "$f"
  done ) > "$DEBROOT/DEBIAN/md5sums"
tar -czf "$DIST/control.tar.gz" -C "$DEBROOT" DEBIAN
tar --zstd -cf "$DIST/data.tar.zst" -C "$STAGE" .
printf '2.0\n' > "$DIST/debian-binary"
DEB="$DIST/tridim_${VERSION}_${DEB_ARCH}.deb"
ar rcs "$DEB" "$DIST/debian-binary" "$DIST/control.tar.gz" "$DIST/data.tar.zst"
rm -f "$DIST/control.tar.gz" "$DIST/data.tar.zst" "$DIST/debian-binary"

echo "==> building rpm"
RPMTOP="$DIST/rpmbuild"
mkdir -p "$RPMTOP"/{BUILD,BUILDROOT,RPMS,SOURCES,SPECS,SRPMS,tmp}
export TMPDIR="$RPMTOP/tmp"
rm -rf "$RPMTOP/SOURCES/stage"
cp -a "$STAGE" "$RPMTOP/SOURCES/stage"
rpmbuild -bb --quiet \
  --define "_topdir $RPMTOP" \
  --define "_sourcedir $RPMTOP/SOURCES" \
  --define "_tmppath $RPMTOP/tmp" \
  --define "_builddir $RPMTOP/BUILD" \
  --define "_buildrootdir $RPMTOP/BUILDROOT" \
  --define "debug_package %{nil}" \
  --define "dist %{nil}" \
  packaging/tridim.spec >/dev/null
RPM="$(find "$RPMTOP/RPMS" -name '*.rpm' | head -1)"
cp "$RPM" "$DIST/$(basename "$RPM")"

echo "==> building Arch package"
ARCHROOT="$DIST/archroot"
mkdir -p "$ARCHROOT"
cp -a "$STAGE/." "$ARCHROOT/"
PKGVER="$VERSION-1"
cat > "$ARCHROOT/.PKGINFO" <<PKGINFO
pkgname = tridim
pkgbase = tridim
pkgver = $PKGVER
pkgdesc = A spatial, touch-first 3D window manager for Linux/Wayland (reference core)
url = https://github.com/mappingAu/Tridim
builddate = $(date +%s)
packager = Tridim <mappinghq@outlook.com>
size = $(du -sb "$ARCHROOT" | cut -f1)
arch = $ARCH_ARCH
license = MIT
license = Apache-2.0
depend = glibc
depend = gcc-libs
depend = libxkbcommon
PKGINFO
# .MTREE is optional for pacman but useful; generate if bsdtar exists.
if command -v bsdtar >/dev/null 2>&1; then
  ( cd "$ARCHROOT" && bsdtar -czf .MTREE --format=mtree \
      --options='!all,use-set,type,uid,gid,mode,time,size,md5,sha256,link' \
      .PKGINFO usr ) || true
fi
ARCH_PKG="$DIST/tridim-${PKGVER}-${ARCH_ARCH}.pkg.tar.zst"
tar --zstd -cf "$ARCH_PKG" -C "$ARCHROOT" .PKGINFO .MTREE usr 2>/dev/null || \
  tar --zstd -cf "$ARCH_PKG" -C "$ARCHROOT" .PKGINFO usr
rm -rf "$ARCHROOT"

echo "==> source tarball"
tar --exclude='./target' --exclude='./.toolchain' --exclude='./dist' \
  --exclude='./packaging/build.log' -czf "$DIST/tridim-${VERSION}-source.tar.gz" \
  -C "$ROOT" Cargo.toml Cargo.lock README.md CHANGELOG.md SECURITY.md \
  KNOWN_LIMITATIONS.md LICENSE-MIT LICENSE-APACHE crates contrib examples \
  packaging docs scripts .github 2>/dev/null || true

echo "==> checksums and manifest"
( cd "$DIST" && sha256sum *.deb *.rpm *.pkg.tar.zst *.tar.gz > SHA256SUMS )
cat > "$DIST/MANIFEST.txt" <<MANIFEST
Tridim $VERSION — M0 reference core + M1 Wayland bootstrap
Built: $(date -u +%Y-%m-%dT%H:%M:%SZ)
Binary: $(file target/release/tridim | cut -d: -f2-)
Installed size: ${SIZE_KB} KiB (includes tridim and tridim-nested)
Artifacts:
$(cd "$DIST" && ls -1 *.deb *.rpm *.pkg.tar.zst)
Source: $(cd "$DIST" && ls -1 *-source.tar.gz)
Important: DRM/KMS and GPU/dmabuf are not implemented. tridim-nested is experimental (TD-025); it is validated under Xvfb and on KDE Plasma Wayland, but is not a DRM session. See KNOWN_LIMITATIONS.md.
MANIFEST
echo
ls -lh "$DIST"/*.deb "$DIST"/*.rpm "$DIST"/*.pkg.tar.zst "$DIST/SHA256SUMS"
echo
echo "verify:"
echo "  ar t $DIST/tridim_${VERSION}_${DEB_ARCH}.deb"
echo "  rpm -qpl $DIST/$(basename "$RPM")"
echo "  tar -tf $DIST/tridim-${PKGVER}-${ARCH_ARCH}.pkg.tar.zst"
