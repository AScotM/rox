CARGO ?= cargo
PREFIX ?= /usr/local
DESTDIR ?=
BINARY := target/release/rox

.PHONY: all build test lint fmt check install clean

all: build

build:
	$(CARGO) build --release --locked --offline

test:
	$(CARGO) test --locked --offline

lint:
	$(CARGO) clippy --locked --offline --all-targets -- -D warnings

fmt:
	$(CARGO) fmt --all -- --check

check: test lint fmt

install: build
	install -d "$(DESTDIR)$(PREFIX)/bin"
	install -m 0755 $(BINARY) "$(DESTDIR)$(PREFIX)/bin/rox"

clean:
	$(CARGO) clean
