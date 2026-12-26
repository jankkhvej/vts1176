# 11. The loop that must never wait

Everything that the terminal does is done by one loop on one processor core. This chapter shows how the loop divides its time, so that a key press is noticed while the host sends text as fast as it can. It also shows how the loop knows when it has failed to do so. Without these rules one long file on the screen would be enough to make the keyboard dead.

**You need:** [chapter 1](01-one-key-press.md) (the loop at a glance), [chapters 4](04-rust-to-read.md) and [4b](04b-rust-for-many-types.md) (ownership, closures, `Option`), [chapter 8](08-interrupts-and-time.md) (the timer and safe sleeping), [chapter 9](09-faults-and-watchdog.md) (watchdog and reset note). **Code:** [`vts-kernel/src/mainloop.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs), [`vts-kernel/src/input.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/input.rs), [`vts-board/src/phases.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/phases.rs), [`vts-board/src/pace.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/pace.rs), [`vts-core/src/memory.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/memory.rs).

## The question

There is no operating system that could take the processor away from a busy part of the program. How does every part still get its turn in time?

## The idea

### A ward round

A doctor is responsible for seven patients. Nobody else is there, and nobody can call the doctor away from a bed. If the doctor stays with the first patient until that person is cured, the seventh is lost. So the doctor makes rounds. The most urgent bed comes first, and at each there are a few minutes. What is not finished is written on the chart and continued in the next round. After a round that was quick, there is a rest until the next one is due.

This is a *superloop*: one endless loop that calls all parts of a program one after another. A round is a *frame*, and the visit at one bed is a *phase*. If you know the event loop of JavaScript, you know the most important rule already: a handler that computes for a second blocks everything. The difference is that here the rule is measured. A phase with heavy work has a *budget*, a time after which it has to stop.

Nobody enforces a budget from outside. An operating system can stop a program in the middle, which is called *preemption*. Here each phase looks at the clock and returns by itself. This is called *cooperative* scheduling.

### A worked example: two frames under load

A frame lasts 16 ms. Suppose that the host sends endless text, and that a picture of it takes 10 ms to draw. Times are in milliseconds from the start of the first frame. The numbers for the short phases are rounded for this example.

| Time | Phase | What happens |
| --- | --- | --- |
| 0.0 | keyboard | one key is taken, 0.2 ms |
| 0.2 | render | draws until 8.0, then the budget is over; the picture is not finished |
| 8.0 | parser | sees the flag "picture not finished" and parses nothing |
| 8.0 | network | encrypts and sends the key, takes packets, until 10.0 |
| 10.0 | timers, sleep | nothing is due; USB and network are served as events come |
| 16.0 | keyboard | the next key, if there is one |
| 16.2 | render | the remaining 2.2 ms of the picture; now it is complete |
| 18.4 | parser | 5 ms of text from the host |
| 23.4 | network | up to 3 ms |

Two things are remarkable. The key was read within 16 ms although everything was busy. And the parser did *nothing* in the first frame. That is on purpose, and later in this chapter it will turn out to be the brake for the whole system.

## One frame, from start to end

[Chapter 1](01-one-key-press.md) shows the loop itself. This table has the phases in their order, with their budgets from [the constants at the top of the file](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L66-L78).

| Method | Budget | What it does |
| --- | --- | --- |
| `begin` | | reads the clock, resets the watchdog |
| `keyboard` | 1.5 ms, measured only | lets USB do what is due, takes at most 16 key events and 16 mouse events, pastes |
| `switch_screen` | | switches the display off after a long time without use, and on again |
| `render` | 8 ms, or 13 ms | draws what has changed |
| `parser` | 5 ms | feeds host output to the terminal engine |
| `network` | 3 ms | packets, SSH, and pieces of slow work on a key |
| `card` | 1 ms | goes on with a file, if one is being read or saved |
| `use_settings` | | only when new settings were saved in the menu |
| `menu` | | passes on what the user did there; opens or closes the menu |
| `timers` | | status line, log, heartbeat light |
| `log_events` | | hands text to the serial line, and restarts the board if the user wants that |
| `sleep` | the rest | USB, network and card go on; then sleep |

If you add the budgets, you get more than 16. They are upper limits for bad cases and not a timetable. In most frames nearly every phase finds nothing to do.

### It begins with the watchdog

[`crates/vts-kernel/src/mainloop.rs`, lines 625 to 637](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L625-L637)

```rust
    /// A frame begins.
    fn begin(&mut self) -> u64 {
        let start = timer::now();
        watchdog::kick();
        self.win
            .gap
            .record((start - self.began) as u32, FRAME_US as u32);
        self.began = start;
        if let Some(turn) = self.key_test.as_mut().and_then(|t| t.frame(start)) {
            self.demo.part = if turn.fast { Part::Scroll } else { Part::Lines };
        }
        start
    }
```

`begin` returns the time, and the other phases use it as "the time of this frame". `watchdog::kick` sets a countdown in the hardware back to 2 seconds. If the loop does not come round within that time, the board restarts ([chapter 9](09-faults-and-watchdog.md)). It matters *where* the call is. In a timer interrupt it would be useless, because interrupts still come when the loop is stuck. The next three lines note how long ago the frame before this one began, and remember when this one did; we come back to that number below. (The rest of the function belongs to a test that this chapter does not need.)

You will see `note::set(Reason::Running(Phase::Parser))` at the start of phases. It is one line of a diary in memory that survives a restart. If a phase hangs, the next start can say which one it was.

## The parser: a budget with a clock

Assume that the host prints a file of 100 MB. The first idea for this phase could be this one (not in the project):

```rust
while let Some(text) = input.next_text() {
    screen.feed(text);
}
```

It is correct on a good day. But the loop ends only when no text is left, so the *host* decides how long our keyboard is deaf. The repair is a deadline. This is the real version:

[`crates/vts-kernel/src/mainloop.rs`, lines 982 to 1001](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L982-L1001)

```rust
    fn host_text(&mut self, start: u64, end: u64) {
        while timer::now() < end {
            let mut ended = false;
            let len = self.input.feed_from_host(SLICE, |text| {
                let used;
                (used, ended) = self.screen.feed_to_update_end(text);
                self.dropped_lines += memory::enforce(&mut self.screen, in_use(), self.heap_limit);
                used
            });
            self.win.bytes += len;
            if len == 0 {
                break;
            }
            self.idle.active(start);
            if ended && timer::now() >= self.drawing.next {
                // A whole update, and a picture is due: draw it before the next one begins.
                break;
            }
        }
    }
```

What to notice:

- `end` comes from the caller: the start of the phase plus 5 ms. The loop asks the clock before each piece.
- `SLICE` is the largest piece, 1,024 bytes. The clock is a device, and each look at it reads three registers. So it is not asked for every byte. In turn, the phase can go beyond its budget by one slice.
- `len == 0` means that there is no more text. This is the usual way out.
- The closure `|text| { ... }` gets the text as a view into the buffer of the SSH session. Nothing is copied. It returns how many bytes it has used, because a slice may end early (see the next section).
- `ended` is for programs that mark where their picture is complete ([chapter 14](14-renderer.md)). When such a mark comes and a picture is due, the parser stops there, so that this picture is drawn and not the beginning of the next.

How large should a slice be? The project had 4 KB at first. According to [the brief](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md?plain=1#L111), the phase then took 4.9 ms with a budget of 4, or stopped early because another slice did not fit. With 1 KB and 5 ms it takes 5.0 to 5.2 ms on the board on average, and the longest in the log was 5.5 ms.

### Bytes are not time

A limit on the number of bytes is not a limit on time. The sequence `ESC [ 65535 b` has 8 bytes and means "repeat the last character 65,535 times". A slice of 1 KB has room for more than a hundred such commands. Two measures help, says [the brief](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md?plain=1#L107). The repetition is limited to one screenful. And [`feed_to_update_end`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-term/src/alacritty.rs#L415-L428) ends the slice after each sequence that can change the whole screen, so that the loop looks at the clock. This is why the number of used bytes comes back. Before that, one slice of such commands (4 KB at that time) kept the phase busy for 0.7 s in QEMU. Afterwards it took 4.1 ms.

## The brake: the parser waits for the renderer

Now to the empty phase in the example. Look at the beginning of the parser phase, without the parts for the demo and the menu:

[`crates/vts-kernel/src/mainloop.rs`, lines 899 to 919](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L899-L919)

```rust
    fn parser(&mut self) {
        note::set(Reason::Running(Phase::Parser));
        let start = timer::now();
        let bytes = self.win.bytes;
        if self.drawing.done {
            let end = start + u64::from(PARSER_BUDGET_US);
            // ...
            self.tell_self_test(start);
            if self.session && self.self_test.is_none() {
                self.host_text(start, end);
            }
            self.demo_lines(start, end);
        } else {
            self.win.waits += 1;
        }
```

`self.drawing.done` is false while a picture is unfinished. Then no byte is parsed. (What follows in the function still runs in such a frame, for example the answers to the host's questions.)

The first reason is the picture. If the text moved on in the middle of a drawing, the upper half of the screen would show an older moment than the lower half.

The second reason is larger. Text that is not parsed stays where it is, and that has consequences all the way back to the host. The following diagram shows the chain. Read it from top to bottom: each box is slowed by the one before.

```mermaid
flowchart TB
  draw["Picture is<br/>not finished"] --> parse["Parser takes<br/>no text"]
  parse --> ssh["Buffer of the<br/>SSH session<br/>stays full"]
  ssh --> win["No more bytes<br/>are allowed"]
  win --> host["The host's<br/>program has<br/>to wait"]
```

This is *back-pressure*: a slow receiver slows the sender, and nothing in between has to grow. SSH and TCP both have a mechanism for it, a *window* that says how many bytes the other side may still send ([chapter 20b](20b-tcp.md#the-window-how-a-slow-reader-slows-a-fast-writer), [chapter 22b](22b-ssh-login-and-shell.md#who-may-send-how-much)). No text is lost, and no queue needs unlimited memory.

The time that the parser does not use goes to the renderer. This is the decision at the start of `render`:

[`crates/vts-kernel/src/mainloop.rs`, lines 824 to 839](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L824-L839)

```rust
        // While a state is unfinished the parser waits, so its time goes to the renderer.
        let budget = if self.drawing.done {
            // ...
            self.drawing.next = start + RENDER_PERIOD_US;
            picture.renderer.set_flash(self.bell.is_on(start));
            RENDER_BUDGET_US
        } else {
            RENDER_BUDGET_US + PARSER_BUDGET_US
        };
        let deadline = start + u64::from(budget);
```

The lines left out apply what the mouse did while the last picture was being drawn, so that one picture does not mix two states ([chapter 14b](14b-selecting-and-looking-back.md), [chapter 17b](17b-mouse.md)). For an unfinished picture the budget is 8 + 5 = 13 ms. The renderer asks `timer::now() < deadline` after each row in which it had something to draw. [Chapter 14](14-renderer.md) explains how it stops and goes on.

The line `self.drawing.next = start + RENDER_PERIOD_US` sets the earliest time for the next picture, 33.3 ms later. The panel shows 30 pictures a second, so more would be wasted. In this time the parser may have worked twice or more, and many lines of text melt into one picture. That is why fast output looks like jumps and not like a film.

## Keys go past the queue

The keyboard phase lets USB do what is due, turns key events into bytes, deals with the mouse, and gives the bytes to whoever is meant. The last step is this:

[`crates/vts-kernel/src/mainloop.rs`, lines 717 to 739](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L717-L739)

```rust
        if in_menu {
            self.typed.give(|key| self.setup.typed(key));
            // ...
        } else if self.session {
            if !self.input.is_session_open() {
                self.view.drop_question();
            }
            self.typed
                .give(|key| match self.view.typed(key, &mut self.screen) {
                    Key::Host => {
                        self.pending.forget_scroll();
                        self.input.send_to_host(key);
                    }
                    Key::Taken => {}
                    Key::Copied(text) => self.clipboard = text,
                    Key::Paste(text) => {
                        self.input
                            .paste_copied(&text, self.screen.bracketed_paste());
                    }
                });
```

`self.typed` is a small buffer between two steps, 256 bytes and 32 keys; [`Input::keys`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/input.rs#L431-L439) has filled it. If the menu is open, the keys go there. Otherwise, with a session, each key is first shown to the *view*, the part that lets you look back and copy. It answers whether the key is for the host, was used up, copied text, or agreed to a paste ([chapter 14b](14b-selecting-and-looking-back.md)). (The demo has no session and shows the keys on the screen.) No key can go to two places, as there is one place where the decision is made.

After the keys the same phase handles the copy key, the paste key and the clipboard. The mouse's events go to the host as reports, or select and scroll on the terminal's side ([chapter 17b](17b-mouse.md)). A key that is held down repeats, and its repeats for the host are skipped while earlier bytes still wait to be sent.

A key is not one byte. The arrow up is `ESC [ A`. If a buffer is nearly full and takes only two of the three bytes, the host sees nonsense. So `Typed` remembers where each key ends, and takes a key whole or not at all:

[`crates/vts-kernel/src/mainloop.rs`, lines 1476 to 1486](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L1476-L1486)

```rust
    /// Bytes that do not fit are dropped, a whole key at a time.
    fn push(&mut self, bytes: &[u8]) {
        if let Some(room) = self.buf[self.len..].get_mut(..bytes.len())
            && let Some(end) = self.ends.get_mut(self.keys)
        {
            room.copy_from_slice(bytes);
            self.len += bytes.len();
            *end = self.len as u16;
            self.keys += 1;
        }
    }
```

`get_mut(..bytes.len())` returns `None` if the range is too long, where `[..]` would panic. The second condition asks for a free place in the list of ends. Only if both have room is anything written. Before the buffer is used again, `give` overwrites its content with `wipe`, as it may have been a password.

## Timers without a crowd

A few things have to happen at fixed times. [Chapter 8](08-interrupts-and-time.md) shows the timer queue. The main loop asks it for what is due:

[`crates/vts-kernel/src/mainloop.rs`, lines 1201 to 1232](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L1201-L1232)

```rust
        let now = timer::now();
        while let Some(id) = self.timers.pop_expired(now) {
            let again = match id {
                TimerId::Status => {
                    self.last = self.win.take();
                    if !self.session {
                        self.status_line(picture);
                    }
                    STATUS_US
                }
                // ...
                TimerId::Heartbeat => {
                    led::toggle();
                    HEARTBEAT_US
                }
            };
            if self.timers.schedule(id, now + again).is_err() {
                self.timer_overflows += 1;
            }
        }
    }
```

What to notice is `now + again`. The next time is counted from *now*, not from the time at which the timer was due. Suppose the loop was held up for a second and a half. A timer that runs twice a second has then missed three appointments. With `old + again` it would fire three times in a row, to catch up on work that nobody needs any more. With `now + again` the missed ones melt into one. This is called *coalescing*.

The names in `TimerId` are four: `Status`, `Log`, `DemoPart` and `Heartbeat`. `Heartbeat` toggles a light on the board twice a second. If it blinks, the loop is alive. That is worth a lot when neither a screen nor a cable for the log is connected.

## The end of the frame: late, or time to spare

[`crates/vts-kernel/src/mainloop.rs`, lines 1283 to 1289](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L1283-L1289)

```rust
    fn sleep(&mut self, start: u64) {
        self.win
            .frame
            .record((timer::now() - start) as u32, FRAME_US as u32);
        // Late: start the next frame now rather than catch up.
        let next = next_frame(start, timer::now(), FRAME_US);
        let wake = self.timers.next_deadline().map_or(next, |t| t.min(next));
```

`start` is the time at which this frame began. When the next one is due is decided by a small function that needs no hardware, so its tests run on the development computer:

[`crates/vts-board/src/pace.rs`, lines 9 to 12](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/pace.rs#L9-L12)

```rust
pub const fn next_frame(began: u64, now: u64, period: u64) -> u64 {
    let next = began + period;
    if next > now { next } else { now }
}
```

The next frame is due 16 ms after this one *began*, however long its work took. If the work took longer than that, the moment has passed, and the next frame starts at once, at *now*. Lost time is not caught up.

`wake` is this time, or that of the next timer if that is earlier. A timer that is due thus starts a frame early, and the 16 ms are then counted from that early start. A worked example, with times in milliseconds: frames begin at 0 and 16. A timer is due at 21, so a frame begins at 21. The one after it is due at 37, then 53. If the frame at 53 works for 40 ms, the next begins at 93, and the one after that at 109.

The obvious other design keeps a plan and moves it on by 16 ms each time (not in the project). In the example, the plan says 32 after the frame at 16. The timer starts a frame at 21, and the plan moves on to 48, as if the frame planned for 32 had been that one. So nothing would happen between 21 and 48, for 27 ms. And after a frame that lost a whole second, about 60 moments of the plan would lie in the past, to be worked off without a pause.

Then comes the inner loop:

[`crates/vts-kernel/src/mainloop.rs`, lines 1290 to 1307](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L1290-L1307)

```rust
        while timer::now() < wake {
            note::set(Reason::Running(Phase::Usb));
            self.input.poll_usb();
            note::set(Reason::Running(Phase::Network));
            self.input.network(wake, &mut self.serial);
            // The card has no interrupt, so with a job there is no sleep.
            if let Some(files) = &mut self.files
                && files.busy()
            {
                note::set(Reason::Running(Phase::SdCard));
                files.poll(wake.min(timer::now() + FILES_SLICE_US));
                continue;
            }
            note::set(Reason::Running(Phase::Timers));
            let until = self.input.next_deadline().map_or(wake, |t| t.min(wake));
            timer::sleep_unless(until, usb::finished);
        }
    }
```

"Sleep" is not only sleep. Whenever a USB transfer ends, the processor wakes, serves USB and the network, and sleeps again. A packet therefore does not wait for the next frame. If a file is being saved, the loop does not sleep at all, but works on it in pieces of about 100 µs. (The clock is asked between two steps, so a long step can go beyond that.) The card gives no interrupt here, so there would be nothing to wake up for.

The diagram shows the decisions between two frames.

```mermaid
flowchart TD
  a["Record the<br/>work time of<br/>this frame"] --> b["wake =<br/>start + 16 ms,<br/>or now if later,<br/>or the next<br/>timer if earlier"]
  b --> c{"Is it wake already?"}
  c -->|yes| z["Next frame"]
  c -->|no| d["Poll USB,<br/>then the network"]
  d --> e{"Is a file job running?"}
  e -->|yes| f["Card,<br/>about 100 µs"] --> c
  e -->|no| g["Sleep until<br/>wake, until a<br/>USB event, or<br/>until a time set<br/>by USB or<br/>the network"] --> c
```

## Is the promise kept?

A budget that nobody checks is a wish. Each phase therefore records how long it took:

[`crates/vts-board/src/phases.rs`, lines 39 to 47](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/phases.rs#L39-L47)

```rust
    pub fn record(&mut self, took_us: u32, budget_us: u32) {
        self.last_us = took_us;
        self.max_us = self.max_us.max(took_us);
        self.runs = self.runs.saturating_add(1);
        self.total_us += u64::from(took_us);
        if took_us > budget_us.saturating_add(SLACK_US) {
            self.overruns = self.overruns.saturating_add(1);
        }
    }
```

The frame as a whole is measured in two ways: the time its work took, and the time from its start to the start of the next frame, with 16 ms as the budget for both.

`SLACK_US` is 1,000. A phase looks at the clock *between* two pieces of work, so it always ends a little after its budget. Only when it is more than 1 ms late does it count as an *overrun*. `saturating_add` stops at the highest number and does not begin again at zero.

`take_window` hands out the numbers of the last second and starts afresh, but overruns are counted from the start of the board. A single overrun on Monday is still visible on Friday.

Every 5 seconds the loop writes one long line to the serial log. The beginning of it, from a run in QEMU, whose times are not those of the board:

```text
main loop: render avg 1665 max 1670 us (2 runs, 0 overruns), full redraw 4734 us, 2 states/s, ...
```

Even that line needs care. The serial line is slow. The whole line has more than 500 characters, which take about 50 ms at 115,200 baud, longer than three frames. So the text goes into a buffer of 1,024 bytes, and each frame passes on only as much as the hardware takes at once. A piece of text that does not fit is dropped as a whole and counted. A log must not disturb what it reports about.

## Queues and what they throw away

Everything between two parts of the program has a fixed size. For each queue somebody had to answer the question "and if it is full?"

| Queue | Size | When it is full |
| --- | --- | --- |
| Key events from USB | [128](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L98) | keyboards are asked only while there is room; an event that finds none is dropped and counted |
| Key events handled in a frame | [16](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/input.rs#L39-L40) | the rest waits for the next frame |
| Mouse events from USB | [16](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-usb/src/host.rs#L100-L102), and 16 handled in a frame | movement is added to the last event, so only clicks need places; if clicks fill the queue, the last event takes the newest state of the buttons |
| `Typed`, bytes of one frame | 256 bytes, 32 keys | the key is dropped whole |
| Text from the host | the buffers of SSH and TCP | the host has to wait; nothing is lost |
| Keys on their way to the host | 1,024 bytes in the session | the key is dropped whole and counted |
| Answers of the terminal to the host | [768 of these 1,024 bytes](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-session/src/lib.rs#L50-L57), so that some room is left for keys; 4 KB in the terminal engine | they wait in the engine; what does not fit there is dropped and counted |
| Serial log | 1,024 bytes | the text is dropped and counted |
| Timers | 4 places for 4 names | an error, counted |
| Scrollback | three quarters of the heap | the older half goes |

Four different policies are in the table. *Wait* is right for text of the host, because every byte counts and the sender can be stopped. *Drop the new* is right for the log. *Drop the old* is right for the scrollback, as nobody misses the oldest line first. *Merge* is right for a mouse: two short movements are as good as one long one.

The last one is short enough to read. After each slice the loop checks whether the heap is too full, and this function decides:

[`crates/vts-core/src/memory.rs`, lines 29 to 39](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/memory.rs#L29-L39)

```rust
/// How many of the `lines` of scrollback to drop when `in_use` bytes of
/// the heap are in use against a limit of `limit`: none while within the
/// limit, else the older half (rounded up, so one line goes too).
/// Repeated checks converge: each one halves what is left.
pub const fn lines_to_drop(in_use: usize, limit: usize, lines: usize) -> usize {
    if in_use <= limit {
        0
    } else {
        lines.div_ceil(2)
    }
}
```

Why half, and not only as many lines as necessary? Lines have different costs, and nobody knows them in advance. To halve and look again needs no knowledge and gets there in a few steps. `div_ceil` rounds up, so that a single line goes, too.

## One struct owns it all

All that lasts from one frame to the next is in one struct, [`MainLoop`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L484-L535). The diagram shows its parts, reduced to the important ones.

```mermaid
flowchart LR
  run["run: the endless loop"] --> main["MainLoop, on the heap"]
  run --> pic["Picture: framebuffer,<br/>renderer, font"]
  main --> screen["screen: terminal engine"]
  main --> input["input: USB, keyboard,<br/>mouse, network,<br/>SSH session"]
  main --> files["files: SD card, if any"]
  main --> setup["setup: menu"]
  main --> view["view, clipboard:<br/>looking back<br/>and copying"]
  main --> drawing["drawing: is the<br/>picture finished?"]
  main --> timers["timers"]
  main --> stats["win and last:<br/>timings"]
  pic --> shadow["Shadow and glyphs,<br/>borrowed from statics"]
```

Each phase is a method with `&mut self`. In Rust this means: for the length of this call, nobody else can touch the struct. In a language with threads you would now ask about locks. There are none, and the compiler has checked that none is needed.

The state is passed on by names such as `Drawing.done`, and not by callbacks. When you want to know why the parser did not run, you look at one field.

### Rust note: replacing a whole part

`Picture` is not in the struct. When settings were saved in the menu, this line runs:

[`crates/vts-kernel/src/mainloop.rs`, lines 450 to 452](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L450-L452)

```rust
            picture = main.use_settings(&text, picture);
        }
        main.menu(&mut picture);
```

**Looks like** an assignment of a function's result, with an argument that is a bit superfluous.

**Really is** a hand-over. `use_settings` takes `picture` by value, so from this moment `run` has none. If the font or the rotation has changed, the function takes the old picture apart, moves the framebuffer into a new one, and gives that back. Otherwise it returns the old one. Between the two there is no moment at which somebody could draw with the old renderer and the new font. The compiler does not accept any use of `picture` until the new value is there.

**Without it** a method `picture.set_font(...)` would have to change renderer, buffers and sizes one after the other, and hope that no error leaves them half changed.

**Also used in** the timer queue and the file jobs, where values move in and out by the same rule ([chapter 19](19-async-without-a-runtime.md)).

### Rust note: a stack frame that never ends

[`crates/vts-kernel/src/mainloop.rs`, lines 537 to 542](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/mainloop.rs#L537-L542)

```rust
impl<'a> MainLoop<'a> {
    /// On the heap, where it stays: a frame of the stack that lasts for ever would keep every copy
    /// that is made on the way.
    #[inline(never)]
    fn new(from: Start<'a>, picture: &Picture) -> Box<Self> {
        let settings = from.settings;
```

**Looks like** a constructor with an odd fear of being fast: `#[inline(never)]` forbids the compiler to build it into its caller.

**Really is** about the stack. `run` has the return type `!`, "never returns". Its stack frame therefore stays for ever. When a large value is built and moved, the compiler may build it in one place and copy it to another. In a normal function both places are free again when it returns. In `run`, each such copy would occupy the stack until the power goes off. So the large value is built in a function that *does* return, and it is stored in a `Box`, on the heap.

**Without it** the program works, and the stack is fuller. The brief gives the numbers: when this struct, the input side and the setup menu moved to the heap, the frames of `kernel_main` and the loop [went from 35.9 KB to 16.4 KB](https://github.com/jankkhvej/vts1176/blob/v0.2.0/docs/brief.md?plain=1#L83) of the 64 KB stack.

**Also used in** [`load_seed`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/main.rs#L500-L515), for a related reason: a secret is wiped where it was, and no copy of it stays in a frame that never ends.

### Rust note: a test that vanishes

The struct has a field `key_test: Option<KeyTest>`, and several phases ask for it. In a release there are no tests, and yet there is no `#[cfg]` at these places. There, `KeyTest` is a type of which no value can exist, so the field can only be `None`. [Chapter 5b](05b-rust-at-compile-time.md#rust-note-a-type-without-values) shows how.

## Why it is done this way

**Why not threads?** Then the loop would need a scheduler, a stack for each thread, and locks around everything that they share. A mistake in a lock may show only once in a long time, when two threads happen to meet at the wrong moment. In the loop the order of the phases is always the same.

**Why 16 ms?** That gives about 60 frames a second. A key usually waits for less than one frame before it is read. A much shorter frame would leave no useful budget for the renderer.

**Why is the renderer before the parser?** The parser changes the state, and the renderer has to finish the last one first. The picture of new text is thus begun in the next frame at the earliest.

**What is deliberately absent:** no phase calls another, no phase waits, and no callback changes the state behind the loop's back.

## Common misreadings

**"A budget guarantees that a phase ends in time."** It does not. A phase that does not look at the clock can take as long as it likes. The budget is a rule for whoever writes the phase, and the overrun counter shows when the rule was broken.

**"The loop runs 60 times a second, so a packet waits up to 16 ms."** Not if the loop is idle. While it sleeps, USB and network are served as soon as something arrives.

**"If the parser does not run, text is lost."** It waits. The buffers fill, and then the host's program waits.

**"More frames in a second would make it faster."** Work that is there would be the same. There would only be more rounds.

## In larger systems

An operating system interrupts programs, so a busy one cannot stop the others. It pays with a scheduler, with a stack for each thread and with switching between them. Many small devices use a *real-time operating system*, which offers threads with priorities. This project does without one, because its parts can all be written so that they return quickly.

## The rest of the area

| Module | What it does |
| --- | --- |
| [`vts-kernel/src/input.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/input.rs) | Holds USB, keyboard, mouse, network and random numbers together. `serve_files` passes jobs for the card to and fro ([chapter 19](19-async-without-a-runtime.md)). |
| [`vts-board/src/pace.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-board/src/pace.rs) | When the next frame begins. |
| [`vts-kernel/src/text.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/text.rs) | `Line`, a text buffer of fixed size for messages, and text for the boot screen. |
| [`vts-kernel/src/led.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/led.rs) | The light that blinks while the loop runs. |
| [`vts-kernel/src/once.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/once.rs) | Gives a static buffer to its only user, once ([chapter 5](05-rust-without-a-system.md)). |
| [`vts-core/src/memory.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/memory.rs) | The limit for the heap and the trimming of the scrollback. |
| [`vts-core/src/sample.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-core/src/sample.rs) | The text of the demo. It takes the place of the host when a test is started without one. |
| [`vts-kernel/src/tests.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/tests.rs), [`vts-kernel/src/no_tests.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/no_tests.rs) | Start the tests on the board; in a release the second replaces the first. |
| [`vts-kernel/src/keytest.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/keytest.rs) | Measures whether slow work on a key disturbs scrolling text. |
| [`vts-kernel/src/demo.rs`](https://github.com/jankkhvej/vts1176/blob/v0.2.0/crates/vts-kernel/src/demo.rs) | A test that shows different framebuffer sizes to be photographed. It runs before the loop, and it does wait. |

## Summary

- One loop, frames of 16 ms, a fixed order, the keyboard first.
- Heavy phases stop at a deadline. They look at the clock between pieces of work.
- While a picture is unfinished, the parser rests. This keeps pictures whole and slows the host.
- A frame is due 16 ms after the one before it began. Missed frames and timers are forgotten, not caught up.
- Every queue has a size and a rule for the case that it is full.
- One struct owns the state, and each phase borrows it for the length of one call.

## Try it

- Read the timings of the loop in the serial log, and find the overrun counters: [lab 9](labs/09-the-loop-and-its-budgets.md), steps 1 to 3.
- Change a budget in a copy, and compare the log: [lab 9](labs/09-the-loop-and-its-budgets.md), steps 4 and 5.

1. The host sends text without end, and you press Ctrl+C. How does the key get out, although text is waiting everywhere?
2. What would happen if `begin` did not call `watchdog::kick`, and a timer interrupt did it instead?
3. A picture takes 30 ms to draw. In how many frames is it drawn, and how often does the parser run in this time?
4. Why does `Typed::push` not store as many bytes of a key as there is room for?

<details>
<summary>Answers</summary>

1. The way out does not share a queue with the way in. The key is read first in the next frame, and the network phase of the same frame encrypts and sends it. What takes time is the text that the host had already sent before it saw the key.
2. The terminal would look alive to the watchdog even if the loop hung. The interrupt would go on kicking.
3. In three: 8 ms, then 13, then the remaining 9 or so. The parser does not run in the first two. In the third the picture is finished before the parser's turn, so it runs there.
4. The host would get the beginning of an escape sequence, and would take the bytes of the next key for its end. A missing key is annoying. A wrong one can do harm.

</details>

Next: the loop is running, and it needs something to draw on. [Chapter 12](12-framebuffer.md) is about pixels.
