PREFIX ?= $(HOME)/.local
RELEASE_DIR = $(if $(CARGO_TARGET_DIR),$(CARGO_TARGET_DIR),target)/release

.PHONY: build test lint install install-icons

build:
	HERDR_SOURCE_FORK=1 just build

test:
	just test

lint:
	just lint

install: build
	install -d "$(PREFIX)/bin"
	install -m 755 "$(RELEASE_DIR)/herdr" "$(PREFIX)/bin/herdr"

install-icons:
	sh scripts/install_sidebar_icon_font.sh "$(FONT_DIR)"
