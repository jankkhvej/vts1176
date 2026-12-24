#!/bin/sh
# How much of the code the tests on this computer run (`make coverage`): a table of our
# crates, from the compiler's own instrumentation and the LLVM tools of the pinned
# toolchain. Below it, the files where most is missing. Each line with how often it ran
# is in target/coverage/lines.txt.
#
# It says what no test reaches, not that the rest is right. The kernel is not in it: it
# runs only in QEMU. Nor are the slow tests, which `cargo test` leaves out.
set -eu
cd "$(dirname "$0")/.."
bin=$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin
out=target/coverage
mkdir -p $out
rm -f $out/*.profraw

# Apart from the normal builds, which would start anew each time. Paths of the profiles
# are absolute, because each test starts in its crate's directory.
export CARGO_TARGET_DIR=$out/build RUSTFLAGS="-C instrument-coverage"
export LLVM_PROFILE_FILE="$PWD/$out/%p-%m.profraw"
if ! cargo test --locked --lib --bins --tests >$out/tests.txt 2>&1; then
	tail -40 $out/tests.txt
	exit 1
fi
"$bin/llvm-profdata" merge -sparse $out/*.profraw -o $out/all.profdata
rm -f $out/*.profraw

programs=$(sed -n 's/^ *Running .*(\(.*\))$/-object \1/p' $out/tests.txt)
cov() {
	command=$1
	shift
	# One word for each program.
	# shellcheck disable=SC2086
	"$bin/llvm-cov" "$command" $programs -instr-profile $out/all.profdata \
		-ignore-filename-regex '/vendor/|\.rustup/|/rustc/|/tests/|/tests\.rs|/out/|build\.rs' \
		"$@"
}
cov show >$out/lines.txt
cov report -show-region-summary=false -show-branch-summary=false \
	-show-functions=false >$out/files.txt
awk '
	$1 ~ /^vts-/ {
		split($1, path, "/"); crate = path[1]
		lines[crate] += $5; missed[crate] += $6
		print $6, $5, $1 | "sort -rn | head -15 > \"'$out'/worst.txt\""
	}
	END {
		for (crate in lines)
			printf "%-18s %6d lines, %5.1f %% run\n", crate, lines[crate],
				100 - 100 * missed[crate] / lines[crate] | "sort"
	}' $out/files.txt
echo "Most lines that never ran:"
awk '{ printf "%6d of %5d  %s\n", $1, $2, $3 }' $out/worst.txt
rm $out/worst.txt
