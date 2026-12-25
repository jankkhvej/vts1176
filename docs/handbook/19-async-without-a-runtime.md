# 19. One future, polled by hand

Saving a file takes many steps, and the main loop must not wait for any of them. This chapter shows how the project writes the save as an ordinary function from top to bottom. And yet it runs in hundreds of small pieces, between key presses and pictures. If this went wrong, the terminal would freeze for the length of each save, or a save would stop half-way for ever.

**You need:** [chapters 4](04-rust-to-read.md) and [4b](04b-rust-for-many-types.md) (ownership, enums, closures, `dyn`), [chapter 11](11-main-loop.md) (the loop), [chapter 18](18-sd-and-fat.md) and [18b](18b-saving-safely.md) (what is saved, and in which order). **Code:** [`vts-files/src/lib.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-files/src/lib.rs), [`vts-kernel/src/files.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/files.rs), [`vts-kernel/src/sd.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/sd.rs).

## The question

The driver of the card is a state machine, written by hand. It has ten states. A save consists of loops inside loops: for each cluster, for each block, write, read back, compare, link. Who wants to write *that* as a state machine, and who could still check that the order of the writes is right?

## The idea

### A recipe with a bookmark

You cook from a recipe: knead the dough, let it rise, shape it, bake it. While the dough rises you do not stand beside it. You put a bookmark at "shape it", keep the bowl, and do something else. Later you look: has it risen? If not, you go away again. If so, you open the book at the bookmark and go on.

Two things are kept while you are away: the place in the recipe, and everything you still need, such as the bowl. What you no longer need, such as the packet of flour, is put away.

A function that can be left in this way and continued later is called a *coroutine*. In Rust you write `async fn`. Each `.await` in it is a place where a bookmark may be put.

### If you know async from JavaScript or Python

The words are the same, and the machinery is not. These differences matter here:

| | JavaScript | Python | Rust |
| --- | --- | --- | --- |
| Calling an async function | runs it to its first `await` | makes a coroutine object, runs nothing | makes a value, runs nothing |
| Who continues it | the event loop, always there | an event loop that you start, such as `asyncio.run` | whoever calls `poll`; the language brings nobody |
| Where its variables live | on the heap, managed for you | on the heap, managed for you | inside the value itself; you choose where that is |

The last two rows are the reason why Rust's version works on a machine without an operating system. There is no hidden loop and no hidden memory. A program that supplies the missing part is called a *runtime* or *executor*. Large programs use a library for this. Ours needs a few lines.

### The contract: one method

What an `async fn` returns is a *future*: a value that will have a result at some time. All futures offer one method. This is it, a little shortened, from [Rust's core library](https://doc.rust-lang.org/nightly/core/future/trait.Future.html):

```rust
fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output>;
```

To *poll* means: "go on as far as you can, and tell me how far you got". There are two answers:

- `Poll::Pending`: not finished. The bookmark is in place. Ask again.
- `Poll::Ready(value)`: finished, and this is the result. Never ask again.

`Pin` and `Context` are the two parts that look strange. Both have a section of their own below.

You have seen this pattern before. `poll` of the card's driver works in the same way: a bit of work, then "busy" or "ready". A future is a state machine with a standard connector.

## What the compiler makes of it

This small example is **not in the project**. There is a card that sometimes has a number for us. `next()` is a future that is ready as soon as there is one.

```rust
async fn sum(card: &Card) -> u32 {
    let first = card.next().await;
    let second = card.next().await;
    first + second
}
```

The compiler turns this function into a type and a `poll` for it. Written by hand, it could look like this (also not in the project; the compiler's own version has no name and cannot be seen):

```rust
enum Sum<'a> {
    Start { card: &'a Card },
    First { card: &'a Card },
    Second { card: &'a Card, first: u32 },
    Done,
}

fn poll(&mut self) -> Poll<u32> {
    loop {
        match *self {
            Sum::Start { card } => *self = Sum::First { card },
            Sum::First { card } => match card.answer.take() {
                None => return Poll::Pending,
                Some(first) => *self = Sum::Second { card, first },
            },
            Sum::Second { card, first } => match card.answer.take() {
                None => return Poll::Pending,
                Some(second) => {
                    *self = Sum::Done;
                    return Poll::Ready(first + second);
                }
            },
            Sum::Done => panic!("polled after the end"),
        }
    }
}
```

What to notice:

- Here there is one state for each `.await`, plus start and end. That is the bookmark.
- `first` exists only in the state `Second`. Before that it is not there yet. That is the bowl.
- `return Poll::Pending` leaves the function with the state still in `self`. The next call begins at the `match` and lands in the right branch.
- `.await` therefore does not mean "wait". It means: "poll this. If it is pending, then so am I, and I return."

Now poll both versions by hand. In between, the card gets the numbers 30 and 12. This is the output of a test program with the pinned compiler:

| What happens | Answer of `poll` |
| --- | --- |
| `sum(&card)` is called | nothing runs, no line is printed |
| first poll | `Pending` |
| second poll | `Pending` |
| the card gets 30; third poll | `Pending`, but `first` is now 30 |
| the card gets 12; fourth poll | `Ready(42)` |

The third row is the interesting one. It is pending like the second, but the bookmark has moved.

How large is such a value? It needs room for its largest state, and sometimes the compiler takes more. A future that keeps an array of 512 bytes across an `.await` had 514 bytes in the same test program. When the array came in as an argument, it was kept twice, and the future had 1,026 bytes. The language promises no layout. But the size is fixed when the program is compiled, and `size_of_val` tells it. There is no separate stack for a paused function.

### Futures inside futures

If one `async fn` awaits another, the inner machine is a field of the outer one. When `save` awaits `store`, which awaits `put`, which awaits the disk, then *one* value contains all four, each with its bookmark. A poll goes from the outside in, to the innermost future that is not ready, and its `Pending` comes back out through all of them.

## A save, from the main loop to the register

The diagram shows one turn of the card's phase. A round of the inner loop usually takes microseconds.

```mermaid
sequenceDiagram
  participant L as Main loop
  participant F as Files
  participant A as The future: run, save, put
  participant D as Disk::finish
  participant C as Driver of the card
  L->>F: poll, until this time
  loop while there is time
    F->>A: poll
    A->>D: poll
    D->>C: poll
    C-->>D: Busy
    D-->>A: Pending
    A-->>F: Pending
  end
  F-->>L: later more
  Note over A: bookmark: in put,<br/>block 3 of cluster 7
```

### Making a job

[`crates/vts-files/src/lib.rs`, lines 184 to 191](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-files/src/lib.rs#L184-L191)

```rust
    /// Begin with a job. If there is one already, this one comes back.
    pub fn start(&mut self, who: T, job: Job) -> Result<(), Job> {
        if self.busy() {
            return Err(job);
        }
        self.job = Some((who, Box::pin(run(self.disk.clone(), job))));
        Ok(())
    }
```

`run(...)` is an `async fn`, so this call runs nothing. It makes a value that contains the disk and the job. `Box::pin` puts it on the heap, and the box is stored next to `who`, the mark of the one who asked.

There is one place for a job. If it is taken, the new job is *returned* as an error value, and the caller still has it. It is not dropped in silence, and there is no queue that could grow. The type in which the job is stored is this:

[`crates/vts-files/src/lib.rs`, lines 162 to 168](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-files/src/lib.rs#L162-L168)

```rust
type Running = Pin<Box<dyn Future<Output = Outcome>>>;

/// `T` says who asked for a job.
pub struct Files<R, T> {
    disk: Disk<R>,
    job: Option<(T, Running)>,
}
```

`dyn Future<Output = Outcome>` means "some future with this result". The compiler's type for the state machine has no name that we could write down, so a pointer to "some future" is stored. ([Chapter 4b](04b-rust-for-many-types.md) has `dyn`.)

### Polling it

[`crates/vts-files/src/lib.rs`, lines 193 to 201](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-files/src/lib.rs#L193-L201)

```rust
    /// Go on with the job. The outcome is said once. `now` is in microseconds.
    pub fn poll(&mut self, now: u64) -> Option<(T, Outcome)> {
        let (_, job) = self.job.as_mut()?;
        self.disk.0.borrow_mut().now = now;
        match job.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Pending => None,
            Poll::Ready(outcome) => self.job.take().map(|(who, _)| (who, outcome)),
        }
    }
```

This is the runtime. All of it.

- The time is put where the driver can find it.
- `job.as_mut().poll(...)` goes on with the state machine.
- On `Ready` the job is taken out of its place with `take()`. The place is free again, and the finished future is dropped. It cannot be polled a second time by mistake.

### At the bottom

Each chain of `.await` ends at a future that does not await anything itself. Here it is this one:

[`crates/vts-files/src/lib.rs`, lines 277 to 290](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-files/src/lib.rs#L277-L290)

```rust
    /// Until the driver is done, one of its polls each time.
    async fn finish(&self, buf: &mut [u8]) -> Result<(), vts_sd::Error> {
        poll_fn(|_| {
            let Shared { card, now } = &mut *self.0.borrow_mut();
            match card.poll(*now, buf) {
                // Every state of the driver has a deadline, so this ends.
                Status::Busy => Poll::Pending,
                Status::Ready => Poll::Ready(Ok(())),
                Status::Failed(e) => Poll::Ready(Err(e)),
                Status::Off => Poll::Ready(Err(vts_sd::Error::NotReady)),
            }
        })
        .await
    }
```

`poll_fn` is from the library. It makes a future out of a closure: when the future is polled, the closure is called. The closure polls the driver *once* and translates its answer. "Busy" becomes `Pending`, and that one word travels up through `put`, `store`, `save` and `run` to the main loop.

So here two kinds of state machines meet: below, the one written by hand, because its states *are* the subject; above, those written by the compiler, because their states are only bookmarks.

### In the kernel

[`crates/vts-kernel/src/files.rs`, lines 80 to 97](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/files.rs#L80-L97)

```rust
        while self.busy() {
            let start = timer::now();
            if start >= end {
                break;
            }
            // ...
            let ended = self.files.poll(start);
            let now = timer::now();
```

(Between the two parts, the next job is started if there is none.) One poll of the future is one small step of the card, so the kernel polls again and again until its time is over: 1 ms in the phase of the card, and 100 µs at a time while the loop would otherwise sleep. The brief gives [numbers from the board](https://github.com/jankkhvej/vts1176/blob/v0.1.2/docs/brief.md?plain=1#L367): a save of up to 9 KB took 73 to 80 ms on average with time to spare, and 367 to 416 ms while the host was sending as fast as it could. The longest single step was 294 µs.

Before the loop, `poll` calls `cpu::dmb()`, a barrier between accesses to different devices ([chapter 7](07-memory-and-caches.md)), and `vts_crypto::quiet()`, because the file may be a secret key ([chapter 21b](21b-secrets-and-randomness.md)).

## Rust note: the waker that wakes nobody

`Context::from_waker(Waker::noop())` is the argument of `poll`.

**Looks like** an empty formality.

**Really is** a decision. A *waker* answers the question "how do I learn that it is worth asking again?" Think of a restaurant that gives you a buzzer. With it, you need not ask at the counter every minute. In a large program with ten thousand futures, the runtime sleeps until a waker is used, and polls only the future that belongs to it. A future that returns `Pending` has the duty to see to it that the waker is used later.

`Waker::noop()` is a buzzer without a battery. It is provided by [the library](https://doc.rust-lang.org/nightly/core/task/struct.Waker.html#method.noop) for callers who do not rely on being woken. Ours does not. It asks again anyway, at the latest in the next frame, and as long as a job is there, the loop does not go to sleep between frames.

**Without it** `poll` could not be called, as it demands a context. And a real waker would have nobody to use it: the kernel uses no interrupt of the card that could say "now".

**The danger:** if you take this future and give it to an ordinary runtime, it would be polled once, return `Pending`, and possibly never be polled again, because nothing wakes it. The two halves, a future that wakes nobody and a loop that asks without being woken, belong together.

**Also used in** the start of the kernel, see below.

## Rust note: Pin

**Looks like** noise around a pointer: `Pin<Box<...>>`, `Pin<&mut Self>`, `pin!`.

**Really is** the promise "this value will not be moved in memory any more".

Why does anybody need that? Look at this function (not in the project):

```rust
async fn copy_block(disk: &mut Disk) {
    let mut buf = [0; 512];
    disk.read(7, &mut buf).await;
    disk.write(8, &buf).await;
}
```

While it is paused in the read, two things are alive: the array `buf`, and the inner future, which has a *reference* to `buf`. Both are in the same value, as you have seen. So one part of the value has the address of another part of it.

In Rust, values are moved all the time. To pass one to a function or put it into a vector means copying its bytes to another place. If this one were moved, `buf` would be somewhere else, and the inner reference would still have the old address. The card's data would land in memory that now belongs to something else.

There are two ways out. Other languages put such variables on the heap and let a garbage collector take care of the addresses. Rust says: before the first `poll`, you have to *pin* the future. The type `Pin<P>` wraps a pointer. For a future of an `async fn`, it hands out nothing with which safe code could move the value. (Types that do not mind being moved are marked `Unpin`, and `Pin` does not restrict them. Most ordinary types are like that.) As `poll` takes `Pin<&mut Self>` and nothing else, the compiler checks this:

```text
error[E0599]: no method named `poll` found for opaque type `impl Future<Output = u32>` in the current scope
    ...
    = help: self type must be pinned to call `Future::poll`
```

(shortened)

There are two common ways to get a `Pin`:

- `Box::pin(future)`: the future is on the heap. The *box* may be moved, for example into the struct `Files`, because that moves only the pointer. The value itself stays.
- `pin!(future)`: the future stays in the present stack frame, and is no longer reachable by its old name.

**Without it** a paused function could not safely keep a reference to one of its own variables, as `copy_block` does.

**Also used in** nothing else in the project. If you see `Pin` here, it is about a future.

## Two borrowers and one card

The future contains the disk, because it reads and writes. But `Files::poll` needs it, too, to set the time. In Rust, two owners who both change a thing are not allowed. The type `Disk` solves this:

[`crates/vts-files/src/lib.rs`, lines 249 to 262](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-files/src/lib.rs#L249-L262)

```rust
struct Shared<R> {
    card: Sd<R>,
    /// The time of this poll.
    now: u64,
}

/// The card as a disk for `vts_fat`. Borrowed only within a poll.
struct Disk<R>(Rc<RefCell<Shared<R>>>);

impl<R> Clone for Disk<R> {
    fn clone(&self) -> Self {
        Disk(Rc::clone(&self.0))
    }
}
```

- `Rc` is a counter with a value behind it. Each clone points to the same value, and when the last one goes, the value is dropped. It is made for one thread, and the compiler refuses to pass it to another.
- `RefCell` moves the borrowing rules from compile time to run time. `borrow_mut()` hands out the right to change, and notes that it is out. If somebody asks for it a second time before it is back, the program panics.

And with this comes a trap. Look at the odd inner braces:

[`crates/vts-files/src/lib.rs`, lines 300 to 306](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-files/src/lib.rs#L300-L306)

```rust
    async fn read(&mut self, first: u32, buf: &mut [u8]) -> Result<(), Self::Error> {
        {
            let Shared { card, now } = &mut *self.0.borrow_mut();
            card.read(first, buf.len(), *now)?;
        }
        self.finish(buf).await
    }
```

Why not without them? At the closing brace the borrow is given back. Without it, the borrow would last until the end of the function, which includes the `.await`. The function would be paused, and it would *keep the card while it sleeps*. In the test of this handbook, that change was made. It compiles. And then `finish` asks for the card:

```text
thread 'a_card_changed_between_two_jobs' panicked at crates/vts-files/src/lib.rs:280:53:
RefCell already borrowed
```

The rule is: **never keep a borrow of a `RefCell` across an `.await`.** The same is true of locks in larger programs.

## Why it cannot hang

A future that is polled by a loop must give control back soon, and it must end at some time. Both have to be shown.

1. **Each poll is short.** The innermost future returns after one step of the driver, which copies one block at most. [A test](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-files/tests/files.rs#L278-L299) counts it.
2. **Work without the card is limited, too.** If `vts-fat` finds everything in memory, no future is ever pending, and `.await` goes straight on. That is the danger of the circle in [chapter 18](18-sd-and-fat.md). The remedy is a future that is pending exactly once:

[`crates/vts-fat/src/lib.rs`, lines 487 to 498](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-fat/src/lib.rs#L487-L498)

```rust
/// Give the caller a turn: not ready the first time it is polled.
async fn pause() {
    let mut polled = false;
    poll_fn(|_| {
        if core::mem::replace(&mut polled, true) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
}
```

`replace` puts `true` into `polled` and returns what was there. At the first poll that was `false`, so the answer is `Pending`. At the second it is `Ready`. The function computes nothing. It only gives the others a turn.

3. **It ends.** Every state of the driver has a deadline, and every loop in the file system has a limit.

And if the future is *dropped* in the middle? Then no line of it runs any more. For the card this is the same as a power cut, and the order of the writes is made for that ([chapter 18b](18b-saving-safely.md)). This is an unusual luxury. In many programs, a future that is dropped half-way is a source of errors.

## The same code, in a hurry

During the start there is no main loop, and the settings are needed before anything else. So the same file system is used in another way:

[`crates/vts-kernel/src/sd.rs`, lines 149 to 158](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/sd.rs#L149-L158)

```rust
/// Wait for something that reads files. For the boot only.
fn wait<T>(f: impl Future<Output = T>) -> T {
    let mut f = pin!(f);
    loop {
        if let Poll::Ready(value) = f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            return value;
        }
        watchdog::kick();
    }
}
```

This is a second runtime, even smaller: ask until it is ready. In between it kicks the watchdog. `pin!` pins the future in the stack frame, as it never leaves this function.

The disk is another one here, too. `BootDisk` waits inside `read` until the block has come, so its `.await` is never pending. [`crates/vts-kernel/src/sd.rs`](https://github.com/jankkhvej/vts1176/blob/v0.1.2/crates/vts-kernel/src/sd.rs#L160-L173) shows the few lines that this takes. The file system notices none of this. It is written once, tested once, and works in a loop that waits and in one that must not.

## Why it is done this way

**Why not a state machine by hand for the save?** The order of the writes is what keeps files whole. It can be checked only if it can be read. In `save` it stands in the text from top to bottom. A test compares the writes of this version with those of one that waits, and they are the same.

**Why not a runtime from a library?** For one job at a time there is nothing to schedule. A library would be more code that somebody has to read and trust.

**Why not a second stack?** One could give the save a stack of its own and switch between the two. That needs unsafe code in assembly, and memory for the worst case. The brief [mentions it as not chosen](https://github.com/jankkhvej/vts1176/blob/v0.1.2/docs/brief.md?plain=1#L359).

**Why is the rest of the project not `async`?** USB, network and the menu are state machines whose states mean something: "waiting for the address", "waiting for the passphrase". They react to events from several sides, and one can look at a field and see where they are. A bookmark in a function is a good thing if there is one path, and it cannot be inspected from outside.

## Common misreadings

**"`async` makes it run in the background."** Nothing runs in the background. The save goes on only while somebody is in `poll`.

**"`.await` blocks."** It returns to the caller if the thing is not ready. What blocks is an ordinary loop that waits.

**"Async code needs an operating system or threads."** It needs a caller for `poll`. The compiler does the rest.

**"The future was made, so the work has begun."** In JavaScript, yes. In Rust the compiler even warns: "futures do nothing unless you `.await` or poll them".

## In larger systems

A server has thousands of futures and a runtime with a list of those that were woken. The operating system tells it which connection has data, and that uses the waker. The futures are the same as ours. What we leave out is the list, as our list has one entry.

## Summary

- An `async fn` returns a value that is a state machine. It runs only while it is polled.
- `.await` is a bookmark: `Pending` leaves the function, and the variables stay in the value.
- `Pin` promises that the value stays where it is, because it may refer to itself.
- Our waker does nothing, and that is right only because the loop asks again anyway.
- A borrow must be given back before an `.await`.
- One poll is one small step of the card.

## Try it

- Keep a borrow across an `.await`, and read the panic: [lab 3](labs/03-the-compiler-says-no.md), step 7.
- Make a job, poll it by hand in a test, and count the polls: [lab 14](labs/14-card-and-files.md), step 10.

1. `files.start(who, job)` returns `Ok(())`. How many blocks have been written at this moment?
2. In the example `sum`, what would have to be stored if the last line were only `second`?
3. Why can `Files` be moved, for example into the struct of the main loop, although it contains a pinned future?
4. Somebody replaces the innermost future by one that loops until the driver is ready, "so that fewer polls are needed". What does the user notice?

<details>
<summary>Answers</summary>

1. None. The future has been made and not been polled.
2. `first` would not be needed after the first `.await`. The compiler can leave it out of the state `Second`.
3. It contains a box, which is a pointer. Moving `Files` copies the pointer. The future on the heap stays at its address.
4. The terminal freezes and then restarts. The types are the same, so the compiler accepts it. But the time is set once per poll, so inside that loop it stands still. As soon as the driver pauses until a later moment, for example while the card stores a block, that moment never comes, and no deadline does either. On the board, the watchdog would end this after 2 seconds. The change was tried in a copy: the test that counts the work of each poll did not fail, it never ended. Even with a clock that goes on, the terminal would stand still while the card is busy.

</details>

Next: the network. It has no futures at all, and [chapter 20](20-ethernet-to-tcp.md) begins with a frame on a wire.
