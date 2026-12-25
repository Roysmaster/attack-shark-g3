# Build and install g3ctl, the desktop app and the kernel module.
#
#   make                       build the programs (needs Rust)
#   sudo make install          install them
#   sudo make install-dkms     install the kernel module source for DKMS
#
# Packagers: DESTDIR, PREFIX and UDEVDIR are respected. UI=0 skips the app.

VERSION := $(shell sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)
PREFIX ?= /usr/local
# udev and DKMS only search fixed locations, so these do not follow PREFIX.
UDEVDIR ?= /usr/lib/udev/rules.d
DKMSDIR ?= /usr/src
CARGO ?= cargo
CARGO_TARGET_DIR ?= target
UI ?= 1

APP_ID := io.github.attackshark.G3Settings
RELEASE := $(CARGO_TARGET_DIR)/release
GENERATED := $(CARGO_TARGET_DIR)/generated
BINDIR := $(DESTDIR)$(PREFIX)/bin
DATADIR := $(DESTDIR)$(PREFIX)/share
MODULE_SRC := $(DESTDIR)$(DKMSDIR)/hid-attack-shark-$(VERSION)

ifeq ($(UI),1)
FEATURES := --features ui
endif

all: build

build:
	$(CARGO) build --release --locked $(FEATURES) --target-dir "$(CARGO_TARGET_DIR)"
	mkdir -p "$(GENERATED)"
	"$(RELEASE)/g3ctl" man > "$(GENERATED)/g3ctl.1"
	for shell in bash fish zsh; do \
		"$(RELEASE)/g3ctl" completions $$shell > "$(GENERATED)/g3ctl.$$shell" || exit 1; \
	done

module:
	$(MAKE) -C kernel

check: check-version
	$(CARGO) fmt --check
	$(CARGO) clippy --locked --all-targets $(FEATURES) -- -D warnings
	$(CARGO) test --locked $(FEATURES)

check-version:
	@grep -q '^PACKAGE_VERSION="$(VERSION)"$$' kernel/dkms.conf || \
		{ echo "kernel/dkms.conf does not match version $(VERSION)" >&2; exit 1; }

install:
	@test -x "$(RELEASE)/g3ctl" || { echo "run 'make' first, as your normal user" >&2; exit 1; }
	install -Dm755 "$(RELEASE)/g3ctl" "$(BINDIR)/g3ctl"
	install -Dm644 "$(GENERATED)/g3ctl.1" "$(DATADIR)/man/man1/g3ctl.1"
	install -Dm644 "$(GENERATED)/g3ctl.bash" "$(DATADIR)/bash-completion/completions/g3ctl"
	install -Dm644 "$(GENERATED)/g3ctl.fish" "$(DATADIR)/fish/vendor_completions.d/g3ctl.fish"
	install -Dm644 "$(GENERATED)/g3ctl.zsh" "$(DATADIR)/zsh/site-functions/_g3ctl"
	install -Dm644 udev/70-attack-shark-g3.rules "$(DESTDIR)$(UDEVDIR)/70-attack-shark-g3.rules"
ifeq ($(UI),1)
	install -Dm755 "$(RELEASE)/g3-settings" "$(BINDIR)/g3-settings"
	install -Dm644 ui/$(APP_ID).desktop "$(DATADIR)/applications/$(APP_ID).desktop"
	install -Dm644 ui/$(APP_ID).metainfo.xml "$(DATADIR)/metainfo/$(APP_ID).metainfo.xml"
	install -Dm644 ui/$(APP_ID).svg "$(DATADIR)/icons/hicolor/scalable/apps/$(APP_ID).svg"
endif

install-dkms: check-version
	install -Dm644 -t "$(MODULE_SRC)" kernel/hid-attack-shark.c kernel/Kbuild kernel/Makefile kernel/dkms.conf

uninstall:
	rm -f "$(BINDIR)/g3ctl" "$(BINDIR)/g3-settings" \
		"$(DATADIR)/man/man1/g3ctl.1" \
		"$(DATADIR)/bash-completion/completions/g3ctl" \
		"$(DATADIR)/fish/vendor_completions.d/g3ctl.fish" \
		"$(DATADIR)/zsh/site-functions/_g3ctl" \
		"$(DESTDIR)$(UDEVDIR)/70-attack-shark-g3.rules" \
		"$(DATADIR)/applications/$(APP_ID).desktop" \
		"$(DATADIR)/metainfo/$(APP_ID).metainfo.xml" \
		"$(DATADIR)/icons/hicolor/scalable/apps/$(APP_ID).svg"

.PHONY: all build module check check-version install install-dkms uninstall
