#!/usr/bin/env bash
# Construye el paquete .deb en target/debian/. Es el mismo esquema que el de YT-MPV.
#
# Uso: packaging/build-deb.sh
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

NAME=tdownloader
VERSION="$(sed -n 's/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -1)"
ARCH="$(dpkg --print-architecture)"
MAINTAINER="${MAINTAINER:-TDownloader <tdownloader@localhost>}"
OUT="$PWD/target/debian"
PKG="$OUT/${NAME}_${VERSION}_${ARCH}"

cargo build --release --locked -p "$NAME"

rm -rf "$PKG"
install -Dm755 "target/release/$NAME" "$PKG/usr/bin/$NAME"
install -Dm644 "packaging/$NAME.desktop" "$PKG/usr/share/applications/$NAME.desktop"
install -Dm644 "crates/app/ui/$NAME.svg" "$PKG/usr/share/icons/hicolor/scalable/apps/$NAME.svg"

# dpkg-shlibdeps necesita un debian/control; se usa uno temporal.
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
mkdir -p "$TMP/debian"
printf 'Source: %s\n\nPackage: %s\nArchitecture: any\n' "$NAME" "$NAME" > "$TMP/debian/control"
SHLIBS="$(cd "$TMP" && dpkg-shlibdeps -O --ignore-missing-info "$PKG/usr/bin/$NAME" 2>"$TMP/err" \
    | sed -n 's/^shlibs:Depends=//p')" || { cat "$TMP/err" >&2; exit 1; }
# La ventana carga estas con dlopen, así que dpkg-shlibdeps no las ve.
GUI_LIBS="libxkbcommon0, libxkbcommon-x11-0, libx11-6, libx11-xcb1, libxcb1, libxcursor1, libxi6, libxrender1, libwayland-client0"

mkdir -p "$PKG/DEBIAN"
cat > "$PKG/DEBIAN/control" <<EOF
Package: $NAME
Version: $VERSION
Architecture: $ARCH
Maintainer: $MAINTAINER
Installed-Size: $(du -sk --exclude=DEBIAN "$PKG" | cut -f1)
Depends: $GUI_LIBS${SHLIBS:+, $SHLIBS}
Recommends: xdg-desktop-portal-gtk | xdg-desktop-portal-backend, pkexec
Section: net
Priority: optional
Description: buscador y gestor de descargas de cómics de tus chats de Telegram
 Indexa los cómics que se comparten en tus chats, los encuentra al momento por
 título, número o argumento, y los descarga. La interfaz (Slint) sigue el tema
 GTK, las fuentes, los iconos y el modo claro u oscuro del escritorio.
EOF
(cd "$PKG" && find usr -type f -exec md5sum {} + | sort -k2) > "$PKG/DEBIAN/md5sums"
chmod 644 "$PKG/DEBIAN/control" "$PKG/DEBIAN/md5sums"
dpkg-deb --root-owner-group --build -Zxz "$PKG" "$OUT/" >/dev/null
echo "$OUT/${NAME}_${VERSION}_${ARCH}.deb"
