BIN = target/debug/cage

.PHONY: env env-clean build run

env:
	./scripts/setup-vm.sh

env-clean:
	./scripts/clean-vm.sh

build:
	cargo build

ARGS ?=

run: build
	sudo ./$(BIN) $(ARGS)

create: build
	rm -rf /tmp/cage/test
	./$(BIN) create test --bundle ./scripts/bundle

start: build
	./$(BIN) start test

state: build
	./$(BIN) state test