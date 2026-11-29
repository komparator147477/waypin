# Maintainer: Ivan Potiienko <contact@xxanqw.pp.ua>
pkgname=waypin
pkgver=0.3.0
pkgrel=1
pkgdesc="A clipboard viewer for Wayland/X11 with GTK3, written in Rust"
arch=('x86_64')
url="https://github.com/komparator147477/waypin"
license=('GPL3')
depends=('gtk3' 'gdk-pixbuf2' 'wl-clipboard')
makedepends=('cargo' 'git')
install="$pkgname.install"
optdepends=(
  'xclip: for X11 sessions'
  'xdg-desktop-portal: global shortcut on KDE Plasma, GNOME and other portal desktops'
)
source=("git+https://github.com/komparator147477/waypin.git#branch=restoring")
sha256sums=('SKIP')

build() {
  cd "$pkgname"
  # The default features include the global-shortcut daemon (--background).
  cargo build --release --locked --target-dir "$srcdir/target"
}

package() {
  cd "$pkgname"
  install -Dm755 "$srcdir/target/release/waypin" "$pkgdir/usr/bin/waypin"
  install -Dm644 data/io.github.komparator147477.waypin.desktop \
    "$pkgdir/usr/share/applications/io.github.komparator147477.waypin.desktop"
  # Same file name as the application entry: the portal needs both to agree.
  install -Dm644 data/io.github.komparator147477.waypin-autostart.desktop \
    "$pkgdir/etc/xdg/autostart/io.github.komparator147477.waypin.desktop"
  install -Dm644 systemd/waypin.service "$pkgdir/usr/lib/systemd/user/waypin.service"
  install -Dm644 README.md "$pkgdir/usr/share/doc/waypin/README.md"
}
