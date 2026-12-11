.DEFAULT_GOAL := help

UV ?= uv
CARGO ?= cargo
RUSTUP ?= rustup
TWINE ?= twine
APP ?= create-script-context
APP_DIR := apps/$(APP)
VENV := .venv
PY := $(VENV)/bin/python
DIST_DIR ?= dist/$(APP)
TARGET ?=
HOST_TARGET_PREFIX = $(shell uname -m)-unknown-linux
MUSL_TARGET = $(filter %-linux-musl,$(TARGET))
WHEEL_COMPATIBILITY = $(if $(MUSL_TARGET),musllinux_1_2,manylinux_2_28)
WHEEL_PREFIX = $(subst -,_,$(APP))

.PHONY: help
help:
	@echo "make install | lint | test | build APP=<name> | smoke APP=<name> | publish APP=<name>"
	@echo "build produces manylinux and musllinux wheels for the host, or one wheel with TARGET=<triple>."

.PHONY: install
install:
	@test -x "$(PY)" || $(UV) venv "$(VENV)"
	$(UV) pip install --python "$(PY)" 'maturin[zig]==1.16.0' 'ziglang==0.17.1' 'twine==7.0.0'

.PHONY: lint
lint:
	$(CARGO) fmt --all -- --check
	$(CARGO) clippy --locked --workspace --all-targets -- -D warnings

.PHONY: test
test:
	$(CARGO) test --locked --workspace

.PHONY: build
build:
ifeq ($(strip $(TARGET)),)
	@if command -v "$(RUSTUP)" >/dev/null 2>&1; then \
		"$(RUSTUP)" target add "$(HOST_TARGET_PREFIX)-gnu" "$(HOST_TARGET_PREFIX)-musl"; \
	fi
	$(MAKE) build TARGET="$(HOST_TARGET_PREFIX)-gnu"
	$(MAKE) build TARGET="$(HOST_TARGET_PREFIX)-musl"
else
	cd "$(APP_DIR)" && PATH="$(abspath $(VENV))/bin:$$PATH" "$(abspath $(VENV))/bin/maturin" build \
		--release --locked --zig --compatibility "$(WHEEL_COMPATIBILITY)" \
		--target "$(TARGET)" --out "$(abspath $(DIST_DIR))"
endif

.PHONY: smoke
smoke:
	@set -eu; \
	package_id=$$($(CARGO) pkgid --locked --package "$(APP)"); \
	version=$${package_id##*#}; \
	version=$${version##*@}; \
	wheel_version=$$("$(PY)" -c 'import sys; from packaging.version import Version; print(Version(sys.argv[1]))' "$$version"); \
	"$(VENV)/bin/twine" check --strict "$(DIST_DIR)/$(WHEEL_PREFIX)-$$wheel_version-"*.whl; \
	tmp=$$(mktemp -d); \
	trap 'rm -rf -- "$$tmp"' EXIT; \
	$(UV) venv --python "$(abspath $(PY))" "$$tmp"; \
	$(UV) pip install --python "$$tmp/bin/python" --no-index --only-binary=:all: \
		$(if $(MUSL_TARGET),--python-platform "$(MUSL_TARGET)") \
		--find-links "$(abspath $(DIST_DIR))" "$(APP)==$$wheel_version"; \
	"$$tmp/bin/$(APP)" --help; \
	if [ -f "$(APP_DIR)/smoke.py" ]; then \
		"$$tmp/bin/python" "$(APP_DIR)/smoke.py" "$$tmp/bin/$(APP)"; \
	fi

.PHONY: publish
publish:
	@set -eu; \
	set -- "$(DIST_DIR)"/$(WHEEL_PREFIX)-*-py3-none-m*linux_*.whl; \
	if [ ! -f "$$1" ]; then \
		echo "No $(APP) wheels found in $(DIST_DIR)." >&2; \
		exit 1; \
	fi; \
	command -v "$(TWINE)" >/dev/null || { echo "Twine not found on PATH." >&2; exit 1; }; \
	"$(TWINE)" check --strict "$$@"; \
	"$(TWINE)" upload --skip-existing "$$@"
