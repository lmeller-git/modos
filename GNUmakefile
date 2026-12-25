# Build system for the workspace (x86_64, UEFI via Limine).
#
# Host requirements: cargo (toolchain pinned in rust-toolchain.toml),
# qemu-system-x86_64, xorriso, git, curl.

MAKEFLAGS += -rR
.SUFFIXES:

# ---------------------------------------------------------------------------
# user settings
# ---------------------------------------------------------------------------

RUST_PROFILE     ?= dev
CARGO_FLAGS      ?=
CARGO_TARGET_DIR ?= target
IMAGE_NAME       ?= modos
QEMUFLAGS        ?= -m 12G -smp 4 -d int,cpu_reset -D qemu.log -no-reboot -cpu max
QEMU_WRAPPER     ?= ./scripts/run_qemu.sh
LIMINE_BRANCH    ?= v11.x-binary

# Set KVM=1 for anything performance related
KVM ?=

# In-kernel tests: harness arguments (e.g. a name filter, --exact, -v) and extra QEMU flags.
KTEST_ARGS      ?=
KTEST_QEMUFLAGS ?= -cpu max

# Set host test pkgs to run only those
HOST_TEST_PKGS ?=
# by default all pkgs are tested
HOST_TEST_EXCLUDE ?=

HOST_TEST_SELECT = $(if $(strip $(HOST_TEST_PKGS)), \
	$(addprefix -p ,$(HOST_TEST_PKGS)), \
	--workspace $(addprefix --exclude ,$(HOST_TEST_EXCLUDE)))
