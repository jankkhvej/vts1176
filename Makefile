# All checks of the project. They run on the developer's Mac (docs/brief.md,
# Supply chain); nothing here changes the source.
#
#   make quick          while working: formatting, Clippy, links in comments, tests
#   make check          before a merge: also the kernel in QEMU
#   make release-check  before a release and after a change of a dependency:
#                       also the kernel of a release, Miri, the slow tests and the dependencies (needs network)
#   make miri           the unsafe code of the forks in an interpreter that notices
#                       wrong use of memory; also after a change there
#   make coverage       which code the tests on this computer never run
#   make qemu TESTS="NAME..."
#                       only the kernel in QEMU, all tests or some of them
#   make qemu-release   the kernel of a release, which has no tests of its own, in QEMU
#   make release FIRMWARE=DIRECTORY
#                       the files of a release, in target/release-files: an SD card
#                       image, kernel.img, the licences and the SHA-256 sums
#   make vendor         after a change of a dependency: vendor/ and cargo-tree.txt again
#                       (needs network)
#   make tree           after a change between our own crates: cargo-tree.txt
#   make vendor-check   audits complete, third_party/ and cargo-tree.txt as they should be
#   make advisories     dependencies and forks against today's RustSec advisories
#                       (needs network)
#
# Works with macOS's make (GNU make 3.81).

# Warnings are errors here, but not in a plain `cargo build`.
export CARGO_BUILD_WARNINGS = deny

TOOLS = cargo run --quiet --locked --package vts-tools --

.PHONY: quick check release-check release fmt lint doc test kernel qemu release-kernel qemu-release miri coverage slow-tests dependencies \
	vendor tree vendor-check advisories
.NOTPARALLEL:

quick: fmt lint doc test
check: quick qemu
release-check: check qemu-release miri slow-tests dependencies

fmt:
	cargo fmt --all --check

# The kernel builds only for the Pi, so it needs a run of its own.
lint:
	cargo clippy --locked --all-targets
	cargo kernel-clippy
	cargo kernel-clippy --no-default-features

# A comment that names something that is not there is a warning. For ourselves, so private
# items are in it, too.
doc:
	cargo doc --locked --no-deps --document-private-items
	cargo kernel-doc

test:
	cargo test --locked

kernel:
	scripts/build-kernel.sh

qemu: kernel
	$(TOOLS) test $(TESTS)

release-kernel:
	scripts/build-kernel.sh release

qemu-release: release-kernel
	$(TOOLS) test --release

miri:
	scripts/miri.sh

coverage:
	scripts/coverage.sh

# Attach disk images and start sshd, so `cargo test` leaves them out.
slow-tests:
	cargo test --locked -- --ignored

dependencies:
	cargo deny fetch
	cargo deny check
	$(TOOLS) vendor --check
	$(TOOLS) advisories

# Cargo cannot build the tool for this while vendor/ is not complete.
vendor:
	scripts/without-cargo.sh vendor

tree:
	$(TOOLS) vendor --tree

vendor-check:
	$(TOOLS) vendor --check

advisories:
	$(TOOLS) advisories

# FIRMWARE has bootcode.bin, start.elf, fixup.dat and LICENCE.broadcom of the
# Raspberry Pi firmware; the tool says which release and checks their sums.
release: release-kernel
	$(TOOLS) release $(FIRMWARE)
