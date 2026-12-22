#!/usr/bin/env bash
set -euo pipefail
umask 022

tag=${1:?Usage: scripts/linux-packages.sh v0.1.2 amd64|arm64 output-directory}
arch=${2:?Architecture is required}
out=${3:?Output directory is required}
[[ $tag =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ && -d $out ]]
version=${tag#v}
case "$arch" in
    amd64) machine=x86-64 cpu=x86_64 ;;
    arm64) machine=aarch64 cpu=aarch64 ;;
    *) exit 2 ;;
esac
bin="${CARGO_TARGET_DIR:-target}/release/ferrodeck"
file "$bin" | grep "ELF 64-bit.*$machine"
out=$(realpath "$out")
summary='Music player with a compact deck and a ten-band equalizer'
detail='Play local audio and music from connected servers in the same queue.'
url=https://github.com/RiDDiX/ferrodeck
maintainer='RiDDiX <RiDDiX@users.noreply.github.com>'
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
root="$work/root"
install -Dm755 "$bin" "$root/usr/bin/ferrodeck"
install -Dm644 apps/desktop/ferrodeck.svg "$root/usr/share/icons/hicolor/scalable/apps/ferrodeck.svg"
mkdir -p "$root/usr/share/applications" "$root/usr/share/doc/ferrodeck"
{
    printf 'FerroDeck is licensed under the MIT License or the Apache License 2.0, at your option.\n'
    printf 'The embedded B612 Mono fonts are licensed under the SIL Open Font License 1.1.\n'
    printf 'The Opus decoder (libopus) is licensed under the BSD 3-Clause License.\n'
    for license in LICENSE-MIT LICENSE-APACHE apps/desktop/fonts/{OFL,OPUS}.txt; do
        printf '\n%s\n\n' '----------------------------------------------------------------------'
        cat "$license"
    done
} > "$root/usr/share/doc/ferrodeck/copyright"
cat > "$root/usr/share/applications/ferrodeck.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=FerroDeck
Exec=ferrodeck %F
Icon=ferrodeck
Categories=AudioVideo;Audio;Player;
MimeType=audio/flac;audio/mpeg;audio/ogg;audio/mp4;audio/x-wav;audio/x-opus+ogg;audio/x-aiff;audio/x-caf;audio/x-matroska;audio/mp2;
EOF
size=$(du -sb "$root/usr" | cut -f1)

# Debian and Ubuntu
mkdir "$root/DEBIAN"
cat > "$root/DEBIAN/control" <<EOF
Package: ferrodeck
Version: $version
Architecture: $arch
Section: sound
Priority: optional
Maintainer: $maintainer
Homepage: $url
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Depends: libc6 (>= 2.39), libgcc-s1, libasound2t64, libfontconfig1, libx11-6, libxcursor1, libxi6, libxrandr2, libxkbcommon-x11-0, libwayland-client0
Recommends: xdg-desktop-portal
Description: $summary
 $detail
EOF
deb="$out/ferrodeck-$tag-linux-$arch.deb"
dpkg-deb --build --root-owner-group -Zxz "$root" "$deb"
rm -r "$root/DEBIAN"
[[ $(dpkg-deb -f "$deb" Architecture) == "$arch" && $(dpkg-deb -f "$deb" Version) == "$version" ]]

# Fedora, openSUSE and other RPM distributions. Libraries loaded at runtime are listed by soname.
cat > "$work/ferrodeck.spec" <<EOF
Name: ferrodeck
Version: $version
Release: 1
Summary: $summary
License: (MIT OR Apache-2.0) AND OFL-1.1 AND BSD-3-Clause
URL: $url
Requires: libX11.so.6()(64bit)
Requires: libXcursor.so.1()(64bit)
Requires: libXi.so.6()(64bit)
Requires: libXrandr.so.2()(64bit)
Requires: libxkbcommon-x11.so.0()(64bit)
Requires: libwayland-client.so.0()(64bit)
Recommends: xdg-desktop-portal
%global __os_install_post %{nil}
%global debug_package %{nil}

%description
$detail

%install
cp -a "$root/usr" %{buildroot}/

%files
/usr/bin/ferrodeck
/usr/share/applications/ferrodeck.desktop
/usr/share/icons/hicolor/scalable/apps/ferrodeck.svg
/usr/share/doc/ferrodeck
EOF
rpm="$out/ferrodeck-$tag-linux-$cpu.rpm"
rpmbuild -bb --quiet --target "$cpu" --define "_topdir $work/rpm" --define '_build_id_links none' \
    --define '_rpmfilename ferrodeck.rpm' "$work/ferrodeck.spec"
mv "$work/rpm/RPMS/ferrodeck.rpm" "$rpm"
[[ $(rpm -qp --qf '%{ARCH} %{VERSION}' "$rpm") == "$cpu $version" ]]

# Arch Linux, packed like makepkg
cat > "$root/.PKGINFO" <<EOF
pkgname = ferrodeck
pkgbase = ferrodeck
pkgver = $version-1
pkgdesc = $summary
url = $url
builddate = $(date +%s)
packager = $maintainer
size = $size
arch = $cpu
license = MIT OR Apache-2.0
license = OFL-1.1
license = BSD-3-Clause
depend = glibc
depend = gcc-libs
depend = alsa-lib
depend = fontconfig
depend = libx11
depend = libxcursor
depend = libxi
depend = libxrandr
depend = libxkbcommon-x11
depend = wayland
optdepend = xdg-desktop-portal: file picker
EOF
pkg="$out/ferrodeck-$tag-linux-$cpu.pkg.tar.zst"
owner=(--uid 0 --gid 0 --uname root --gname root)
(
    cd "$root"
    LANG=C bsdtar -czf .MTREE --format=mtree "${owner[@]}" \
        --options='!all,use-set,type,uid,gid,mode,time,size,md5,sha256,link' .PKGINFO usr
    LANG=C bsdtar -cf - "${owner[@]}" .MTREE .PKGINFO usr | zstd -q -19 -T0 > "$pkg"
)
bsdtar -xOf "$pkg" .PKGINFO | grep -Fx "arch = $cpu"
