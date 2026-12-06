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
	./$(BIN) create test --bundle ./scripts/bundle