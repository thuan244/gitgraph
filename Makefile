# Thin wrapper over install.sh, for people who reach for make.
PREFIX ?= $(HOME)/.local

.PHONY: all build install uninstall test check clean

all: build

build:
	cargo build --release --locked

test:
	cargo test

check:
	cargo clippy --all-targets -- -D warnings
	cargo fmt --check

install:
	./install.sh --prefix "$(PREFIX)"

uninstall:
	./install.sh --prefix "$(PREFIX)" --uninstall

clean:
	cargo clean
