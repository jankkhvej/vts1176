# Lab 17. Break the machine

**Goal:** make six mistakes that the Rust compiler cannot see, because they are about memory, interrupt numbers, C, power cuts and attackers. For each, find out what notices it.

**You need:** [lab 3](03-the-compiler-says-no.md). **Wait:** a few minutes.

**Chapters:** [7](../07-memory-and-caches.md), [8](../08-interrupts-and-time.md), [18b](../18b-saving-safely.md), [21](../21-cryptography.md), [22](../22-ssh.md), [25](../25-testing.md), [26](../26-build-and-release.md).

Before each command, write down what you think will notice: the compiler, a script, a test, the kernel, or nobody. Run `git restore .` after each step.

## Steps

**1. A guard that is too small.** Below the stack is a hole in the memory map. If one function needs more stack at once than the hole is wide, it jumps over it. In [`crates/vts-kernel/link.ld`, line 21](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/link.ld#L19-L24):

```diff
-SVC_GUARD_SIZE = 32K;
+SVC_GUARD_SIZE = 16K;
```

```sh
scripts/build-kernel.sh
```

```text
...
stack: 16904 bytes: _RNvNtCs7iMjL7eyukE_10vts_kernel6engine5check
stack: 25216 bytes: _RNvNtCs7iMjL7eyukE_10vts_kernel7fbbench3run
stack: the largest frame is 25216 bytes, the guard 16384
```

The script ends with an error, and makes no new `kernel.img`. An old one is still there.

**2. A map in which two regions overlap.** Add to the module `tests` in `crates/vts-board/src/mmu.rs`:

```rust
// not in the project
#[test]
fn my_map() {
    let regions = [
        Region::new(0, 2 * MB, Memory::Data),
        Region::new(MB, 3 * MB, Memory::Device),
    ];
    Tables::build(&regions, 0).unwrap();
}
```

```sh
cargo test --locked -p vts-board my_map
```

```text
...
called `Result::unwrap()` on an `Err` value: Overlap(0, 1)
...
```

**3. The wrong interrupt number.** The timer rings at interrupt 3. Tell the kernel that it is 2, in [`crates/vts-kernel/src/timer.rs`, line 27](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/timer.rs#L26-L27):

```diff
-pub(crate) const IRQ: Irq = Irq::Gpu(3);
+pub(crate) const IRQ: Irq = Irq::Gpu(2);
```

```sh
scripts/build-kernel.sh
scripts/run-qemu.sh --cmdline "vts.run=demo"
```

```text
...
timer: wake-up interrupt not working (NotRouted), waits busy-wait
timer: 10 ms sleep took 10027 us, 0 wake-up interrupt(s)
...
```

**4. Rust and C disagree.** A C function takes a length of 32 bits. Tell Rust that it has 64, in [`crates/vts-crypto/src/ffi.rs`, line 47](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-crypto/src/ffi.rs#L47):

```diff
-    pub(crate) fn Hacl_MAC_Poly1305_mac(out: *mut u8, input: *const u8, len: u32, key: *const u8);
+    pub(crate) fn Hacl_MAC_Poly1305_mac(out: *mut u8, input: *const u8, len: u64, key: *const u8);
```

```sh
cargo test --locked -p vts-crypto
```

```text
...
static assertion failed due to requirement '__builtin_types_compatible_p(void (unsigned char *, unsigned char *, unsigned int, unsigned char *), void (unsigned char *, unsigned char *, unsigned long long, unsigned char *))': Hacl_MAC_Poly1305_mac is declared differently in Rust
...
```

**5. Two writes in the wrong order.** When a file is saved, first its name is pointed to the new contents, and then the backup's name to the old ones. Do the second first, in [`crates/vts-fat/src/write.rs`, lines 162 to 180](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-fat/src/write.rs#L162-L180):

```diff
         let new = self.store(bytes).await?;
+        if let (Some((backup, _)), Some(old)) = (&old_backup, &old) {
+            self.point(backup, old.content).await?;
+        }
         self.point(&slot, new).await?;
...
         match old_backup {
-            Some((slot, _)) => {
-                self.point(&slot, old.content).await?;
+            Some(_) => {
                 self.give_back(older, &[root, dir, old.last]).await
             }
```

```sh
cargo test --locked -p vts-fat
```

```text
...
thread 'a_power_cut_at_every_write' (...) panicked at crates/vts-fat/tests/write.rs:102:13:
cluster 3 is used twice
...
```

**6. A safeguard against an attack.** In [`crates/vts-sunset/src/kex.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-sunset/src/kex.rs#L252-L256), delete the lines 253 to 255. Then the client accepts a host without the protection against the [attack from 2023](../22-ssh.md#counting-and-an-attack-from-2023):

```diff
         if self.sess_id.is_none() {
-            if !p.kex.has(SSH_NAME_STRICT_KEX_S) {
-                return Err(Error::NoStrictKex);
-            }
```

```sh
cargo test --locked -p vts-sunset
```

```text
...
thread 'servers_that_are_refused' (...) panicked at crates/vts-sunset/tests/session.rs:167:5:
assertion `left == right` failed
  left: Err(BadSig)
 right: Err(NoStrictKex)
...
```

## What to notice

| Mistake | Who notices | When |
| --- | --- | --- |
| guard too small | a script that reads the machine code | after the build |
| overlapping map | the function that builds it, in a test | before the kernel exists |
| wrong interrupt number | the kernel, which tries its alarm clock once | at every boot |
| wrong C declaration | clang, asked by the build script | during the build |
| wrong order of writes | a test that cuts the power at every write | in seconds, not after years |
| safeguard removed | a test that plays the bad host | in seconds |
| [a change not reported](11-escape-sequences.md) (lab 11) | a comparison of two pictures | in seconds |

- In none of these cases did the author have to remember anything. The check runs by itself.
- In step 3 the terminal still works. It waits by looking at the clock again and again, which costs energy, but no function is lost. A message is not always an end.
- In step 4 no Rust tool can help: [the compiler believes every word](../21-cryptography.md#the-compiler-believes-every-word) of an `extern` block. So the project asks the other side.
- In step 5 the finished save would look perfect. The mistake exists only for a moment, and only a power cut in this moment shows it.

## If it fails

- **Step 1 builds without a message about the stack:** you used `cargo kernel`. The check is in the script.
- **The names of functions in step 1 are different:** the part `Cs7iMjL7eyukE` is a hash, and may differ.
- **Step 3 shows `1 wake-up interrupt(s)`:** the old kernel ran. Build again.

## Clean up

```sh
git restore .
scripts/build-kernel.sh
```

Next: [lab 18](18-your-own-kernel.md).
