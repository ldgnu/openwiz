PREFIX ?= /usr/local
DESTDIR ?=
BINDIR = $(DESTDIR)$(PREFIX)/bin

.PHONY: build test lint install install-user install-scripts uninstall watch dev sway bg

build:
	cargo build --release --locked

test:
	cargo test

lint:
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings

install: build
	install -d "$(BINDIR)"
	install -m755 target/release/openwiz "$(BINDIR)/openwiz"

install-scripts:
	install -d "$(BINDIR)"
	install -m755 scripts/openwiz-bg.sh "$(BINDIR)/openwiz-bg.sh"

install-user: PREFIX := $(HOME)/.local
install-user: install install-scripts

uninstall:
	rm -f "$(BINDIR)/openwiz"

watch dev:
	scripts/dev-rebuild.sh

sway:
	scripts/install-sway.sh

bg:
	scripts/openwiz-bg.sh
