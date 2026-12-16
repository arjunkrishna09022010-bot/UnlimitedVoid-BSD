# void-daemons — build and install targets (review finding L17: the repo had
# no install/packaging targets for the binaries).
#
#   make build        cargo build --release for the whole workspace
#   make test         cargo test --workspace (no FreeBSD needed: scripted
#                     executors prove WHICH argvs run, not that ZFS takes them)
#   make install      install the built binaries (DESTDIR/PREFIX honored)
#
# The rc script (release/overlay/usr-local/etc/rc.d/void-healthcheck) is NOT
# installed by this Makefile: on the real OS the scripted installer (or a
# future pkg) places it, because it must land inside every boot environment.

PREFIX      ?= /usr/local
DESTDIR     ?=
BIN_DIR      = $(DESTDIR)$(PREFIX)/bin
CARGO       ?= cargo

BINS = voidctl void-snap void-update

.PHONY: build test clippy install

build:
	$(CARGO) build --release

test:
	$(CARGO) test --workspace

clippy:
	$(CARGO) clippy --workspace --all-targets

install: build
	install -d $(BIN_DIR)
	for b in $(BINS); do \
		install -m 555 target/release/$$b $(BIN_DIR)/$$b; \
	done
	@echo "installed: $(BINS) -> $(BIN_DIR)"
	@echo "note: void-update is called by void-healthcheck as $(PREFIX)/bin/void-update"
