# All checks of the project. They run on the developer's Mac (docs/brief.md,
# Supply chain); nothing here changes the source.
#
#   make quick          while working: formatting, Clippy, tests
#   make check          before a merge: also the kernel in QEMU
#   make release-check  before a release and after a change of a dependency:
#                       also the slow tests and the dependencies (needs network)
#   make qemu TESTS="NAME..."
#                       only the kernel in QEMU, all tests or some of them
#   make release FIRMWARE=DIRECTORY
#                       the files of a release, in target/release-files: an SD card
#                       image, kernel.img, the licences and the SHA-256 sums
#
# Works with macOS's make (GNU make 3.81).

# Warnings are errors here, but not in a plain `cargo build`.
export CARGO_BUILD_WARNINGS = deny

TOOLS = cargo run --quiet --locked --package vts-tools --

.PHONY: quick check release-check release fmt lint test kernel qemu slow-tests dependencies
.NOTPARALLEL:

quick: fmt lint test
check: quick qemu
release-check: check slow-tests dependencies

fmt:
	cargo fmt --all --check

# The kernel builds only for the Pi, so it needs a run of its own.
lint:
	cargo clippy --locked --all-targets
	cargo kernel-clippy

test:
	cargo test --locked

kernel:
	scripts/build-kernel.sh

qemu: kernel
	$(TOOLS) test $(TESTS)

# Attach disk images and start sshd, so `cargo test` leaves them out.
slow-tests:
	cargo test --locked -- --ignored

dependencies:
	cargo deny fetch
	cargo deny check
	scripts/vendor.py --check
	scripts/advisories.py

# FIRMWARE has bootcode.bin, start.elf, fixup.dat and LICENCE.broadcom of the
# Raspberry Pi firmware; the tool says which release and checks their sums.
release: kernel
	$(TOOLS) release $(FIRMWARE)
