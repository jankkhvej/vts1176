#!/bin/sh
# Fail if a function of the kernel takes more stack at once than the guard
# below the main stack is large.
#
# A function moves the stack pointer by its whole frame, and nothing touches
# the memory in between: this target has no stack probes. A larger frame could
# step over the guard (link.ld) onto the next stack without a fault.
#
#     check-frames.sh KERNEL.elf LLVM-OBJDUMP
set -eu

elf=$1
objdump=$2

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
# Files, not a pipe: a failure of objdump must stop this script.
"$objdump" -t "$elf" > "$tmp/symbols"
"$objdump" -d --no-show-raw-insn "$elf" > "$tmp/code"

LC_ALL=C awk '
# A number as objdump writes it: decimal, or hexadecimal with 0x.
function number(s,    i, n) {
    if (s !~ /^0x/) return s + 0
    n = 0
    for (i = 3; i <= length(s); i++)
        n = n * 16 + index("0123456789abcdef", substr(s, i, 1)) - 1
    return n
}
function problem(text) {
    print "stack: " text > "/dev/stderr"
    failed = 1
}

# The symbol table.
FNR == NR {
    if ($NF == "__svc_stack_bottom") { bottom = number("0x" $1); found++ }
    if ($NF == "__svc_guard") { start = number("0x" $1); found++ }
    next
}

# A function starts: "00008000 <name>:". Names can repeat, addresses cannot.
/^[0-9a-f]+ <.+>:$/ {
    f = ++count
    name[f] = substr($0, index($0, "<") + 1)
    sub(/>:$/, "", name[f])
    frame[f] = 0
    next
}
/\tsub[a-z0-9.]*\tsp, sp, #/ {
    size = $0
    sub(/.*\tsp, sp, #/, "", size)
    sub(/[^0-9a-fx].*/, "", size)
    frame[f] += number(size)
    next
}
/\tv?push[a-z0-9.]*\t\{/ {
    list = $0
    sub(/^[^{]*\{/, "", list)
    sub(/\}.*/, "", list)
    frame[f] += split(list, registers, ",") * (/\tvpush/ ? 8 : 4)
    next
}
# r11 knows the end of a frame, so going back to it is fine. Anything else that
# sets the stack pointer has a size that cannot be read here.
/\t(sub|mov|bic|and)[a-z0-9.]*\tsp, / && !/\tsp, (sp, #|r11)/ {
    unknown[++unknowns] = name[f]
}

END {
    if (found != 2) {
        problem("the symbols of the guard were not found")
        exit 1
    }
    guard = bottom - start
    for (f = 1; f <= count; f++)
        if (frame[f] > largest) largest = frame[f]
    print "stack: the largest frame is " largest + 0 " bytes, the guard " guard
    if (count < 100 || largest < 1024)
        problem("the disassembly was not understood")
    for (f = 1; f <= count; f++)
        if (frame[f] >= guard) problem(frame[f] " bytes: " name[f])
    for (i = 1; i <= unknowns; i++)
        problem("unknown size: " unknown[i])
    exit failed
}
' "$tmp/symbols" "$tmp/code"
