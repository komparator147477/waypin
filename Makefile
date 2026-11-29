# make && sudo make install       → /usr/local (binary, menu entry, login autostart)
# make install PREFIX=/usr DESTDIR=… → packaging (the PKGBUILD does this)

PREFIX     ?= /usr/local
SYSCONFDIR ?= /etc
DESTDIR    ?=
# Where `make` put the binary; packagers building elsewhere override it.
TARGET_DIR ?= target

APP_ID = io.github.komparator147477.waypin
BIN    = $(TARGET_DIR)/release/waypin

.PHONY: all install uninstall

all:
	cargo build --release --locked --target-dir "$(TARGET_DIR)"

install:
	@test -x "$(BIN)" || { echo "Run 'make' first."; exit 1; }
	install -Dm755 "$(BIN)" "$(DESTDIR)$(PREFIX)/bin/waypin"
	install -Dm644 data/$(APP_ID).desktop \
		"$(DESTDIR)$(PREFIX)/share/applications/$(APP_ID).desktop"
	# Same file name as the menu entry: the shortcut needs both to match.
	install -Dm644 data/$(APP_ID)-autostart.desktop \
		"$(DESTDIR)$(SYSCONFDIR)/xdg/autostart/$(APP_ID).desktop"
	install -Dm644 systemd/waypin.service \
		"$(DESTDIR)$(PREFIX)/lib/systemd/user/waypin.service"
	install -Dm644 README.md "$(DESTDIR)$(PREFIX)/share/doc/waypin/README.md"

uninstall:
	rm -f "$(DESTDIR)$(PREFIX)/bin/waypin" \
		"$(DESTDIR)$(PREFIX)/share/applications/$(APP_ID).desktop" \
		"$(DESTDIR)$(SYSCONFDIR)/xdg/autostart/$(APP_ID).desktop" \
		"$(DESTDIR)$(PREFIX)/lib/systemd/user/waypin.service" \
		"$(DESTDIR)$(PREFIX)/share/doc/waypin/README.md"
	-rmdir "$(DESTDIR)$(PREFIX)/share/doc/waypin" 2>/dev/null