# Packages for loom, shuttle and miri; default-members unless HOST_TEST_PKGS is set.
SAFETY_TEST_SELECT = $(addprefix -p ,$(HOST_TEST_PKGS))
# Standalone crates; the directory name is the package name.
CRATE_SELECT := $(patsubst crates/%/,-p %,$(wildcard crates/*/))
LOOM_MAX_PREEMPTIONS ?= 2
HOST_TARGET ?= $(shell rustc -Vv | grep host: | cut -d' ' -f2)

# ---------------------------------------------------------------------------
# Kernel build
# ---------------------------------------------------------------------------

# Cargo package of the kernel binary.
KERNEL_PKG    ?= kernel
# Produced binary, same as limine path
KERNEL_BIN    ?= kernel
KERNEL_TARGET ?= x86_64-unknown-none


PROFILE_DIR := $(if $(filter dev,$(RUST_PROFILE)),debug,$(RUST_PROFILE))
KERNEL_ELF  := $(CARGO_TARGET_DIR)/$(KERNEL_TARGET)/$(PROFILE_DIR)/$(KERNEL_BIN)
ISO         := $(IMAGE_NAME).iso

KERNEL_ARGS := --target $(KERNEL_TARGET) --profile $(RUST_PROFILE) --target-dir $(CARGO_TARGET_DIR) $(CARGO_FLAGS)

# ---------------------------------------------------------------------------
# Boot environment
# ---------------------------------------------------------------------------

LIMINE_DIR := limine

OVMF_DIR  := ovmf
OVMF_CODE := $(OVMF_DIR)/ovmf-code-x86_64.fd
OVMF_VARS := $(OVMF_DIR)/ovmf-vars-x86_64.fd
OVMF_BASE := https://github.com/osdev0/edk2-ovmf-nightly/releases
# Known-good nightly, used if "latest" cannot be downloaded. Bump now and then.
# TODO: migrate to https://github.com/rust-osdev/ovmf-prebuilt/
OVMF_FALLBACK := nightly-20251203T012444Z

ifneq ($(KVM),)
override QEMUFLAGS += -enable-kvm -cpu host,+invtsc
override KTEST_QEMUFLAGS += -enable-kvm -cpu host,+invtsc
endif


# ---------------------------------------------------------------------------
# Targets
# ---------------------------------------------------------------------------

.PHONY: help
help:
	@echo "Usage: make [target] [VARIABLE=value ...]"
	@echo ""
	@echo "Targets:"
	@echo "  all          Build the bootable ISO (default target)"
	@echo "  kernel       Compile the kernel ELF binary via cargo"
	@echo "  check        Type-check / lint workspace targets for kernel target"
	@echo "  clippy       Run clippy for the kernel, kernel tests and host code"
	@echo "  run          Build ISO and launch QEMU with UEFI"
	@echo "  debug        Launch QEMU with GDB stub (-s -S)"
	@echo "  test         Run all host unit tests, doc examples and QEMU kernel tests"
	@echo "  test-qemu    Run kernel tests inside QEMU (headless)"
	@echo "  test-qemu-nextest  Run kernel tests under cargo-nextest, one boot per test"
	@echo "  debug-test   Run kernel tests with GDB stub (-s -S), no timeouts"
	@echo "  test-host    Run host-side unit tests with cargo-nextest"
	@echo "  test-doc     Run the doc examples of the crates in crates/"
	@echo "  test-loom    Run host unit tests with --cfg loom"
	@echo "  test-shuttle Run host unit tests with --cfg shuttle"
	@echo "  test-miri    Run host unit tests under miri"
	@echo "  coverage     Host and kernel test coverage as lcov in target/coverage (cargo-llvm-cov)"
	@echo "  clean        Remove cargo build directory and ISO artifacts"
	@echo "  distclean    Remove build directory and downloaded limine/ovmf files"
	@echo "  help         Show this usage text"
	@echo "  doc          Build docs for the kernel package and the crates in crates/"
	@echo "  hack         Type-check feature combinations using cargo-hack"
	@echo "  edges        Check the crate dependency layering rules"
	@echo ""
	@echo "User Variables / Flags:"
	@echo "  RUST_PROFILE      Cargo profile [dev|release] (default: dev)"
	@echo "  KVM               Enable KVM acceleration (e.g. KVM=1)"
	@echo "  CARGO_FLAGS       Extra flags to pass directly to cargo"
	@echo "  CARGO_TARGET_DIR  Directory for build artifacts (default: target)"
	@echo "  IMAGE_NAME        Base name of generated ISO (default: modos)"
	@echo "  QEMUFLAGS         Custom flags passed to qemu-system-x86_64"
	@echo "  QEMU_WRAPPER      Wrapper script for QEMU (default: ./scripts/run_qemu.sh)"
	@echo "  LIMINE_BRANCH     Limine repository branch (default: v11.x-binary)"
	@echo "  KTEST_ARGS        Kernel test harness args, e.g. a name filter or --exact, -v, --list"
	@echo "  KTEST_QEMUFLAGS   Extra QEMU flags for kernel tests (default: -cpu max)"
	@echo "  HOST_TEST_PKGS     Only host-test these packages, also under loom, shuttle and miri"
	@echo "  HOST_TEST_EXCLUDE  Packages to skip in host tests (e.g. wasm apps)"

.PHONY: all
all: $(ISO)

# Always invoke cargo (it does its own change detection). Make only rebuilds the
# ISO if cargo actually changed the binary.
.PHONY: kernel
kernel: $(KERNEL_ELF)

$(KERNEL_ELF): FORCE
	cargo build -p $(KERNEL_PKG) $(KERNEL_ARGS)

FORCE:

# Type-check / lint everything in default-members for the kernel target.
.PHONY: check
check:
	cargo check $(KERNEL_ARGS)

.PHONY: clippy
clippy:
	cargo clippy $(KERNEL_ARGS)
	cargo kclippy --target-dir $(CARGO_TARGET_DIR) $(CARGO_FLAGS)
	# Host code, including `#[cfg(test)]` modules and the harness.
	cargo clippy --workspace --lib --tests --all-features --exclude $(KERNEL_PKG) --target $(HOST_TARGET) --target-dir $(CARGO_TARGET_DIR) $(CARGO_FLAGS)

.PHONY: doc
doc:
	cargo doc -p $(KERNEL_PKG) --no-deps $(KERNEL_ARGS)
	RUSTDOCFLAGS="-D warnings" cargo doc $(CRATE_SELECT) --no-deps --all-features $(KERNEL_ARGS)

.PHONY: edges
edges:
	python3 scripts/check_edges.py
	cd scripts && python3 -m unittest test_check_edges

.PHONY: hack
hack:
	cargo hack --feature-powerset --workspace --exclude harness check $(KERNEL_ARGS)

# UEFI-only bootable ISO.
$(ISO): $(KERNEL_ELF) limine.conf $(LIMINE_DIR)/BOOTX64.EFI
	rm -rf iso_root
	mkdir -p iso_root/boot/limine iso_root/EFI/BOOT
	cp $(KERNEL_ELF) iso_root/boot/$(KERNEL_BIN)
	cp limine.conf iso_root/boot/limine/
	cp $(LIMINE_DIR)/limine-uefi-cd.bin iso_root/boot/limine/
	cp $(LIMINE_DIR)/BOOTX64.EFI iso_root/EFI/BOOT/
	xorriso -as mkisofs \
		--efi-boot boot/limine/limine-uefi-cd.bin \
		-efi-boot-part --efi-boot-image --protective-msdos-label \
		iso_root -o $@
	rm -rf iso_root

$(LIMINE_DIR)/BOOTX64.EFI:
	rm -rf $(LIMINE_DIR)
	git clone https://github.com/limine-bootloader/limine.git --branch=$(LIMINE_BRANCH) --depth=1 $(LIMINE_DIR)

$(OVMF_DIR)/ovmf-%-x86_64.fd:
	mkdir -p $(OVMF_DIR)
	curl -fLo $@ $(OVMF_BASE)/latest/download/$(@F) \
		|| curl -fLo $@ $(OVMF_BASE)/download/$(OVMF_FALLBACK)/$(@F) \
		|| { rm -f $@; echo "OVMF download failed"; exit 1; }

# ---------------------------------------------------------------------------
# Running and testing
# ---------------------------------------------------------------------------

.PHONY: run
run: $(ISO) $(OVMF_CODE) $(OVMF_VARS)
	$(QEMU_WRAPPER) qemu-system-x86_64 \
		-M q35 \
		-drive if=pflash,unit=0,format=raw,file=$(OVMF_CODE),readonly=on \
		-drive if=pflash,unit=1,format=raw,file=$(OVMF_VARS) \
		-cdrom $(ISO) \
		-device isa-debug-exit,iobase=0xf4,iosize=0x04 \
		-serial stdio \
		$(QEMUFLAGS)

.PHONY: debug
debug:
	$(MAKE) run QEMUFLAGS="$(QEMUFLAGS) -s -S"

# In-kernel tests: `cargo ktest` (.cargo/config.toml) builds the test kernel and hands it to the
# harness (testing/harness), which boots it once per batch.
KTEST_DEPS := $(LIMINE_DIR)/BOOTX64.EFI $(OVMF_CODE) $(OVMF_VARS)

.PHONY: test-qemu
test-qemu: $(KTEST_DEPS)
	MODOS_QEMU_ARGS="$(KTEST_QEMUFLAGS)" \
		cargo ktest --target-dir $(CARGO_TARGET_DIR) $(CARGO_FLAGS) -- $(KTEST_ARGS)

# The same tests under nextest (`cargo knextest`): one boot per test, in parallel.
.PHONY: test-qemu-nextest
test-qemu-nextest: $(KTEST_DEPS)
	MODOS_QEMU_ARGS="$(KTEST_QEMUFLAGS)" \
		cargo knextest --target-dir $(CARGO_TARGET_DIR) $(CARGO_FLAGS)

# One test with a GDB stub on localhost:1234: make debug-test KTEST_ARGS="--exact <name>"
# Every boot waits for GDB
.PHONY: debug-test
debug-test: $(KTEST_DEPS)
	MODOS_QEMU_ARGS="$(KTEST_QEMUFLAGS) -s -S" \
		cargo ktest --target-dir $(CARGO_TARGET_DIR) $(CARGO_FLAGS) -- \
		-v --boot-timeout-ms 86400000 --timeout-ms 86400000 $(KTEST_ARGS)

# Host-side unit tests (host target)
.PHONY: test-host
test-host:
	CARGO_TARGET_APPLIES_TO_HOST=false cargo nextest run --no-tests=pass $(HOST_TEST_SELECT) --lib --all-features --target $(HOST_TARGET) --target-dir $(CARGO_TARGET_DIR) $(CARGO_FLAGS)

.PHONY: test-doc
test-doc:
	cargo test --doc $(CRATE_SELECT) --all-features --target-dir $(CARGO_TARGET_DIR) $(CARGO_FLAGS)

# Own build dirs: the cfgs apply to every dependency.
.PHONY: test-loom
test-loom:
	LOOM_MAX_PREEMPTIONS=$(LOOM_MAX_PREEMPTIONS) RUSTFLAGS="$(RUSTFLAGS) --cfg loom" \
		cargo test --lib --all-features --release $(SAFETY_TEST_SELECT) --target-dir $(CARGO_TARGET_DIR)/loom $(CARGO_FLAGS)

.PHONY: test-shuttle
test-shuttle:
	RUSTFLAGS="$(RUSTFLAGS) --cfg shuttle" \
		cargo test --lib --all-features $(SAFETY_TEST_SELECT) --target-dir $(CARGO_TARGET_DIR)/shuttle $(CARGO_FLAGS)

.PHONY: test-miri
test-miri:
	cargo miri test --lib --all-features $(SAFETY_TEST_SELECT) --target-dir $(CARGO_TARGET_DIR)/miri $(CARGO_FLAGS)

.PHONY: test
test: test-host test-doc test-qemu

# Host unit tests and kernel tests under cargo-llvm-cov (>= 0.9), as one lcov file each.
COV_DIR := $(CARGO_TARGET_DIR)/coverage

.PHONY: coverage
# Own build dir: instrumented binaries (incl. the harness) must not replace normal ones.
coverage: export CARGO_LLVM_COV_TARGET_DIR = $(abspath $(CARGO_TARGET_DIR))/llvm-cov-target
coverage: $(KTEST_DEPS)
	cargo llvm-cov clean --workspace
	CARGO_TARGET_APPLIES_TO_HOST=false cargo llvm-cov nextest --no-report --no-tests=pass $(HOST_TEST_SELECT) --lib --all-features --target $(HOST_TARGET) $(CARGO_FLAGS)
	MODOS_QEMU_ARGS="$(KTEST_QEMUFLAGS)" cargo kcov $(CARGO_FLAGS)
	mkdir -p $(COV_DIR)
	cargo llvm-cov report --target $(HOST_TARGET) --lcov --output-path $(COV_DIR)/host.lcov
	cargo llvm-cov report --target $(KERNEL_TARGET) --profile kernel-test --lcov --output-path $(COV_DIR)/kernel.lcov

# ---------------------------------------------------------------------------
# Housekeeping
# ---------------------------------------------------------------------------

.PHONY: clean
clean:
	cargo clean --target-dir $(CARGO_TARGET_DIR)
	rm -rf iso_root *.iso

.PHONY: distclean
distclean: clean
	rm -rf $(LIMINE_DIR) $(OVMF_DIR)

# ---------------------------------------------------------------------------
# Later
#
#   WASM guest apps:   cargo build -p <app> --target wasm32-wasip1 --release
#   Host tools:        cargo build -p trace-conv           (no --target)
#   Dynamic modules:   same workspace, different RUSTFLAGS (PIC etc.) and its
#                      own --target-dir so the cache does not thrash
# ---------------------------------------------------------------------------
