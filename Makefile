# Build, run and release. Dev tools come from mise (mise install), not from make.
# Recipes are single commands, so they also run when make uses cmd.exe.

CARGO ?= cargo
ARGS  ?=

.DEFAULT_GOAL := help
.PHONY: help build release run test test-live fmt fmt-check lint check install clean

help:
	$(info Targets:)
	$(info   build      debug build)
	$(info   release    optimized build in target/release)
	$(info   run        run the app; pass arguments with ARGS="--user bento")
	$(info   test       offline tests)
	$(info   test-live  tests that call the live registry)
	$(info   fmt        format the code)
	$(info   fmt-check  fail if the code is not formatted)
	$(info   lint       clippy with warnings as errors)
	$(info   check      fmt-check, lint and test)
	$(info   install    cargo install into ~/.cargo/bin)
	$(info   clean      remove build output)
	$(info Dev tools: mise install, then mise run doctor)
	@:

build:
	$(CARGO) build

release:
	$(CARGO) build --release

run:
	$(CARGO) run -- $(ARGS)

test:
	$(CARGO) test

test-live:
	$(CARGO) test -- --ignored

fmt:
	$(CARGO) fmt

fmt-check:
	$(CARGO) fmt --check

lint:
	$(CARGO) clippy --all-targets -- -D warnings

check: fmt-check lint test

install:
	$(CARGO) install --path .

clean:
	$(CARGO) clean
